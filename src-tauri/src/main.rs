//! 桌面程序入口。这里只有窗口、全局状态与 IPC 命令，业务逻辑都在 `hoyo-box-core` 中。

// 正式版不显示控制台窗口。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod cooldown;
mod error;
mod state;

use std::{error::Error, io, process::ExitCode};

use hoyo_box_core::{gacha_cache::default_log_root, paths::app_root};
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
    let state = AppState::new(&app_root()?, default_log_root())?;
    commands::register(tauri::Builder::default(), state).run(tauri::generate_context!())?;
    Ok(())
}
