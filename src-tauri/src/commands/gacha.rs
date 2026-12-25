//! 抽卡记录的查询与手动同步。

use std::{
    collections::HashMap,
    future::Future,
    time::{SystemTime, UNIX_EPOCH},
};

use hoyo_box_core::{
    db::DbError,
    engine::summarize_gacha,
    models::{GachaOverview, GachaRecord, Game},
    sync::{SyncError, fetch_gacha},
};
use serde::Serialize;
use tauri::State;

use super::parse_game;
use crate::{
    error::CommandResult,
    state::{AppState, local_gacha_uid},
};

#[derive(Debug, Serialize)]
pub struct GachaSyncReport {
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

/// 联网同步一款游戏的抽卡记录。只由用户点击「同步抽卡」触发，冷却与角色同步各自独立。
#[tauri::command]
pub async fn sync_gacha(
    state: State<'_, AppState>,
    game: String,
) -> CommandResult<GachaSyncReport> {
    let game = parse_game(&game)?;
    let state = state.inner();
    sync(state, game, |uid, latest_ids| async move {
        fetch_gacha(&state.auth, game, &uid, &latest_ids).await
    })
    .await
}

/// 冷却检查 → 确认账号与数据库 → 拉取 → 保存。前两步不通过时不会执行 `fetch`。
///
/// `fetch` 的参数是游戏角色的 UID，以及各卡池本地最新的流水号。
pub(super) async fn sync<F>(
    state: &AppState,
    game: Game,
    fetch: impl FnOnce(String, HashMap<String, String>) -> F,
) -> CommandResult<GachaSyncReport>
where
    F: Future<Output = Result<Vec<GachaRecord>, SyncError>>,
{
    let permit = state.gacha_cooldown.acquire(game)?;
    let uid = state.gacha_uid(game)?;
    let latest_ids = state.with_db(|db| db.latest_gacha_ids(game, &uid))?;
    let records = fetch(uid.clone(), latest_ids).await.inspect_err(|err| {
        tracing::warn!(
            game = game.as_str(),
            code = err.code(),
            "同步抽卡记录失败：{err}"
        );
    })?;
    permit.start_cooldown();

    let synced_at = now_millis();
    let (added, total) = state.with_db(|db| {
        let added = db.upsert_gacha_records(game, &uid, synced_at, &records)?;
        Ok::<_, DbError>((added, db.gacha_records(game, &uid)?.len()))
    })?;
    tracing::info!(game = game.as_str(), added, total, "抽卡记录同步完成");
    Ok(GachaSyncReport {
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
