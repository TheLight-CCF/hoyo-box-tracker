//! 《原神》/《崩坏：星穹铁道》国服账号 Box 追踪核心库。

use std::time::{SystemTime, UNIX_EPOCH};

pub mod auth;
pub mod avatars;
pub mod config;
pub mod db;
pub mod engine;
pub mod fetcher;
pub mod gacha_cache;
pub mod models;
pub mod paths;
pub mod sync;

/// 当前的毫秒时间戳。
pub(crate) fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default()
}
