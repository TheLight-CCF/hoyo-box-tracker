//! SQLite 持久化：`snapshots` 存完整快照，`diff_events` 存变更事件。
//!
//! 唯一的写入口是 [`Database::record`]：先与最新快照对比，没有变化就不新增记录。

use std::{fs, io, path::Path};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Serialize, Serializer};
use serde_json::Value;
use thiserror::Error;

use crate::{
    engine::{carry_over, diff},
    fetcher::serialize_error,
    models::{AccountSnapshot, DiffEvent, Game},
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

/// 数据库的概况。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DbStats {
    pub snapshots: u32,
    pub events: u32,
    pub size_bytes: i64,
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

    fn init(conn: Connection) -> Result<Self, DbError> {
        conn.execute_batch(SCHEMA)?;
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

    /// 该账号最近的变更事件，由新到旧，最多 `limit` 条。
    pub fn recent_events(
        &self,
        game: Game,
        uid: &str,
        limit: u32,
    ) -> Result<Vec<EventRecord>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT e.id, s.fetched_at, e.event_type, e.character_id, e.character_name,
                    e.summary, e.before_json, e.after_json
             FROM diff_events e JOIN snapshots s ON s.id = e.snapshot_id
             WHERE s.game = ?1 AND s.uid = ?2
             ORDER BY e.id DESC
             LIMIT ?3",
        )?;
        let records = statement.query_and_then(params![game.as_str(), uid, limit], |row| {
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
