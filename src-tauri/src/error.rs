//! IPC 命令统一的错误类型。

use std::io;

use hoyo_box_core::{
    auth::AuthError, config::ConfigError, db::DbError, models::Game, sync::SyncError,
};
use qrcode::types::QrError;
use serde::{Serialize, Serializer};
use thiserror::Error;

pub type CommandResult<T> = Result<T, CommandError>;

/// 序列化为 `{ "code", "message", "retcode", "retry_after_secs" }`，后两项不适用时为 `null`。
///
/// 前端应当依据 `code` 判断错误类型，`message` 可以直接展示给用户。
#[derive(Debug, Error)]
pub enum CommandError {
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Db(#[from] DbError),
    #[error(transparent)]
    Sync(#[from] SyncError),
    #[error("图片不是有效的 PNG，请重新导出")]
    InvalidPng,
    #[error("图片超过 32 MiB 或像素尺寸限制，请减少导出角色数量")]
    ImageTooLarge,
    #[error("无法写入系统剪贴板，请重试或选择导出图片")]
    Clipboard,
    #[error("请选择以 .png 结尾的文件名")]
    InvalidPngName,
    #[error("生成二维码图片失败：{0}")]
    QrImage(#[from] QrError),
    #[error("这次扫码登录已经结束，请重新获取二维码")]
    QrLoginNotFound,
    #[error("不支持的游戏：{0}")]
    InvalidGame(String),
    #[error("当前使用 MYS_COOKIE，请清空后再切换账号")]
    CookieOverride,
    #[error("正在同步或更新账号，请稍后再试")]
    AccountBusy,
    #[error("正在签到或刷新签到状态，请稍候")]
    CheckinBusy,
    #[error("该账号没有绑定此签到角色，请刷新后重新选择")]
    InvalidCheckinTarget,
    #[error("请输入有效的北京时间（00:00 至 23:59）")]
    InvalidCheckinTime,
    #[error("不支持的抽卡记录同步方式：{0}")]
    InvalidGachaMode(String),
    #[error("{game}刚刚同步过，请在 {retry_after_secs} 秒后再试")]
    Cooldown { game: Game, retry_after_secs: u64 },
    #[error("{0}正在同步，请稍候")]
    SyncInProgress(Game),
    #[error("本地还没有{0}的数据，请先同步一次")]
    NoSnapshot(Game),
    #[error("本地数据中没有 ID 为 {0} 的角色")]
    CharacterNotFound(u32),
    #[error("数据目录操作失败：{0}")]
    DataDirectory(io::Error),
    #[error("文件保存失败，请检查所选位置能否写入：{0}")]
    FileWrite(#[from] io::Error),
    #[error("{0}")]
    Update(&'static str),
}

impl CommandError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Auth(err) => err.code(),
            Self::Config(err) => err.code(),
            Self::Db(err) => err.code(),
            Self::Sync(err) => err.code(),
            Self::InvalidPng => "INVALID_PNG",
            Self::ImageTooLarge => "IMAGE_TOO_LARGE",
            Self::Clipboard => "CLIPBOARD_ERROR",
            Self::InvalidPngName => "INVALID_PNG_NAME",
            Self::QrImage(_) => "QR_IMAGE",
            Self::QrLoginNotFound => "QR_LOGIN_NOT_FOUND",
            Self::AccountBusy => "ACCOUNT_BUSY",
            Self::CheckinBusy => "CHECKIN_BUSY",
            Self::InvalidCheckinTarget => "INVALID_CHECKIN_TARGET",
            Self::InvalidCheckinTime => "INVALID_CHECKIN_TIME",
            Self::CookieOverride => "COOKIE_OVERRIDE",
            Self::InvalidGame(_) => "INVALID_GAME",
            Self::InvalidGachaMode(_) => "INVALID_GACHA_MODE",
            Self::Cooldown { .. } => "SYNC_COOLDOWN",
            Self::SyncInProgress(_) => "SYNC_IN_PROGRESS",
            Self::NoSnapshot(_) => "NO_SNAPSHOT",
            Self::CharacterNotFound(_) => "CHARACTER_NOT_FOUND",
            Self::DataDirectory(_) => "DATA_DIRECTORY",
            Self::FileWrite(_) => "FILE_WRITE",
            Self::Update(_) => "UPDATE_ERROR",
        }
    }
}

impl Serialize for CommandError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Payload {
            code: &'static str,
            message: String,
            /// 米游社原始返回码。
            retcode: Option<i64>,
            retry_after_secs: Option<u64>,
        }

        Payload {
            code: self.code(),
            message: self.to_string(),
            retcode: match self {
                Self::Auth(err) => err.retcode(),
                Self::Sync(err) => err.retcode(),
                _ => None,
            },
            retry_after_secs: match self {
                Self::Cooldown {
                    retry_after_secs, ..
                } => Some(*retry_after_secs),
                _ => None,
            },
        }
        .serialize(serializer)
    }
}
