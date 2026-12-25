//! 抽卡记录的查询与手动同步。

use std::{
    collections::HashMap,
    future::Future,
    time::{SystemTime, UNIX_EPOCH},
};

use hoyo_box_core::{
    db::DbError,
    engine::summarize_gacha,
    fetcher::FetchedGacha,
    models::{GachaOverview, GachaSource, GachaSyncMode, Game, LatestGachaIds},
    sync::SyncError,
};
use serde::Serialize;
use tauri::State;

use super::parse_game;
use crate::{
    error::{CommandError, CommandResult},
    state::{AppState, local_gacha_uid},
};

#[derive(Debug, Serialize)]
pub struct GachaSyncReport {
    /// 实际使用的访问凭证来源。
    source: GachaSource,
    /// 本次新增的条数。
    added: usize,
    /// 本地保存的总条数。
    total: usize,
    /// 本次同步的时间（毫秒时间戳）。
    synced_at: i64,
}

/// 各卡池的抽卡统计，只读取本地数据。从未同步过时 `last_synced_at` 为 `null`。
#[tauri::command(async)]
pub fn get_gacha_summary(state: State<'_, AppState>, game: String) -> CommandResult<GachaOverview> {
    let game = parse_game(&game)?;
    let auth = state.auth_status()?;
    let (uid, last_synced_at, records) = state.with_db(|db| {
        let Some(uid) = local_gacha_uid(db, &auth, game)? else {
            return Ok::<_, DbError>((None, None, Vec::new()));
        };
        let last_synced_at = db.last_gacha_synced_at(game, &uid)?;
        let records = db.gacha_records(game, &uid)?;
        Ok((Some(uid), last_synced_at, records))
    })?;
    // 抽卡记录只有角色名，借助快照找到 ID 才能显示已缓存的头像。
    let char_ids_by_name: HashMap<_, _> = state
        .latest_snapshot(game)?
        .into_iter()
        .flat_map(|snapshot| snapshot.characters.into_values())
        .map(|character| (character.name, character.id))
        .collect();
    Ok(GachaOverview {
        game,
        uid,
        last_synced_at,
        cooldown_secs: state.gacha_cooldown.remaining_secs(game),
        pools: summarize_gacha(game, &records, &char_ids_by_name),
    })
}

/// 联网同步一款游戏的抽卡记录。只由用户点击触发，冷却与角色同步各自独立，但不区分 `mode`。
///
/// `mode` 为 `auto`（默认）、`stoken` 或 `cache`，见 [`GachaSyncMode`]。`full` 为 `true` 时重新拉取
/// 官方保留的全部记录，用于补全比本地更早的历史；默认只拉取比本地更新的。
#[tauri::command]
pub async fn sync_gacha(
    state: State<'_, AppState>,
    game: String,
    mode: Option<String>,
    full: Option<bool>,
) -> CommandResult<GachaSyncReport> {
    let game = parse_game(&game)?;
    let mode = parse_mode(mode)?;
    sync(&state, game, full.unwrap_or_default(), |latest_ids| {
        state.fetch_gacha(game, mode, latest_ids)
    })
    .await
}

fn parse_mode(mode: Option<String>) -> CommandResult<GachaSyncMode> {
    let Some(mode) = mode else {
        return Ok(GachaSyncMode::default());
    };
    GachaSyncMode::ALL
        .into_iter()
        .find(|known| known.as_str() == mode)
        .ok_or(CommandError::InvalidGachaMode(mode))
}

/// 冷却检查 → 确认数据库可用 → 拉取 → 保存。前两步不通过时不会执行 `fetch`。
///
/// `fetch` 的参数是本地已有的最新流水号，也就是增量拉取的截止点；`full` 为 `true` 时为空。
pub(super) async fn sync<F>(
    state: &AppState,
    game: Game,
    full: bool,
    fetch: impl FnOnce(LatestGachaIds) -> F,
) -> CommandResult<GachaSyncReport>
where
    F: Future<Output = Result<(GachaSource, FetchedGacha), SyncError>>,
{
    let permit = state.gacha_cooldown.acquire(game)?;
    let mut latest_ids = state.with_db(|db| db.latest_gacha_ids(game))?;
    if full {
        // 保存时会忽略已有的记录，因此重新拉取不会产生重复。
        latest_ids.clear();
    }
    let (source, FetchedGacha { uid, records }) = fetch(latest_ids).await.inspect_err(|err| {
        tracing::warn!(
            game = game.as_str(),
            code = err.code(),
            "同步抽卡记录失败：{err}"
        );
    })?;
    permit.start_cooldown();

    let synced_at = now_millis();
    // 从游戏缓存同步而接口没有返回任何记录时，不知道属于哪个角色，也就没有可以保存的内容。
    let Some(uid) = uid else {
        tracing::info!(game = game.as_str(), ?source, "没有查询到抽卡记录");
        return Ok(GachaSyncReport {
            source,
            added: 0,
            total: 0,
            synced_at,
        });
    };
    let (added, total) = state.with_db(|db| {
        let added = db.upsert_gacha_records(game, &uid, synced_at, &records)?;
        Ok::<_, DbError>((added, db.gacha_records(game, &uid)?.len()))
    })?;
    tracing::info!(
        game = game.as_str(),
        ?source,
        full,
        added,
        total,
        "抽卡记录同步完成"
    );
    Ok(GachaSyncReport {
        source,
        added,
        total,
        synced_at,
    })
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default()
}
