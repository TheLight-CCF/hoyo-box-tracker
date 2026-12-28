//! 米游社每日签到。客户端只保存活动配置，账号凭证仅附在需要它的单次请求上。

use std::time::Duration;

use reqwest::{
    Client, Method, RequestBuilder,
    header::{COOKIE, HeaderValue, ORIGIN, REFERER},
    redirect::Policy,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    FetchError,
    client::{cookie_header, execute, execute_parsed, parse_status},
    constants as c, ds, parse_cn_uid,
};
use crate::{
    auth::constants::{AUTHKEY_APP_VERSION, AUTHKEY_CLIENT_TYPE, DS_SALT_LK2},
    config::Cookie,
    models::Game,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckinAward {
    pub name: String,
    pub cnt: u32,
    pub icon: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckinHome {
    pub month: u8,
    /// 按签到天数排列，首项是本月第一次签到的奖励。
    pub awards: Vec<CheckinAward>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckinInfo {
    pub is_sign: bool,
    pub total_sign_day: u32,
    pub sign_cnt_missed: u32,
    /// 服务器日期，不依赖本机时区。
    pub today: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckinOutcome {
    Signed,
    AlreadySigned,
}

/// 一款游戏的签到活动。每次调用只请求一个接口，不跟随重定向、不重试。
pub struct CheckinClient {
    http: Client,
    event: c::CheckinEvent,
    base_url: String,
}

impl CheckinClient {
    pub fn new(game: Game) -> Result<Self, FetchError> {
        let builder = Client::builder()
            .timeout(Duration::from_secs(c::REQUEST_TIMEOUT_SECS))
            .redirect(Policy::none())
            .retry(reqwest::retry::never());
        #[cfg(test)]
        let builder = builder.no_proxy();
        Ok(Self {
            http: builder.build()?,
            event: match game {
                Game::Genshin => c::GENSHIN_CHECKIN,
                Game::StarRail => c::STARRAIL_CHECKIN,
            },
            base_url: c::CHECKIN_BASE_URL.to_owned(),
        })
    }

    fn request(&self, method: Method, endpoint: &str) -> RequestBuilder {
        let url = format!("{}/{}/{endpoint}", self.base_url, self.event.signgame);
        self.http
            .request(method, url)
            .header(ORIGIN, c::ACT_ORIGIN)
            .header(REFERER, c::ACT_REFERER)
            .header("x-rpc-signgame", self.event.signgame)
    }

    fn get(&self, endpoint: &str) -> RequestBuilder {
        self.request(Method::GET, endpoint)
            .query(&[("lang", c::CHECKIN_LANG), ("act_id", self.event.act_id)])
    }

    /// 公开的当月奖励日历，不发送 Cookie、设备标识或 DS。
    pub async fn home(&self) -> Result<CheckinHome, FetchError> {
        let envelope = execute(&self.http, self.get("home").build()?).await?;
        CheckinHome::deserialize(&envelope["data"])
            .map_err(|_| FetchError::InvalidResponse("签到奖励格式异常".to_owned()))
    }

    /// 查询账号绑定角色的签到状态，不发送 DS。
    pub async fn info(
        &self,
        cookie: &Cookie,
        region: &str,
        uid: &str,
    ) -> Result<CheckinInfo, FetchError> {
        parse_cn_uid(uid)?;
        let request = self
            .get("info")
            .header(COOKIE, cookie_header(cookie)?)
            .query(&[("region", region), ("uid", uid)])
            .build()?;
        let envelope = execute(&self.http, request).await?;
        CheckinInfo::deserialize(&envelope["data"])
            .map_err(|_| FetchError::InvalidResponse("签到状态格式异常".to_owned()))
    }

    /// 提交一次签到。设备 ID 和指纹须成对传入，不从 Cookie 中读取或派生。
    pub async fn sign(
        &self,
        cookie: &Cookie,
        region: &str,
        uid: &str,
        device_id: &str,
        device_fp: &str,
    ) -> Result<CheckinOutcome, FetchError> {
        parse_cn_uid(uid)?;
        // 与换取 authkey 共用一组 LK2 salt、版本号和客户端类型。
        let request = self
            .request(Method::POST, "sign")
            .header(COOKIE, cookie_header(cookie)?)
            .header("x-rpc-device_id", device_header("device_id", device_id)?)
            .header("x-rpc-device_fp", device_header("device_fp", device_fp)?)
            .header("x-rpc-client_type", AUTHKEY_CLIENT_TYPE)
            .header("x-rpc-app_version", AUTHKEY_APP_VERSION)
            .header("DS", ds::generate_ds1(DS_SALT_LK2))
            .json(&json!({
                "act_id": self.event.act_id,
                "region": region,
                "uid": uid,
                "lang": c::CHECKIN_LANG,
            }))
            .build()?;
        match execute_parsed(&self.http, request, parse_sign).await {
            Ok((_, outcome)) => Ok(outcome),
            Err(FetchError::Api { retcode: -5003, .. }) => Ok(CheckinOutcome::AlreadySigned),
            Err(err) => Err(err),
        }
    }
}

fn device_header(name: &'static str, raw: &str) -> Result<HeaderValue, FetchError> {
    if raw.trim().is_empty() {
        return Err(FetchError::InvalidDevice(name));
    }
    let mut value = HeaderValue::from_str(raw).map_err(|_| FetchError::InvalidDevice(name))?;
    value.set_sensitive(true);
    Ok(value)
}

fn parse_sign(bytes: &[u8]) -> Result<CheckinOutcome, FetchError> {
    let envelope = parse_status(bytes)?;
    let data = &envelope["data"];
    // 缺少 data、字段缺失或类型不符都不能证明签到成功。
    if data["is_risk"] == false && data["risk_code"] == 0 && data["success"] == 0 {
        Ok(CheckinOutcome::Signed)
    } else {
        Err(FetchError::VerificationRequired {
            retcode: 0,
            message: "签到未通过风控校验".to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };

    use serde_json::Value;

    use super::*;

    const UID: &str = "100000001";
    const ACCOUNT: &str = "ltuid=1; ltoken=mock; _MHYUUID=other; DEVICEFP=other";

    struct Received {
        line: String,
        headers: HashMap<String, String>,
        body: Vec<u8>,
    }

    /// 每个响应只接受一次请求，按顺序记录真正发到回环地址的字节。
    fn mock(game: Game, replies: Vec<Value>) -> (CheckinClient, thread::JoinHandle<Vec<Received>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = CheckinClient::new(game).unwrap();
        assert_eq!(client.base_url, "https://api-takumi.mihoyo.com/event/luna");
        client.base_url = format!("http://{}/event/luna", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let mut calls = Vec::new();
            for reply in replies {
                let mut stream = BufReader::new(listener.accept().unwrap().0);
                let mut line = String::new();
                stream.read_line(&mut line).unwrap();
                let mut headers = HashMap::new();
                for header in stream.by_ref().lines() {
                    let header = header.unwrap();
                    if header.is_empty() {
                        break;
                    }
                    let (key, value) = header.split_once(':').unwrap();
                    assert!(
                        headers
                            .insert(key.to_ascii_lowercase(), value.trim().to_owned())
                            .is_none()
                    );
                }
                let len = headers
                    .get("content-length")
                    .map_or(0, |v| v.parse().unwrap());
                let mut body = vec![0; len];
                stream.read_exact(&mut body).unwrap();
                calls.push(Received {
                    line,
                    headers,
                    body,
                });
                let text = reply.to_string();
                write!(
                    stream.get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                )
                .unwrap();
            }
            calls
        });
        (client, server)
    }

    #[tokio::test]
    async fn both_games_send_only_the_required_credentials_and_sign_with_ds1() {
        for (game, tag, act, region) in [
            (Game::Genshin, "hk4e", "e202311201442471", "cn_gf01"),
            (Game::StarRail, "hkrpg", "e202304121516551", "prod_gf_cn"),
        ] {
            let award = json!({"name":"奖励", "cnt":20, "icon":"https://img.mihoyo.com/a.png"});
            let (client, server) = mock(
                game,
                vec![
                    json!({"retcode":0,"data":{"month":6, "awards":[award], "extra":true}}),
                    json!({"retcode":0,"data":{"is_sign":false,"total_sign_day":2,
                    "sign_cnt_missed":1,"today":"2026-06-04"}}),
                    json!({"retcode":0,"data":{"is_risk":false,"risk_code":0,"success":0}}),
                ],
            );
            let cookie = Cookie::new(ACCOUNT);
            let home = client.home().await.unwrap();
            assert_eq!(home.month, 6);
            assert_eq!(serde_json::to_value(home.awards).unwrap(), json!([award]));
            assert_eq!(
                client.info(&cookie, region, UID).await.unwrap(),
                CheckinInfo {
                    is_sign: false,
                    total_sign_day: 2,
                    sign_cnt_missed: 1,
                    today: "2026-06-04".into()
                }
            );
            assert_eq!(
                client
                    .sign(&cookie, region, UID, "id-1", "fp-1")
                    .await
                    .unwrap(),
                CheckinOutcome::Signed
            );

            let calls = server.join().unwrap();
            let [home, info, sign] = calls.as_slice() else {
                panic!("应恰好收到三次请求")
            };
            for call in &calls {
                assert_eq!(call.headers["origin"], "https://act.mihoyo.com");
                assert_eq!(call.headers["referer"], "https://act.mihoyo.com/");
                assert_eq!(call.headers["x-rpc-signgame"], tag);
            }
            let query = format!("lang=zh-cn&act_id={act}");
            assert_eq!(
                home.line,
                format!("GET /event/luna/{tag}/home?{query} HTTP/1.1\r\n")
            );
            assert_eq!(
                info.line,
                format!(
                    "GET /event/luna/{tag}/info?{query}&region={region}&uid={UID} HTTP/1.1\r\n"
                )
            );
            assert!(!home.headers.contains_key("cookie"));
            assert_eq!(info.headers["cookie"], ACCOUNT);
            for get in [home, info] {
                assert!(get.body.is_empty());
                for key in ["ds", "x-rpc-device_id", "x-rpc-device_fp"] {
                    assert!(!get.headers.contains_key(key));
                }
            }
            assert_eq!(
                sign.line,
                format!("POST /event/luna/{tag}/sign HTTP/1.1\r\n")
            );
            assert_eq!(sign.headers["cookie"], ACCOUNT);
            assert_eq!(sign.headers["content-type"], "application/json");
            assert_eq!(sign.headers["x-rpc-device_id"], "id-1");
            assert_eq!(sign.headers["x-rpc-device_fp"], "fp-1");
            assert_eq!(sign.headers["x-rpc-client_type"], "5");
            assert_eq!(sign.headers["x-rpc-app_version"], "2.121.0");
            assert!(ds::verify_ds1(DS_SALT_LK2, &sign.headers["ds"]));
            assert_eq!(
                serde_json::from_slice::<Value>(&sign.body).unwrap(),
                json!({"act_id":act, "region":region, "uid":UID, "lang":"zh-cn"})
            );
        }
    }

    #[tokio::test]
    async fn sign_fails_closed_and_never_retries() {
        let rejected = [
            json!({"is_risk":true, "risk_code":0, "success":0}),
            json!({"is_risk":false, "risk_code":1, "success":0}),
            json!({"is_risk":false, "risk_code":0, "success":1}),
            json!({"is_risk":false, "risk_code":0}),
            json!({"is_risk":false, "risk_code":"0", "success":0}),
            json!({"is_risk":0, "risk_code":0, "success":0}),
            Value::Null,
        ];
        let mut replies: Vec<_> = rejected
            .iter()
            .map(|data| json!({"retcode":0, "data":data}))
            .collect();
        replies.extend([
            json!({"retcode":0}),
            json!({"retcode":-5003, "data":null}),
            json!({"retcode":5003}),
            json!({"retcode":-100}),
        ]);
        let (client, server) = mock(Game::StarRail, replies);
        let cookie = Cookie::new(ACCOUNT);
        let sign = || client.sign(&cookie, "prod_gf_cn", UID, "id", "fp");
        for _ in 0..=rejected.len() {
            assert!(matches!(
                sign().await,
                Err(FetchError::VerificationRequired { retcode: 0, .. })
            ));
        }
        assert_eq!(sign().await.unwrap(), CheckinOutcome::AlreadySigned);
        assert!(matches!(
            sign().await,
            Err(FetchError::VerificationRequired { retcode: 5003, .. })
        ));
        assert!(matches!(sign().await, Err(FetchError::LoginExpired { .. })));
        assert_eq!(server.join().unwrap().len(), rejected.len() + 4);
    }

    #[tokio::test]
    async fn incomplete_data_and_missing_device_are_rejected() {
        let (client, server) = mock(
            Game::Genshin,
            vec![
                json!({"retcode":0, "data":{"month":1, "awards":[{"name":"缺少数量"}]}}),
                json!({"retcode":0, "data":{"today":"2026-01-01"}}),
            ],
        );
        let cookie = Cookie::new(ACCOUNT);
        assert!(matches!(
            client.sign(&cookie, "cn_gf01", UID, "id", "").await,
            Err(FetchError::InvalidDevice(_))
        ));
        assert!(matches!(
            client.home().await,
            Err(FetchError::InvalidResponse(_))
        ));
        assert!(matches!(
            client.info(&cookie, "cn_gf01", UID).await,
            Err(FetchError::InvalidResponse(_))
        ));
        assert_eq!(server.join().unwrap().len(), 2);
    }
}
