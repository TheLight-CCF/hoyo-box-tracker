//! 只读取本地数据的查询，不会联网。

use hoyo_box_core::{
    config::AuthStatus,
    db::{DbStats, EventRecord},
    engine::{CharacterSummary, ai_context, roster},
    models::{AccountSnapshot, Character, Game},
};
use serde::Serialize;
use tauri::{State, ipc::Response};

use super::parse_game;
use crate::{
    error::{CommandError, CommandResult},
    state::{AppState, local_uid},
};

/// 从未同步过时 `uid` 与 `synced_at` 为 `null`，`characters` 为空。
#[derive(Serialize)]
pub struct BoxView {
    game: Game,
    uid: Option<String>,
    /// 最近一次同步的时间（毫秒时间戳）。
    synced_at: Option<i64>,
    /// 按养成程度由高到低排列。
    characters: Vec<CharacterSummary>,
}

#[derive(Serialize)]
pub struct AppStatus {
    auth: AuthStatus,
    genshin: GameStatus,
    starrail: GameStatus,
    db: DbStats,
}

#[derive(Serialize)]
pub struct GameStatus {
    /// 最近一次同步的时间（毫秒时间戳），从未同步过时为 `null`。
    last_synced_at: Option<i64>,
    /// 剩余的冷却秒数，为 0 时可以同步。
    cooldown_secs: u64,
}

/// 最新的全角色列表与配装概要。
#[tauri::command(async)]
pub fn get_box(state: State<'_, AppState>, game: String) -> CommandResult<BoxView> {
    let game = parse_game(&game)?;
    let snapshot = state.latest_snapshot(game)?;
    Ok(BoxView {
        game,
        synced_at: snapshot.as_ref().map(|snapshot| snapshot.fetched_at),
        characters: snapshot.as_ref().map(roster).unwrap_or_default(),
        uid: snapshot.map(|snapshot| snapshot.uid),
    })
}

/// 单个角色的完整信息：面板、武器 / 光锥、圣遗物 / 遗器的全部词条，以及天赋 / 行迹的
/// 投入等级（`level`）与命座 / 星魂加成（`bonus`）。
#[tauri::command(async, rename_all = "snake_case")]
pub fn get_character_detail(
    state: State<'_, AppState>,
    game: String,
    char_id: u32,
) -> CommandResult<Character> {
    let mut snapshot = required_snapshot(&state, parse_game(&game)?)?;
    snapshot
        .characters
        .remove(&char_id)
        .ok_or(CommandError::CharacterNotFound(char_id))
}

/// 本地缓存的角色头像，内容是 PNG 图片的原始字节；尚未下载时为空。
#[tauri::command(async, rename_all = "snake_case")]
pub fn get_avatar(
    state: State<'_, AppState>,
    game: String,
    char_id: u32,
) -> CommandResult<Response> {
    let image = state.avatars.read(parse_game(&game)?, char_id);
    Ok(Response::new(image.unwrap_or_default()))
}

/// 历史变更事件，由新到旧，最多 `limit` 条。
#[tauri::command(async)]
pub fn get_events(
    state: State<'_, AppState>,
    game: String,
    limit: u32,
) -> CommandResult<Vec<EventRecord>> {
    let game = parse_game(&game)?;
    let auth = state.auth_status()?;
    state.with_db(|db| match local_uid(db, &auth, game)? {
        Some(uid) => Ok(db.recent_events(game, &uid, limit)?),
        None => Ok(Vec::new()),
    })
}

/// 供粘贴给大语言模型的紧凑 JSON 文本，格式见 [`ai_context`]。
#[tauri::command(async)]
pub fn export_ai_context(state: State<'_, AppState>, game: String) -> CommandResult<String> {
    Ok(ai_context(&required_snapshot(&state, parse_game(&game)?)?))
}

/// 登录状态、各游戏的同步时间与剩余冷却，以及本地数据库概况。
#[tauri::command(async)]
pub fn get_status(state: State<'_, AppState>) -> CommandResult<AppStatus> {
    let auth = state.auth_status()?;
    state.with_db(|db| {
        let status = |game| -> CommandResult<GameStatus> {
            let last_synced_at = match local_uid(db, &auth, game)? {
                Some(uid) => db.last_synced_at(game, &uid)?,
                None => None,
            };
            Ok(GameStatus {
                last_synced_at,
                cooldown_secs: state.cooldown.remaining_secs(game),
            })
        };
        Ok(AppStatus {
            genshin: status(Game::Genshin)?,
            starrail: status(Game::StarRail)?,
            db: db.stats()?,
            auth,
        })
    })
}

fn required_snapshot(state: &AppState, game: Game) -> CommandResult<AccountSnapshot> {
    state
        .latest_snapshot(game)?
        .ok_or(CommandError::NoSnapshot(game))
}
