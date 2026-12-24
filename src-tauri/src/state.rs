//! 由 `tauri::State` 管理的全局状态。

use std::{
    env, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use hoyo_box_core::{
    auth::{AuthError, CredentialStore, DEFAULT_CREDENTIALS_PATH, MhyAuth, QrLoginSession},
    avatars::{AvatarCache, DEFAULT_AVATAR_DIR},
    config::{AuthStatus, ConfigError},
    db::{DEFAULT_DB_PATH, Database, DbError},
    models::{AccountSnapshot, Game},
    sync::{SyncError, fetch_snapshot},
};

use crate::{cooldown::CooldownLock, error::CommandResult};

pub struct AppState {
    pub auth: MhyAuth,
    pub avatars: AvatarCache,
    pub cooldown: CooldownLock,
    env_file: PathBuf,
    db_path: PathBuf,
    /// 首次使用时才打开。这样即使数据库损坏，窗口也能启动并把错误展示给用户。
    db: Mutex<Option<Database>>,
    /// 进行中的扫码登录，同一时间最多一个。
    qr_login: Mutex<Option<Arc<QrLoginSession>>>,
}

impl AppState {
    /// `root` 是 `data/` 与 `.env` 所在的目录，见 [`app_root`]。
    pub fn new(root: &Path) -> Result<Self, AuthError> {
        let store = CredentialStore::new(root.join(DEFAULT_CREDENTIALS_PATH));
        Ok(Self {
            auth: MhyAuth::new(store)?,
            avatars: AvatarCache::new(root.join(DEFAULT_AVATAR_DIR))?,
            cooldown: CooldownLock::default(),
            env_file: root.join(".env"),
            db_path: root.join(DEFAULT_DB_PATH),
            db: Mutex::default(),
            qr_login: Mutex::default(),
        })
    }

    pub fn auth_status(&self) -> Result<AuthStatus, ConfigError> {
        AuthStatus::load(self.auth.store(), &self.env_file)
    }

    /// 联网拉取某款游戏的全部角色。调用前须取得 [`CooldownLock::acquire`] 的许可。
    pub async fn fetch(&self, game: Game) -> Result<AccountSnapshot, SyncError> {
        fetch_snapshot(&self.auth, &self.env_file, game).await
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
    pub fn begin_qr_login(&self, session: QrLoginSession) {
        *lock(&self.qr_login) = Some(Arc::new(session));
    }

    /// 进行中的扫码登录；票据不符时返回 `None`。
    pub fn qr_login(&self, ticket: &str) -> Option<Arc<QrLoginSession>> {
        lock(&self.qr_login)
            .as_ref()
            .filter(|session| session.ticket() == ticket)
            .cloned()
    }

    /// 结束扫码登录，之后不能再用该票据查询。不影响期间新开始的登录。
    pub fn end_qr_login(&self, ticket: &str) {
        lock(&self.qr_login).take_if(|session| session.ticket() == ticket);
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

/// 获取锁。持锁期间的 panic 不会留下不一致的状态，因此忽略锁中毒。
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `data/` 与 `.env` 所在的目录。
///
/// 通常就是程序所在的目录，整个文件夹可以随意移动。从源码的 `target/` 中运行时则是项目根目录：
/// 既能与命令行示例共用数据，也避免数据被 `cargo clean` 删除。
pub fn app_root() -> io::Result<PathBuf> {
    Ok(root_of(&env::current_exe()?).to_owned())
}

fn root_of(exe: &Path) -> &Path {
    let dir = exe.parent().unwrap_or(exe);
    dir.ancestors()
        .find(|dir| dir.join("src-tauri/tauri.conf.json").is_file())
        .unwrap_or(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_lives_next_to_the_program_or_in_the_project_root() {
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        for exe in ["target/debug/app.exe", "target/release/app.exe"] {
            assert_eq!(root_of(&project.join(exe)), project);
        }
        let portable = env::temp_dir().join("Hoyo Box");
        assert_eq!(root_of(&portable.join("app.exe")), portable);
    }
}
