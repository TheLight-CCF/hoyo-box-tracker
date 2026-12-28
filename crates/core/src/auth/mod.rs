//! 米游社扫码登录，流程如下：
//!
//! 1. [`MhyAuth::create_qr_login`] 创建二维码，把 [`QrLoginSession::url`] 渲染给用户；
//! 2. 调用方在登录界面打开期间反复调用 [`MhyAuth::poll_qr_status`]，每次只查询一次；
//! 3. 用户确认后，同一次调用内完成凭证换取、角色 UID 查询与本地保存，返回脱敏信息。
//!
//! 每次同步前调用 [`MhyAuth::ensure_device_fp`]，设备指纹缺失或过期时会自动补齐，无需重新扫码。
//!
//! 登录时保存的 stoken 还可以换取抽卡记录的访问凭证，见 [`MhyAuth::gen_gacha_authkey`]。
//!
//! 本模块不会自行启动任何循环或后台任务。Tauri 命令可以直接包装这些方法：
//! 会话保存在 `tauri::State` 中，返回值均可序列化且不含凭证。

pub mod constants;
mod device;
mod store;

use std::{
    fmt,
    time::{Duration, Instant},
};

use reqwest::{
    Client, Request, RequestBuilder,
    header::{ACCEPT, CONTENT_TYPE, COOKIE, HeaderValue, REFERER, USER_AGENT},
    redirect::Policy,
};
use serde::{Serialize, Serializer};
use serde_json::{Value, json};
use thiserror::Error;

use self::constants as c;
pub use self::device::Device;
#[cfg(test)]
pub(crate) use self::store::tests as store_tests;
pub use self::store::{
    AccountList, AccountView, CredentialStore, DEFAULT_CREDENTIALS_PATH, MhyAccount, StoreError,
};
use crate::{
    config::AppConfig,
    fetcher::{
        self, FetchError, GameRole, MysClient,
        constants::{APP_VERSION, USER_AGENT_PREFIX, WEB_REFERER},
        ds,
    },
    models::{GachaAuthKey, Game},
};

/// 扫码登录错误，序列化格式与 [`FetchError`] 相同。
#[derive(Debug, Error)]
pub enum AuthError {
    #[error(transparent)]
    Api(#[from] FetchError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("申请设备指纹失败：{0}")]
    DeviceFingerprint(#[source] FetchError),
    #[error("扫码登录会话已失效，请重新扫码")]
    QrLoginNotFound,
    #[error("账号不存在，请先扫码登录")]
    AccountNotFound,
    #[error(
        "自动同步抽卡记录需要扫码登录的凭证（stoken），请用米游社 App 重新扫码登录；如果在 .env 中设置了 MYS_COOKIE，请先将它清空"
    )]
    NoStoken,
    #[error("已登录的账号中没有这个{0}角色，请重新扫码登录以更新绑定的角色")]
    RoleNotFound(Game),
}

impl AuthError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Api(err) => err.code(),
            Self::Store(err) => err.code(),
            Self::DeviceFingerprint(_) => "DEVICE_FINGERPRINT",
            Self::QrLoginNotFound => "QR_LOGIN_NOT_FOUND",
            Self::AccountNotFound => "ACCOUNT_NOT_FOUND",
            Self::NoStoken => "NO_STOKEN",
            Self::RoleNotFound(_) => "NO_GAME_ROLE",
        }
    }

    /// 米游社原始返回码（仅业务错误具备）。
    pub fn retcode(&self) -> Option<i64> {
        match self {
            Self::Api(err) | Self::DeviceFingerprint(err) => err.retcode(),
            Self::Store(_)
            | Self::QrLoginNotFound
            | Self::AccountNotFound
            | Self::NoStoken
            | Self::RoleNotFound(_) => None,
        }
    }

    /// 是否为网络波动等临时故障。此时二维码仍然有效，可以继续查询。
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::Api(FetchError::Network(_)))
    }
}

impl From<reqwest::Error> for AuthError {
    fn from(err: reqwest::Error) -> Self {
        Self::Api(err.into())
    }
}

impl Serialize for AuthError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        fetcher::serialize_error(serializer, self.code(), &self.to_string(), self.retcode())
    }
}

/// 一次扫码登录会话。创建与查询必须使用同一个设备 ID，因此二者绑定在一起。
pub struct QrLoginSession {
    url: String,
    ticket: String,
    device_id: String,
    expires_at: Instant,
}

impl QrLoginSession {
    /// 登录票据，用来区分不同的登录会话。它可以换取凭证，不要写入日志。
    pub fn ticket(&self) -> &str {
        &self.ticket
    }

    /// 二维码内容。它含有登录票据，只应渲染成二维码，不要写入日志。
    pub fn url(&self) -> &str {
        &self.url
    }
}

impl fmt::Debug for QrLoginSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("QrLoginSession(***)")
    }
}

/// 扫码状态，序列化为 `{ "state": "init" | "scanned" | "confirmed" | "expired", ... }`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum QrLoginStatus {
    /// 等待扫码
    Init,
    /// 已扫码，等待用户在手机上确认
    Scanned,
    /// 已确认，凭证已保存
    Confirmed { account: AccountView },
    /// 二维码失效，需要重新创建
    Expired,
}

/// 扫码登录服务，以及由登录凭证换取的其他凭证。
pub struct MhyAuth {
    http: Client,
    store: CredentialStore,
    /// 设备指纹接口地址，仅在单元测试中替换为本地服务。
    fp_url: String,
    /// 换取 authkey 的接口地址，同上。
    authkey_url: String,
}

#[derive(Clone, Copy)]
enum DeviceUse<'a> {
    Sync,
    Login(&'a str),
    Checkin,
}

impl MhyAuth {
    pub fn new(store: CredentialStore) -> Result<Self, AuthError> {
        let http = Client::builder()
            .timeout(Duration::from_secs(c::REQUEST_TIMEOUT_SECS))
            .redirect(Policy::none())
            .build()?;
        Ok(Self {
            http,
            store,
            fp_url: c::GET_FP_URL.to_owned(),
            authkey_url: c::GEN_AUTHKEY_URL.to_owned(),
        })
    }

    pub fn store(&self) -> &CredentialStore {
        &self.store
    }

    /// 取消指定会话，或无条件作废当前会话（包括仍在创建中的二维码）。
    pub fn cancel_qr_login(&self, session: Option<&QrLoginSession>) {
        self.store
            .cancel_login(session.map(|s| s.device_id.as_str()));
    }

    pub fn check_qr_login(&self, session: &QrLoginSession) -> Result<(), AuthError> {
        self.store.check_login(&session.device_id)
    }

    /// 创建登录二维码。
    pub async fn create_qr_login(&self) -> Result<QrLoginSession, AuthError> {
        self.create_qr_login_at(c::CREATE_QR_LOGIN_URL).await
    }

    async fn create_qr_login_at(&self, url: &str) -> Result<QrLoginSession, AuthError> {
        let device_id = uuid::Uuid::new_v4().to_string();
        // 在发出创建请求前取代旧会话，迟到的创建响应也不能恢复已作废的会话。
        self.store.begin_login(&device_id);
        let request = self.qr_request(url, &json!({}), &device_id)?;
        let envelope = fetcher::execute(&self.http, request).await?;
        self.store.check_login(&device_id)?;
        Ok(QrLoginSession {
            url: data_str(&envelope, "/url")?,
            ticket: data_str(&envelope, "/ticket")?,
            device_id,
            expires_at: Instant::now() + c::QR_LOGIN_TIMEOUT,
        })
    }

    /// 查询一次扫码状态。用户已确认时，换取凭证、查询角色并保存后返回 `Confirmed`。
    ///
    /// 返回 [`AuthError::is_transient`] 错误时可以继续查询同一会话。会话超过
    /// [`QR_LOGIN_TIMEOUT`](c::QR_LOGIN_TIMEOUT) 后直接返回 `Expired`，不再发出请求。
    pub async fn poll_qr_status(
        &self,
        session: &QrLoginSession,
    ) -> Result<QrLoginStatus, AuthError> {
        self.poll_qr_status_at(session, c::QUERY_QR_LOGIN_URL).await
    }

    async fn poll_qr_status_at(
        &self,
        session: &QrLoginSession,
        url: &str,
    ) -> Result<QrLoginStatus, AuthError> {
        if Instant::now() >= session.expires_at {
            return Ok(QrLoginStatus::Expired);
        }
        self.check_qr_login(session)?;
        let request = self.qr_request(
            url,
            &json!({ "ticket": session.ticket }),
            &session.device_id,
        )?;
        let envelope = match fetcher::execute(&self.http, request).await {
            Err(err) if err.retcode() == Some(c::RETCODE_QR_EXPIRED) => {
                return Ok(QrLoginStatus::Expired);
            }
            result => result?,
        };
        self.check_qr_login(session)?;
        match parse_status(&envelope)? {
            Progress::Init => Ok(QrLoginStatus::Init),
            Progress::Scanned => Ok(QrLoginStatus::Scanned),
            Progress::Expired => Ok(QrLoginStatus::Expired),
            Progress::Confirmed(identity) => {
                let account = self.complete_login(identity, &session.device_id).await?;
                Ok(QrLoginStatus::Confirmed { account })
            }
        }
    }

    /// 退出登录：清除本机保存的全部凭证，包括以前登录过的其他账号。
    pub fn logout(&self) -> Result<(), AuthError> {
        Ok(self.store.clear()?)
    }

    /// 重新查询已登录账号绑定的游戏角色并保存。
    pub async fn refresh_game_roles(&self, uid: &str) -> Result<AccountView, AuthError> {
        self.refresh_roles(uid, None).await
    }

    async fn refresh_roles(
        &self,
        uid: &str,
        login: Option<&str>,
    ) -> Result<AccountView, AuthError> {
        let account = self.store.account(uid)?.ok_or(AuthError::AccountNotFound)?;
        if let Some(id) = login {
            self.store.check_login(id)?;
        }
        let device = &account.device;
        let roles = MysClient::new(&account.cookie(), device.id(), device.fp())?
            .fetch_game_roles()
            .await?;
        let updated = self.store.update(uid, login, |account| {
            // 查询结果为空多半是接口字段有变，保留已知的 UID。
            if !roles.is_empty() {
                account.game_roles = roles;
            }
        })?;
        Ok(updated.ok_or(AuthError::AccountNotFound)?.view())
    }

    /// 用当前账号的 stoken 换取某个游戏角色的抽卡记录访问凭证，共 1 次请求，失败时不重试。
    ///
    /// 缺少登录、stoken 或对应的角色时，在联网之前就报错。
    pub async fn gen_gacha_authkey(
        &self,
        game: Game,
        uid: &str,
    ) -> Result<GachaAuthKey, AuthError> {
        let file = self.store.snapshot()?;
        let account = file
            .selected(Some(game))
            .ok_or(AuthError::AccountNotFound)?;
        if account.stoken.is_empty() {
            return Err(AuthError::NoStoken);
        }
        let game_biz = fetcher::game_biz(game);
        let role = account
            .game_roles
            .iter()
            .find(|role| {
                role.game_biz == game_biz && role.game_uid == uid && !role.region.is_empty()
            })
            .ok_or(AuthError::RoleNotFound(game))?;

        let request = self.authkey_request(account, role)?;
        let envelope = fetcher::execute(&self.http, request).await?;
        Ok(GachaAuthKey {
            authkey: data_str(&envelope, "/authkey")?,
            authkey_ver: data_str(&envelope, "/authkey_ver")?,
            sign_type: data_str(&envelope, "/sign_type")?,
            game_biz: role.game_biz.clone(),
            region: role.region.clone(),
            uid: Some(uid.to_owned()),
        })
    }

    /// 同步前调用：为使用已保存账号的配置备齐设备指纹，缺失或过期时申请一次并保存。
    ///
    /// 手动指定了 Cookie 或设备标识时不做任何事。
    pub async fn ensure_device_fp(&self, config: &mut AppConfig) -> Result<(), AuthError> {
        self.fill_device(config, DeviceUse::Sync).await
    }

    /// 签到遇到指纹登记错误时必须停止，不能用旧指纹继续请求。
    pub async fn ensure_checkin_device(&self, config: &mut AppConfig) -> Result<(), AuthError> {
        self.fill_device(config, DeviceUse::Checkin).await
    }

    async fn fill_device(
        &self,
        config: &mut AppConfig,
        usage: DeviceUse<'_>,
    ) -> Result<(), AuthError> {
        if let Some(uid) = &config.device_account {
            let device = self.ensure_device(uid, usage).await?;
            config.device_id = Some(device.device_id);
            config.device_fp = Some(device.device_fp);
        }
        Ok(())
    }

    async fn ensure_device(&self, uid: &str, usage: DeviceUse<'_>) -> Result<Device, AuthError> {
        let saved = self
            .store
            .account(uid)?
            .ok_or(AuthError::AccountNotFound)?
            .device;
        if !saved.needs_fingerprint() {
            return Ok(saved);
        }

        let login = match usage {
            DeviceUse::Login(id) => Some(id),
            _ => None,
        };
        if let Some(id) = login {
            self.store.check_login(id)?;
        }
        let device = match self.register_device(saved.clone().seeded()).await {
            Ok(device) => device,
            Err(err) if matches!(usage, DeviceUse::Checkin) => return Err(AuthError::Api(err)),
            // 旧指纹通常仍然可用，刷新失败不应妨碍本次同步。
            Err(err) if saved.fp().is_some() => {
                tracing::warn!(code = err.code(), "刷新设备指纹失败，沿用旧指纹：{err}");
                return Ok(saved);
            }
            Err(err) => return Err(AuthError::DeviceFingerprint(err)),
        };
        self.store
            .update(uid, login, |account| account.device.clone_from(&device))?
            .ok_or(AuthError::AccountNotFound)?;
        tracing::info!("设备指纹已登记并保存");
        Ok(device)
    }

    async fn register_device(&self, device: Device) -> Result<Device, FetchError> {
        let request = self
            .http
            .post(&self.fp_url)
            .header(USER_AGENT, format!("{USER_AGENT_PREFIX}{APP_VERSION}"))
            .header(CONTENT_TYPE, "application/json")
            .body(device.registration().to_string())
            .build()?;
        device.with_issued(&fetcher::execute(&self.http, request).await?)
    }

    async fn complete_login(
        &self,
        identity: Identity,
        device_id: &str,
    ) -> Result<AccountView, AuthError> {
        self.store.check_login(device_id)?;
        let cookie_token = self
            .exchange(&identity, c::TOKEN_TYPE_COOKIE_TOKEN, device_id)
            .await?;
        self.store.check_login(device_id)?;
        // cookie_token 已足以访问战绩接口，ltoken 仅作补充，失败不阻断登录。
        let ltoken = self
            .exchange(&identity, c::TOKEN_TYPE_LTOKEN, device_id)
            .await
            .unwrap_or_else(|err| {
                tracing::warn!(code = err.code(), "换取 ltoken 失败，仅使用 cookie_token");
                String::new()
            });
        self.store.check_login(device_id)?;
        let name = self.nickname(&identity.aid).await.unwrap_or_default();

        let account = self.store.upsert_if(
            MhyAccount {
                uid: identity.aid,
                name,
                server_type: "official".to_owned(),
                stoken: identity.stoken,
                mid: identity.mid,
                cookie_token,
                ltoken,
                device: Device::new(device_id),
                ..MhyAccount::default()
            },
            device_id,
        )?;

        // 登录本身已成功并保存，以下步骤失败时都可以稍后重试。
        self.store.check_login(device_id)?;
        if let Err(err) = self
            .ensure_device(&account.uid, DeviceUse::Login(device_id))
            .await
        {
            tracing::warn!(code = err.code(), "{err}，将在下次同步时重试");
        }
        self.store.check_login(device_id)?;
        let roles = self.refresh_roles(&account.uid, Some(device_id)).await;
        self.store.check_login(device_id)?;
        match roles {
            Ok(view) => Ok(view),
            Err(err) => {
                tracing::warn!(code = err.code(), "查询绑定角色失败：{err}");
                Ok(account.view())
            }
        }
    }

    /// 用 stoken 换取指定类型的凭证。
    async fn exchange(
        &self,
        identity: &Identity,
        token_type: i64,
        device_id: &str,
    ) -> Result<String, AuthError> {
        let request = self.exchange_request(identity, token_type, device_id)?;
        let envelope = fetcher::execute(&self.http, request).await?;
        Ok(data_str(&envelope, "/token/token")?)
    }

    /// 米游社昵称，仅用于展示，取不到时忽略。
    async fn nickname(&self, aid: &str) -> Option<String> {
        let request = self
            .http
            .get(c::USER_INFO_URL)
            .query(&[("uid", aid)])
            .build()
            .ok()?;
        let envelope = fetcher::execute(&self.http, request).await.ok()?;
        data_str(&envelope, "/user_info/nickname").ok()
    }

    fn qr_request(&self, url: &str, body: &Value, device_id: &str) -> Result<Request, AuthError> {
        Ok(self
            .passport_post(url, c::QR_APP_VERSION, c::QR_SDK_VERSION, device_id)
            .header("x-rpc-device_name", "")
            .body(body.to_string())
            .build()?)
    }

    fn exchange_request(
        &self,
        identity: &Identity,
        token_type: i64,
        device_id: &str,
    ) -> Result<Request, AuthError> {
        // 签名针对实际发送的字节，键按字母序排列。
        let body = json!({
            "dst_token_type": token_type,
            "mid": identity.mid,
            "src_token": { "token": identity.stoken, "token_type": c::TOKEN_TYPE_STOKEN },
        })
        .to_string();
        Ok(self
            .passport_post(
                c::EXCHANGE_URL,
                c::EXCHANGE_APP_VERSION,
                c::EXCHANGE_SDK_VERSION,
                device_id,
            )
            .header("x-rpc-account_version", c::EXCHANGE_SDK_VERSION)
            .header("DS", ds::generate(c::DS_SALT_X6, &body, ""))
            .body(body)
            .build()?)
    }

    fn authkey_request(
        &self,
        account: &MhyAccount,
        role: &GameRole,
    ) -> Result<Request, FetchError> {
        let cookie = format!(
            "stuid={}; stoken={}; mid={}",
            account.uid, account.stoken, account.mid
        );
        let mut cookie = HeaderValue::from_str(&cookie)
            .map_err(|_| FetchError::InvalidCookie("stoken 含有非法字符，请重新扫码登录"))?;
        cookie.set_sensitive(true);
        let body = json!({
            "auth_appid": c::AUTH_APPID,
            "game_biz": role.game_biz,
            "game_uid": role.game_uid,
            "region": role.region,
        });
        let mut request = self
            .http
            .post(&self.authkey_url)
            .header(COOKIE, cookie)
            .header(
                USER_AGENT,
                format!("{USER_AGENT_PREFIX}{}", c::AUTHKEY_APP_VERSION),
            )
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/json")
            .header(REFERER, WEB_REFERER)
            .header("x-rpc-app_version", c::AUTHKEY_APP_VERSION)
            .header("x-rpc-client_type", c::AUTHKEY_CLIENT_TYPE)
            .header("DS", ds::generate_ds1(c::DS_SALT_LK2));
        if let Some(device_id) = account.device.id() {
            request = request.header("x-rpc-device_id", device_id);
        }
        if let Some(device_fp) = account.device.fp() {
            request = request.header("x-rpc-device_fp", device_fp);
        }
        Ok(request.body(body.to_string()).build()?)
    }

    fn passport_post(
        &self,
        url: &str,
        app_version: &str,
        sdk_version: &str,
        device_id: &str,
    ) -> RequestBuilder {
        self.http
            .post(url)
            .header(USER_AGENT, format!("{USER_AGENT_PREFIX}{app_version}"))
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/json")
            .header("x-rpc-app_id", c::PASSPORT_APP_ID)
            .header("x-rpc-app_version", app_version)
            .header("x-rpc-client_type", c::CLIENT_TYPE)
            .header("x-rpc-sdk_version", sdk_version)
            .header("x-rpc-game_biz", c::GAME_BIZ)
            .header("x-rpc-device_id", device_id)
    }
}

/// 扫码确认后得到的账号身份。不实现 `Debug`，避免凭证进入日志。
struct Identity {
    aid: String,
    mid: String,
    stoken: String,
}

enum Progress {
    Init,
    Scanned,
    Confirmed(Identity),
    Expired,
}

fn parse_status(envelope: &Value) -> Result<Progress, FetchError> {
    match data_str(envelope, "/status")?.as_str() {
        "Created" => return Ok(Progress::Init),
        "Scanned" => return Ok(Progress::Scanned),
        "Confirmed" => {}
        _ => return Ok(Progress::Expired),
    }

    let stoken = envelope
        .pointer("/data/tokens")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|token| token.get("token_type").and_then(Value::as_i64) == Some(c::TOKEN_TYPE_STOKEN))
        .and_then(|token| token.get("token"))
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| FetchError::InvalidResponse("登录已确认但缺少 stoken".to_owned()))?;

    let aid = data_str(envelope, "/user_info/aid")?;
    if !aid.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(FetchError::InvalidResponse("账号 ID 格式异常".to_owned()));
    }
    Ok(Progress::Confirmed(Identity {
        aid,
        mid: data_str(envelope, "/user_info/mid")?,
        stoken: stoken.to_owned(),
    }))
}

/// 读取 `data` 下的非空字符串；数字会转成字符串（`aid` 两种形式都出现过）。
fn data_str(envelope: &Value, pointer: &str) -> Result<String, FetchError> {
    match envelope.pointer(&format!("/data{pointer}")) {
        Some(Value::String(value)) if !value.is_empty() => Ok(value.clone()),
        Some(Value::Number(value)) => Ok(value.to_string()),
        _ => Err(FetchError::InvalidResponse(format!("缺少 data{pointer}"))),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        sync::mpsc::{self, Receiver},
        thread,
    };

    use super::{store_tests::TempStore, *};
    use crate::config::Cookie;

    fn identity() -> Identity {
        Identity {
            aid: "123456789".to_owned(),
            mid: "fake_mid".to_owned(),
            stoken: "v2_FAKE-STOKEN".to_owned(),
        }
    }

    fn auth() -> MhyAuth {
        MhyAuth::new(CredentialStore::new("unused.json")).unwrap()
    }

    /// 本地假指纹服务：依次以给定内容作为 `data` 应答，并交出收到的请求体。
    fn fake_fp_service(replies: Vec<Value>) -> (String, Receiver<Value>) {
        fake_service(replies, || {})
    }

    fn fake_service(
        replies: Vec<Value>,
        before_reply: impl Fn() + Send + 'static,
    ) -> (String, Receiver<Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/getFp", listener.local_addr().unwrap());
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            for reply in replies {
                let mut stream = BufReader::new(listener.accept().unwrap().0);
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    stream.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                stream.read_exact(&mut body).unwrap();
                sender.send(serde_json::from_slice(&body).unwrap()).unwrap();

                before_reply();
                let text = json!({"retcode": 0, "message": "OK", "data": reply}).to_string();
                write!(
                    stream.get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                )
                .unwrap();
            }
        });
        (url, receiver)
    }

    fn issued(device_fp: &str) -> Value {
        json!({"code": 200, "msg": "ok", "device_fp": device_fp})
    }

    fn auth_with(temp: &TempStore, fp_url: String) -> MhyAuth {
        MhyAuth {
            // 直连本地服务，不受系统代理影响。
            http: Client::builder().no_proxy().build().unwrap(),
            store: CredentialStore::new(temp.path()),
            fp_url,
            authkey_url: String::new(),
        }
    }

    fn saved_config(uid: &str) -> AppConfig {
        AppConfig {
            cookie: Cookie::new(""),
            genshin_uid: None,
            starrail_uid: None,
            device_id: None,
            device_fp: None,
            device_account: Some(uid.to_owned()),
            account: None,
        }
    }

    /// 旧版本扫码保存的文件没有指纹字段：应自动补齐，且不改动任何已有凭证。
    #[tokio::test]
    async fn legacy_credentials_gain_fingerprint_without_relogin() {
        let temp = TempStore::new();
        temp.write_raw(
            r#"{"active_uid": "1", "mhy_accounts": [{
                "uid": "1", "name": "旅行者", "server_type": "official", "stoken": "v2_s",
                "mid": "m", "note": "", "cookie_token": "v2_c", "ltoken": "v2_l",
                "device_id": "device-1",
                "game_roles": [{"game_biz": "hk4e_cn", "region": "cn_gf01",
                    "region_name": "天空岛", "game_uid": "100000001", "nickname": "n",
                    "level": 60, "is_chosen": true}]}]}"#,
        );
        let (url, requests) = fake_fp_service(vec![issued("38d8000000001"), issued("unexpected")]);
        let auth = auth_with(&temp, url);
        let mut config = saved_config("1");

        auth.ensure_device_fp(&mut config).await.unwrap();
        assert_eq!(config.device_id.as_deref(), Some("device-1"));
        assert_eq!(config.device_fp.as_deref(), Some("38d8000000001"));
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(request["device_id"], "device-1");

        let saved = auth.store().active_account().unwrap().unwrap();
        assert_eq!(saved.device.fp(), Some("38d8000000001"));
        assert_eq!(
            [
                &saved.stoken,
                &saved.mid,
                &saved.cookie_token,
                &saved.ltoken
            ],
            ["v2_s", "m", "v2_c", "v2_l"]
        );
        assert_eq!(saved.game_uid("hk4e_cn"), Some("100000001"));

        auth.ensure_device_fp(&mut config).await.unwrap();
        assert!(requests.try_recv().is_err(), "有效期内不应重复申请");
    }

    #[tokio::test]
    async fn expired_fingerprint_is_refreshed_and_kept_when_refresh_fails() {
        let temp = TempStore::new();
        let mut account = store_tests::account("1");
        account.device.device_fp = "38d8000000001".to_owned();
        account.device.seed_id = "seed-1".to_owned();
        account.device.device_fp_time = 1;
        temp.store.upsert(account).unwrap();
        let (url, requests) = fake_fp_service(vec![
            json!({"code": 500, "msg": "busy"}),
            issued("38d8000000002"),
        ]);
        let auth = auth_with(&temp, url);
        let mut config = saved_config("1");

        auth.ensure_device_fp(&mut config).await.unwrap();
        assert_eq!(
            config.device_fp.as_deref(),
            Some("38d8000000001"),
            "失败时沿用"
        );

        auth.ensure_device_fp(&mut config).await.unwrap();
        assert_eq!(config.device_fp.as_deref(), Some("38d8000000002"));

        for _ in 0..2 {
            let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(request["seed_id"], "seed-1");
            assert_eq!(request["device_fp"], "38d8000000001");
        }
    }

    #[tokio::test]
    async fn checkin_never_falls_back_to_expired_fingerprint_on_verification() {
        let temp = TempStore::new();
        let mut account = store_tests::account("1");
        account.device.device_fp = "38d8000000001".into();
        account.device.device_fp_time = 1;
        temp.store.upsert(account).unwrap();
        let (url, _requests) = fake_fp_service(vec![json!({"code": 1034, "msg": "risk"})]);
        let mut config = saved_config("1");
        let error = auth_with(&temp, url)
            .ensure_checkin_device(&mut config)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "VERIFICATION_REQUIRED");
        assert!(config.device_fp.is_none());
    }

    #[tokio::test]
    async fn failed_first_registration_is_reported() {
        let temp = TempStore::new();
        temp.store.upsert(store_tests::account("1")).unwrap();
        let (url, _requests) = fake_fp_service(vec![json!({"code": 403, "msg": "传入的参数有误"})]);
        let auth = auth_with(&temp, url);

        let err = auth
            .ensure_device_fp(&mut saved_config("1"))
            .await
            .unwrap_err();
        let payload = serde_json::to_value(&err).unwrap();
        assert_eq!(payload["code"], "DEVICE_FINGERPRINT");
        assert_eq!(payload["retcode"], 403);
        let saved = auth.store().active_account().unwrap().unwrap();
        assert_eq!(saved.device, Device::new("device-1"));
    }

    #[tokio::test]
    async fn manual_device_settings_skip_registration() {
        let mut config = saved_config("1");
        config.device_account = None;
        auth().ensure_device_fp(&mut config).await.unwrap();
        assert_eq!(config.device_fp, None);
    }

    #[derive(Clone, Copy)]
    enum Invalidation {
        Cancel,
        Replace,
        Logout,
    }

    async fn delayed_confirmation(action: Invalidation) {
        let temp = TempStore::new();
        let mut auth = auth_with(&temp, String::new());
        // 即使存活检查回归，也不能让后续 HTTPS 换票请求离开本机。
        let proxy = reqwest::Proxy::https("http://127.0.0.1:1").unwrap();
        auth.http = Client::builder().proxy(proxy).build().unwrap();
        let mut tickets = vec![json!({"ticket": "old", "url": "qr"})];
        if matches!(action, Invalidation::Replace) {
            tickets.push(json!({"ticket": "new", "url": "qr"}));
        }
        let (create, _requests) = fake_service(tickets, || {});
        let old = auth.create_qr_login_at(&create).await.unwrap();
        let confirmed = json!({
            "status": "Confirmed",
            "tokens": [{"token_type": 1, "token": "v2_fake"}],
            "user_info": {"aid": "1", "mid": "fake"}
        });
        // 收到查询后扣住确认响应，直到取消、重新扫码或退出登录已经完成。
        let (release, wait) = mpsc::channel();
        let timeout = Duration::from_secs(5);
        let (query, incoming) = fake_service(vec![confirmed], move || {
            wait.recv_timeout(timeout).unwrap();
        });
        let invalidate = async {
            let request = tokio::task::spawn_blocking(move || incoming.recv_timeout(timeout))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(request["ticket"], old.ticket());
            match action {
                Invalidation::Cancel => auth.cancel_qr_login(Some(&old)),
                Invalidation::Replace => {
                    let new = auth.create_qr_login_at(&create).await.unwrap();
                    auth.cancel_qr_login(Some(&old));
                    auth.check_qr_login(&new).unwrap();
                }
                Invalidation::Logout => auth.logout().unwrap(),
            }
            release.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(auth.poll_qr_status_at(&old, &query), invalidate);
        assert!(matches!(result, Err(AuthError::QrLoginNotFound)));
        assert!(!temp.path().exists());
    }

    #[tokio::test]
    async fn cancelled_login_discards_inflight_confirmation() {
        delayed_confirmation(Invalidation::Cancel).await;
    }

    #[tokio::test]
    async fn new_login_discards_inflight_confirmation() {
        delayed_confirmation(Invalidation::Replace).await;
    }

    #[tokio::test]
    async fn logout_discards_inflight_confirmation() {
        delayed_confirmation(Invalidation::Logout).await;
    }

    #[tokio::test]
    async fn timed_out_session_expires_without_any_request() {
        let mut auth = auth();
        // 代理指向不可达的地址：如果真的发出请求，得到的会是网络错误。
        let proxy = reqwest::Proxy::all("http://127.0.0.1:1").unwrap();
        auth.http = Client::builder().proxy(proxy).build().unwrap();
        let session = QrLoginSession {
            url: String::new(),
            ticket: "ticket-1".to_owned(),
            device_id: "device-1".to_owned(),
            expires_at: Instant::now(),
        };
        let status = auth.poll_qr_status(&session).await.unwrap();
        assert_eq!(status, QrLoginStatus::Expired);
    }

    #[test]
    fn exchange_request_matches_expected_format() {
        let request = auth()
            .exchange_request(&identity(), c::TOKEN_TYPE_COOKIE_TOKEN, "device-1")
            .unwrap();
        let body = std::str::from_utf8(request.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(
            body,
            r#"{"dst_token_type":4,"mid":"fake_mid","src_token":{"token":"v2_FAKE-STOKEN","token_type":1}}"#
        );
        let headers = request.headers();
        assert!(ds::verify(
            c::DS_SALT_X6,
            headers["DS"].to_str().unwrap(),
            body,
            ""
        ));
        for (name, expected) in [
            ("x-rpc-app_id", "bll8iq97cem8"),
            ("x-rpc-app_version", "2.119.0"),
            ("x-rpc-client_type", "2"),
            ("x-rpc-sdk_version", "2.44.0"),
            ("x-rpc-account_version", "2.44.0"),
            ("x-rpc-game_biz", "bbs_cn"),
            ("x-rpc-device_id", "device-1"),
        ] {
            assert_eq!(headers[name], expected, "{name}");
        }
        assert!(!headers.contains_key("cookie"));
    }

    #[test]
    fn parses_each_qr_state() {
        let status = |status: &str| parse_status(&json!({"data": {"status": status}})).unwrap();
        assert!(matches!(status("Created"), Progress::Init));
        assert!(matches!(status("Scanned"), Progress::Scanned));
        assert!(matches!(status("Canceled"), Progress::Expired));

        for aid in [json!("123456789"), json!(123_456_789)] {
            let confirmed = parse_status(&json!({"data": {
                "status": "Confirmed",
                "tokens": [{"token_type": 2, "token": "other"}, {"token_type": 1, "token": "v2_s"}],
                "user_info": {"aid": aid, "mid": "m"}
            }}))
            .unwrap();
            let Progress::Confirmed(identity) = confirmed else {
                panic!("应为已确认");
            };
            assert_eq!(identity.aid, "123456789");
            assert_eq!(identity.stoken, "v2_s");
        }
    }

    #[test]
    fn incomplete_confirmation_is_an_error_without_secrets() {
        for data in [
            json!({"status": "Confirmed"}),
            json!({"status": "Confirmed", "tokens": [{"token_type": 1, "token": "v2_SECRET"}]}),
            json!({"status": "Confirmed", "tokens": [{"token_type": 1, "token": "v2_SECRET"}],
                   "user_info": {"aid": "../x", "mid": "m"}}),
        ] {
            let Err(err) = parse_status(&json!({ "data": data })) else {
                panic!("应当报错");
            };
            assert_eq!(err.code(), "INVALID_RESPONSE");
            assert!(!err.to_string().contains("SECRET"));
        }
    }

    #[test]
    fn status_serializes_for_frontend_without_secrets() {
        let status = QrLoginStatus::Confirmed {
            account: store_tests::account("1").view(),
        };
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["state"], "confirmed");
        assert_eq!(json["account"]["has_stoken"], true);
        assert!(!json.to_string().contains("SECRET"));
        assert_eq!(
            serde_json::to_value(QrLoginStatus::Init).unwrap()["state"],
            "init"
        );
    }

    /// 已保存、并且角色带有区服的账号。
    fn gacha_account() -> MhyAccount {
        let mut account = store_tests::account("1");
        for role in &mut account.game_roles {
            role.region = format!("region-of-{}", role.game_uid);
        }
        account
    }

    #[tokio::test]
    async fn authkey_is_exchanged_with_the_role_of_the_requested_uid() {
        let temp = TempStore::new();
        temp.store.upsert(gacha_account()).unwrap();
        let reply = json!({"authkey": "SECRET+key==", "authkey_ver": 1, "sign_type": 2});
        let (url, requests) = fake_fp_service(vec![reply]);
        let mut auth = auth_with(&temp, String::new());
        auth.authkey_url = url;

        // 选中的是另一个角色时，仍以指定的 UID 为准。
        let authkey = auth
            .gen_gacha_authkey(Game::Genshin, "100000001")
            .await
            .unwrap();
        assert_eq!(authkey.authkey, "SECRET+key==");
        assert_eq!((&*authkey.authkey_ver, &*authkey.sign_type), ("1", "2"));
        assert_eq!(
            [&authkey.game_biz, &authkey.region],
            ["hk4e_cn", "region-of-100000001"]
        );
        assert_eq!(authkey.uid.as_deref(), Some("100000001"));
        assert!(!format!("{authkey:?}").contains("SECRET"));
        assert_eq!(
            requests.recv_timeout(Duration::from_secs(5)).unwrap(),
            json!({
                "auth_appid": "webview_gacha", "game_biz": "hk4e_cn",
                "game_uid": "100000001", "region": "region-of-100000001"
            })
        );
    }

    #[test]
    fn authkey_request_carries_a_sensitive_stoken_and_ds1() {
        let account = gacha_account();
        let request = auth()
            .authkey_request(&account, &account.game_roles[0])
            .unwrap();
        assert_eq!(request.url().as_str(), c::GEN_AUTHKEY_URL);
        let headers = request.headers();
        assert_eq!(
            headers["cookie"],
            "stuid=1; stoken=v2_SECRET-stoken; mid=SECRETmid_mhy"
        );
        assert!(!format!("{headers:?}").contains("SECRET"), "须标记为敏感");
        assert!(ds::verify_ds1(
            c::DS_SALT_LK2,
            headers["DS"].to_str().unwrap()
        ));
        for (name, expected) in [
            ("x-rpc-app_version", "2.121.0"),
            ("x-rpc-client_type", "5"),
            ("x-rpc-device_id", "device-1"),
        ] {
            assert_eq!(headers[name], expected, "{name}");
        }
        assert!(!headers.contains_key("x-rpc-device_fp"), "没有指纹时不发送");
    }

    #[tokio::test]
    async fn authkey_prerequisites_are_checked_before_any_request() {
        let code = |saved: Option<MhyAccount>, game, uid: &'static str| async move {
            let temp = TempStore::new();
            if let Some(account) = saved {
                temp.store.upsert(account).unwrap();
            }
            // 接口地址为空：如果真的发出请求，得到的会是网络错误。
            let err = auth_with(&temp, String::new())
                .gen_gacha_authkey(game, uid)
                .await
                .unwrap_err();
            assert!(!err.to_string().contains("SECRET"));
            err.code()
        };
        assert_eq!(
            code(None, Game::Genshin, "100000001").await,
            "ACCOUNT_NOT_FOUND"
        );
        let without_stoken = MhyAccount {
            stoken: String::new(),
            ..gacha_account()
        };
        assert_eq!(
            code(Some(without_stoken), Game::Genshin, "100000001").await,
            "NO_STOKEN"
        );
        // 两款游戏的 UID 可能相同，须同时核对游戏。
        assert_eq!(
            code(Some(gacha_account()), Game::StarRail, "100000001").await,
            "NO_GAME_ROLE"
        );
        // 区服未知时无法换取。
        assert_eq!(
            code(Some(store_tests::account("1")), Game::Genshin, "100000001").await,
            "NO_GAME_ROLE"
        );
    }

    #[tokio::test]
    async fn incomplete_authkey_response_is_an_error_without_secrets() {
        let temp = TempStore::new();
        temp.store.upsert(gacha_account()).unwrap();
        let (url, _requests) = fake_fp_service(vec![json!({"authkey": "SECRET-key"})]);
        let mut auth = auth_with(&temp, String::new());
        auth.authkey_url = url;
        let err = auth
            .gen_gacha_authkey(Game::Genshin, "100000001")
            .await
            .unwrap_err();
        assert_eq!(err.code(), "INVALID_RESPONSE");
        assert!(!format!("{err:?}{err}").contains("SECRET"));
    }

    #[tokio::test]
    async fn refreshing_unknown_account_fails_cleanly() {
        let temp = TempStore::new();
        temp.write_raw(r#"{"mhy_accounts": []}"#);
        let auth = MhyAuth::new(CredentialStore::new(temp.path())).unwrap();
        let err = auth.refresh_game_roles("1").await.unwrap_err();
        assert_eq!(
            serde_json::to_value(&err).unwrap()["code"],
            "ACCOUNT_NOT_FOUND"
        );
    }
}
