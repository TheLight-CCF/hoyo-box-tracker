//! 米游社扫码登录。
//!
//! 后端不会自行轮询：前端只在登录窗口打开期间逐次调用 [`poll_qr_login`]，窗口关闭即停止。

use hoyo_box_core::{auth::QrLoginStatus, config::AuthStatus};
use qrcode::{QrCode, render::svg};
use serde::Serialize;
use tauri::State;

use crate::{
    error::{CommandError, CommandResult},
    state::AppState,
};

#[derive(Serialize)]
pub struct QrLogin {
    /// 本次登录的票据，用于调用 [`poll_qr_login`]。
    ticket: String,
    /// 二维码图片的 SVG 源码。
    svg: String,
}

/// 创建登录二维码。尚未完成的上一次登录随之作废。
#[tauri::command]
pub async fn start_qr_login(state: State<'_, AppState>) -> CommandResult<QrLogin> {
    // 先确认已有的凭证文件可读，避免扫码确认之后才发现无法保存。
    state.auth_status()?;
    let session = state.auth.create_qr_login().await?;
    let login = QrLogin {
        ticket: session.ticket().to_owned(),
        svg: QrCode::new(session.url())?
            .render::<svg::Color>()
            .min_dimensions(240, 240)
            .build(),
    };
    state.begin_qr_login(session)?;
    Ok(login)
}

/// 查询一次扫码状态。用户确认后，凭证与绑定的 UID 已保存到本机，返回脱敏的账号信息。
///
/// 返回 `NETWORK_ERROR` 时二维码仍然有效，可以继续查询；登录成功、过期或出现其他错误后，
/// 该票据随即作废，不会再发出请求。
#[tauri::command]
pub async fn poll_qr_login(
    state: State<'_, AppState>,
    ticket: String,
) -> CommandResult<QrLoginStatus> {
    let _selection = state.selection.try_write().map_err(|_| CommandError::AccountBusy)?;
    let session = state
        .qr_login(&ticket)
        .ok_or(CommandError::QrLoginNotFound)?;
    let result = state.auth.poll_qr_status(&session).await;
    let pending = match &result {
        Ok(status) => matches!(status, QrLoginStatus::Init | QrLoginStatus::Scanned),
        Err(err) => err.is_transient(),
    };
    if !pending {
        state.cancel_qr_login(Some(&ticket));
    }
    Ok(result?)
}

/// 关窗时按票据取消；未指定票据时取消当前扫码登录。
#[tauri::command(async)]
pub fn cancel_qr_login(state: State<'_, AppState>, ticket: Option<String>) {
    state.cancel_qr_login(ticket.as_deref());
}

/// 本地保存的登录状态，不联网验证。
#[tauri::command(async)]
pub fn get_auth_status(state: State<'_, AppState>) -> CommandResult<AuthStatus> {
    Ok(state.auth_status()?)
}

/// 清除本机保存的登录凭证。已同步的数据不受影响。
#[tauri::command(async)]
pub fn logout(state: State<'_, AppState>) -> CommandResult<()> {
    let _selection = state.selection.try_write().map_err(|_| CommandError::AccountBusy)?;
    state.cancel_qr_login(None);
    state.auth.logout()?;
    Ok(state.settings.forget_checkin_targets(None)?)
}

#[tauri::command(async)]
pub fn list_accounts(state: State<'_, AppState>) -> CommandResult<hoyo_box_core::auth::AccountList> {
    Ok(state.auth.store().list_accounts()?)
}

#[tauri::command(async)]
pub fn switch_account(
    state: State<'_, AppState>,
    uid: String,
    game: Option<String>,
) -> CommandResult<()> {
    let game = game.as_deref().map(super::parse_game).transpose()?;
    let _selection = state.selection.try_write().map_err(|_| CommandError::AccountBusy)?;
    let status = state.auth_status()?;
    if status.logged_in && status.account.is_none() {
        return Err(CommandError::CookieOverride);
    }
    let store = state.auth.store();
    match game {
        Some(game) => store.switch_game_account(game, &uid)?,
        None => store.switch_account(&uid)?,
    }
    Ok(())
}

#[tauri::command(async)]
pub fn set_account_note(state: State<'_, AppState>, uid: String, note: String) -> CommandResult<()> {
    Ok(state.auth.store().set_account_note(&uid, note)?)
}

#[tauri::command(async)]
pub fn remove_account(state: State<'_, AppState>, uid: String) -> CommandResult<()> {
    let _selection = state.selection.try_write().map_err(|_| CommandError::AccountBusy)?;
    state.auth.store().remove_account(&uid)?;
    Ok(state.settings.forget_checkin_targets(Some(&uid))?)
}
