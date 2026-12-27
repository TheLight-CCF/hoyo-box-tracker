//! 一次同步的联网部分：读取登录配置、备齐所需的凭证、拉取并转换为标准快照或抽卡记录。
//!
//! 只应在用户手动触发同步时调用。本模块不会重试，也不读写数据库；冷却由调用方负责。

use std::{future::Future, path::Path};

use thiserror::Error;

use crate::{
    auth::{AuthError, MhyAuth},
    config::{AppConfig, AuthStatus, ConfigError, Cookie, EnvSource},
    engine::{convert_genshin, convert_starrail},
    fetcher::{
        FetchError, FetchedFiveStars, FetchedGacha, GameRole, MysClient, fetch_gacha_logs,
        fetch_starrail_five_star_summaries,
    },
    gacha_cache::{GachaCacheError, read_gacha_authkey},
    models::{AccountSnapshot, GachaCutoffs, GachaSource, GachaSyncMode, Game},
    now_millis,
};

#[derive(Debug, Error)]
pub enum SyncError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error(transparent)]
    Fetch(#[from] FetchError),
    #[error("没有可用的{0} UID：请确认米游社账号已绑定国服角色，或在 .env 中手动填写")]
    NoGameRole(Game),
    #[error(transparent)]
    GachaCache(#[from] GachaCacheError),
    /// 自动同步抽卡记录时，两种来源都没有成功。错误码见 [`SyncError::code`]。
    #[error("米游社自动同步不可用（{reason}），改读游戏缓存也没有成功：{cache}")]
    GachaFallback {
        reason: String,
        login: Box<SyncError>,
        cache: Box<SyncError>,
    },
}

impl SyncError {
    /// 两种来源都失败时，是用户可以着手解决的那一个的错误码：登录失效时重新扫码即可，其余情况以
    /// 游戏缓存的为准。
    pub fn code(&self) -> &'static str {
        match self {
            Self::Config(err) => err.code(),
            Self::Auth(err) => err.code(),
            Self::Fetch(err) => err.code(),
            Self::NoGameRole(_) => "NO_GAME_ROLE",
            Self::GachaCache(err) => err.code(),
            Self::GachaFallback { login, cache, .. } => fixable(login, cache).code(),
        }
    }

    /// 米游社原始返回码（仅业务错误具备）。
    pub fn retcode(&self) -> Option<i64> {
        match self {
            Self::Auth(err) => err.retcode(),
            Self::Fetch(err) => err.retcode(),
            Self::GachaFallback { login, cache, .. } => fixable(login, cache).retcode(),
            Self::Config(_) | Self::NoGameRole(_) | Self::GachaCache(_) => None,
        }
    }
}

fn fixable<'a>(login: &'a SyncError, cache: &'a SyncError) -> &'a SyncError {
    match login.code() {
        "LOGIN_EXPIRED" | "INVALID_COOKIE" => login,
        _ => cache,
    }
}

/// 以当前登录的账号拉取某款游戏的全部角色。
pub async fn fetch_snapshot(
    auth: &MhyAuth,
    env_file: EnvSource<'_>,
    game: Game,
) -> Result<AccountSnapshot, SyncError> {
    let mut config = AppConfig::for_game(auth.store(), env_file, game)?;
    let uid = config
        .uid(game)
        .ok_or(SyncError::NoGameRole(game))?
        .to_owned();
    auth.ensure_device_fp(&mut config).await?;
    let client = MysClient::new(
        &config.cookie,
        config.device_id.as_deref(),
        config.device_fp.as_deref(),
    )?;

    let fetched_at = || i64::try_from(now_millis()).unwrap_or(i64::MAX);
    Ok(match game {
        Game::Genshin => convert_genshin(&client.fetch_genshin(&uid).await?, &uid, fetched_at())?,
        Game::StarRail => {
            convert_starrail(&client.fetch_starrail(&uid).await?, &uid, fetched_at())?
        }
    })
}

/// 一次抽卡同步取得的数据，格式取决于实际使用的来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GachaFetch {
    /// 逐条的抽卡记录。
    Records {
        source: GachaSource,
        fetched: FetchedGacha,
    },
    /// 米游社统计的五星。
    FiveStars(FetchedFiveStars),
}

impl GachaFetch {
    pub fn source(&self) -> GachaSource {
        match self {
            Self::Records { source, .. } => *source,
            Self::FiveStars(_) => GachaSource::Miyoushe,
        }
    }
}

/// 按 `mode` 选择来源，拉取比 `cutoffs` 更新的抽卡数据。
///
/// 使用登录凭证时，原神由 stoken 换取访问凭证再逐条拉取；星铁的游戏服务器不接受这样换取的凭证，
/// 改为查询米游社统计的五星。
///
/// `log_root` 是游戏存放日志的目录，见 [`default_log_root`](crate::gacha_cache::default_log_root)；
/// 只有用到游戏缓存时才会读取。
pub async fn fetch_gacha(
    auth: &MhyAuth,
    env_file: EnvSource<'_>,
    log_root: Option<&Path>,
    game: Game,
    mode: GachaSyncMode,
    cutoffs: &GachaCutoffs,
) -> Result<GachaFetch, SyncError> {
    let by_login = async {
        match game {
            Game::Genshin => {
                let uid = gacha_uid(auth, env_file, game)?;
                let authkey = auth.gen_gacha_authkey(game, &uid).await?;
                Ok(GachaFetch::Records {
                    source: GachaSource::Stoken,
                    fetched: fetch_gacha_logs(&authkey, game, None, &cutoffs.records).await?,
                })
            }
            Game::StarRail => {
                let (cookie, role) = starrail_login(auth, env_file)?;
                let latest_ids = &cutoffs.five_stars;
                Ok(GachaFetch::FiveStars(
                    fetch_starrail_five_star_summaries(&cookie, &role, latest_ids).await?,
                ))
            }
        }
    };
    let by_cache = async {
        // 已登录并绑定了角色时，缓存必须属于同一个角色。
        let status = AuthStatus::load_from(auth.store(), env_file)?;
        let role = status.role(game);
        let log_root = log_root.ok_or(GachaCacheError::CacheNotFound(game))?;
        let mut authkey = read_gacha_authkey(log_root, game)?;
        if let Some(role) = role.filter(|_| authkey.region.is_empty()) {
            authkey.region.clone_from(&role.region);
        }
        let uid = role.map(|role| role.game_uid.as_str());
        Ok(GachaFetch::Records {
            source: GachaSource::Cache,
            fetched: fetch_gacha_logs(&authkey, game, uid, &cutoffs.records).await?,
        })
    };
    fetch_by_mode(game, mode, by_login, by_cache).await
}

/// 两个 `Future` 只有在轮到时才会执行。
async fn fetch_by_mode(
    game: Game,
    mode: GachaSyncMode,
    by_login: impl Future<Output = Result<GachaFetch, SyncError>>,
    by_cache: impl Future<Output = Result<GachaFetch, SyncError>>,
) -> Result<GachaFetch, SyncError> {
    if mode == GachaSyncMode::Cache {
        return by_cache.await;
    }
    let err = match by_login.await {
        Ok(fetched) => return Ok(fetched),
        Err(err) => err,
    };
    let Some(reason) = fallback_reason(game, &err).filter(|_| mode == GachaSyncMode::Auto) else {
        return Err(err);
    };
    tracing::info!(
        game = game.as_str(),
        code = err.code(),
        "无法用登录凭证同步抽卡记录，改读游戏缓存：{err}"
    );
    by_cache.await.map_err(|cache| SyncError::GachaFallback {
        reason,
        login: Box::new(err),
        cache: Box::new(cache),
    })
}

/// 换一种来源就可能解决的错误，返回简短的原因。
///
/// 触发频率限制或网络不通时返回 `None`：换来源没有用，只会发出更多请求。
fn fallback_reason(game: Game, err: &SyncError) -> Option<String> {
    let reason = match err.code() {
        "NOT_LOGGED_IN" => Some("尚未扫码登录"),
        "NO_STOKEN" => Some("缺少扫码登录的凭证"),
        "NO_GAME_ROLE" => Some("登录的账号没有绑定这个游戏角色"),
        "AUTHKEY_EXPIRED" => Some("游戏服务器不接受由登录凭证换取的授权"),
        "SIGNATURE_REJECTED" => Some("请求签名被拒绝"),
        _ => None,
    };
    match (reason, game, err) {
        (Some(reason), ..) => Some(reason.to_owned()),
        (None, Game::StarRail, SyncError::Fetch(err)) => miyoushe_failure(err),
        _ => None,
    }
}

/// 米游社一方的故障及其原因。星铁的游戏缓存使用另外的服务器与凭证，不受它影响。
fn miyoushe_failure(err: &FetchError) -> Option<String> {
    let (reason, retcode, message) = match err {
        FetchError::LoginExpired { retcode, message } => ("登录状态已失效", retcode, message),
        FetchError::VerificationRequired { retcode, message } => {
            ("触发了人机验证", retcode, message)
        }
        FetchError::DataNotAccessible { retcode, message } => {
            ("无权查看这个 UID", retcode, message)
        }
        FetchError::Api { retcode, message } => ("米游社返回错误", retcode, message),
        // 同样表示请求过于频繁。
        FetchError::HttpStatus(429) => return None,
        FetchError::InvalidCookie(_)
        | FetchError::InvalidResponse(_)
        | FetchError::HttpStatus(_) => return Some(err.to_string()),
        _ => return None,
    };
    Some(format!("{reason}，retcode {retcode}：{message}"))
}

/// 查询星铁五星统计所用的 Cookie 与游戏角色，不联网。
///
/// 它不需要 stoken，因此 `.env` 中的 Cookie 同样可用，只是须同时填写 UID。
fn starrail_login(
    auth: &MhyAuth,
    env_file: EnvSource<'_>,
) -> Result<(Cookie, GameRole), SyncError> {
    let config = AppConfig::for_game(auth.store(), env_file, Game::StarRail)?;
    let role = config.role(Game::StarRail);
    let role = role.ok_or(SyncError::NoGameRole(Game::StarRail))?;
    Ok((config.cookie, role))
}

/// 用 stoken 同步抽卡记录时的游戏角色 UID，不联网。
///
/// 换取访问凭证需要扫码登录保存的 stoken。`.env` 中的 Cookie 不含它，也不能与已保存的账号混用，
/// 因此设置了 `MYS_COOKIE` 时视为缺少 stoken。
fn gacha_uid(auth: &MhyAuth, env_file: EnvSource<'_>, game: Game) -> Result<String, SyncError> {
    let config = AppConfig::for_game(auth.store(), env_file, game)?;
    if !config.account.as_ref().is_some_and(|it| it.has_stoken) {
        return Err(AuthError::NoStoken.into());
    }
    let uid = config.uid(game).ok_or(SyncError::NoGameRole(game))?;
    Ok(uid.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        auth::store_tests::{TempStore, account},
        gacha_cache::tests::FakeGame,
    };

    async fn failure(temp: &TempStore, game: Game) -> SyncError {
        let auth = MhyAuth::new(crate::auth::CredentialStore::new(temp.path())).unwrap();
        fetch_snapshot(
            &auth,
            EnvSource::Isolated(&temp.path().with_file_name(".env")),
            game,
        )
        .await
        .unwrap_err()
    }

    /// 缺少登录或角色时应当在联网之前就报错。
    #[tokio::test]
    async fn missing_login_or_role_is_reported_before_any_request() {
        let temp = TempStore::new();
        let err = failure(&temp, Game::Genshin).await;
        assert_eq!((err.code(), err.retcode()), ("NOT_LOGGED_IN", None));

        let mut only_genshin = account("1");
        only_genshin.game_roles.truncate(2);
        temp.write_accounts(&[only_genshin]);
        let err = failure(&temp, Game::StarRail).await;
        assert_eq!((err.code(), err.retcode()), ("NO_GAME_ROLE", None));
        assert!(err.to_string().contains("星穹铁道"), "{err}");
    }

    fn fetched(source: GachaSource) -> GachaFetch {
        match source {
            GachaSource::Miyoushe => GachaFetch::FiveStars(FetchedFiveStars::default()),
            source => GachaFetch::Records {
                source,
                fetched: FetchedGacha::default(),
            },
        }
    }

    fn api_error(retcode: i64) -> SyncError {
        FetchError::Api {
            retcode,
            message: "m".to_owned(),
        }
        .into()
    }

    /// 用登录凭证同步时可能出现的错误，以及原神、星铁各自是否改读游戏缓存。
    fn login_failures() -> Vec<(SyncError, bool, bool)> {
        use FetchError as E;
        let (retcode, message) = (-1, String::new);
        vec![
            (ConfigError::NotLoggedIn.into(), true, true),
            (AuthError::NoStoken.into(), true, true),
            (AuthError::RoleNotFound(Game::StarRail).into(), true, true),
            (SyncError::NoGameRole(Game::StarRail), true, true),
            (
                E::AuthKeyExpired {
                    retcode,
                    message: message(),
                }
                .into(),
                true,
                true,
            ),
            (
                E::SignatureRejected {
                    retcode,
                    message: message(),
                }
                .into(),
                true,
                true,
            ),
            // 星铁的两种来源互相独立，米游社一方的故障都可以改读游戏缓存。
            (E::InvalidCookie("").into(), false, true),
            (
                E::LoginExpired {
                    retcode,
                    message: message(),
                }
                .into(),
                false,
                true,
            ),
            (
                E::VerificationRequired {
                    retcode,
                    message: message(),
                }
                .into(),
                false,
                true,
            ),
            (
                E::DataNotAccessible {
                    retcode,
                    message: message(),
                }
                .into(),
                false,
                true,
            ),
            (api_error(-1), false, true),
            (E::InvalidResponse(message()).into(), false, true),
            (E::HttpStatus(502).into(), false, true),
            // 换来源没有用，或两种来源都会遇到。
            (E::HttpStatus(429).into(), false, false),
            (
                E::RateLimited {
                    retcode,
                    message: message(),
                }
                .into(),
                false,
                false,
            ),
            (E::Network(message()).into(), false, false),
            (E::InvalidUid("").into(), false, false),
            (ConfigError::Malformed.into(), false, false),
        ]
    }

    #[tokio::test]
    async fn auto_mode_falls_back_only_when_another_source_can_help() {
        for game in Game::ALL {
            for (err, genshin, starrail) in login_failures() {
                let falls_back = match game {
                    Game::Genshin => genshin,
                    Game::StarRail => starrail,
                };
                let code = err.code();
                let by_cache = async {
                    assert!(falls_back, "{game} {code} 不应再读取游戏缓存");
                    Ok(fetched(GachaSource::Cache))
                };
                let by_login = async { Err(err) };
                match fetch_by_mode(game, GachaSyncMode::Auto, by_login, by_cache).await {
                    Ok(result) => assert_eq!(result.source(), GachaSource::Cache),
                    Err(err) => assert_eq!((err.code(), falls_back), (code, false), "{game}"),
                }
            }
        }
    }

    #[tokio::test]
    async fn sources_are_tried_according_to_the_mode() {
        let unused = || async { panic!("不应使用这种来源") };
        for (game, source) in [
            (Game::Genshin, GachaSource::Stoken),
            (Game::StarRail, GachaSource::Miyoushe),
        ] {
            for mode in [GachaSyncMode::Auto, GachaSyncMode::Stoken] {
                let by_login = async { Ok(fetched(source)) };
                let result = fetch_by_mode(game, mode, by_login, unused()).await.unwrap();
                assert_eq!((result.source(), result), (source, fetched(source)));
            }
            let by_cache = async { Ok(fetched(GachaSource::Cache)) };
            let result = fetch_by_mode(game, GachaSyncMode::Cache, unused(), by_cache).await;
            assert_eq!(result.unwrap(), fetched(GachaSource::Cache));

            let by_login = async { Err(SyncError::NoGameRole(game)) };
            let result = fetch_by_mode(game, GachaSyncMode::Stoken, by_login, unused()).await;
            assert_eq!(result.unwrap_err().code(), "NO_GAME_ROLE");
        }
    }

    async fn failed_fallback(login: SyncError, cache: SyncError) -> SyncError {
        let (by_login, by_cache) = (async { Err(login) }, async { Err(cache) });
        fetch_by_mode(Game::StarRail, GachaSyncMode::Auto, by_login, by_cache)
            .await
            .unwrap_err()
    }

    #[tokio::test]
    async fn failed_fallback_explains_both_sources() {
        let no_url = || GachaCacheError::UrlNotFound(Game::StarRail).into();
        let err = failed_fallback(ConfigError::NotLoggedIn.into(), no_url()).await;
        assert_eq!((err.code(), err.retcode()), ("GACHA_URL_NOT_FOUND", None));
        let message = err.to_string();
        for part in ["尚未扫码登录", "游戏缓存", "跃迁 → 历史记录"] {
            assert!(message.contains(part), "{message}");
        }

        let err = failed_fallback(ConfigError::NotLoggedIn.into(), api_error(-9)).await;
        assert_eq!((err.code(), err.retcode()), ("API_ERROR", Some(-9)));

        // 米游社返回的错误带有返回码，便于排查。
        let err = failed_fallback(api_error(-502), no_url()).await;
        assert_eq!((err.code(), err.retcode()), ("GACHA_URL_NOT_FOUND", None));
        let message = err.to_string();
        let expected = "米游社自动同步不可用（米游社返回错误，retcode -502：m），改读游戏缓存";
        assert!(message.starts_with(expected), "{message}");
    }

    /// 前端依据错误码提供「扫码登录」，它比启动游戏更简单。
    #[tokio::test]
    async fn expired_login_stays_visible_when_the_cache_fails_too() {
        let (retcode, message) = (-100, "登录失效".to_owned());
        let expired = FetchError::LoginExpired { retcode, message };
        let no_cache = GachaCacheError::CacheNotFound(Game::StarRail);
        let err = failed_fallback(expired.into(), no_cache.into()).await;
        assert_eq!((err.code(), err.retcode()), ("LOGIN_EXPIRED", Some(-100)));
        let message = err.to_string();
        for part in ["登录状态已失效", "没有找到星穹铁道的游戏缓存"] {
            assert!(message.contains(part), "{message}");
        }

        let no_cache = GachaCacheError::CacheNotFound(Game::StarRail);
        let err = failed_fallback(FetchError::InvalidCookie("").into(), no_cache.into()).await;
        assert_eq!(err.code(), "INVALID_COOKIE");
    }

    /// 日志目录是临时的，因此不会接触真实的游戏缓存，也就不会联网。
    #[tokio::test]
    async fn missing_cache_is_reported_in_every_login_state() {
        let temp = TempStore::new();
        let auth = MhyAuth::new(crate::auth::CredentialStore::new(temp.path())).unwrap();
        let env_file = temp.path().with_file_name(".env");
        let fake = FakeGame::new(Game::Genshin);
        let log_root = fake.log_root();
        let code = async |mode, log_root| {
            let cutoffs = GachaCutoffs::default();
            fetch_gacha(
                &auth,
                EnvSource::Isolated(&env_file),
                log_root,
                Game::Genshin,
                mode,
                &cutoffs,
            )
            .await
            .unwrap_err()
            .code()
        };
        for log_root in [Some(log_root.as_path()), None] {
            assert_eq!(
                code(GachaSyncMode::Auto, log_root).await,
                "GAME_CACHE_NOT_FOUND"
            );
        }
        let log_root = Some(log_root.as_path());
        assert_eq!(code(GachaSyncMode::Stoken, log_root).await, "NOT_LOGGED_IN");

        temp.write_accounts(&[account("1")]);
        std::fs::write(&env_file, "MYS_COOKIE='ltuid=9; ltoken=x'").unwrap();
        assert_eq!(
            code(GachaSyncMode::Cache, log_root).await,
            "GAME_CACHE_NOT_FOUND"
        );
    }

    #[test]
    fn game_configs_pair_each_cookie_with_its_own_role() {
        let temp = TempStore::new();
        let auth = MhyAuth::new(crate::auth::CredentialStore::new(temp.path())).unwrap();
        let path = temp.path().with_file_name(".env");
        let source = EnvSource::Isolated(&path);
        let mut other = account("2");
        other.game_roles[1].game_uid = "500000009".into();
        other.game_roles[2].game_uid = "100000009".into();
        temp.write_accounts(&[account("1"), other]);
        auth.store().switch_game_account(Game::Genshin, "2").unwrap();
        let config = AppConfig::for_game(auth.store(), source, Game::Genshin).unwrap();
        assert_eq!(config.cookie.get("account_id_v2"), Some("2"));
        assert_eq!(config.device_account.as_deref(), Some("2"));
        assert_eq!(gacha_uid(&auth, source, Game::Genshin).unwrap(), "500000009");
        let (cookie, role) = starrail_login(&auth, source).unwrap();
        assert_eq!(cookie.get("account_id_v2"), Some("1"));
        assert_eq!(role.game_uid, "100000002");
        auth.store().switch_game_account(Game::StarRail, "2").unwrap();
        let (cookie, role) = starrail_login(&auth, source).unwrap();
        assert_eq!(cookie.get("account_id_v2"), Some("2"));
        assert_eq!(role.game_uid, "100000009");
    }

    #[test]
    fn gacha_requires_the_saved_stoken_and_never_mixes_with_env_cookie() {
        let temp = TempStore::new();
        let auth = MhyAuth::new(crate::auth::CredentialStore::new(temp.path())).unwrap();
        let env_file = temp.path().with_file_name(".env");
        let uid = |game| gacha_uid(&auth, EnvSource::Isolated(&env_file), game);
        let code = |game| uid(game).unwrap_err().code();
        assert_eq!(code(Game::Genshin), "NOT_LOGGED_IN");

        temp.write_accounts(&[account("1")]);
        assert_eq!(uid(Game::Genshin).unwrap(), "500000001");

        let mut limited = account("1");
        limited.game_roles.truncate(2);
        temp.write_accounts(&[limited.clone()]);
        assert_eq!(code(Game::StarRail), "NO_GAME_ROLE");

        limited.stoken.clear();
        temp.write_accounts(&[limited]);
        assert_eq!(code(Game::Genshin), "NO_STOKEN");

        // 手动指定了 Cookie 时，不能改用已保存账号的 stoken。
        temp.write_accounts(&[account("1")]);
        let env = "MYS_COOKIE='ltuid=9; ltoken=x'\nGENSHIN_UID=500000001";
        std::fs::write(&env_file, env).unwrap();
        assert_eq!(code(Game::Genshin), "NO_STOKEN");
    }

    #[test]
    fn starrail_accepts_both_kinds_of_login_without_a_stoken() {
        let temp = TempStore::new();
        let auth = MhyAuth::new(crate::auth::CredentialStore::new(temp.path())).unwrap();
        let env_file = temp.path().with_file_name(".env");
        let login = || {
            starrail_login(&auth, EnvSource::Isolated(&env_file))
                .map(|(cookie, role)| {
                    let cookie_token = cookie.get("cookie_token").map(str::to_owned);
                    (cookie_token.unwrap_or_default(), role.game_uid, role.region)
                })
                .map_err(|err| err.code())
        };
        let expected = |cookie: &str, uid: &str, region: &str| {
            Ok((cookie.to_owned(), uid.to_owned(), region.to_owned()))
        };
        assert_eq!(login(), Err("NOT_LOGGED_IN"));

        let mut saved = account("1");
        saved.stoken.clear();
        saved.game_roles[2].region = "prod_gf_cn".to_owned();
        temp.write_accounts(&[saved]);
        let cookie = "v2_SECRET-cookie";
        assert_eq!(login(), expected(cookie, "100000002", "prod_gf_cn"));

        // UID 不属于已保存的账号时区服未知，由 UID 得知。
        std::fs::write(&env_file, "STARRAIL_UID=500000009").unwrap();
        assert_eq!(login(), expected(cookie, "500000009", ""));

        // 手动指定了 Cookie 时，不能与已保存账号的角色混用。
        let env = "MYS_COOKIE='account_id=9; cookie_token=manual'";
        std::fs::write(&env_file, env).unwrap();
        assert_eq!(login(), Err("NO_GAME_ROLE"));
        std::fs::write(&env_file, format!("{env}\nSTARRAIL_UID=100000009")).unwrap();
        assert_eq!(login(), expected("manual", "100000009", ""));
    }
}
