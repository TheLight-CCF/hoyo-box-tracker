//! 桌面程序入口。这里只有窗口、全局状态与 IPC 命令，业务逻辑都在 `hoyo-box-core` 中。

// 正式版不显示控制台窗口。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod cooldown;
mod error;
mod settings;
mod state;
mod updater;

use std::{error::Error, io, process::ExitCode};

use hoyo_box_core::{gacha_cache::default_log_root, paths::app_location};
use tauri::{
    Manager, WindowEvent,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};
use tracing_subscriber::EnvFilter;

use crate::state::AppState;

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(io::stderr)
        .init();

    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!("程序启动失败：{err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    // 在此完成可能失败的初始化，不要放进 Tauri 的 setup 钩子：钩子返回错误会导致 panic。
    let (root, mode) = app_location()?;
    updater::wait_for_handoff(mode)?;
    // 单实例插件必须排在其他插件之前，二次启动只唤醒现有窗口。
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| restore_main(app)));
    let app = commands::register(builder)
        .on_window_event(|window, event| {
            if window.label() == "main"
                && let WindowEvent::CloseRequested { api, .. } = event
                && window.state::<AppState>().settings.close_behavior() == settings::CloseBehavior::Tray
                && window.hide().is_ok()
            {
                api.prevent_close();
                window.state::<AppState>().cancel_qr_login(None);
            }
        })
        .build(tauri::generate_context!())?;
    // build 已完成插件初始化。仅首个实例创建账号状态、清理备份和注册托盘。
    app.manage(AppState::new(&root, mode, default_log_root())?);
    updater::cleanup_old(mode);
    let show = MenuItem::with_id(&app, "show", "显示主窗口", true, None::<&str>)?;
    let quit = MenuItem::with_id(&app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(&app, &[&show, &quit])?;
    let icon = app.default_window_icon().ok_or_else(|| io::Error::other("缺少窗口图标"))?;
    let _tray = TrayIconBuilder::new()
        .icon(icon.clone())
        .tooltip("Hoyo Box Tracker")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => restore_main(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                restore_main(tray.app_handle());
            }
        })
        .build(&app)?;
    commands::start_scheduler(app.handle().clone());
    app.run(|_, _| {});
    Ok(())
}

fn restore_main(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}
