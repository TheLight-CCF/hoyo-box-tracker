//! 由 `tauri::State` 管理的全局状态。

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use hoyo_box_core::{
    auth::{AuthError, CredentialStore, DEFAULT_CREDENTIALS_PATH, MhyAuth, QrLoginSession},
    avatars::{AvatarCache, DEFAULT_AVATAR_DIR},
    config::{AuthStatus, ConfigError, EnvSource},
    db::{DEFAULT_DB_PATH, Database, DbError},
    models::{AccountSnapshot, GachaCutoffs, GachaSyncMode, Game},
    paths::RunMode,
    sync::{GachaFetch, SyncError, fetch_gacha, fetch_snapshot},
};

use crate::{cooldown::CooldownLock, error::CommandResult};

pub struct AppState {
    pub settings: crate::settings::Settings,
    pub auth: MhyAuth,
    /// 同步可并行，切号和登录写入期间独占，双游同步全程保留选择。
    pub selection: tauri::async_runtime::RwLock<()>,
    pub avatars: AvatarCache,
    /// 角色同步的冷却。
    pub cooldown: CooldownLock,
    /// 抽卡记录同步的冷却，与角色同步互不影响。
    pub gacha_cooldown: CooldownLock,
    /// 未绑定角色时，只展示本次运行中由该账号主动同步的缓存记录。
    gacha_uids: Mutex<HashMap<(&'static str, String), String>>,
    env_file: PathBuf,
    isolated: bool,
    /// 游戏存放日志的目录，从中找到游戏的网页缓存。
    game_log_root: Option<PathBuf>,
    db_path: PathBuf,
    /// 首次使用时才打开。这样即使数据库损坏，窗口也能启动并把错误展示给用户。
    db: Mutex<Option<Database>>,
    /// 进行中的扫码登录，同一时间最多一个。
    qr_login: Mutex<Option<Arc<QrLoginSession>>>,
}

impl AppState {
    /// `root` 是 `data/` 与 `.env` 所在的目录，见 [`hoyo_box_core::paths::app_root`]。
    ///
    /// `game_log_root` 见 [`hoyo_box_core::gacha_cache::default_log_root`]。它必须由调用方指定，
    /// 以免测试读取到本机真实的游戏缓存并因此联网。
    pub fn new(root: &Path, mode: RunMode, game_log_root: Option<PathBuf>) -> Result<Self, AuthError> {
        let store = CredentialStore::new(root.join(DEFAULT_CREDENTIALS_PATH));
        Ok(Self {
            settings: crate::settings::Settings::new(root, mode),
            auth: MhyAuth::new(store)?,
            selection: Default::default(),
            avatars: AvatarCache::new(root.join(DEFAULT_AVATAR_DIR))?,
            cooldown: CooldownLock::default(),
            gacha_cooldown: CooldownLock::default(),
            gacha_uids: Mutex::default(),
            env_file: root.join(".env"),
            isolated: false,
            game_log_root,
            db_path: root.join(DEFAULT_DB_PATH),
            db: Mutex::default(),
            qr_login: Mutex::default(),
        })
    }

    #[cfg(test)]
    pub fn isolated(root: &Path) -> Result<Self, AuthError> {
        let mut state = Self::new(root, RunMode::Development, Some(root.join("game-logs")))?;
        state.isolated = true;
        Ok(state)
    }

    fn env_source(&self) -> EnvSource<'_> {
        if self.isolated {
            EnvSource::Isolated(&self.env_file)
        } else {
            EnvSource::Process(&self.env_file)
        }
    }

    pub fn auth_status(&self) -> Result<AuthStatus, ConfigError> {
        AuthStatus::load_from(self.auth.store(), self.env_source())
    }

    /// 联网拉取某款游戏的全部角色。调用前须取得 [`CooldownLock::acquire`] 的许可。
    pub async fn fetch(&self, game: Game) -> Result<AccountSnapshot, SyncError> {
        fetch_snapshot(&self.auth, self.env_source(), game).await
    }

    /// 联网拉取某款游戏的新抽卡记录。调用前须取得 `gacha_cooldown` 的许可。
    pub async fn fetch_gacha(
        &self,
        game: Game,
        mode: GachaSyncMode,
        cutoffs: GachaCutoffs,
    ) -> Result<GachaFetch, SyncError> {
        let log_root = self.game_log_root.as_deref();
        fetch_gacha(
            &self.auth,
            self.env_source(),
            log_root,
            game,
            mode,
            &cutoffs,
        )
        .await
    }

    pub fn with_db<T, E: From<DbError>>(
        &self,
        operation: impl FnOnce(&mut Database) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut db = lock(&self.db);
        let db = match &mut *db {
            Some(db) => db,
            empty => empty.insert(Database::open(&self.db_path)?),
        };
        operation(db)
    }

    /// Tauri 不保证程序关闭时释放全局状态，测试须先关闭数据库才能删除临时目录。
    #[cfg(test)]
    pub fn close_db(&self) {
        lock(&self.db).take();
    }

    /// 本地最新的快照；从未同步过时返回 `None`。
    pub fn latest_snapshot(&self, game: Game) -> CommandResult<Option<AccountSnapshot>> {
        let auth = self.auth_status()?;
        self.with_db(|db| match local_uid(db, &auth, game)? {
            Some(uid) => Ok(db.latest_snapshot(game, &uid)?),
            None => Ok(None),
        })
    }

    /// 开始新的扫码登录，取代尚未完成的上一次。
    pub fn begin_qr_login(&self, session: QrLoginSession) -> Result<(), AuthError> {
        let mut current = lock(&self.qr_login);
        self.auth.check_qr_login(&session)?;
        *current = Some(Arc::new(session));
        Ok(())
    }

    /// 进行中的扫码登录；票据不符时返回 `None`。
    pub fn qr_login(&self, ticket: &str) -> Option<Arc<QrLoginSession>> {
        lock(&self.qr_login)
            .as_ref()
            .filter(|session| session.ticket() == ticket)
            .cloned()
    }

    /// 旧弹窗迟到的取消不能影响新会话。退出登录时连尚未取得票据的会话也作废。
    pub fn cancel_qr_login(&self, ticket: Option<&str>) {
        let mut current = lock(&self.qr_login);
        if let Some(ticket) = ticket {
            let Some(session) = current.as_deref().filter(|s| s.ticket() == ticket) else {
                return;
            };
            self.auth.cancel_qr_login(Some(session));
        } else {
            self.auth.cancel_qr_login(None);
        }
        *current = None;
    }
}

/// 查询本地数据时对应的 UID，没有时返回 `None`。
///
/// 已登录时是当前账号绑定的角色；未登录时是最近同步过的账号，因此退出登录后仍可查看已有数据。
pub fn local_uid(db: &Database, auth: &AuthStatus, game: Game) -> Result<Option<String>, DbError> {
    if auth.logged_in {
        Ok(auth.uid(game).map(str::to_owned))
    } else {
        db.last_synced_uid(game)
    }
}

/// 扫码账号用通行证 UID，手动 Cookie 用游戏 UID，未登录的缓存同步共用空键。
pub fn cooldown_uid(auth: &AuthStatus, game: Game) -> &str {
    auth.active_by_game
        .get(game.as_str())
        .map(String::as_str)
        .or_else(|| auth.account.as_ref().map(|a| a.uid.as_str()))
        .or_else(|| auth.uid(game))
        .unwrap_or_default()
}

impl AppState {
    pub fn remember_gacha_uid(&self, auth: &AuthStatus, game: Game, uid: String) {
        if auth.logged_in && auth.uid(game).is_none() {
            lock(&self.gacha_uids).insert((game.as_str(), cooldown_uid(auth, game).to_owned()), uid);
        }
    }

    pub fn local_gacha_uid(
        &self,
        db: &Database,
        auth: &AuthStatus,
        game: Game,
    ) -> Result<Option<String>, DbError> {
        match auth.uid(game) {
            Some(uid) => Ok(Some(uid.to_owned())),
            None if auth.logged_in => {
                let key = (game.as_str(), cooldown_uid(auth, game).to_owned());
                Ok(lock(&self.gacha_uids).get(&key).cloned())
            }
            None => db.last_gacha_uid(game),
        }
    }
}

/// 获取锁。持锁期间的 panic 不会留下不一致的状态，因此忽略锁中毒。
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
