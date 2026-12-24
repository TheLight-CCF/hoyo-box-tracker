//! 一次同步的联网部分：读取登录配置、备齐设备指纹、拉取并转换为标准快照。
//!
//! 只应在用户手动触发同步时调用。本模块不会重试，也不读写数据库；冷却由调用方负责。

use std::path::Path;

use thiserror::Error;

use crate::{
    auth::{AuthError, MhyAuth},
    config::{AppConfig, ConfigError},
    engine::{convert_genshin, convert_starrail},
    fetcher::{FetchError, MysClient},
    models::{AccountSnapshot, Game},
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
}

impl SyncError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Config(err) => err.code(),
            Self::Auth(err) => err.code(),
            Self::Fetch(err) => err.code(),
            Self::NoGameRole(_) => "NO_GAME_ROLE",
        }
    }

    /// 米游社原始返回码（仅业务错误具备）。
    pub fn retcode(&self) -> Option<i64> {
        match self {
            Self::Auth(err) => err.retcode(),
            Self::Fetch(err) => err.retcode(),
            Self::Config(_) | Self::NoGameRole(_) => None,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::store_tests::{TempStore, account};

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
}
