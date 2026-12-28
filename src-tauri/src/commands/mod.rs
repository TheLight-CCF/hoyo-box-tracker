//! 暴露给前端的 IPC 命令。这里只解析参数、调用核心库并整理返回值。

mod auth;
mod box_image;
mod checkin;
pub(crate) use checkin::start_scheduler;
mod gacha;
mod icons;
mod query;
mod sync;
#[cfg(test)]
mod tests;

use hoyo_box_core::models::Game;
use tauri::{Builder, Runtime};

use crate::{
    error::{CommandError, CommandResult},
    settings, updater,
};

/// 登记更新器与全部命令。账号状态等单实例插件初始化完成后再创建。
pub fn register<R: Runtime>(builder: Builder<R>) -> Builder<R> {
    builder
        .manage(updater::Updater::default())
        .manage(checkin::CheckinTasks::default())
        .invoke_handler(tauri::generate_handler![
            auth::start_qr_login,
            auth::poll_qr_login,
            auth::cancel_qr_login,
            auth::get_auth_status,
            auth::logout,
            settings::get_settings,
            settings::set_close_behavior,
            settings::set_update_preferences,
            settings::set_checkin_preferences,
            checkin::get_checkin_overview,
            checkin::get_checkin_award_icon,
            checkin::refresh_checkin_status,
            checkin::run_checkin,
            updater::check_for_updates,
            updater::install_update,
            settings::open_data_directory,
            settings::clear_image_cache,
            auth::list_accounts,
            auth::switch_account,
            auth::set_account_note,
            auth::remove_account,
            sync::sync_game,
            query::get_box,
            box_image::save_box_image,
            box_image::copy_box_image,
            query::get_character_detail,
            query::get_avatar,
            query::get_item_icon,
            query::get_events,
            query::get_event_characters,
            query::get_event_diff,
            query::export_ai_context,
            query::save_ai_context,
            query::get_status,
            gacha::get_gacha_summary,
            gacha::sync_gacha,
        ])
}

/// 参数以字符串接收再自行解析：交给 Tauri 反序列化的话，失败时返回的不是结构化错误。
fn parse_game(game: &str) -> CommandResult<Game> {
    Game::ALL
        .into_iter()
        .find(|known| known.as_str() == game)
        .ok_or_else(|| CommandError::InvalidGame(game.to_owned()))
}
