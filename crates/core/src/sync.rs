//! 一次同步的联网部分：读取登录配置、备齐所需的凭证、拉取并转换为标准快照或抽卡记录。
//!
//! 只应在用户手动触发同步时调用。本模块不会重试，也不读写数据库；冷却由调用方负责。

use std::{collections::HashMap, path::Path};

use thiserror::Error;

use crate::{
    auth::{AuthError, MhyAuth},
    config::{AppConfig, ConfigError},
    engine::{convert_genshin, convert_starrail},
    fetcher::{FetchError, MysClient, fetch_gacha_logs},
    models::{AccountSnapshot, GachaRecord, Game},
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

/// 同步抽卡记录所用的游戏角色 UID，不联网。
///
/// 换取访问凭证需要扫码登录保存的 stoken。`.env` 中的 Cookie 不含它，也不能与已保存的账号混用，
/// 因此设置了 `MYS_COOKIE` 时视为缺少 stoken。
pub fn gacha_uid(auth: &MhyAuth, env_file: &Path, game: Game) -> Result<String, SyncError> {
    let config = AppConfig::load(auth.store(), env_file)?;
    if !config.account.as_ref().is_some_and(|it| it.has_stoken) {
        return Err(AuthError::NoStoken.into());
    }
    let uid = config.uid(game).ok_or(SyncError::NoGameRole(game))?;
    Ok(uid.to_owned())
}

/// 拉取比 `latest_ids` 更新的抽卡记录，见 [`fetch_gacha_logs`]。
pub async fn fetch_gacha(
    auth: &MhyAuth,
    game: Game,
    uid: &str,
    latest_ids: &HashMap<String, String>,
) -> Result<Vec<GachaRecord>, SyncError> {
    // 今后增加其他凭证来源时，只需要改变这一步。
    let authkey = auth.gen_gacha_authkey(game, uid).await?;
    Ok(fetch_gacha_logs(&authkey, game, latest_ids).await?)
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
