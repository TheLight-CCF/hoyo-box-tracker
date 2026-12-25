//! 拉取层的结构化错误。

use serde::{Serialize, Serializer, ser::SerializeStruct};
use thiserror::Error;

/// 拉取失败原因。可直接序列化为 `{ "code", "message", "retcode" }`。
///
/// 任何变体都不得携带 Cookie 或响应正文。
#[derive(Debug, Error)]
pub enum FetchError {
    #[error("Cookie 无效：{0}")]
    InvalidCookie(&'static str),
    #[error("UID 无效：{0}")]
    InvalidUid(&'static str),
    #[error("设备标识无效：{0} 含有非法字符")]
    InvalidDevice(&'static str),
    #[error("米游社登录状态已失效，请重新扫码登录（retcode {retcode}：{message}）")]
    LoginExpired { retcode: i64, message: String },
    #[error(
        "触发米游社人机验证，请先在米游社 App 的「我的战绩」页手动完成验证，稍后再试（retcode {retcode}：{message}）"
    )]
    VerificationRequired { retcode: i64, message: String },
    #[error(
        "请求签名被拒绝，米游社可能已更新，请检查 constants.rs 中的 salt 与版本号（retcode {retcode}：{message}）"
    )]
    SignatureRejected { retcode: i64, message: String },
    #[error("请求过于频繁或已达当日上限，请稍后再试（retcode {retcode}：{message}）")]
    RateLimited { retcode: i64, message: String },
    #[error(
        "无权查看该 UID 的战绩，请确认 UID 属于当前账号且战绩已公开（retcode {retcode}：{message}）"
    )]
    DataNotAccessible { retcode: i64, message: String },
    #[error(
        "抽卡记录的访问凭证无效或已过期，请在游戏内重新打开「历史记录」，再点击「读游戏缓存」（retcode {retcode}：{message}）"
    )]
    AuthKeyExpired { retcode: i64, message: String },
    #[error(
        "游戏缓存中的抽卡记录属于另一个 UID，请在游戏内换成当前登录的角色并重新打开「历史记录」，或先在本程序中退出登录"
    )]
    CacheAccountMismatch,
    #[error("米游社返回错误（retcode {retcode}：{message}）")]
    Api { retcode: i64, message: String },
    #[error("米游社返回 HTTP {0}")]
    HttpStatus(u16),
    #[error("网络请求失败：{0}")]
    Network(String),
    #[error("米游社响应格式异常：{0}")]
    InvalidResponse(String),
}

impl FetchError {
    /// 将非 0 的 `retcode` 归类。
    pub(super) fn from_retcode(retcode: i64, message: String) -> Self {
        match retcode {
            -100 | -101 | -111 | 10001 | 10103 => Self::LoginExpired { retcode, message },
            1034 | 5003 | 10035 | 10041 => Self::VerificationRequired { retcode, message },
            -464 | -10001 => Self::SignatureRejected { retcode, message },
            -110 | 1028 | 10101 => Self::RateLimited { retcode, message },
            -10002 | 1008 | 1009 | 10102 | 10104 => Self::DataNotAccessible { retcode, message },
            _ => Self::Api { retcode, message },
        }
    }

    /// 供前端分支判断的稳定错误码。
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidCookie(_) => "INVALID_COOKIE",
            Self::InvalidUid(_) => "INVALID_UID",
            Self::InvalidDevice(_) => "INVALID_DEVICE",
            Self::LoginExpired { .. } => "LOGIN_EXPIRED",
            Self::VerificationRequired { .. } => "VERIFICATION_REQUIRED",
            Self::SignatureRejected { .. } => "SIGNATURE_REJECTED",
            Self::RateLimited { .. } => "RATE_LIMITED",
            Self::DataNotAccessible { .. } => "DATA_NOT_ACCESSIBLE",
            Self::AuthKeyExpired { .. } => "AUTHKEY_EXPIRED",
            Self::CacheAccountMismatch => "CACHE_ACCOUNT_MISMATCH",
            Self::Api { .. } => "API_ERROR",
            Self::HttpStatus(_) => "HTTP_STATUS",
            Self::Network(_) => "NETWORK_ERROR",
            Self::InvalidResponse(_) => "INVALID_RESPONSE",
        }
    }

    /// 米游社原始返回码（仅业务错误具备）。
    pub fn retcode(&self) -> Option<i64> {
        match self {
            Self::LoginExpired { retcode, .. }
            | Self::VerificationRequired { retcode, .. }
            | Self::SignatureRejected { retcode, .. }
            | Self::RateLimited { retcode, .. }
            | Self::DataNotAccessible { retcode, .. }
            | Self::AuthKeyExpired { retcode, .. }
            | Self::Api { retcode, .. } => Some(*retcode),
            _ => None,
        }
    }
}

impl From<reqwest::Error> for FetchError {
    fn from(err: reqwest::Error) -> Self {
        let reason = if err.is_timeout() {
            "请求超时".to_owned()
        } else if err.is_connect() {
            "无法连接米游社服务器，请检查网络或代理设置".to_owned()
        } else {
            err.without_url().to_string()
        };
        Self::Network(reason)
    }
}

impl Serialize for FetchError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_error(serializer, self.code(), &self.to_string(), self.retcode())
    }
}

/// 各层错误共用的 `{ "code", "message", "retcode" }` 序列化格式。
pub(crate) fn serialize_error<S: Serializer>(
    serializer: S,
    code: &str,
    message: &str,
    retcode: Option<i64>,
) -> Result<S::Ok, S::Error> {
    let mut state = serializer.serialize_struct("Error", 3)?;
    state.serialize_field("code", code)?;
    state.serialize_field("message", message)?;
    state.serialize_field("retcode", &retcode)?;
    state.end()
}
