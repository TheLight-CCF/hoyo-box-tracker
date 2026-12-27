//! 本地配置加载：扫码登录凭证，以及可选的 `.env` / 环境变量覆盖。
//!
//! 所有错误信息只提及变量名，绝不回显变量内容，避免泄露 Cookie。

use std::{collections::HashMap, fmt, path::Path};

use serde::Serialize;
use thiserror::Error;

use crate::{
    auth::{AccountView, CredentialStore, MhyAccount, StoreError},
    fetcher::{GENSHIN_BIZ, GameRole, STARRAIL_BIZ, game_biz},
    models::Game,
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

    /// 加入一个字段，取代原有的同名字段：从浏览器完整复制的 Cookie 中可能有过期的旧值。
    pub(crate) fn with(&self, name: &str, value: &str) -> Self {
        let mut pairs: Vec<_> = self
            .0
            .split(';')
            .map(str::trim)
            .filter(|pair| !pair.is_empty())
            .filter(|pair| pair.split('=').next().map(str::trim) != Some(name))
            .map(str::to_owned)
            .collect();
        pairs.push(format!("{name}={value}"));
        Self(pairs.join("; "))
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

impl ConfigError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotLoggedIn => "NOT_LOGGED_IN",
            Self::Malformed | Self::Io(_) => "ENV_FILE",
            Self::Store(err) => err.code(),
        }
    }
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
    /// Cookie 所属的已保存账号；手动指定了 Cookie 时为 `None`。
    pub account: Option<AccountView>,
}

/// 配置来源。离线测试只允许读取指定的临时文件和凭证库。
#[derive(Clone, Copy)]
pub enum EnvSource<'a> {
    Process(&'a Path),
    Isolated(&'a Path),
}

impl AppConfig {
    /// 读取配置。优先级：进程环境变量 > `env_file`（可以不存在）> 扫码登录保存的凭证。
    ///
    /// `.env` 的位置由调用方指定：桌面程序的工作目录取决于启动方式，不能据此查找。
    pub fn load(store: &CredentialStore, env_file: &Path) -> Result<Self, ConfigError> {
        Self::load_from(store, EnvSource::Process(env_file))
    }

    pub fn load_from(store: &CredentialStore, source: EnvSource<'_>) -> Result<Self, ConfigError> {
        Self::load_with(store, source, |key| std::env::var(key).ok())
    }

    fn load_with(
        store: &CredentialStore,
        source: EnvSource<'_>,
        process: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        Self::environment(source, process)?.resolve(|| store.active_account())
    }

    pub fn for_game(
        store: &CredentialStore,
        source: EnvSource<'_>,
        game: Game,
    ) -> Result<Self, ConfigError> {
        Self::environment(source, |key| std::env::var(key).ok())?
            .resolve(|| Ok(store.snapshot()?.selected(Some(game)).cloned()))
    }

    fn environment(
        source: EnvSource<'_>,
        process: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let file_vars = match source {
            EnvSource::Process(path) => match dotenvy::from_path_iter(path) {
                Ok(iter) => iter.collect::<Result<HashMap<_, _>, _>>(),
                Err(err) if err.not_found() => Ok(HashMap::new()),
                Err(err) => Err(err),
            },
            EnvSource::Isolated(path) => {
                let bytes = match std::fs::read(path) {
                    Ok(bytes) => bytes,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                    Err(err) => return Err(ConfigError::Io(err.kind())),
                };
                // dotenvy 展开变量时会自行读取进程环境，隔离测试文件禁用 $ 语法。
                if bytes.contains(&b'$') {
                    return Err(ConfigError::Malformed);
                }
                dotenvy::from_read_iter(bytes.as_slice()).collect()
            }
        }
        .map_err(redact_dotenv_error)?;
        Ok(Self::from_lookup(|key| match source {
            EnvSource::Process(_) => process(key).or_else(|| file_vars.get(key).cloned()),
            EnvSource::Isolated(_) => file_vars.get(key).cloned(),
        }))
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let get = |key: &str| {
            lookup(key)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let cookie = get("MYS_COOKIE").filter(|value| !value.contains(COOKIE_PLACEHOLDER));
        Self {
            cookie: Cookie::new(cookie.unwrap_or_default()),
            genshin_uid: get("GENSHIN_UID"),
            starrail_uid: get("STARRAIL_UID"),
            device_id: get("MYS_DEVICE_ID"),
            device_fp: get("MYS_DEVICE_FP"),
            device_account: None,
            account: None,
        }
    }

    fn resolve(
        self,
        saved_account: impl FnOnce() -> Result<Option<MhyAccount>, StoreError>,
    ) -> Result<Self, ConfigError> {
        // 手动指定 Cookie 时完全不使用已保存的账号。
        if !self.cookie.expose().is_empty() {
            return Ok(self);
        }
        let account = saved_account()?.ok_or(ConfigError::NotLoggedIn)?;
        Ok(self.with_account(&account))
    }

    fn with_account(self, account: &MhyAccount) -> Self {
        let mut config = self;
        config.cookie = account.cookie();
        config.account = Some(account.view());
        let saved_uid = |game_biz| account.game_uid(game_biz).map(str::to_owned);
        config.genshin_uid = config.genshin_uid.or_else(|| saved_uid(GENSHIN_BIZ));
        config.starrail_uid = config.starrail_uid.or_else(|| saved_uid(STARRAIL_BIZ));
        // 设备 ID 与指纹互相绑定：手动指定了任意一项，就不再混用已保存的另一项。
        if config.device_id.is_none() && config.device_fp.is_none() {
            config.device_id = account.device.id().map(str::to_owned);
            config.device_fp = account.device.fp().map(str::to_owned);
            config.device_account = Some(account.uid.clone());
        }
        config
    }

    pub fn uid(&self, game: Game) -> Option<&str> {
        match game {
            Game::Genshin => self.genshin_uid.as_deref(),
            Game::StarRail => self.starrail_uid.as_deref(),
        }
    }

    /// 同步某款游戏所用的角色。UID 由 `.env` 指定且不属于已保存的账号时，只有 UID 可知。
    pub(crate) fn role(&self, game: Game) -> Option<GameRole> {
        let uid = self.uid(game)?;
        let game_biz = game_biz(game);
        let mut saved = self.account.iter().flat_map(|account| &account.game_roles);
        let role = saved.find(|role| role.game_biz == game_biz && role.game_uid == uid);
        Some(role.cloned().unwrap_or_else(|| GameRole {
            game_biz: game_biz.to_owned(),
            game_uid: uid.to_owned(),
            ..GameRole::default()
        }))
    }
}

/// 可安全展示的登录状态。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AuthStatus {
    pub logged_in: bool,
    /// 扫码登录的米游社账号；使用手动指定的 Cookie 时没有账号信息，为 `None`。
    pub account: Option<AccountView>,
    /// 各游戏实际使用的通行证，手动 Cookie 和未登录时为空。
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub active_by_game: HashMap<&'static str, String>,
    /// 同步所用的原神角色，含 UID、昵称与区服；没有可用的 UID 时为 `None`。
    pub genshin: Option<GameRole>,
    /// 同步所用的星铁角色。
    pub starrail: Option<GameRole>,
}

impl AuthStatus {
    /// 读取本地的登录状态。不联网，因此并不知道凭证是否已被米游社作废。
    pub fn load(store: &CredentialStore, env_file: &Path) -> Result<Self, ConfigError> {
        Self::load_from(store, EnvSource::Process(env_file))
    }

    pub fn load_from(store: &CredentialStore, source: EnvSource<'_>) -> Result<Self, ConfigError> {
        let env = AppConfig::environment(source, |key| std::env::var(key).ok())?;
        if !env.cookie.expose().is_empty() {
            return Ok(env.into());
        }
        // 全局账号和双游角色始终从同一份凭证快照解析。
        let file = store.snapshot()?;
        let Some(global) = file.selected(None) else {
            return Ok(Self::default());
        };
        let mut status = Self {
            logged_in: true,
            account: Some(global.view()),
            ..Self::default()
        };
        for game in Game::ALL {
            let account = file.selected(Some(game)).unwrap_or(global);
            status.active_by_game.insert(game.as_str(), account.uid.clone());
            let role = env.clone().with_account(account).role(game);
            match game {
                Game::Genshin => status.genshin = role,
                Game::StarRail => status.starrail = role,
            }
        }
        Ok(status)
    }

    /// 某款游戏所用的角色。
    pub fn role(&self, game: Game) -> Option<&GameRole> {
        match game {
            Game::Genshin => self.genshin.as_ref(),
            Game::StarRail => self.starrail.as_ref(),
        }
    }

    pub fn uid(&self, game: Game) -> Option<&str> {
        self.role(game).map(|role| role.game_uid.as_str())
    }
}

impl From<AppConfig> for AuthStatus {
    fn from(config: AppConfig) -> Self {
        Self {
            logged_in: true,
            active_by_game: HashMap::new(),
            genshin: config.role(Game::Genshin),
            starrail: config.role(Game::StarRail),
            account: config.account,
        }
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
    use crate::auth::store_tests::{TempStore, account};

    fn resolve(vars: &[(&str, &str)], saved: Option<MhyAccount>) -> Result<AppConfig, ConfigError> {
        AppConfig::from_lookup(|key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned())
        })
        .resolve(|| Ok(saved))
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
        let err = resolve(&[], None).unwrap_err();
        assert!(matches!(err, ConfigError::NotLoggedIn));
        assert_eq!(err.code(), "NOT_LOGGED_IN");
    }

    #[test]
    fn auth_status_describes_the_roles_in_use_without_secrets() {
        let status = AuthStatus::from(resolve(&[], Some(account("1"))).unwrap());
        assert!(status.logged_in);
        assert_eq!(status.account, Some(account("1").view()));
        let genshin = status.genshin.as_ref().unwrap();
        assert_eq!((&*genshin.game_uid, genshin.level), ("500000001", 20));
        assert_eq!(status.starrail.as_ref().unwrap().game_uid, "100000002");
        let json = serde_json::to_string(&status).unwrap();
        assert!(!json.contains("SECRET"), "{json}");

        // 星铁的 UID 不能与原神的角色混淆；不属于该账号的 UID 只展示 UID 本身。
        let vars = [("GENSHIN_UID", "100000002")];
        let status = AuthStatus::from(resolve(&vars, Some(account("1"))).unwrap());
        let genshin = status.genshin.unwrap();
        assert_eq!((&*genshin.game_uid, genshin.level), ("100000002", 0));

        let vars = [("MYS_COOKIE", "ltoken=x"), ("STARRAIL_UID", "100000003")];
        let status = AuthStatus::from(resolve(&vars, Some(account("1"))).unwrap());
        assert!(status.logged_in);
        assert_eq!((status.account, status.genshin), (None, None));
        assert_eq!(status.starrail.unwrap().game_uid, "100000003");
    }

    #[test]
    fn isolated_config_ignores_process_and_uses_file_and_saved_account() {
        let temp = TempStore::new();
        let path = temp.path().with_file_name(".env");
        let process = |key: &str| match key {
            "MYS_COOKIE" => Some("ltoken=host".to_owned()),
            "GENSHIN_UID" | "STARRAIL_UID" => Some("999".to_owned()),
            _ => None,
        };
        let load = || AppConfig::load_with(&temp.store, EnvSource::Isolated(&path), process);
        assert!(matches!(load(), Err(ConfigError::NotLoggedIn)));
        temp.write_accounts(&[account("1")]);
        std::fs::write(&path, "STARRAIL_UID=100000009").unwrap();
        let saved = load().unwrap();
        assert!(saved.account.is_some());
        assert_eq!(saved.genshin_uid.as_deref(), Some("500000001"));
        assert_eq!(saved.starrail_uid.as_deref(), Some("100000009"));
        std::fs::write(&path, "MYS_COOKIE=ltoken=file").unwrap();
        assert_eq!(load().unwrap().cookie.get("ltoken"), Some("file"));
        let normal = AppConfig::load_with(&temp.store, EnvSource::Process(&path), process).unwrap();
        assert_eq!(normal.cookie.get("ltoken"), Some("host"));
        std::fs::write(&path, "MYS_COOKIE=$MYS_COOKIE").unwrap();
        assert!(matches!(load(), Err(ConfigError::Malformed)));
    }

    #[test]
    fn env_file_is_read_only_from_the_given_path() {
        let temp = TempStore::new();
        temp.write_accounts(&[account("1")]);
        let env_file = temp.path().with_file_name(".env");
        let uid = || {
            AppConfig::load_from(&temp.store, EnvSource::Isolated(&env_file))
                .map(|config| config.starrail_uid.unwrap())
        };
        assert_eq!(uid().unwrap(), "100000002", ".env 不存在时使用已保存的角色");

        std::fs::write(&env_file, "STARRAIL_UID=100000009").unwrap();
        assert_eq!(uid().unwrap(), "100000009");

        std::fs::write(&env_file, "MYS_COOKIE=ltuid=1; ltoken=top-secret").unwrap();
        let err = uid().unwrap_err();
        assert_eq!(err.code(), "ENV_FILE");
        assert!(!err.to_string().contains("top-secret"));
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
        let vars = dotenvy::from_read_iter(include_bytes!("../../../.env.example").as_slice())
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

    #[test]
    fn added_cookie_field_replaces_the_stale_one() {
        let cookie = Cookie::new("a=1; token=stale; my_token=keep;token = older;b=x==");
        let updated = cookie.with("token", "fresh=");
        assert_eq!(updated.expose(), "a=1; my_token=keep; b=x==; token=fresh=");
        assert_eq!(cookie.get("token"), Some("stale"), "不改动原来的 Cookie");
        assert_eq!(Cookie::new("").with("a", "1").expose(), "a=1");
        assert_eq!(format!("{updated:?}"), "Cookie(***)");
    }
}
