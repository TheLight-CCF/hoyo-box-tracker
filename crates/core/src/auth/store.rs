//! 登录凭证的本地持久化。
//!
//! 文件结构为 `mhy_accounts` 列表（`uid` / `name` / `server_type` /
//! `stoken` / `mid` / `note`），并追加本项目需要的字段。文件内容为明文凭证，只能放在
//! 已被 `.gitignore` 屏蔽的 `data/` 目录。

use std::{
    collections::BTreeMap,
    fmt, fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{AuthError, device::Device};
use crate::{config::Cookie, fetcher::GameRole, models::Game};

/// 相对于 [`crate::paths::app_root`] 的默认凭证文件位置。
pub const DEFAULT_CREDENTIALS_PATH: &str = "data/credentials.json";

/// 错误信息不包含文件内容，避免泄露凭证。
#[derive(Debug, Error)]
pub enum StoreError {
    #[error("读写凭证文件失败：{0}")]
    Io(#[from] io::Error),
    #[error("凭证文件不是合法的 JSON（第 {line} 行第 {column} 列），请修复或删除后重新扫码登录")]
    Corrupt { line: usize, column: usize },
}

impl StoreError {
    pub fn code(&self) -> &'static str {
        "CREDENTIAL_STORE"
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(err: serde_json::Error) -> Self {
        Self::Corrupt {
            line: err.line(),
            column: err.column(),
        }
    }
}

/// 一个已登录的米游社账号。包含明文凭证，返回给前端请使用 [`MhyAccount::view`]。
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MhyAccount {
    // —— 基础字段 ——
    /// 米游社通行证 ID（aid），不是游戏 UID。
    pub uid: String,
    pub name: String,
    pub server_type: String,
    pub stoken: String,
    pub mid: String,
    pub note: String,
    // —— 本项目追加的字段 ——
    pub cookie_token: String,
    pub ltoken: String,
    #[serde(flatten)]
    pub device: Device,
    pub game_roles: Vec<GameRole>,
}

impl fmt::Debug for MhyAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.view(), f)
    }
}

impl MhyAccount {
    /// 组装战绩接口所需的 Cookie。不含 stoken，因为战绩接口用不到它。
    pub fn cookie(&self) -> Cookie {
        let mut pairs = Vec::new();
        for (token, token_key, id_key, mid_key) in [
            (
                &self.cookie_token,
                "cookie_token",
                "account_id",
                "account_mid_v2",
            ),
            (&self.ltoken, "ltoken", "ltuid", "ltmid_v2"),
        ] {
            if token.is_empty() {
                continue;
            }
            pairs.push(format!("{id_key}={}", self.uid));
            pairs.push(format!("{token_key}={token}"));
            if token.starts_with("v2_") {
                pairs.push(format!("{id_key}_v2={}", self.uid));
                pairs.push(format!("{token_key}_v2={token}"));
                pairs.push(format!("{mid_key}={}", self.mid));
            }
        }
        Cookie::new(pairs.join("; "))
    }

    /// 某款游戏的首选 UID：优先米游社中选定的角色，其次等级最高的。
    pub fn game_uid(&self, game_biz: &str) -> Option<&str> {
        self.game_roles
            .iter()
            .filter(|role| role.game_biz == game_biz)
            .max_by_key(|role| (role.is_chosen, role.level))
            .map(|role| role.game_uid.as_str())
    }

    /// 可安全展示的脱敏视图。
    pub fn view(&self) -> AccountView {
        AccountView {
            uid: self.uid.clone(),
            name: self.name.clone(),
            server_type: self.server_type.clone(),
            mid: mask(&self.mid),
            note: self.note.clone(),
            has_stoken: !self.stoken.is_empty(),
            has_cookie_token: !self.cookie_token.is_empty(),
            has_ltoken: !self.ltoken.is_empty(),
            game_roles: self.game_roles.clone(),
        }
    }
}

/// 脱敏后的账号信息：凭证只以 `has_*` 布尔值出现，`mid` 部分打码。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AccountView {
    pub uid: String,
    pub name: String,
    pub server_type: String,
    pub mid: String,
    pub note: String,
    pub has_stoken: bool,
    pub has_cookie_token: bool,
    pub has_ltoken: bool,
    pub game_roles: Vec<GameRole>,
}

#[derive(Debug, Serialize)]
pub struct AccountList {
    pub active_uid: Option<String>,
    pub active_by_game: BTreeMap<String, String>,
    pub accounts: Vec<AccountView>,
}

fn mask(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= 4 {
        return "*".repeat(chars.len());
    }
    let head: String = chars[..2].iter().collect();
    let tail: String = chars[chars.len() - 2..].iter().collect();
    format!("{head}***{tail}")
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct CredentialFile {
    /// 当前使用的账号，即最近一次扫码登录的账号。
    active_uid: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    active_by_game: BTreeMap<String, String>,
    mhy_accounts: Vec<MhyAccount>,
}

impl CredentialFile {
    /// 游戏选择失效或缺失时沿用全局选择，旧文件没有全局选择时使用首个账号。
    pub(crate) fn selected(&self, game: Option<Game>) -> Option<&MhyAccount> {
        let find = |uid: &String| self.mhy_accounts.iter().find(|a| &a.uid == uid);
        game.and_then(|g| self.active_by_game.get(g.as_str()))
            .and_then(find)
            .or_else(|| find(&self.active_uid))
            .or_else(|| self.mhy_accounts.first())
    }
}

/// 凭证文件的读写入口。
pub struct CredentialStore {
    path: PathBuf,
    /// 每次扫码新生成的设备 UUID 同时标识当前会话。作废与落盘共用一把锁。
    login: Mutex<Option<String>>,
}

impl CredentialStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            login: Mutex::new(None),
        }
    }

    /// 当前使用的账号；从未登录时返回 `None`。
    pub fn active_account(&self) -> Result<Option<MhyAccount>, StoreError> {
        Ok(self.snapshot()?.selected(None).cloned())
    }

    pub(crate) fn snapshot(&self) -> Result<CredentialFile, StoreError> {
        let _guard = self.guard();
        self.read()
    }

    pub fn list_accounts(&self) -> Result<AccountList, AuthError> {
        let file = self.snapshot()?;
        let active = file.selected(None);
        Ok(AccountList {
            active_uid: active.map(|a| a.uid.clone()),
            active_by_game: Game::ALL.into_iter().filter_map(|game| {
                let account = file.selected(Some(game))?;
                Some((game.as_str().to_owned(), account.uid.clone()))
            }).collect(),
            accounts: file.mhy_accounts.iter().map(MhyAccount::view).collect(),
        })
    }

    pub fn switch_account(&self, uid: &str) -> Result<(), AuthError> {
        self.edit_accounts(uid, |file, index| {
            file.active_uid.clone_from(&file.mhy_accounts[index].uid);
            file.active_by_game.clear();
        })
    }

    pub fn switch_game_account(&self, game: Game, uid: &str) -> Result<(), AuthError> {
        self.edit_accounts(uid, |file, _| {
            file.active_by_game.insert(game.as_str().to_owned(), uid.to_owned());
        })
    }

    pub fn remove_account(&self, uid: &str) -> Result<(), AuthError> {
        self.edit_accounts(uid, |file, index| {
            file.mhy_accounts.remove(index);
            file.active_by_game.retain(|_, uid| file.mhy_accounts.iter().any(|a| a.uid == *uid));
            if !file.mhy_accounts.iter().any(|a| a.uid == file.active_uid) {
                file.active_uid = file.mhy_accounts.first()
                    .map(|a| a.uid.clone())
                    .unwrap_or_default();
            }
        })
    }

    fn edit_accounts(
        &self,
        uid: &str,
        edit: impl FnOnce(&mut CredentialFile, usize),
    ) -> Result<(), AuthError> {
        let mut login = self.guard();
        let mut file = self.read()?;
        let index = file.mhy_accounts.iter()
            .position(|a| a.uid == uid)
            .ok_or(AuthError::AccountNotFound)?;
        edit(&mut file, index);
        self.write(&file)?;
        *login = None;
        Ok(())
    }

    pub fn set_account_note(&self, uid: &str, note: String) -> Result<(), AuthError> {
        self.update(uid, None, |a| a.note = note)?.ok_or(AuthError::AccountNotFound)?;
        Ok(())
    }

    pub fn account(&self, uid: &str) -> Result<Option<MhyAccount>, StoreError> {
        let _guard = self.guard();
        Ok(self
            .read()?
            .mhy_accounts
            .into_iter()
            .find(|account| account.uid == uid))
    }

    pub(super) fn begin_login(&self, device_id: &str) {
        *self.guard() = Some(device_id.to_owned());
    }

    pub(super) fn cancel_login(&self, device_id: Option<&str>) {
        let mut current = self.guard();
        if device_id.is_none() || current.as_deref() == device_id {
            *current = None;
        }
    }

    pub(super) fn check_login(&self, device_id: &str) -> Result<(), AuthError> {
        self.login_guard(Some(device_id)).map(drop)
    }

    /// 同步已有账号时没有扫码会话。扫码时必须持锁校验，并一直持有到原子替换完成。
    fn login_guard(
        &self,
        device_id: Option<&str>,
    ) -> Result<MutexGuard<'_, Option<String>>, AuthError> {
        let current = self.guard();
        if device_id.is_some() && current.as_deref() != device_id {
            return Err(AuthError::QrLoginNotFound);
        }
        Ok(current)
    }

    #[cfg(test)]
    pub(super) fn upsert(&self, account: MhyAccount) -> Result<MhyAccount, AuthError> {
        self.begin_login("test-login");
        self.upsert_if(account, "test-login")
    }

    /// 新增账号或刷新已有账号的凭证，并设为当前账号。
    ///
    /// 已有账号的备注始终保留；新数据缺少昵称或角色时沿用旧值。
    pub(super) fn upsert_if(
        &self,
        mut account: MhyAccount,
        login: &str,
    ) -> Result<MhyAccount, AuthError> {
        let _guard = self.login_guard(Some(login))?;
        let mut file = self.read()?;
        file.active_uid.clone_from(&account.uid);
        file.active_by_game.clear();
        match file
            .mhy_accounts
            .iter_mut()
            .find(|existing| existing.uid == account.uid)
        {
            Some(existing) => {
                account.note.clone_from(&existing.note);
                if account.name.is_empty() {
                    account.name.clone_from(&existing.name);
                }
                if account.game_roles.is_empty() {
                    account.game_roles.clone_from(&existing.game_roles);
                }
                existing.clone_from(&account);
            }
            None => file.mhy_accounts.push(account.clone()),
        }
        self.write(&file)?;
        Ok(account)
    }

    /// 修改已有账号并保存，不改变当前账号；账号不存在时返回 `None`。
    pub(super) fn update(
        &self,
        uid: &str,
        login: Option<&str>,
        apply: impl FnOnce(&mut MhyAccount),
    ) -> Result<Option<MhyAccount>, AuthError> {
        let _guard = self.login_guard(login)?;
        let mut file = self.read()?;
        let Some(account) = file
            .mhy_accounts
            .iter_mut()
            .find(|account| account.uid == uid)
        else {
            return Ok(None);
        };
        apply(account);
        let updated = account.clone();
        self.write(&file)?;
        Ok(Some(updated))
    }

    /// 删除整个凭证文件，包括以前登录过的其他账号。文件损坏时同样可以清除。
    pub(super) fn clear(&self) -> Result<(), StoreError> {
        let mut current = self.guard();
        *current = None;
        match retry_while_denied(|| fs::remove_file(&self.path)) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            result => Ok(result?),
        }
    }

    fn guard(&self) -> MutexGuard<'_, Option<String>> {
        self.login.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 文件损坏时报错而不是重置，防止静默丢失已保存的账号。
    fn read(&self) -> Result<CredentialFile, StoreError> {
        match fs::read_to_string(&self.path) {
            Ok(text) => Ok(serde_json::from_str(text.trim_start_matches('\u{feff}'))?),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(CredentialFile::default()),
            Err(err) => Err(err.into()),
        }
    }

    fn write(&self, file: &CredentialFile) -> Result<(), StoreError> {
        let mut bytes = serde_json::to_vec_pretty(file)?;
        bytes.push(b'\n');
        atomic_write(&self.path, &bytes)?;
        Ok(())
    }
}

/// 先写入同目录的临时文件并落盘，再替换目标文件，避免中断时留下半截内容。
fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    let result =
        write_synced(&temp, bytes).and_then(|()| retry_while_denied(|| fs::rename(&temp, path)));
    if result.is_err() {
        // 临时文件里有凭证，失败时必须清理；清理失败不掩盖原始错误。
        let _ = fs::remove_file(&temp);
    }
    result
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Windows 上文件被杀毒软件或编辑器短暂占用时，替换与删除会失败，稍等重试。
fn retry_while_denied(operation: impl Fn() -> io::Result<()>) -> io::Result<()> {
    const ATTEMPTS: u32 = 10;
    for _ in 1..ATTEMPTS {
        match operation() {
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
    operation()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fetcher::{GENSHIN_BIZ, STARRAIL_BIZ};

    /// 测试结束后自动删除的临时凭证文件。
    pub(crate) struct TempStore {
        dir: PathBuf,
        pub(crate) store: CredentialStore,
    }

    impl TempStore {
        pub(crate) fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("hoyo-box-{}", uuid::Uuid::new_v4()));
            let store = CredentialStore::new(dir.join("credentials.json"));
            Self { dir, store }
        }

        pub(crate) fn path(&self) -> &Path {
            &self.store.path
        }

        pub(crate) fn write_raw(&self, text: &str) {
            fs::create_dir_all(&self.dir).unwrap();
            fs::write(&self.store.path, text).unwrap();
        }

        pub(crate) fn write_accounts(&self, accounts: &[MhyAccount]) {
            self.write_raw(&serde_json::json!({ "mhy_accounts": accounts }).to_string());
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    pub(crate) fn account(uid: &str) -> MhyAccount {
        MhyAccount {
            uid: uid.to_owned(),
            name: "旅行者".to_owned(),
            server_type: "official".to_owned(),
            stoken: "v2_SECRET-stoken".to_owned(),
            mid: "SECRETmid_mhy".to_owned(),
            cookie_token: "v2_SECRET-cookie".to_owned(),
            ltoken: "v2_SECRET-ltoken".to_owned(),
            device: Device::new("device-1"),
            game_roles: vec![
                role(GENSHIN_BIZ, "100000001", 60, false),
                role(GENSHIN_BIZ, "500000001", 20, true),
                role(STARRAIL_BIZ, "100000002", 70, false),
            ],
            ..MhyAccount::default()
        }
    }

    fn role(game_biz: &str, game_uid: &str, level: u32, is_chosen: bool) -> GameRole {
        GameRole {
            game_biz: game_biz.to_owned(),
            game_uid: game_uid.to_owned(),
            level,
            is_chosen,
            ..GameRole::default()
        }
    }

    #[test]
    fn game_selections_survive_reload_and_fall_back_to_legacy_active_uid() {
        let temp = TempStore::new();
        let store = &temp.store;
        temp.write_raw(&serde_json::json!({
            "active_uid": "2", "mhy_accounts": [account("1"), account("2"), account("3")]
        }).to_string());
        assert_eq!(store.list_accounts().unwrap().active_by_game["genshin"], "2");
        store.switch_game_account(Game::Genshin, "1").unwrap();
        store.switch_game_account(Game::StarRail, "3").unwrap();
        let reopened = CredentialStore::new(temp.path());
        let list = reopened.list_accounts().unwrap();
        assert_eq!(list.active_uid.as_deref(), Some("2"));
        assert_eq!(list.active_by_game["genshin"], "1");
        assert_eq!(list.active_by_game["starrail"], "3");
        store.remove_account("1").unwrap();
        assert!(!store.snapshot().unwrap().active_by_game.contains_key("genshin"));
        let list = store.list_accounts().unwrap();
        assert_eq!(list.active_by_game["genshin"], "2");
        assert_eq!(list.active_by_game["starrail"], "3");
        store.switch_account("2").unwrap();
        assert_eq!(store.list_accounts().unwrap().active_by_game["starrail"], "2");
        store.switch_game_account(Game::Genshin, "3").unwrap();
        store.clear().unwrap();
        assert!(store.list_accounts().unwrap().active_by_game.is_empty());
    }

    #[test]
    fn manage_saved_accounts() {
        let temp = TempStore::new();
        temp.write_accounts(&[account("1"), account("2"), account("3")]);
        let store = &temp.store;
        assert_eq!(store.list_accounts().unwrap().active_uid.as_deref(), Some("1"));
        store.switch_account("3").unwrap();
        store.set_account_note("1", "备用".into()).unwrap();
        store.remove_account("2").unwrap();
        let list = store.list_accounts().unwrap();
        assert_eq!(list.active_uid.as_deref(), Some("3"));
        assert_eq!(list.accounts[0].note, "备用");
        assert!(!serde_json::to_string(&list).unwrap().contains("SECRET"));
        assert!(store.switch_account("2").is_err());
        assert!(store.remove_account("2").is_err());
        assert!(store.set_account_note("2", String::new()).is_err());
        store.remove_account("3").unwrap();
        assert_eq!(store.active_account().unwrap().unwrap().uid, "1");
        store.remove_account("1").unwrap();
        assert!(store.list_accounts().unwrap().active_uid.is_none());
    }

    #[test]
    fn stale_login_cannot_write_or_update_credentials() {
        let temp = TempStore::new();
        let store = &temp.store;
        store.begin_login("old");
        store.check_login("old").unwrap();
        store.cancel_login(Some("old"));
        assert!(matches!(
            store.upsert_if(account("1"), "old"),
            Err(AuthError::QrLoginNotFound)
        ));
        assert!(!temp.path().exists());

        store.begin_login("new");
        store.upsert_if(account("1"), "new").unwrap();
        assert!(matches!(
            store.update("1", Some("old"), |_| panic!("过期会话不能修改账号")),
            Err(AuthError::QrLoginNotFound)
        ));
        store.clear().unwrap();
        assert!(matches!(
            store.upsert_if(account("1"), "new"),
            Err(AuthError::QrLoginNotFound)
        ));
        assert!(!temp.path().exists());
    }

    #[test]
    fn upsert_keeps_note_and_switches_active_account() {
        let temp = TempStore::new();
        assert!(temp.store.active_account().unwrap().is_none());

        let noted = MhyAccount {
            note: "大号".to_owned(),
            ..account("1")
        };
        temp.store.upsert(noted).unwrap();
        temp.store.upsert(account("2")).unwrap();
        assert_eq!(temp.store.active_account().unwrap().unwrap().uid, "2");

        let relogin = MhyAccount {
            stoken: "v2_new".to_owned(),
            name: String::new(),
            game_roles: Vec::new(),
            ..account("1")
        };
        temp.store.upsert(relogin).unwrap();
        let active = temp.store.active_account().unwrap().unwrap();
        assert_eq!((active.uid.as_str(), active.note.as_str()), ("1", "大号"));
        assert_eq!(
            (active.stoken.as_str(), active.name.as_str()),
            ("v2_new", "旅行者")
        );
        assert_eq!(active.game_roles.len(), 3);

        let files: Vec<_> = fs::read_dir(&temp.dir).unwrap().collect();
        assert_eq!(files.len(), 1, "不应残留临时文件");
    }

    #[test]
    fn update_changes_only_the_target_account() {
        let temp = TempStore::new();
        temp.store.upsert(account("1")).unwrap();
        temp.store.upsert(account("2")).unwrap();

        let updated = temp
            .store
            .update("1", None, |account| {
                account.device.device_fp = "38d8".to_owned()
            })
            .unwrap()
            .unwrap();
        assert_eq!(updated.device.fp(), Some("38d8"));
        assert_eq!(updated.stoken, account("1").stoken);
        assert_eq!(temp.store.active_account().unwrap().unwrap().uid, "2");
        assert_eq!(temp.store.account("2").unwrap().unwrap().device.fp(), None);
        assert!(temp.store.update("3", None, |_| {}).unwrap().is_none());
    }

    #[test]
    fn clear_removes_every_account_even_from_a_corrupt_file() {
        let temp = TempStore::new();
        temp.store.clear().unwrap();

        temp.store.upsert(account("1")).unwrap();
        temp.store.upsert(account("2")).unwrap();
        temp.store.clear().unwrap();
        assert!(temp.store.active_account().unwrap().is_none());
        assert_eq!(
            fs::read_dir(&temp.dir).unwrap().count(),
            0,
            "凭证应从磁盘删除"
        );

        temp.write_raw("v2_SECRET");
        temp.store.clear().unwrap();
        assert!(temp.store.active_account().unwrap().is_none());
    }

    #[test]
    fn device_fields_are_stored_flat() {
        let json = serde_json::to_value(account("1")).unwrap();
        assert_eq!(json["device_id"], "device-1");
        for key in ["device_fp", "seed_id", "seed_time", "device_fp_time"] {
            assert!(json.get(key).is_some(), "缺少 {key}");
        }
        assert!(json.get("device").is_none());
    }

    #[test]
    fn reads_minimal_account_format() {
        let temp = TempStore::new();
        temp.write_raw(
            r#"{"web": {"password_hash": "x"}, "mhy_accounts": [{"uid": "123", "name": "n",
                "server_type": "official", "stoken": "v2_s", "mid": "m", "note": "备注"}]}"#,
        );
        let account = temp.store.active_account().unwrap().unwrap();
        assert_eq!(
            (account.uid.as_str(), account.stoken.as_str()),
            ("123", "v2_s")
        );
        assert_eq!(account.note, "备注");
        assert!(account.cookie_token.is_empty());
    }

    #[test]
    fn corrupt_file_is_reported_without_content_and_left_untouched() {
        let temp = TempStore::new();
        temp.write_raw(r#"{"mhy_accounts": "v2_SECRET"}"#);
        let err = temp.store.active_account().unwrap_err().to_string();
        assert!(!err.contains("SECRET"), "{err}");
        assert!(temp.store.upsert(account("1")).is_err());
        assert!(
            fs::read_to_string(&temp.store.path)
                .unwrap()
                .contains("SECRET")
        );
    }

    #[test]
    fn debug_and_view_never_expose_secrets() {
        let account = account("1");
        for text in [
            format!("{account:?}"),
            serde_json::to_string(&account.view()).unwrap(),
            format!("{:?}", account.cookie()),
        ] {
            assert!(!text.contains("SECRET"), "{text}");
        }
    }

    #[test]
    fn cookie_uses_v2_names_and_omits_stoken() {
        let cookie = account("1").cookie();
        assert_eq!(cookie.get("account_id_v2"), Some("1"));
        assert_eq!(cookie.get("cookie_token_v2"), Some("v2_SECRET-cookie"));
        assert_eq!(cookie.get("account_mid_v2"), Some("SECRETmid_mhy"));
        assert_eq!(cookie.get("ltoken_v2"), Some("v2_SECRET-ltoken"));
        assert_eq!(cookie.get("ltuid_v2"), Some("1"));
        assert_eq!(cookie.get("ltmid_v2"), Some("SECRETmid_mhy"));
        assert!(!cookie.expose().contains("stoken"));
    }

    #[test]
    fn game_uid_prefers_chosen_then_highest_level() {
        let mut account = account("1");
        assert_eq!(account.game_uid(GENSHIN_BIZ), Some("500000001"));
        account.game_roles[1].is_chosen = false;
        assert_eq!(account.game_uid(GENSHIN_BIZ), Some("100000001"));
        assert_eq!(account.game_uid("nap_cn"), None);
    }
}
