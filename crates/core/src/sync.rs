//! 一次同步的联网部分：读取登录配置、备齐所需的凭证、拉取并转换为标准快照或抽卡记录。
//!
//! 只应在用户手动触发同步时调用。本模块不会重试，也不读写数据库；冷却由调用方负责。

use std::{future::Future, path::Path};

use thiserror::Error;

use crate::{
    auth::{AuthError, MhyAuth},
    config::{AppConfig, AuthStatus, ConfigError},
    engine::{convert_genshin, convert_starrail},
    fetcher::{FetchError, FetchedGacha, MysClient, fetch_gacha_logs},
    gacha_cache::{GachaCacheError, read_gacha_authkey},
    models::{AccountSnapshot, GachaSource, GachaSyncMode, Game, LatestGachaIds},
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
    /// 自动同步抽卡记录时，两种来源都没有成功。错误码以游戏缓存的为准，它是用户可以着手解决的。
    #[error("米游社自动同步不可用（{reason}），改读游戏缓存也没有成功：{cache}")]
    GachaFallback {
        reason: &'static str,
        cache: Box<SyncError>,
    },
}

impl SyncError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Config(err) => err.code(),
            Self::Auth(err) => err.code(),
            Self::Fetch(err) => err.code(),
            Self::NoGameRole(_) => "NO_GAME_ROLE",
            Self::GachaCache(err) => err.code(),
            Self::GachaFallback { cache, .. } => cache.code(),
        }
    }

    /// 米游社原始返回码（仅业务错误具备）。
    pub fn retcode(&self) -> Option<i64> {
        match self {
            Self::Auth(err) => err.retcode(),
            Self::Fetch(err) => err.retcode(),
            Self::GachaFallback { cache, .. } => cache.retcode(),
            Self::Config(_) | Self::NoGameRole(_) | Self::GachaCache(_) => None,
        }
    }
}

/// 以当前登录的账号拉取某款游戏的全部角色。
pub async fn fetch_snapshot(
    auth: &MhyAuth,
    env_file: &Path,
    game: Game,
) -> Result<AccountSnapshot, SyncError> {
    let mut config = AppConfig::load(auth.store(), env_file)?;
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

/// 按 `mode` 取得访问凭证，拉取比 `latest_ids` 更新的抽卡记录，返回实际使用的来源。
///
/// `log_root` 是游戏存放日志的目录，见 [`default_log_root`](crate::gacha_cache::default_log_root)；
/// 只有用到游戏缓存时才会读取。
pub async fn fetch_gacha(
    auth: &MhyAuth,
    env_file: &Path,
    log_root: Option<&Path>,
    game: Game,
    mode: GachaSyncMode,
    latest_ids: &LatestGachaIds,
) -> Result<(GachaSource, FetchedGacha), SyncError> {
    let by_stoken = async {
        let uid = gacha_uid(auth, env_file, game)?;
        let authkey = auth.gen_gacha_authkey(game, &uid).await?;
        Ok(fetch_gacha_logs(&authkey, game, None, latest_ids).await?)
    };
    let by_cache = async {
        // 已登录并绑定了角色时，缓存必须属于同一个角色。
        let status = AuthStatus::load(auth.store(), env_file)?;
        let role = status.role(game);
        let log_root = log_root.ok_or(GachaCacheError::CacheNotFound(game))?;
        let mut authkey = read_gacha_authkey(log_root, game)?;
        if let Some(role) = role.filter(|_| authkey.region.is_empty()) {
            authkey.region.clone_from(&role.region);
        }
        let uid = role.map(|role| role.game_uid.as_str());
        Ok(fetch_gacha_logs(&authkey, game, uid, latest_ids).await?)
    };
    fetch_by_mode(mode, by_stoken, by_cache).await
}

/// 两个 `Future` 只有在轮到时才会执行。
async fn fetch_by_mode(
    mode: GachaSyncMode,
    by_stoken: impl Future<Output = Result<FetchedGacha, SyncError>>,
    by_cache: impl Future<Output = Result<FetchedGacha, SyncError>>,
) -> Result<(GachaSource, FetchedGacha), SyncError> {
    if mode == GachaSyncMode::Cache {
        return Ok((GachaSource::Cache, by_cache.await?));
    }
    let err = match by_stoken.await {
        Ok(fetched) => return Ok((GachaSource::Stoken, fetched)),
        Err(err) => err,
    };
    let Some(reason) = fallback_reason(&err).filter(|_| mode == GachaSyncMode::Auto) else {
        return Err(err);
    };
    tracing::info!(
        code = err.code(),
        "无法用 stoken 同步抽卡记录，改读游戏缓存"
    );
    match by_cache.await {
        Ok(fetched) => Ok((GachaSource::Cache, fetched)),
        Err(cache) => Err(SyncError::GachaFallback {
            reason,
            cache: Box::new(cache),
        }),
    }
}

/// 换一种凭证来源就可能解决的错误，返回简短的原因。
///
/// 触发频率限制或网络不通时返回 `None`：换来源没有用，只会发出更多请求。
fn fallback_reason(err: &SyncError) -> Option<&'static str> {
    match err.code() {
        "NOT_LOGGED_IN" => Some("尚未扫码登录"),
        "NO_STOKEN" => Some("缺少扫码登录的凭证"),
        "NO_GAME_ROLE" => Some("登录的账号没有绑定这个游戏角色"),
        "AUTHKEY_EXPIRED" => Some("游戏服务器不接受由登录凭证换取的授权"),
        "SIGNATURE_REJECTED" => Some("请求签名被拒绝"),
        _ => None,
    }
}

/// 用 stoken 同步抽卡记录时的游戏角色 UID，不联网。
///
/// 换取访问凭证需要扫码登录保存的 stoken。`.env` 中的 Cookie 不含它，也不能与已保存的账号混用，
/// 因此设置了 `MYS_COOKIE` 时视为缺少 stoken。
fn gacha_uid(auth: &MhyAuth, env_file: &Path, game: Game) -> Result<String, SyncError> {
    let config = AppConfig::load(auth.store(), env_file)?;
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
        fetch_snapshot(&auth, &temp.path().with_file_name(".env"), game)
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

    fn fetched(uid: &str) -> FetchedGacha {
        FetchedGacha {
            uid: Some(uid.to_owned()),
            records: Vec::new(),
        }
    }

    fn api_error(retcode: i64) -> SyncError {
        FetchError::Api {
            retcode,
            message: "m".to_owned(),
        }
        .into()
    }

    #[tokio::test]
    async fn auto_mode_falls_back_only_when_another_source_can_help() {
        let (retcode, message) = (-1, String::new);
        for (err, falls_back) in [
            (SyncError::Config(ConfigError::NotLoggedIn), true),
            (AuthError::NoStoken.into(), true),
            (AuthError::RoleNotFound(Game::StarRail).into(), true),
            (SyncError::NoGameRole(Game::StarRail), true),
            (
                FetchError::AuthKeyExpired {
                    retcode,
                    message: message(),
                }
                .into(),
                true,
            ),
            (
                FetchError::SignatureRejected {
                    retcode,
                    message: message(),
                }
                .into(),
                true,
            ),
            (
                FetchError::RateLimited {
                    retcode,
                    message: message(),
                }
                .into(),
                false,
            ),
            (FetchError::Network(message()).into(), false),
            (FetchError::HttpStatus(502).into(), false),
            (api_error(-1), false),
        ] {
            let code = err.code();
            let by_cache = async {
                assert!(falls_back, "{code} 不应再读取游戏缓存");
                Ok(fetched("cache"))
            };
            let result = fetch_by_mode(GachaSyncMode::Auto, async { Err(err) }, by_cache).await;
            match result {
                Ok(result) => assert_eq!(result, (GachaSource::Cache, fetched("cache"))),
                Err(err) => assert_eq!((err.code(), falls_back), (code, false)),
            }
        }
    }

    #[tokio::test]
    async fn sources_are_tried_according_to_the_mode() {
        let unused = || async { panic!("不应使用这种来源") };
        for mode in [GachaSyncMode::Auto, GachaSyncMode::Stoken] {
            let result = fetch_by_mode(mode, async { Ok(fetched("s")) }, unused()).await;
            assert_eq!(result.unwrap(), (GachaSource::Stoken, fetched("s")));
        }
        let by_cache = async { Ok(fetched("c")) };
        let result = fetch_by_mode(GachaSyncMode::Cache, unused(), by_cache).await;
        assert_eq!(result.unwrap(), (GachaSource::Cache, fetched("c")));

        let by_stoken = async { Err(AuthError::NoStoken.into()) };
        let result = fetch_by_mode(GachaSyncMode::Stoken, by_stoken, unused()).await;
        assert_eq!(result.unwrap_err().code(), "NO_STOKEN");
    }

    #[tokio::test]
    async fn failed_fallback_explains_both_sources() {
        let by_stoken = async { Err(ConfigError::NotLoggedIn.into()) };
        let by_cache = async { Err(GachaCacheError::UrlNotFound(Game::StarRail).into()) };
        let err = fetch_by_mode(GachaSyncMode::Auto, by_stoken, by_cache)
            .await
            .unwrap_err();
        assert_eq!((err.code(), err.retcode()), ("GACHA_URL_NOT_FOUND", None));
        let message = err.to_string();
        for part in ["尚未扫码登录", "游戏缓存", "跃迁 → 历史记录"] {
            assert!(message.contains(part), "{message}");
        }

        let by_stoken = async { Err(ConfigError::NotLoggedIn.into()) };
        let err = fetch_by_mode(GachaSyncMode::Auto, by_stoken, async { Err(api_error(-9)) })
            .await
            .unwrap_err();
        assert_eq!((err.code(), err.retcode()), ("API_ERROR", Some(-9)));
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
            let ids = LatestGachaIds::new();
            fetch_gacha(&auth, &env_file, log_root, Game::Genshin, mode, &ids)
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
    fn gacha_requires_the_saved_stoken_and_never_mixes_with_env_cookie() {
        let temp = TempStore::new();
        let auth = MhyAuth::new(crate::auth::CredentialStore::new(temp.path())).unwrap();
        let env_file = temp.path().with_file_name(".env");
        let uid = |game| gacha_uid(&auth, &env_file, game);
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
}
