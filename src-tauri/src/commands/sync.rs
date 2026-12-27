//! 手动同步。

use std::future::Future;

use hoyo_box_core::{
    db::{DbError, SyncOutcome},
    models::{AccountSnapshot, DiffEvent, Game},
    sync::SyncError,
};
use serde::Serialize;
use tauri::State;

use super::{icons::cache_box_icons, parse_game};
use crate::{
    error::{CommandError, CommandResult},
    state::AppState,
};

/// 一款游戏的同步结果，序列化为
/// `{ "game", "status": "ok" | "failed", ... }`，其余字段见 [`SyncResult`]。
#[derive(Debug, Serialize)]
pub struct SyncReport {
    pub game: Game,
    #[serde(flatten)]
    pub result: SyncResult,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SyncResult {
    Ok {
        /// 本次同步的时间（毫秒时间戳）。
        synced_at: i64,
        /// 是否保存了新快照。首次同步也为 `true`，此时作为对比的基线，没有变更事件。
        new_snapshot: bool,
        events: Vec<DiffEvent>,
    },
    /// 只出现在 `all` 的结果中。
    Failed { error: CommandError },
}

/// 同步 `genshin`、`starrail` 或 `all`，每款游戏对应一条结果。
///
/// 指定单款游戏时，失败就是命令的错误；`all` 会依次同步，某一款失败（包括仍在冷却）不影响
/// 另一款，错误记录在它自己的结果中。
#[tauri::command]
pub async fn sync_game(state: State<'_, AppState>, game: String) -> CommandResult<Vec<SyncReport>> {
    let _selection = state.selection.read().await;
    if game != "all" {
        let game = parse_game(&game)?;
        let result = sync_online(&state, game).await?;
        return Ok(vec![SyncReport { game, result }]);
    }
    let mut reports = Vec::new();
    for game in Game::ALL {
        let result = sync_online(&state, game)
            .await
            .unwrap_or_else(|error| SyncResult::Failed { error });
        reports.push(SyncReport { game, result });
    }
    Ok(reports)
}

/// 联网同步一款游戏，成功后补齐本地缺少的角色头像与武器 / 光锥图标。
async fn sync_online(state: &AppState, game: Game) -> CommandResult<SyncResult> {
    let result = sync(state, game, state.fetch(game)).await?;
    cache_box_icons(state, game).await;
    Ok(result)
}

/// 冷却检查 → 拉取 → 对比并保存。冷却中或数据库不可用时不会执行 `fetch`。
pub(super) async fn sync(
    state: &AppState,
    game: Game,
    fetch: impl Future<Output = Result<AccountSnapshot, SyncError>>,
) -> CommandResult<SyncResult> {
    let permit = state.cooldown.acquire(game, crate::state::cooldown_uid(&state.auth_status()?, game))?;
    // 先确认数据库可用，避免向米游社发出请求之后才发现无法保存。
    state.with_db(|_| Ok::<_, DbError>(()))?;
    let snapshot = fetch.await.inspect_err(|err| {
        tracing::warn!(game = game.as_str(), code = err.code(), "同步失败：{err}");
    })?;
    permit.start_cooldown();

    let synced_at = snapshot.fetched_at;
    let (new_snapshot, events) = match state.with_db(|db| db.record(snapshot))? {
        SyncOutcome::Baseline => (true, Vec::new()),
        SyncOutcome::Unchanged => (false, Vec::new()),
        SyncOutcome::Changed { events } => (true, events),
    };
    tracing::info!(
        game = game.as_str(),
        new_snapshot,
        events = events.len(),
        "同步完成"
    );
    Ok(SyncResult::Ok {
        synced_at,
        new_snapshot,
        events,
    })
}
