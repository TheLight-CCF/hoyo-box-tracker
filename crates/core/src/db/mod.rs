//! SQLite 持久化：`snapshots` 存完整快照，`diff_events` 存变更事件，`gacha_records` 存逐条的抽卡
//! 记录，`gacha_five_star_records` 存米游社统计的五星，`item_icons` 登记本地有图标的物品。
//!
//! [`Database::record`] 先与最新快照对比，没有变化就不新增记录；
//! [`Database::upsert_gacha_records`] 与 [`Database::upsert_five_stars`] 忽略已有的抽卡记录；
//! [`Database::upsert_item_icons`] 以最新的登记为准。
//! 签到奖励按游戏与月份共享，签到状态只保留每个游戏角色的最近一次查询。
//!
//! 两种抽卡数据各自保存、互不影响：来源与起止时间都不同，合并后抽数会重复计算。展示时只取最近
//! 同步的一种，见 [`Database::latest_gacha_data`]。

use std::{collections::HashMap, fs, io, path::Path};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Serialize, Serializer};
use serde_json::Value;
use thiserror::Error;

use crate::{
    engine::{carry_over, diff, equip_crit_score},
    fetcher::{CheckinAward, CheckinInfo, serialize_error},
    models::{
        AccountSnapshot, BuildDetail, DiffEvent, GachaData, GachaFiveStarEntry, GachaPoolPity,
        GachaRecord, Game, LatestGachaIds, Stat,
    },
};

/// 相对于 [`crate::paths::app_root`] 的默认数据库位置。
pub const DEFAULT_DB_PATH: &str = "data/tracker.db";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS snapshots (
    id         INTEGER PRIMARY KEY,
    game       TEXT    NOT NULL,
    uid        TEXT    NOT NULL,
    fetched_at INTEGER NOT NULL, -- 首次取得该状态的时间（毫秒时间戳），也是事件的时间
    synced_at  INTEGER NOT NULL, -- 最近一次同步确认仍无变化的时间（毫秒时间戳）
    data       TEXT    NOT NULL  -- 最近一次同步得到的完整 AccountSnapshot JSON
);
CREATE INDEX IF NOT EXISTS idx_snapshots_account ON snapshots (game, uid);

CREATE TABLE IF NOT EXISTS diff_events (
    id             INTEGER PRIMARY KEY,
    snapshot_id    INTEGER NOT NULL REFERENCES snapshots (id), -- 变更后的快照
    event_type     TEXT    NOT NULL,
    character_id   INTEGER NOT NULL,
    character_name TEXT    NOT NULL,
    summary        TEXT    NOT NULL,
    before_json    TEXT    NOT NULL,
    after_json     TEXT    NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_diff_events_snapshot ON diff_events (snapshot_id);

CREATE TABLE IF NOT EXISTS gacha_records (
    game       TEXT NOT NULL,
    uid        TEXT NOT NULL,
    id         TEXT NOT NULL, -- 十进制流水号，按 LENGTH(id), id 排序即为由旧到新
    gacha_type TEXT NOT NULL,
    pool_key   TEXT NOT NULL, -- 共用保底的卡池，也是增量拉取的单位
    item_id    TEXT NOT NULL,
    name       TEXT NOT NULL,
    item_type  TEXT NOT NULL,
    rank_type  TEXT NOT NULL,
    time       TEXT NOT NULL, -- 服务器当地时间
    PRIMARY KEY (game, uid, id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS gacha_sync_meta (
    game      TEXT    NOT NULL,
    uid       TEXT    NOT NULL,
    synced_at INTEGER NOT NULL, -- 最近一次同步抽卡记录的时间（毫秒时间戳）
    PRIMARY KEY (game, uid)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS gacha_five_star_records (
    game      TEXT    NOT NULL,
    uid       TEXT    NOT NULL,
    pool_key  TEXT    NOT NULL,
    id        TEXT    NOT NULL, -- 十进制流水号，按 LENGTH(id), id 排序即为由旧到新
    name      TEXT    NOT NULL,
    item_type TEXT    NOT NULL,
    pity      INTEGER NOT NULL, -- 距上一个五星的抽数，含本次
    is_up     INTEGER NOT NULL,
    PRIMARY KEY (game, uid, pool_key, id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS gacha_five_star_meta (
    game         TEXT    NOT NULL,
    uid          TEXT    NOT NULL,
    pool_key     TEXT    NOT NULL,
    current_pity INTEGER NOT NULL, -- 已垫的抽数
    synced_at    INTEGER NOT NULL, -- 最近一次同步五星统计的时间（毫秒时间戳）
    PRIMARY KEY (game, uid, pool_key)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS item_icons (
    game    TEXT    NOT NULL,
    name    TEXT    NOT NULL, -- 抽卡记录只有名称可以用来查找图标
    item_id INTEGER NOT NULL, -- 图标文件的编号，见 AvatarCache
    PRIMARY KEY (game, name)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS checkin_awards (
    game       TEXT NOT NULL,
    year_month TEXT NOT NULL, -- YYYY-MM
    awards     TEXT NOT NULL, -- 按签到顺序保存的奖励数组 JSON
    PRIMARY KEY (game, year_month)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS checkin_status (
    game            TEXT    NOT NULL,
    uid             TEXT    NOT NULL,
    mhy_uid         TEXT    NOT NULL,
    attempt_day     TEXT    NOT NULL DEFAULT '',
    today           TEXT    NOT NULL,
    is_sign         INTEGER NOT NULL,
    total_sign_day  INTEGER NOT NULL,
    sign_cnt_missed INTEGER NOT NULL,
    last_checked_at INTEGER NOT NULL,
    last_result     TEXT,
    error_day       TEXT,
    error_code      TEXT,
    PRIMARY KEY (game, uid, mhy_uid)
) WITHOUT ROWID;
";

/// 数据库错误，序列化格式与 [`FetchError`](crate::fetcher::FetchError) 相同。
#[derive(Debug, Error)]
pub enum DbError {
    #[error("读写本地数据库失败：{0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("无法创建数据库所在的目录：{0}")]
    Io(#[from] io::Error),
    #[error("本地数据库中的记录无法解析：{0}")]
    Corrupt(#[from] serde_json::Error),
}

impl DbError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Sqlite(_) | Self::Io(_) => "DATABASE_ERROR",
            Self::Corrupt(_) => "DATABASE_CORRUPT",
        }
    }
}

impl Serialize for DbError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_error(serializer, self.code(), &self.to_string(), None)
    }
}

/// 一次同步的结果，序列化为 `{ "status": "baseline" | "unchanged" | "changed", ... }`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SyncOutcome {
    /// 该账号的首份快照，已保存为后续对比的基线，不产生事件。
    Baseline,
    /// 无变化，没有新增记录，只刷新了最新快照的内容与同步时间。
    Unchanged,
    /// 有变化，新快照与事件均已保存。
    Changed { events: Vec<DiffEvent> },
}

/// 已保存的变更事件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventRecord {
    pub id: i64,
    /// 发现变更的时间，即对应快照的拉取时间（毫秒时间戳）。
    pub fetched_at: i64,
    #[serde(flatten)]
    pub event: DiffEvent,
}

/// 只公开角色的数值，不返回账号、角色档案或装备明细。
#[derive(Debug, Serialize)]
pub struct EventPanel {
    pub panel: Vec<Stat>,
    pub equip_crit_score: f64,
}

impl EventPanel {
    fn parse(json: &str) -> Result<Self, DbError> {
        let detail: BuildDetail = serde_json::from_str(json)?;
        Ok(Self {
            panel: detail.panel().to_vec(),
            equip_crit_score: equip_crit_score(&detail),
        })
    }
}

#[derive(Debug, Serialize)]
pub struct EventDiff {
    pub before: EventPanel,
    pub after: EventPanel,
}

#[derive(Debug, Serialize)]
pub struct EventCharacter {
    pub id: u32,
    pub name: String,
}

/// 数据库的概况。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DbStats {
    pub snapshots: u32,
    pub events: u32,
    pub size_bytes: i64,
}

/// 最近一次查询的签到状态与本地记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckinStatus {
    #[serde(flatten)]
    pub info: CheckinInfo,
    /// 毫秒时间戳。
    pub last_checked_at: i64,
    /// 最近的本地结果提示。不要保存原始响应。
    pub last_result: Option<String>,
    /// 失败时的北京时间日期。状态查询也可能失败，不能用上次成功查询的 today 代替。
    pub error_day: Option<String>,
    pub error_code: Option<String>,
}

pub struct Database {
    conn: Connection,
}

impl Database {
    /// 打开数据库，目录、文件与表不存在时自动创建。
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        Self::init(Connection::open(path)?)
    }

    fn init(mut conn: Connection) -> Result<Self, DbError> {
        conn.execute_batch(SCHEMA)?;
        // 早期签到缓存没有通行证归属。保留旧行，但不能把它的签到结果分配给任意新账号。
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let has_owner: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('checkin_status') WHERE name='mhy_uid')",
            [],
            |row| row.get(0),
        )?;
        if !has_owner {
            tx.execute_batch("ALTER TABLE checkin_status RENAME TO checkin_status_legacy")?;
            tx.execute_batch(SCHEMA)?;
            tx.execute_batch(
                "INSERT INTO checkin_status
                    (game, uid, mhy_uid, today, is_sign, total_sign_day, sign_cnt_missed, last_checked_at, last_result)
                 SELECT game, uid, '', today, is_sign, total_sign_day, sign_cnt_missed, last_checked_at, last_result
                 FROM checkin_status_legacy;
                 DROP TABLE checkin_status_legacy;",
            )?;
        }
        tx.commit()?;
        Ok(Self { conn })
    }

    /// 与该账号的最新快照对比，有变化时在同一个事务中保存新快照与事件。
    ///
    /// 没有变化时不新增记录，但会用本次的数据覆盖最新快照：面板、旅行者的当前元素等内容即使
    /// 改变也不产生事件，若不覆盖，界面就会一直显示旧值。
    pub fn record(&mut self, mut snapshot: AccountSnapshot) -> Result<SyncOutcome, DbError> {
        // 读取之前就取得写锁，避免与另一个进程基于同一份旧快照重复记录。
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(previous) = latest_snapshot(&tx, snapshot.game, &snapshot.uid)? else {
            insert(&tx, &snapshot, &[])?;
            tx.commit()?;
            return Ok(SyncOutcome::Baseline);
        };
        let events = diff(&previous, &snapshot);
        carry_over(previous, &mut snapshot);
        let outcome = if events.is_empty() {
            refresh_latest(&tx, &snapshot)?;
            SyncOutcome::Unchanged
        } else {
            insert(&tx, &snapshot, &events)?;
            SyncOutcome::Changed { events }
        };
        tx.commit()?;
        Ok(outcome)
    }

    /// 该账号的最新快照；从未同步过时返回 `None`。
    pub fn latest_snapshot(
        &self,
        game: Game,
        uid: &str,
    ) -> Result<Option<AccountSnapshot>, DbError> {
        latest_snapshot(&self.conn, game, uid)
    }

    /// 该账号最近一次成功同步的时间（毫秒时间戳）；从未同步过时返回 `None`。
    pub fn last_synced_at(&self, game: Game, uid: &str) -> Result<Option<i64>, DbError> {
        let synced_at = self.conn.query_row(
            "SELECT MAX(synced_at) FROM snapshots WHERE game = ?1 AND uid = ?2",
            params![game.as_str(), uid],
            |row| row.get(0),
        )?;
        Ok(synced_at)
    }

    /// 最近一次同步某款游戏的账号；从未同步过时返回 `None`。
    pub fn last_synced_uid(&self, game: Game) -> Result<Option<String>, DbError> {
        let uid = self
            .conn
            .query_row(
                "SELECT uid FROM snapshots WHERE game = ?1 ORDER BY synced_at DESC, id DESC LIMIT 1",
                [game.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(uid)
    }

    pub fn stats(&self) -> Result<DbStats, DbError> {
        let stats = self.conn.query_row(
            "SELECT (SELECT COUNT(*) FROM snapshots), (SELECT COUNT(*) FROM diff_events),
                    page_count * page_size
             FROM pragma_page_count(), pragma_page_size()",
            [],
            |row| {
                Ok(DbStats {
                    snapshots: row.get(0)?,
                    events: row.get(1)?,
                    size_bytes: row.get(2)?,
                })
            },
        )?;
        Ok(stats)
    }

    /// 事件时间用表中的 fetched_at，不能用无变化同步时会被刷新的 JSON 时间。
    /// 先定位两条相邻记录，再取角色，角色缺失时不跨过该次同步继续向前查。
    pub fn event_diff(
        &self,
        game: Game,
        uid: &str,
        char_id: u32,
        fetched_at: i64,
    ) -> Result<Option<EventDiff>, DbError> {
        let path = format!(r#"$.characters."{char_id}".detail"#);
        let (before, after): (Option<String>, Option<String>) = self.conn.query_row(
            "SELECT
               (SELECT json_extract(data, ?4) FROM snapshots WHERE id = (
                   SELECT id FROM snapshots WHERE game = ?1 AND uid = ?2 AND fetched_at < ?3
                   ORDER BY fetched_at DESC, id DESC LIMIT 1)),
               (SELECT json_extract(data, ?4) FROM snapshots
                WHERE game = ?1 AND uid = ?2 AND fetched_at = ?3 ORDER BY id DESC LIMIT 1)",
            params![game.as_str(), uid, fetched_at, path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let (Some(before), Some(after)) = (before, after) else {
            return Ok(None);
        };
        Ok(Some(EventDiff {
            before: EventPanel::parse(&before)?,
            after: EventPanel::parse(&after)?,
        }))
    }

    /// 从全部历史取每个角色最近一次变更时的名字，与时间线分页无关。
    pub fn event_characters(&self, game: Game, uid: &str) -> Result<Vec<EventCharacter>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT character_id, character_name FROM diff_events WHERE id IN (
                SELECT MAX(e.id) FROM diff_events e JOIN snapshots s ON s.id = e.snapshot_id
                WHERE s.game = ?1 AND s.uid = ?2 GROUP BY e.character_id
             ) ORDER BY id DESC",
        )?;
        let rows = statement.query_map(params![game.as_str(), uid], |row| {
            Ok(EventCharacter {
                id: row.get(0)?,
                name: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 该账号最近的变更事件，由新到旧，最多 `limit` 条。
    pub fn recent_events(
        &self,
        game: Game,
        uid: &str,
        limit: u32,
    ) -> Result<Vec<EventRecord>, DbError> {
        self.filtered_events(game, uid, None, limit)
    }

    pub fn filtered_events(
        &self,
        game: Game,
        uid: &str,
        char_id: Option<u32>,
        limit: u32,
    ) -> Result<Vec<EventRecord>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT e.id, s.fetched_at, e.event_type, e.character_id, e.character_name,
                    e.summary, e.before_json, e.after_json
             FROM diff_events e JOIN snapshots s ON s.id = e.snapshot_id
             WHERE s.game = ?1 AND s.uid = ?2 AND (?4 IS NULL OR e.character_id = ?4)
             ORDER BY e.id DESC
             LIMIT ?3",
        )?;
        let records =
            statement.query_and_then(params![game.as_str(), uid, limit, char_id], |row| {
                Ok(EventRecord {
                    id: row.get(0)?,
                    fetched_at: row.get(1)?,
                    event: DiffEvent {
                        event_type: serde_json::from_value(Value::String(row.get(2)?))?,
                        character_id: row.get(3)?,
                        character_name: row.get(4)?,
                        summary: row.get(5)?,
                        before: serde_json::from_str(&row.get::<_, String>(6)?)?,
                        after: serde_json::from_str(&row.get::<_, String>(7)?)?,
                    },
                })
            })?;
        records.collect()
    }

    /// 保存一次拉取到的逐条记录并更新同步时间，返回新增的条数。已有的记录保持不变。
    ///
    /// 没有新记录时同样要调用，以更新同步时间。
    pub fn upsert_gacha_records(
        &mut self,
        game: Game,
        uid: &str,
        synced_at: i64,
        records: &[GachaRecord],
    ) -> Result<usize, DbError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut added = 0;
        {
            let mut statement = tx.prepare(
                "INSERT OR IGNORE INTO gacha_records
                     (game, uid, id, gacha_type, pool_key, item_id, name, item_type,
                      rank_type, time)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for record in records {
                added += statement.execute(params![
                    game.as_str(),
                    uid,
                    record.id,
                    record.gacha_type,
                    record.pool_key,
                    record.item_id,
                    record.name,
                    record.item_type,
                    record.rank_type,
                    record.time,
                ])?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO gacha_sync_meta (game, uid, synced_at) VALUES (?1, ?2, ?3)",
            params![game.as_str(), uid, synced_at],
        )?;
        tx.commit()?;
        Ok(added)
    }

    /// 保存一次拉取到的五星统计，返回新增的五星数。已有的五星保持不变，已垫的抽数与同步时间总是
    /// 以本次为准。
    pub fn upsert_five_stars(
        &mut self,
        game: Game,
        uid: &str,
        synced_at: i64,
        pities: &[GachaPoolPity],
        entries: &[GachaFiveStarEntry],
    ) -> Result<usize, DbError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut added = 0;
        {
            let mut statement = tx.prepare(
                "INSERT OR IGNORE INTO gacha_five_star_records
                     (game, uid, pool_key, id, name, item_type, pity, is_up)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for entry in entries {
                added += statement.execute(params![
                    game.as_str(),
                    uid,
                    entry.pool_key,
                    entry.id,
                    entry.name,
                    entry.item_type,
                    entry.pity,
                    entry.is_up,
                ])?;
            }
            let mut statement = tx.prepare(
                "INSERT INTO gacha_five_star_meta (game, uid, pool_key, current_pity, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (game, uid, pool_key) DO UPDATE SET
                     current_pity = excluded.current_pity, synced_at = excluded.synced_at",
            )?;
            for pity in pities {
                statement.execute(params![
                    game.as_str(),
                    uid,
                    pity.pool_key,
                    pity.current_pity,
                    synced_at,
                ])?;
            }
        }
        tx.commit()?;
        Ok(added)
    }

    /// 该账号最近同步的一种抽卡数据及其同步时间（毫秒时间戳）；从未同步过时返回 `None`。
    pub fn latest_gacha_data(
        &self,
        game: Game,
        uid: &str,
    ) -> Result<Option<(i64, GachaData)>, DbError> {
        let records_at = self.last_gacha_synced_at(game, uid)?;
        let five_stars_at = self.last_five_stars_synced_at(game, uid)?;
        Ok(match (records_at, five_stars_at) {
            (records_at, Some(synced_at)) if records_at.is_none_or(|at| at < synced_at) => {
                let (pities, entries) = self.five_stars(game, uid)?;
                Some((synced_at, GachaData::FiveStars { pities, entries }))
            }
            (Some(synced_at), _) => {
                let records = self.gacha_records(game, uid)?;
                Some((synced_at, GachaData::Records(records)))
            }
            (None, _) => None,
        })
    }

    /// 该账号各卡池已垫的抽数，以及全部五星（由旧到新）。
    pub fn five_stars(
        &self,
        game: Game,
        uid: &str,
    ) -> Result<(Vec<GachaPoolPity>, Vec<GachaFiveStarEntry>), DbError> {
        let account = params![game.as_str(), uid];
        let mut statement = self.conn.prepare(
            "SELECT pool_key, current_pity FROM gacha_five_star_meta
             WHERE game = ?1 AND uid = ?2",
        )?;
        let pities = statement.query_map(account, |row| {
            Ok(GachaPoolPity {
                pool_key: row.get(0)?,
                current_pity: row.get(1)?,
            })
        })?;
        let pities = pities.collect::<Result<_, _>>()?;
        let mut statement = self.conn.prepare(
            "SELECT id, pool_key, name, item_type, pity, is_up
             FROM gacha_five_star_records
             WHERE game = ?1 AND uid = ?2
             ORDER BY LENGTH(id), id",
        )?;
        let entries = statement.query_map(account, |row| {
            Ok(GachaFiveStarEntry {
                id: row.get(0)?,
                pool_key: row.get(1)?,
                name: row.get(2)?,
                item_type: row.get(3)?,
                pity: row.get(4)?,
                is_up: row.get(5)?,
            })
        })?;
        Ok((pities, entries.collect::<Result<_, _>>()?))
    }

    /// 该账号的全部逐条记录，由旧到新。
    pub fn gacha_records(&self, game: Game, uid: &str) -> Result<Vec<GachaRecord>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT id, gacha_type, pool_key, item_id, name, item_type, rank_type, time
             FROM gacha_records
             WHERE game = ?1 AND uid = ?2
             ORDER BY LENGTH(id), id",
        )?;
        let records = statement.query_map(params![game.as_str(), uid], |row| {
            Ok(GachaRecord {
                id: row.get(0)?,
                game,
                uid: uid.to_owned(),
                gacha_type: row.get(1)?,
                pool_key: row.get(2)?,
                item_id: row.get(3)?,
                name: row.get(4)?,
                item_type: row.get(5)?,
                rank_type: row.get(6)?,
                time: row.get(7)?,
            })
        })?;
        Ok(records.collect::<Result<_, _>>()?)
    }

    /// 用唯一键原子占位，即使有多个进程也只有写入者能请求当月日历。
    pub fn begin_checkin_awards(&self, game: Game, year_month: &str) -> Result<bool, DbError> {
        Ok(self.conn.execute(
            "INSERT INTO checkin_awards (game, year_month, awards) VALUES (?1, ?2, '[]')
             ON CONFLICT (game, year_month) DO NOTHING",
            params![game.as_str(), year_month],
        )? == 1)
    }

    /// 一次替换整月的奖励，`year_month` 为服务器年月（YYYY-MM）。
    pub fn upsert_checkin_awards(
        &self,
        game: Game,
        year_month: &str,
        awards: &[CheckinAward],
    ) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO checkin_awards (game, year_month, awards) VALUES (?1, ?2, ?3)
             ON CONFLICT (game, year_month) DO UPDATE SET awards = excluded.awards",
            params![game.as_str(), year_month, serde_json::to_string(awards)?],
        )?;
        Ok(())
    }

    pub fn checkin_awards(
        &self,
        game: Game,
        year_month: &str,
    ) -> Result<Option<Vec<CheckinAward>>, DbError> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT awards FROM checkin_awards WHERE game = ?1 AND year_month = ?2",
                params![game.as_str(), year_month],
                |row| row.get(0),
            )
            .optional()?;
        Ok(json.as_deref().map(serde_json::from_str).transpose()?)
    }

    /// 先登记再联网。启动任务只有在当天首次登记时才可执行，手动签到也会留下登记。
    pub fn begin_checkin(
        &self,
        game: Game,
        uid: &str,
        mhy_uid: &str,
        day: &str,
    ) -> Result<bool, DbError> {
        Ok(self.conn.execute(
            "INSERT INTO checkin_status
                (game, uid, mhy_uid, attempt_day, today, is_sign, total_sign_day, sign_cnt_missed, last_checked_at)
             VALUES (?1, ?2, ?3, ?4, '', 0, 0, 0, 0)
             ON CONFLICT (game, uid, mhy_uid) DO UPDATE SET attempt_day = excluded.attempt_day
             WHERE checkin_status.attempt_day <> excluded.attempt_day",
            params![game.as_str(), uid, mhy_uid, day],
        )? == 1)
    }

    /// 较早发出的查询即使更晚写入，也不能覆盖较新的状态。
    pub fn upsert_checkin_status(
        &self,
        game: Game,
        uid: &str,
        mhy_uid: &str,
        status: &CheckinStatus,
    ) -> Result<(), DbError> {
        let info = &status.info;
        self.conn.execute(
            "INSERT INTO checkin_status
                (game, uid, today, is_sign, total_sign_day, sign_cnt_missed, last_checked_at, last_result, mhy_uid, error_day, error_code)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT (game, uid, mhy_uid) DO UPDATE SET
                today = excluded.today,
                is_sign = excluded.is_sign,
                total_sign_day = excluded.total_sign_day,
                sign_cnt_missed = excluded.sign_cnt_missed,
                last_checked_at = excluded.last_checked_at,
                last_result = excluded.last_result,
                error_day = excluded.error_day,
                error_code = excluded.error_code
             WHERE excluded.last_checked_at >= checkin_status.last_checked_at",
            params![game.as_str(), uid, info.today, info.is_sign, info.total_sign_day,
                info.sign_cnt_missed, status.last_checked_at, status.last_result, mhy_uid, status.error_day, status.error_code],
        )?;
        Ok(())
    }

    pub fn checkin_status(
        &self,
        game: Game,
        uid: &str,
        mhy_uid: &str,
    ) -> Result<Option<CheckinStatus>, DbError> {
        Ok(self.conn.query_row(
            "SELECT today, is_sign, total_sign_day, sign_cnt_missed, last_checked_at, last_result, error_day, error_code
             FROM checkin_status WHERE game = ?1 AND uid = ?2 AND mhy_uid = ?3 AND last_checked_at > 0",
            params![game.as_str(), uid, mhy_uid],
            |row| Ok(CheckinStatus {
                info: CheckinInfo {
                    today: row.get(0)?,
                    is_sign: row.get(1)?,
                    total_sign_day: row.get(2)?,
                    sign_cnt_missed: row.get(3)?,
                },
                last_checked_at: row.get(4)?,
                last_result: row.get(5)?,
                error_day: row.get(6)?,
                error_code: row.get(7)?,
            }),
        ).optional()?)
    }

    /// 登记本地有图标的物品，`items` 是名称与图标文件的编号。已登记过的名称改用新的编号。
    ///
    /// 登记之后一直有效：武器或光锥即使不再装备，抽卡历史中仍然能找到它的图标。
    pub fn upsert_item_icons(
        &mut self,
        game: Game,
        items: &[(String, u32)],
    ) -> Result<(), DbError> {
        if items.is_empty() {
            return Ok(());
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut statement = tx.prepare(
                "INSERT INTO item_icons (game, name, item_id) VALUES (?1, ?2, ?3)
                 ON CONFLICT (game, name) DO UPDATE SET item_id = excluded.item_id",
            )?;
            for (name, item_id) in items {
                statement.execute(params![game.as_str(), name, item_id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// 某款游戏已登记的图标：名称 → 图标文件的编号。
    pub fn item_icon_ids(&self, game: Game) -> Result<HashMap<String, u32>, DbError> {
        let mut statement = self
            .conn
            .prepare("SELECT name, item_id FROM item_icons WHERE game = ?1")?;
        let ids = statement.query_map([game.as_str()], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(ids.collect::<Result<_, _>>()?)
    }

    /// 某款游戏各账号、各卡池最新一条逐条记录的流水号，用于增量拉取。
    ///
    /// 一次取出全部账号：从游戏缓存同步时，收到第一条记录后才知道属于哪个账号。
    pub fn latest_gacha_ids(&self, game: Game) -> Result<LatestGachaIds, DbError> {
        self.latest_ids("gacha_records", game)
    }

    /// 某款游戏各账号、各卡池最新一个五星的流水号，用于增量拉取五星统计。
    pub fn latest_five_star_ids(&self, game: Game) -> Result<LatestGachaIds, DbError> {
        self.latest_ids("gacha_five_star_records", game)
    }

    fn latest_ids(&self, table: &'static str, game: Game) -> Result<LatestGachaIds, DbError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT uid, pool_key, id FROM (
                 SELECT uid, pool_key, id, ROW_NUMBER() OVER (
                     PARTITION BY uid, pool_key ORDER BY LENGTH(id) DESC, id DESC
                 ) AS position
                 FROM {table} WHERE game = ?1
             ) WHERE position = 1"
        ))?;
        let rows = statement.query_map([game.as_str()], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        let mut latest = LatestGachaIds::new();
        for row in rows {
            let (uid, pool_key, id): (String, String, String) = row?;
            latest.entry(uid).or_default().insert(pool_key, id);
        }
        Ok(latest)
    }

    /// 该账号最近一次同步逐条记录的时间（毫秒时间戳）；从未同步过时返回 `None`。
    pub fn last_gacha_synced_at(&self, game: Game, uid: &str) -> Result<Option<i64>, DbError> {
        let synced_at = self
            .conn
            .query_row(
                "SELECT synced_at FROM gacha_sync_meta WHERE game = ?1 AND uid = ?2",
                params![game.as_str(), uid],
                |row| row.get(0),
            )
            .optional()?;
        Ok(synced_at)
    }

    /// 该账号最近一次同步五星统计的时间（毫秒时间戳）；从未同步过时返回 `None`。
    pub fn last_five_stars_synced_at(&self, game: Game, uid: &str) -> Result<Option<i64>, DbError> {
        let synced_at = self.conn.query_row(
            "SELECT MAX(synced_at) FROM gacha_five_star_meta WHERE game = ?1 AND uid = ?2",
            params![game.as_str(), uid],
            |row| row.get(0),
        )?;
        Ok(synced_at)
    }

    /// 最近一次同步某款游戏抽卡记录的账号，不论是哪种数据；从未同步过时返回 `None`。
    pub fn last_gacha_uid(&self, game: Game) -> Result<Option<String>, DbError> {
        let uid = self
            .conn
            .query_row(
                "SELECT uid FROM (
                     SELECT uid, synced_at FROM gacha_sync_meta WHERE game = ?1
                     UNION ALL
                     SELECT uid, synced_at FROM gacha_five_star_meta WHERE game = ?1
                 ) ORDER BY synced_at DESC LIMIT 1",
                [game.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(uid)
    }
}

fn latest_snapshot(
    conn: &Connection,
    game: Game,
    uid: &str,
) -> Result<Option<AccountSnapshot>, DbError> {
    let data: Option<String> = conn
        .query_row(
            "SELECT data FROM snapshots WHERE game = ?1 AND uid = ?2 ORDER BY id DESC LIMIT 1",
            params![game.as_str(), uid],
            |row| row.get(0),
        )
        .optional()?;
    Ok(data.map(|data| serde_json::from_str(&data)).transpose()?)
}

/// 用无变化的快照覆盖该账号的最新记录。`fetched_at` 是事件的时间，保持不变。
fn refresh_latest(tx: &Transaction, snapshot: &AccountSnapshot) -> Result<(), DbError> {
    tx.execute(
        "UPDATE snapshots SET synced_at = ?3, data = ?4
         WHERE id = (SELECT MAX(id) FROM snapshots WHERE game = ?1 AND uid = ?2)",
        params![
            snapshot.game.as_str(),
            snapshot.uid,
            snapshot.fetched_at,
            serde_json::to_string(snapshot)?
        ],
    )?;
    Ok(())
}

fn insert(
    tx: &Transaction,
    snapshot: &AccountSnapshot,
    events: &[DiffEvent],
) -> Result<(), DbError> {
    tx.execute(
        "INSERT INTO snapshots (game, uid, fetched_at, synced_at, data)
         VALUES (?1, ?2, ?3, ?3, ?4)",
        params![
            snapshot.game.as_str(),
            snapshot.uid,
            snapshot.fetched_at,
            serde_json::to_string(snapshot)?
        ],
    )?;
    let snapshot_id = tx.last_insert_rowid();
    let mut statement = tx.prepare(
        "INSERT INTO diff_events (snapshot_id, event_type, character_id, character_name,
                                  summary, before_json, after_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for event in events {
        statement.execute(params![
            snapshot_id,
            event.event_type.as_str(),
            event.character_id,
            event.character_name,
            event.summary,
            event.before.to_string(),
            event.after.to_string(),
        ])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;
    use crate::{
        engine::{
            convert_genshin, convert_starrail,
            samples::{self, UID},
        },
        models::EventType,
    };

    /// 测试结束后自动删除的临时目录。
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("hoyo-box-db-{}", uuid::Uuid::new_v4())))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn memory() -> Database {
        Database::init(Connection::open_in_memory().unwrap()).unwrap()
    }

    /// 两张表各自的行数。
    fn rows(db: &Database) -> (u32, u32) {
        let count = |table: &str| {
            db.conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap()
        };
        (count("snapshots"), count("diff_events"))
    }

    fn starrail(entries: Vec<Value>, fetched_at: i64) -> AccountSnapshot {
        convert_starrail(&samples::starrail_raw(entries), UID, fetched_at).unwrap()
    }

    #[test]
    fn event_diff_uses_the_exact_time_and_nearest_strictly_earlier_snapshot() {
        const ID: u32 = 1310;
        let build = |time, speed: &str, attack: &str, crit: &str| {
            let mut entry = samples::starrail_entry();
            entry["properties"] = json!([
                {"property_type": 4, "final": speed}, {"property_type": 2, "final": attack}
            ]);
            entry["ornaments"][0]["properties"] = json!([
                {"property_type": 52, "value": crit, "times": 1},
                {"property_type": 53, "value": "90%", "times": 1, "is_preview": true}
            ]);
            starrail(vec![entry], time)
        };
        let mut db = memory();
        let before = build(20, "120", "3000", "3.5%");
        let after = build(30, "132", "2900", "6.2%");
        // 刻意打乱插入顺序，插入同时间、其他账号和其他游戏的干扰项。
        let tx = db.conn.transaction().unwrap();
        for snapshot in [
            build(30, "110", "2500", "1.0%"),
            after.clone(),
            before.clone(),
            build(10, "90", "2000", "0%"),
            AccountSnapshot {
                uid: "other".into(),
                ..build(29, "1", "1", "1%")
            },
            AccountSnapshot {
                game: Game::Genshin,
                ..build(28, "1", "1", "1%")
            },
        ] {
            insert(&tx, &snapshot, &[]).unwrap();
        }
        tx.commit().unwrap();
        let diff = |time| db.event_diff(Game::StarRail, UID, ID, time).unwrap();
        assert!(diff(10).is_none());
        assert!(diff(31).is_none());
        let changes = diff(30).unwrap();
        for (panel, snapshot, score) in [
            (&changes.before, &before, 7.0),
            (&changes.after, &after, 12.4),
        ] {
            assert_eq!(panel.panel, snapshot.characters[&ID].detail.panel());
            assert_eq!(
                panel.equip_crit_score,
                crate::engine::roster(snapshot)[0].equip_crit_score
            );
            assert_eq!(panel.equip_crit_score, score);
        }
        let values = |side: &EventPanel| {
            side.panel
                .iter()
                .map(|s| s.value.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(values(&changes.before), ["120", "3000"]);
        assert_eq!(values(&changes.after), ["132", "2900"]);
        assert_eq!(rows(&db), (6, 0));
        let tx = db.conn.transaction().unwrap();
        insert(
            &tx,
            &AccountSnapshot {
                fetched_at: 25,
                characters: Default::default(),
                ..before
            },
            &[],
        )
        .unwrap();
        tx.commit().unwrap();
        for time in [25, 30] {
            assert!(
                db.event_diff(Game::StarRail, UID, ID, time)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn tampered_real_sample_goes_through_the_whole_sync_flow() {
        let original = samples::starrail();
        let (id, tampered) = samples::tampered_starrail();
        let sync = |db: &mut Database, raw, fetched_at| {
            db.record(convert_starrail(raw, UID, fetched_at).unwrap())
                .unwrap()
        };

        let mut db = memory();
        assert_eq!(db.latest_snapshot(Game::StarRail, UID).unwrap(), None);
        assert_eq!(sync(&mut db, &original, 1), SyncOutcome::Baseline);
        assert_eq!(rows(&db), (1, 0), "首次同步只保存基线");
        assert_eq!(sync(&mut db, &original, 2), SyncOutcome::Unchanged);
        assert_eq!(rows(&db), (1, 0), "无变化时不新增记录");

        let SyncOutcome::Changed { mut events } = sync(&mut db, &tampered, 3) else {
            panic!("应当检测到变更");
        };
        let kinds: Vec<_> = events.iter().map(|event| event.event_type).collect();
        assert_eq!(kinds, [EventType::RankUp, EventType::EquipChanged]);
        assert!(events.iter().all(|event| event.character_id == id));
        assert_eq!(rows(&db), (2, 2));

        // 读回的快照与事件跟写入前完全一致。
        assert_eq!(
            db.latest_snapshot(Game::StarRail, UID).unwrap(),
            Some(convert_starrail(&tampered, UID, 3).unwrap())
        );
        let records = db.recent_events(Game::StarRail, UID, 10).unwrap();
        assert!(records.iter().all(|record| record.fetched_at == 3));
        let saved: Vec<_> = records.into_iter().map(|record| record.event).collect();
        events.reverse();
        assert_eq!(saved, events);
        assert_eq!(db.recent_events(Game::StarRail, UID, 1).unwrap().len(), 1);

        assert_eq!(sync(&mut db, &tampered, 4), SyncOutcome::Unchanged);
        assert_eq!(rows(&db), (2, 2));
        assert_eq!(db.last_synced_at(Game::StarRail, UID).unwrap(), Some(4));
        let records = db.recent_events(Game::StarRail, UID, 10).unwrap();
        assert!(
            records.iter().all(|record| record.fetched_at == 3),
            "再次同步不应改变事件的时间"
        );
    }

    /// 解锁属性加成类行迹只影响面板，不产生事件，但界面应当看到新的面板。
    #[test]
    fn changes_without_events_still_refresh_the_latest_snapshot() {
        let mut db = memory();
        let mut entry = samples::starrail_entry();
        db.record(starrail(vec![entry.clone()], 1)).unwrap();
        entry["properties"] = json!([{ "property_type": 4, "final": "138" }]);
        let refreshed = starrail(vec![entry], 2);

        assert_eq!(
            db.record(refreshed.clone()).unwrap(),
            SyncOutcome::Unchanged
        );
        assert_eq!(rows(&db), (1, 0));
        assert_eq!(
            db.latest_snapshot(Game::StarRail, UID).unwrap(),
            Some(refreshed)
        );
    }

    #[test]
    fn sync_times_and_stats_are_reported_per_account() {
        let mut db = memory();
        assert_eq!(db.last_synced_at(Game::StarRail, UID).unwrap(), None);
        assert_eq!(db.last_synced_uid(Game::StarRail).unwrap(), None);

        let first = starrail(vec![samples::starrail_entry()], 1);
        let other = AccountSnapshot {
            uid: "100000002".to_owned(),
            fetched_at: 2,
            ..first.clone()
        };
        db.record(first.clone()).unwrap();
        db.record(other).unwrap();
        assert_eq!(
            db.last_synced_uid(Game::StarRail).unwrap().as_deref(),
            Some("100000002")
        );

        // 没有变化的同步也算数。
        let again = AccountSnapshot {
            fetched_at: 3,
            ..first
        };
        assert_eq!(db.record(again).unwrap(), SyncOutcome::Unchanged);
        assert_eq!(
            db.last_synced_uid(Game::StarRail).unwrap().as_deref(),
            Some(UID)
        );
        assert_eq!(db.last_synced_at(Game::StarRail, UID).unwrap(), Some(3));
        assert_eq!(
            db.last_synced_at(Game::StarRail, "100000002").unwrap(),
            Some(2)
        );
        assert_eq!(db.last_synced_uid(Game::Genshin).unwrap(), None);

        let stats = db.stats().unwrap();
        assert_eq!((stats.snapshots, stats.events), (2, 0));
        assert!(stats.size_bytes > 0);
    }

    /// 只升级天赋 / 行迹也要更新数据库中的快照，否则界面会一直显示旧等级。
    #[test]
    fn talent_upgrade_alone_updates_the_stored_snapshot() {
        let mut db = memory();
        let mut entry = samples::starrail_entry();
        db.record(starrail(vec![entry.clone()], 1)).unwrap();
        entry["skills"][2]["level"] = json!(10);
        let upgraded = starrail(vec![entry], 2);

        let SyncOutcome::Changed { events } = db.record(upgraded.clone()).unwrap() else {
            panic!("应当检测到变更");
        };
        assert_eq!(events.len(), 1);
        assert_eq!(rows(&db), (2, 1));
        assert_eq!(
            db.latest_snapshot(Game::StarRail, UID).unwrap().as_ref(),
            Some(&upgraded)
        );
        let saved = &db.recent_events(Game::StarRail, UID, 1).unwrap()[0].event;
        assert_eq!(saved.event_type, EventType::TalentUp);
        assert_eq!(saved.summary, "流萤 行迹升级：终结技 8 → 10");
        assert_eq!(db.record(upgraded).unwrap(), SyncOutcome::Unchanged);
    }

    #[test]
    fn data_survives_reopening_and_directories_are_created() {
        let temp = TempDir::new();
        let path = temp.0.join("data").join("tracker.db");
        let snapshot = convert_genshin(&samples::genshin(), UID, 1).unwrap();
        let mut db = Database::open(&path).unwrap();
        assert_eq!(db.record(snapshot.clone()).unwrap(), SyncOutcome::Baseline);
        drop(db);

        let mut db = Database::open(&path).unwrap();
        assert_eq!(
            db.latest_snapshot(Game::Genshin, UID).unwrap().as_ref(),
            Some(&snapshot)
        );
        assert_eq!(db.record(snapshot).unwrap(), SyncOutcome::Unchanged);
    }

    #[test]
    fn games_and_accounts_do_not_affect_each_other() {
        let mut db = memory();
        let starrail = starrail(vec![samples::starrail_entry()], 1);
        let other_account = AccountSnapshot {
            uid: "100000002".to_owned(),
            ..starrail.clone()
        };
        let genshin = samples::genshin_raw(vec![samples::genshin_entry()]);
        let genshin = convert_genshin(&genshin, UID, 1).unwrap();
        for snapshot in [starrail, other_account, genshin] {
            assert_eq!(db.record(snapshot).unwrap(), SyncOutcome::Baseline);
        }
        assert_eq!(rows(&db), (3, 0));
    }

    /// 开拓者切换命途后旧 ID 会从响应中消失，切换回来时不应再次报告新角色。
    #[test]
    fn absent_characters_are_kept_for_later_comparison() {
        let path = |id: u32, rank: u32| {
            let mut entry = samples::starrail_entry();
            entry["id"] = json!(id);
            entry["name"] = json!("开拓者");
            entry["rank"] = json!(rank);
            vec![entry]
        };
        let mut db = memory();
        db.record(starrail(path(8006, 4), 1)).unwrap();
        let SyncOutcome::Changed { events } = db.record(starrail(path(8008, 6), 2)).unwrap() else {
            panic!("首次切换到新命途应当记录");
        };
        assert_eq!(events.len(), 1);
        let latest = db.latest_snapshot(Game::StarRail, UID).unwrap().unwrap();
        assert!(latest.characters.keys().eq(&[8006, 8008]));

        assert_eq!(
            db.record(starrail(path(8006, 4), 3)).unwrap(),
            SyncOutcome::Unchanged
        );
        // 旧命途此后的变化仍以它自己的上次状态为准。
        let SyncOutcome::Changed { events } = db.record(starrail(path(8006, 5), 4)).unwrap() else {
            panic!("应当检测到变更");
        };
        assert_eq!(events[0].summary, "开拓者 星魂 4 → 5");
    }

    #[test]
    fn corrupt_record_is_a_structured_error_and_blocks_writing() {
        let mut db = memory();
        let snapshot = starrail(vec![samples::starrail_entry()], 1);
        db.record(snapshot.clone()).unwrap();
        db.conn
            .execute("UPDATE snapshots SET data = '{}'", [])
            .unwrap();

        let err = db.record(snapshot).unwrap_err();
        let payload = serde_json::to_value(&err).unwrap();
        assert_eq!(payload["code"], "DATABASE_CORRUPT");
        assert!(!payload["message"].as_str().unwrap().is_empty());
        assert_eq!(rows(&db), (1, 0));
    }

    fn gacha(id: &str, pool_key: &str, name: &str) -> GachaRecord {
        GachaRecord {
            id: id.to_owned(),
            game: Game::Genshin,
            uid: UID.to_owned(),
            gacha_type: pool_key.replace("301", "400"),
            pool_key: pool_key.to_owned(),
            item_id: "1".to_owned(),
            name: name.to_owned(),
            item_type: "角色".to_owned(),
            rank_type: "5".to_owned(),
            time: "2026-01-02 03:04:05".to_owned(),
        }
    }

    #[test]
    fn gacha_records_are_deduplicated_and_sorted_by_numeric_id() {
        const GAME: Game = Game::Genshin;
        let mut db = memory();
        assert_eq!(db.last_gacha_synced_at(GAME, UID).unwrap(), None);
        assert!(db.latest_gacha_ids(GAME).unwrap().is_empty());

        let first = [
            gacha("1000", "301", "甲"),
            gacha("999", "301", "乙"),
            gacha("998", "302", "丙"),
        ];
        assert_eq!(db.upsert_gacha_records(GAME, UID, 1, &first).unwrap(), 3);
        let latest = |db: &Database| {
            let mut accounts = db.latest_gacha_ids(GAME).unwrap();
            let mut ids: Vec<_> = accounts.remove(UID).unwrap().into_iter().collect();
            ids.sort();
            ids
        };
        let pair = |key: &str, id: &str| (key.to_owned(), id.to_owned());
        assert_eq!(latest(&db), [pair("301", "1000"), pair("302", "998")]);

        // 重复的记录不计入新增，也不覆盖已有的内容。
        let second = [gacha("1001", "301", "丁"), gacha("1000", "301", "改名")];
        assert_eq!(db.upsert_gacha_records(GAME, UID, 2, &second).unwrap(), 1);
        assert_eq!(latest(&db), [pair("301", "1001"), pair("302", "998")]);
        assert_eq!(
            db.gacha_records(GAME, UID).unwrap(),
            [
                gacha("998", "302", "丙"),
                gacha("999", "301", "乙"),
                gacha("1000", "301", "甲"),
                gacha("1001", "301", "丁"),
            ],
            "读回的内容与写入前一致"
        );

        // 没有新记录也算一次同步。
        assert_eq!(db.last_gacha_synced_at(GAME, UID).unwrap(), Some(2));
        assert_eq!(db.upsert_gacha_records(GAME, UID, 3, &[]).unwrap(), 0);
        assert_eq!(db.last_gacha_synced_at(GAME, UID).unwrap(), Some(3));
    }

    #[test]
    fn gacha_records_are_isolated_by_game_and_account() {
        const OTHER: &str = "100000002";
        let mut db = memory();
        let records = [gacha("1", "301", "甲")];
        // 不同账号与游戏的流水号可能相同。
        for (game, uid, synced_at) in [
            (Game::Genshin, UID, 5),
            (Game::Genshin, OTHER, 4),
            (Game::StarRail, OTHER, 9),
        ] {
            let added = db
                .upsert_gacha_records(game, uid, synced_at, &records)
                .unwrap();
            assert_eq!(added, 1);
        }
        assert_eq!(db.gacha_records(Game::Genshin, OTHER).unwrap().len(), 1);
        assert_eq!(
            db.gacha_records(Game::Genshin, OTHER).unwrap()[0].uid,
            OTHER
        );
        assert!(db.gacha_records(Game::StarRail, UID).unwrap().is_empty());
        let accounts = |game| {
            let latest = db.latest_gacha_ids(game).unwrap();
            let mut accounts: Vec<_> = latest.into_keys().collect();
            accounts.sort();
            accounts
        };
        assert_eq!(accounts(Game::Genshin), [UID, OTHER]);
        assert_eq!(accounts(Game::StarRail), [OTHER]);
        assert_eq!(db.last_gacha_synced_at(Game::StarRail, UID).unwrap(), None);

        let last_uid = |game| db.last_gacha_uid(game).unwrap();
        assert_eq!(last_uid(Game::Genshin).as_deref(), Some(UID));
        assert_eq!(last_uid(Game::StarRail).as_deref(), Some(OTHER));
        // 抽卡记录与角色快照的同步互不影响。
        assert_eq!(db.last_synced_uid(Game::Genshin).unwrap(), None);
        assert_eq!(rows(&db), (0, 0));
    }

    /// 旧版本创建的数据库没有抽卡记录的表，打开时应当自动补上，并保留原有数据。
    #[test]
    fn databases_of_older_versions_gain_the_gacha_tables() {
        let temp = TempDir::new();
        let path = temp.0.join("tracker.db");
        let snapshot = starrail(vec![samples::starrail_entry()], 1);
        let mut db = Database::open(&path).unwrap();
        db.record(snapshot.clone()).unwrap();
        db.conn
            .execute_batch(
                "DROP TABLE gacha_records; DROP TABLE gacha_sync_meta;
                 DROP TABLE gacha_five_star_records; DROP TABLE gacha_five_star_meta;
                 DROP TABLE item_icons;",
            )
            .unwrap();
        drop(db);

        let mut db = Database::open(&path).unwrap();
        assert_eq!(db.last_gacha_uid(Game::Genshin).unwrap(), None);
        let records = [gacha("1", "301", "甲")];
        let added = db.upsert_gacha_records(Game::Genshin, UID, 1, &records);
        assert_eq!(added.unwrap(), 1);
        let entries = [five_star("1", "11", 70)];
        let added = db.upsert_five_stars(Game::StarRail, UID, 1, &[pity("11", 3)], &entries);
        assert_eq!(added.unwrap(), 1);
        let icons = [("天空之翼".to_owned(), 15_501)];
        db.upsert_item_icons(Game::Genshin, &icons).unwrap();
        assert_eq!(
            db.latest_snapshot(Game::StarRail, UID).unwrap(),
            Some(snapshot)
        );
    }

    #[test]
    fn checkin_awards_replace_one_month_and_preserve_daily_order() {
        let temp = TempDir::new();
        let path = temp.0.join("tracker.db");
        let db = Database::open(&path).unwrap();
        let award = |name: &str, cnt| CheckinAward {
            name: name.to_owned(),
            cnt,
            icon: format!("https://img.mihoyo.com/{cnt}.png"),
        };
        let first = vec![award("甲", 2), award("乙", 1), award("甲", 2)];
        let second = vec![award("丙", 3)];
        assert_eq!(db.checkin_awards(Game::Genshin, "2026-06").unwrap(), None);
        for (game, month) in [
            (Game::Genshin, "2026-06"),
            (Game::StarRail, "2026-06"),
            (Game::Genshin, "2025-06"),
        ] {
            db.upsert_checkin_awards(game, month, &first).unwrap();
        }
        db.upsert_checkin_awards(Game::Genshin, "2026-06", &second)
            .unwrap();
        drop(db);
        let db = Database::open(&path).unwrap();
        assert_eq!(
            db.checkin_awards(Game::Genshin, "2026-06").unwrap(),
            Some(second)
        );
        assert_eq!(
            db.checkin_awards(Game::StarRail, "2026-06").unwrap(),
            Some(first.clone())
        );
        assert_eq!(
            db.checkin_awards(Game::Genshin, "2025-06").unwrap(),
            Some(first)
        );
    }

    #[test]
    fn legacy_checkin_migration_preserves_unassigned_rows_and_reservations_are_scoped() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE checkin_status (
                game TEXT, uid TEXT, today TEXT, is_sign INTEGER, total_sign_day INTEGER,
                sign_cnt_missed INTEGER, last_checked_at INTEGER, last_result TEXT,
                PRIMARY KEY (game, uid)
             ) WITHOUT ROWID;
             INSERT INTO checkin_status VALUES ('genshin','1','2026-12-31',1,10,0,1,'signed');",
        )
        .unwrap();
        let db = Database::init(conn).unwrap();
        let game = Game::Genshin;
        assert!(
            db.checkin_status(game, "1", "")
                .unwrap()
                .unwrap()
                .info
                .is_sign
        );
        assert!(db.checkin_status(game, "1", "a").unwrap().is_none());
        assert!(db.begin_checkin(game, "1", "a", "2026-12-31").unwrap());
        let db = Database::init(db.conn).unwrap();
        assert!(!db.begin_checkin(game, "1", "a", "2026-12-31").unwrap());
        assert!(db.begin_checkin(game, "1", "b", "2026-12-31").unwrap());
        assert!(db.begin_checkin(game, "1", "a", "2027-01-01").unwrap());
        assert!(db.begin_checkin_awards(game, "2026-12").unwrap());
        assert!(!db.begin_checkin_awards(game, "2026-12").unwrap());
        assert!(db.begin_checkin_awards(game, "2027-01").unwrap());
    }

    #[test]
    fn latest_checkin_status_is_isolated_by_game_and_uid() {
        let db = memory();
        let before = CheckinStatus {
            info: CheckinInfo {
                today: "2026-06-30".into(),
                is_sign: false,
                total_sign_day: 22,
                sign_cnt_missed: 7,
            },
            last_checked_at: 1_800_000_000_000,
            last_result: None,
            error_day: None,
            error_code: None,
        };
        let after = CheckinStatus {
            info: CheckinInfo {
                today: "2026-07-01".into(),
                is_sign: true,
                total_sign_day: 1,
                sign_cnt_missed: 0,
            },
            last_checked_at: before.last_checked_at + 1,
            last_result: Some("signed".into()),
            error_day: None,
            error_code: None,
        };
        let other = "500000002";
        assert_eq!(db.checkin_status(Game::Genshin, UID, "1").unwrap(), None);
        for (game, uid) in [
            (Game::Genshin, UID),
            (Game::StarRail, UID),
            (Game::Genshin, other),
        ] {
            db.upsert_checkin_status(game, uid, "1", &before).unwrap();
        }
        db.upsert_checkin_status(Game::Genshin, UID, "1", &after)
            .unwrap();
        db.upsert_checkin_status(Game::Genshin, UID, "1", &before)
            .unwrap();
        assert_eq!(
            db.checkin_status(Game::Genshin, UID, "1").unwrap(),
            Some(after)
        );
        assert_eq!(db.checkin_status(Game::Genshin, UID, "2").unwrap(), None);
        assert_eq!(
            db.checkin_status(Game::StarRail, UID, "1").unwrap(),
            Some(before.clone())
        );
        assert_eq!(
            db.checkin_status(Game::Genshin, other, "1").unwrap(),
            Some(before)
        );
    }

    #[test]
    fn item_icons_are_kept_per_game_and_updated_by_name() {
        let mut db = memory();
        let item = |name: &str, id| (name.to_owned(), id);
        assert!(db.item_icon_ids(Game::Genshin).unwrap().is_empty());
        db.upsert_item_icons(Game::Genshin, &[]).unwrap();

        let first = [item("天空之翼", 2109), item("风鹰剑", 11_501)];
        db.upsert_item_icons(Game::Genshin, &first).unwrap();
        db.upsert_item_icons(Game::StarRail, &[item("天空之翼", 1)])
            .unwrap();
        // 先后来自图鉴与角色列表的同一件武器，编号不同；没有提到的保持不变。
        let second = [item("天空之翼", 15_501), item("天空之翼", 15_501)];
        db.upsert_item_icons(Game::Genshin, &second).unwrap();
        assert_eq!(
            db.item_icon_ids(Game::Genshin).unwrap(),
            HashMap::from([item("天空之翼", 15_501), item("风鹰剑", 11_501)])
        );
        assert_eq!(
            db.item_icon_ids(Game::StarRail).unwrap(),
            HashMap::from([item("天空之翼", 1)])
        );
    }

    fn five_star(id: &str, pool_key: &str, pity: u32) -> GachaFiveStarEntry {
        GachaFiveStarEntry {
            id: id.to_owned(),
            pool_key: pool_key.to_owned(),
            name: "流萤".to_owned(),
            item_type: "角色".to_owned(),
            pity,
            is_up: pity.is_multiple_of(2),
        }
    }

    fn pity(pool_key: &str, current_pity: u32) -> GachaPoolPity {
        GachaPoolPity {
            pool_key: pool_key.to_owned(),
            current_pity,
        }
    }

    #[test]
    fn five_stars_are_deduplicated_while_the_pity_is_always_updated() {
        const GAME: Game = Game::StarRail;
        let mut db = memory();
        assert_eq!(db.last_five_stars_synced_at(GAME, UID).unwrap(), None);
        assert!(db.latest_five_star_ids(GAME).unwrap().is_empty());

        // 不同卡池的流水号可以相同，途中位数会变化。
        let first = [
            five_star("1000", "11", 80),
            five_star("999", "11", 71),
            five_star("999", "12", 66),
        ];
        let pities = [pity("11", 30), pity("12", 0), pity("1", 5)];
        let added = db.upsert_five_stars(GAME, UID, 1, &pities, &first).unwrap();
        assert_eq!(added, 3);
        let latest = |db: &Database| {
            let mut accounts = db.latest_five_star_ids(GAME).unwrap();
            let mut ids: Vec<_> = accounts.remove(UID).unwrap().into_iter().collect();
            ids.sort();
            ids
        };
        let pair = |key: &str, id: &str| (key.to_owned(), id.to_owned());
        assert_eq!(latest(&db), [pair("11", "1000"), pair("12", "999")]);

        // 重复的五星不计入新增，也不覆盖已有的内容。
        let second = [five_star("1001", "11", 45), five_star("1000", "11", 1)];
        let pities = [pity("11", 0), pity("12", 9), pity("1", 5)];
        let added = db
            .upsert_five_stars(GAME, UID, 2, &pities, &second)
            .unwrap();
        assert_eq!(added, 1);
        let (saved_pities, entries) = db.five_stars(GAME, UID).unwrap();
        assert_eq!(
            entries,
            [
                five_star("999", "11", 71),
                five_star("999", "12", 66),
                five_star("1000", "11", 80),
                five_star("1001", "11", 45),
            ],
            "由旧到新，读回的内容与写入前一致"
        );
        for pity in &pities {
            assert!(saved_pities.contains(pity), "{saved_pities:?}");
        }
        assert_eq!(saved_pities.len(), 3);

        // 没有新的五星也算一次同步。
        assert_eq!(db.upsert_five_stars(GAME, UID, 3, &pities, &[]).unwrap(), 0);
        assert_eq!(db.last_five_stars_synced_at(GAME, UID).unwrap(), Some(3));
    }

    #[test]
    fn the_most_recently_synced_gacha_data_is_shown_without_touching_the_other() {
        const GAME: Game = Game::StarRail;
        let mut db = memory();
        assert_eq!(db.latest_gacha_data(GAME, UID).unwrap(), None);

        // 最新的一抽通常晚于最新的五星，因此两者的截止点不能混用。
        let records = [GachaRecord {
            game: GAME,
            ..gacha("2000", "11", "杂物")
        }];
        let entries = [five_star("1000", "11", 80)];
        let pities = [pity("11", 30)];
        let as_records = GachaData::Records(records.to_vec());
        let as_five_stars = GachaData::FiveStars {
            pities: pities.to_vec(),
            entries: entries.to_vec(),
        };
        let latest = |db: &Database| db.latest_gacha_data(GAME, UID).unwrap().unwrap();

        db.upsert_gacha_records(GAME, UID, 1, &records).unwrap();
        assert_eq!(latest(&db), (1, as_records.clone()));
        db.upsert_five_stars(GAME, UID, 2, &pities, &entries)
            .unwrap();
        assert_eq!(latest(&db), (2, as_five_stars.clone()));
        assert_eq!(db.gacha_records(GAME, UID).unwrap().len(), 1, "仍然保留");
        assert_eq!(db.latest_gacha_ids(GAME).unwrap()[UID]["11"], "2000");
        assert_eq!(db.latest_five_star_ids(GAME).unwrap()[UID]["11"], "1000");

        // 没有新内容的同步同样会切换展示的数据。
        db.upsert_gacha_records(GAME, UID, 3, &[]).unwrap();
        assert_eq!(latest(&db), (3, as_records));
        db.upsert_five_stars(GAME, UID, 4, &pities, &[]).unwrap();
        assert_eq!(latest(&db), (4, as_five_stars));
    }

    #[test]
    fn five_stars_are_isolated_by_game_and_account() {
        const OTHER: &str = "100000002";
        let mut db = memory();
        let entries = [five_star("1", "11", 70)];
        db.upsert_gacha_records(Game::StarRail, UID, 5, &[])
            .unwrap();
        for (game, uid, synced_at) in [(Game::StarRail, OTHER, 9), (Game::Genshin, UID, 1)] {
            let added = db.upsert_five_stars(game, uid, synced_at, &[pity("11", 1)], &entries);
            assert_eq!(added.unwrap(), 1);
        }
        assert_eq!(
            db.five_stars(Game::StarRail, UID).unwrap(),
            (vec![], vec![])
        );
        assert_eq!(db.latest_five_star_ids(Game::StarRail).unwrap().len(), 1);
        let (_, data) = db.latest_gacha_data(Game::StarRail, UID).unwrap().unwrap();
        assert_eq!(data, GachaData::Records(vec![]));

        // 最近同步的账号同时考虑两种数据。
        let last_uid = |db: &Database| db.last_gacha_uid(Game::StarRail).unwrap();
        assert_eq!(last_uid(&db).as_deref(), Some(OTHER));
        db.upsert_gacha_records(Game::StarRail, UID, 10, &[])
            .unwrap();
        assert_eq!(last_uid(&db).as_deref(), Some(UID));
    }

    #[test]
    fn outcome_is_tagged_by_status() {
        for (outcome, expected) in [
            (SyncOutcome::Baseline, json!({ "status": "baseline" })),
            (SyncOutcome::Unchanged, json!({ "status": "unchanged" })),
            (
                SyncOutcome::Changed { events: Vec::new() },
                json!({ "status": "changed", "events": [] }),
            ),
        ] {
            assert_eq!(serde_json::to_value(outcome).unwrap(), expected);
        }
    }
}
