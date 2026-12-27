//! 只读取本地数据的查询与导出，不会联网。

use std::{fs, io, path::Path};

use hoyo_box_core::{
    config::AuthStatus,
    db::{Database, DbError, DbStats, EventCharacter, EventDiff, EventRecord},
    engine::{CharacterSummary, ai_context, format_ai_context_lines, roster},
    models::{AccountSnapshot, Character, Game},
};
use rfd::AsyncFileDialog;
use serde::Serialize;
use tauri::{Runtime, State, Window, ipc::Response};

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

/// 本地缓存的武器 / 光锥图标，内容是 PNG 图片的原始字节；尚未下载时为空。`item_id` 是抽卡统计中的
/// `weapon_id`。
#[tauri::command(async, rename_all = "snake_case")]
pub fn get_item_icon(
    state: State<'_, AppState>,
    game: String,
    item_id: u32,
) -> CommandResult<Response> {
    let image = state.avatars.read_item(parse_game(&game)?, item_id);
    Ok(Response::new(image.unwrap_or_default()))
}

/// 时间线的三个查询共享与角色池相同的账号边界，前端不指定 UID。
fn event_query<T: Default>(
    state: &AppState,
    game: &str,
    read: impl FnOnce(&Database, Game, &str) -> Result<T, DbError>,
) -> CommandResult<T> {
    let game = parse_game(game)?;
    let auth = state.auth_status()?;
    state.with_db(|db| match local_uid(db, &auth, game)? {
        Some(uid) => Ok(read(db, game, &uid)?),
        None => Ok(T::default()),
    })
}

#[tauri::command(async)]
pub fn get_event_characters(
    state: State<'_, AppState>,
    game: String,
) -> CommandResult<Vec<EventCharacter>> {
    event_query(&state, &game, Database::event_characters)
}

#[tauri::command(async, rename_all = "snake_case")]
pub fn get_event_diff(
    state: State<'_, AppState>,
    game: String,
    char_id: u32,
    fetched_at: i64,
) -> CommandResult<Option<EventDiff>> {
    event_query(&state, &game, |db, game, uid| {
        db.event_diff(game, uid, char_id, fetched_at)
    })
}

/// 历史变更事件，先筛选角色，再由新到旧取最多 `limit` 条。
#[tauri::command(async, rename_all = "snake_case")]
pub fn get_events(
    state: State<'_, AppState>,
    game: String,
    limit: u32,
    char_id: Option<u32>,
) -> CommandResult<Vec<EventRecord>> {
    event_query(&state, &game, |db, game, uid| {
        db.filtered_events(game, uid, char_id, limit)
    })
}

/// 供粘贴给大语言模型的紧凑 JSON 文本，格式见 [`ai_context`]。
#[tauri::command(async)]
pub fn export_ai_context(state: State<'_, AppState>, game: String) -> CommandResult<String> {
    Ok(ai_context(&required_snapshot(&state, parse_game(&game)?)?))
}

/// 弹出系统的「另存为」对话框，把每名角色一行的 JSON 保存到用户选择的位置。
///
/// 返回保存的文件名，用户取消时为 `null`。没有数据时直接报错，不会弹出对话框。
#[tauri::command(rename_all = "snake_case")]
pub async fn save_ai_context<R: Runtime>(
    window: Window<R>,
    state: State<'_, AppState>,
    game: String,
    default_name: Option<String>,
) -> CommandResult<Option<String>> {
    let game = parse_game(&game)?;
    let snapshot = required_snapshot(&state, game)?;
    let content = format_ai_context_lines(&ai_context(&snapshot));
    let file_name = export_file_name(default_name.as_deref(), game);
    let Some(file) = AsyncFileDialog::new()
        .set_parent(&window)
        .set_file_name(&file_name)
        .add_filter("JSON", &["json"])
        .save_file()
        .await
    else {
        return Ok(None);
    };
    write_ai_context_file(file.path(), &content)?;
    Ok(Some(file.file_name()))
}

/// 对话框中预填的文件名，必定以 `.json` 结尾。
///
/// 只保留 ASCII 字母、数字与 `-`、`_`、`.`，因此不会带有路径。清理后没有剩余内容，或含有
/// 9 位以上的连续数字（可能是 UID，日期只有 8 位）时，改用只含游戏名的默认名称。
pub(super) fn export_file_name(requested: Option<&str>, game: Game) -> String {
    suggested_name(requested, game, "json")
}

pub(super) fn suggested_name(requested: Option<&str>, game: Game, extension: &str) -> String {
    let name: String = requested
        .unwrap_or_default()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        .collect();
    let name = name.to_ascii_lowercase();
    let stem = name.strip_suffix(&format!(".{extension}")).unwrap_or(&name);
    let stem = stem.trim_matches('.');
    let may_contain_uid = stem
        .split(|ch: char| !ch.is_ascii_digit())
        .any(|digits| digits.len() >= 9);
    if stem.is_empty() || may_contain_uid {
        return format!("hoyo-box-{}.{extension}", game.as_str());
    }
    format!("{stem}.{extension}")
}

/// 以 UTF-8 写入，覆盖已有的文件：是否覆盖已由系统对话框向用户确认。
pub(super) fn write_ai_context_file(path: &Path, content: &str) -> io::Result<()> {
    fs::write(path, content)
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
                cooldown_secs: state.cooldown.remaining_secs(game, crate::state::cooldown_uid(&auth, game)),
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
