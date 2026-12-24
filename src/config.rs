//! 本地配置加载：扫码登录凭证，以及可选的 `.env` / 环境变量覆盖。
//!
//! 所有错误信息只提及变量名，绝不回显变量内容，避免泄露 Cookie。

use std::{collections::HashMap, fmt};

use thiserror::Error;

use crate::{
    auth::{CredentialStore, MhyAccount, StoreError},
    fetcher::{GENSHIN_BIZ, STARRAIL_BIZ},
};

/// 米游社 Cookie。`Debug` 已脱敏，且不实现 `Display`，防止被误打印。
#[derive(Clone)]
pub struct Cookie(String);

impl Cookie {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into().trim().to_owned())
    }

    /// 取得 Cookie 明文，仅供构造请求头使用。
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }

    /// 按名称读取 Cookie 中的某个非空字段。
    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.0
            .split(';')
            .filter_map(|pair| pair.split_once('='))
            .find(|(key, _)| key.trim() == name)
            .map(|(_, value)| value.trim())
            .filter(|value| !value.is_empty())
    }
}

impl fmt::Debug for Cookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Cookie(***)")
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("尚未登录：请先扫码登录，或在 .env 中设置 MYS_COOKIE")]
    NotLoggedIn,
    // dotenvy 的原始错误会带上出错行的内容（可能就是 Cookie），因此这里不透传。
    #[error(".env 格式错误：请确认 MYS_COOKIE 的值整体写在一行内，并用一对单引号包裹")]
    Malformed,
    #[error("读取 .env 失败：{0}")]
    Io(std::io::ErrorKind),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// 旧版 `.env.example` 中的占位文字；原样保留时视为未填写，不覆盖扫码凭证。
const COOKIE_PLACEHOLDER: &str = "你的ltoken";

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub cookie: Cookie,
    pub genshin_uid: Option<String>,
    pub starrail_uid: Option<String>,
    pub device_id: Option<String>,
    pub device_fp: Option<String>,
    /// 设备标识所属的已保存账号；手动指定了 Cookie 或设备标识时为 `None`。
    pub device_account: Option<String>,
}

impl AppConfig {
    /// 读取配置。优先级：进程环境变量 > `.env` > 扫码登录保存的凭证。
    pub fn load(store: &CredentialStore) -> Result<Self, ConfigError> {
        let file_vars = match dotenvy::dotenv_iter() {
            Ok(iter) => iter
                .collect::<Result<HashMap<_, _>, _>>()
                .map_err(redact_dotenv_error)?,
            Err(err) if err.not_found() => HashMap::new(),
            Err(err) => return Err(redact_dotenv_error(err)),
        };
        Self::resolve(
            |key| {
                std::env::var(key)
                    .ok()
                    .or_else(|| file_vars.get(key).cloned())
            },
            || store.active_account(),
        )
    }

    fn resolve(
        lookup: impl Fn(&str) -> Option<String>,
        saved_account: impl FnOnce() -> Result<Option<MhyAccount>, StoreError>,
    ) -> Result<Self, ConfigError> {
        let get = |key: &str| {
            lookup(key)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let mut config = Self {
            cookie: Cookie::new(""),
            genshin_uid: get("GENSHIN_UID"),
            starrail_uid: get("STARRAIL_UID"),
            device_id: get("MYS_DEVICE_ID"),
            device_fp: get("MYS_DEVICE_FP"),
            device_account: None,
        };

        // 手动指定 Cookie 时完全不使用已保存的账号，以免把甲账号的 UID 配给乙账号的 Cookie。
        if let Some(cookie) =
            get("MYS_COOKIE").filter(|cookie| !cookie.contains(COOKIE_PLACEHOLDER))
        {
            config.cookie = Cookie::new(cookie);
            return Ok(config);
        }

        let account = saved_account()?.ok_or(ConfigError::NotLoggedIn)?;
        config.cookie = account.cookie();
        let saved_uid = |game_biz| account.game_uid(game_biz).map(str::to_owned);
        config.genshin_uid = config.genshin_uid.or_else(|| saved_uid(GENSHIN_BIZ));
        config.starrail_uid = config.starrail_uid.or_else(|| saved_uid(STARRAIL_BIZ));
        // 设备 ID 与指纹互相绑定：手动指定了任意一项，就不再混用已保存的另一项。
        if config.device_id.is_none() && config.device_fp.is_none() {
            config.device_id = account.device.id().map(str::to_owned);
            config.device_fp = account.device.fp().map(str::to_owned);
            config.device_account = Some(account.uid);
        }
        Ok(config)
    }
}

fn redact_dotenv_error(err: dotenvy::Error) -> ConfigError {
    match err {
        dotenvy::Error::Io(io) => ConfigError::Io(io.kind()),
        _ => ConfigError::Malformed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::store_tests::account;

    fn resolve(vars: &[(&str, &str)], saved: Option<MhyAccount>) -> Result<AppConfig, ConfigError> {
        AppConfig::resolve(
            |key| {
                vars.iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| (*value).to_owned())
            },
            || Ok(saved),
        )
    }

    #[test]
    fn debug_output_never_contains_cookie() {
        let config = resolve(&[("MYS_COOKIE", "ltoken_v2=top-secret")], None).unwrap();
        let debug = format!("{config:?}");
        assert!(!debug.contains("top-secret"));
        assert!(debug.contains("Cookie(***)"));
    }

    #[test]
    fn uses_saved_account_when_env_is_blank_or_placeholder() {
        for cookie in ["", "  ", "ltuid_v2=你的米游社ID; ltoken_v2=你的ltoken"] {
            let config = resolve(
                &[("MYS_COOKIE", cookie), ("GENSHIN_UID", " ")],
                Some(account("1")),
            )
            .unwrap();
            assert_eq!(config.cookie.get("account_id_v2"), Some("1"));
            assert_eq!(config.genshin_uid.as_deref(), Some("500000001"));
            assert_eq!(config.starrail_uid.as_deref(), Some("100000002"));
            assert_eq!(config.device_id.as_deref(), Some("device-1"));
            assert_eq!(config.device_account.as_deref(), Some("1"));
        }
    }

    #[test]
    fn env_uid_overrides_saved_role() {
        let config = resolve(&[("GENSHIN_UID", " 300000001 ")], Some(account("1"))).unwrap();
        assert_eq!(config.genshin_uid.as_deref(), Some("300000001"));
        assert_eq!(config.starrail_uid.as_deref(), Some("100000002"));
    }

    #[test]
    fn env_cookie_never_mixes_with_saved_account() {
        let config = resolve(&[("MYS_COOKIE", "ltoken=x")], Some(account("1"))).unwrap();
        assert_eq!(config.cookie.get("ltoken"), Some("x"));
        assert_eq!(config.genshin_uid, None);
        assert_eq!(config.device_id, None);
        assert_eq!(config.device_account, None);
    }

    #[test]
    fn manual_device_is_never_mixed_with_the_saved_one() {
        let mut saved = account("1");
        saved.device.device_fp = "saved-fp".to_owned();

        let config = resolve(&[], Some(saved.clone())).unwrap();
        assert_eq!(config.device_fp.as_deref(), Some("saved-fp"));

        let config = resolve(&[("MYS_DEVICE_ID", "manual-id")], Some(saved)).unwrap();
        assert_eq!(config.device_id.as_deref(), Some("manual-id"));
        assert_eq!(config.device_fp, None);
        assert_eq!(config.device_account, None);
    }

    #[test]
    fn missing_login_is_reported() {
        assert!(matches!(resolve(&[], None), Err(ConfigError::NotLoggedIn)));
    }

    #[test]
    fn malformed_env_error_does_not_leak_line_content() {
        // 未加引号且含空格的 Cookie 会触发 dotenvy 的行解析错误。
        let err = dotenvy::from_read_iter("MYS_COOKIE=ltuid=1; ltoken=top-secret".as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .unwrap_err();
        assert!(
            err.to_string().contains("top-secret"),
            "dotenvy 原始错误确实会泄露"
        );
        assert!(!redact_dotenv_error(err).to_string().contains("top-secret"));
    }

    #[test]
    fn env_example_template_parses() {
        let vars = dotenvy::from_read_iter(include_bytes!("../.env.example").as_slice())
            .collect::<Result<HashMap<_, _>, _>>()
            .unwrap();
        for key in ["MYS_COOKIE", "GENSHIN_UID", "STARRAIL_UID"] {
            assert!(vars.contains_key(key), "缺少 {key}");
        }
    }

    #[test]
    fn cookie_field_lookup() {
        let cookie = Cookie::new("a=1; ltoken_v2=v2_x==; empty=;DEVICEFP=38d7");
        assert_eq!(cookie.get("ltoken_v2"), Some("v2_x=="));
        assert_eq!(cookie.get("DEVICEFP"), Some("38d7"));
        assert_eq!(cookie.get("empty"), None);
        assert_eq!(cookie.get("missing"), None);
    }
}
