//! 抽卡记录的增量分页拉取。
//!
//! 只依赖 [`GachaAuthKey`]，不关心它的来源。任何一页失败都会放弃整次拉取：接口由新到旧返回，
//! 如果保存了前几页，下次增量拉取会从这里截止，更早的缺口就再也补不上了。

use std::{collections::HashMap, time::Duration};

use reqwest::{Client, Request, header::USER_AGENT, redirect::Policy};
use serde_json::Value;

use super::{FetchError, constants as c, data_array, execute};
use crate::{
    auth::constants::AUTH_APPID,
    models::{GachaAuthKey, GachaRecord, Game, gacha_id_order},
};

const PAGE_SIZE: &str = "20";
/// 相邻两次请求的间隔。过快会返回 -110（visit too frequently）。
const PAGE_INTERVAL: Duration = Duration::from_millis(350);

/// 须依次查询的卡池：`gacha_type` 与接口地址。
type Source<'a> = (&'a str, &'a str);

/// 查询 `301` 时会一并返回 `400` 的记录。
const GENSHIN_SOURCES: [Source; 4] = [
    ("301", c::GENSHIN_GACHA_LOG_URL),
    ("302", c::GENSHIN_GACHA_LOG_URL),
    ("200", c::GENSHIN_GACHA_LOG_URL),
    ("500", c::GENSHIN_GACHA_LOG_URL),
];

const STARRAIL_SOURCES: [Source; 5] = [
    ("11", c::STARRAIL_GACHA_LOG_URL),
    ("12", c::STARRAIL_GACHA_LOG_URL),
    ("1", c::STARRAIL_GACHA_LOG_URL),
    ("21", c::STARRAIL_COLLAB_GACHA_LOG_URL),
    ("22", c::STARRAIL_COLLAB_GACHA_LOG_URL),
];

/// 拉取比 `latest_ids` 更新的全部抽卡记录。
///
/// `latest_ids` 是各卡池（以 [`GachaRecord::pool_key`] 为键）本地最新的流水号，没有时拉取接口
/// 保留的全部记录。失败时不重试。
pub async fn fetch_gacha_logs(
    authkey: &GachaAuthKey,
    game: Game,
    latest_ids: &HashMap<String, String>,
) -> Result<Vec<GachaRecord>, FetchError> {
    let http = Client::builder()
        .timeout(Duration::from_secs(c::REQUEST_TIMEOUT_SECS))
        .redirect(Policy::none())
        .build()?;
    let sources: &[Source] = match game {
        Game::Genshin => &GENSHIN_SOURCES,
        Game::StarRail => &STARRAIL_SOURCES,
    };
    fetch_sources(&http, authkey, game, latest_ids, sources, PAGE_INTERVAL).await
}

async fn fetch_sources(
    http: &Client,
    authkey: &GachaAuthKey,
    game: Game,
    latest_ids: &HashMap<String, String>,
    sources: &[Source<'_>],
    interval: Duration,
) -> Result<Vec<GachaRecord>, FetchError> {
    let mut records = Vec::new();
    let mut is_first_request = true;
    for &(pool_key, url) in sources {
        let latest = latest_ids.get(pool_key).map(|id| gacha_id_order(id));
        let mut end_id = "0".to_owned();
        let mut page = 1;
        loop {
            if !is_first_request {
                tokio::time::sleep(interval).await;
            }
            is_first_request = false;

            let request = page_request(http, url, authkey, pool_key, page, &end_id)?;
            let envelope = execute(http, request).await.map_err(authkey_error)?;
            let list = data_array(&envelope, "list")?
                .iter()
                .map(|item| parse_record(item, authkey, game, pool_key))
                .collect::<Result<Vec<_>, _>>()?;
            let Some(last_id) = list.last().map(|record| record.id.clone()) else {
                break;
            };
            // 每页都应当比上一页更早，否则会无休止地请求下去。
            if page > 1 && gacha_id_order(&last_id) >= gacha_id_order(&end_id) {
                return Err(FetchError::InvalidResponse(
                    "抽卡记录的分页没有前进".to_owned(),
                ));
            }

            let received = list.len();
            records.extend(list.into_iter().take_while(|record| {
                latest.is_none_or(|latest| gacha_id_order(&record.id) > latest)
            }));
            let reached_known = latest.is_some_and(|latest| gacha_id_order(&last_id) <= latest);
            tracing::debug!(pool_key, page, received, "已读取一页抽卡记录");
            if reached_known {
                break;
            }
            end_id = last_id;
            page += 1;
        }
    }
    Ok(records)
}

fn page_request(
    http: &Client,
    url: &str,
    authkey: &GachaAuthKey,
    gacha_type: &str,
    page: u32,
    end_id: &str,
) -> Result<Request, FetchError> {
    Ok(http
        .get(url)
        .header(
            USER_AGENT,
            format!("{}{}", c::USER_AGENT_PREFIX, c::APP_VERSION),
        )
        .query(&[
            ("authkey_ver", authkey.authkey_ver.as_str()),
            ("sign_type", &authkey.sign_type),
            ("auth_appid", AUTH_APPID),
            ("lang", "zh-cn"),
            ("region", &authkey.region),
            ("authkey", &authkey.authkey),
            ("game_biz", &authkey.game_biz),
            ("gacha_type", gacha_type),
            ("page", &page.to_string()),
            ("size", PAGE_SIZE),
            ("end_id", end_id),
        ])
        .build()?)
}

/// 在这个接口上，-100 与 -101 表示 authkey 无效或过期，与米游社的登录状态无关。
fn authkey_error(err: FetchError) -> FetchError {
    match err {
        FetchError::LoginExpired { retcode, message } => {
            FetchError::AuthKeyExpired { retcode, message }
        }
        err => err,
    }
}

/// 影响统计的字段缺一不可：记录一经保存就不会再更新，不能存入残缺的内容。
fn parse_record(
    item: &Value,
    authkey: &GachaAuthKey,
    game: Game,
    pool_key: &str,
) -> Result<GachaRecord, FetchError> {
    let text = |key: &str| match item.get(key) {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Number(value)) => value.to_string(),
        _ => String::new(),
    };
    let required = |key: &str| {
        Some(text(key))
            .filter(|value| !value.is_empty())
            .ok_or_else(|| FetchError::InvalidResponse(format!("抽卡记录缺少 {key}")))
    };

    let id = required("id")?;
    if !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(FetchError::InvalidResponse(
            "抽卡记录的流水号不是数字".to_owned(),
        ));
    }
    let uid = Some(text("uid")).filter(|uid| !uid.is_empty());
    if uid.is_some_and(|uid| uid != authkey.uid) {
        return Err(FetchError::InvalidResponse(
            "返回的抽卡记录属于另一个游戏角色".to_owned(),
        ));
    }
    let gacha_type = Some(text("gacha_type")).filter(|value| !value.is_empty());
    Ok(GachaRecord {
        id,
        game,
        uid: authkey.uid.clone(),
        gacha_type: gacha_type.unwrap_or_else(|| pool_key.to_owned()),
        pool_key: pool_key.to_owned(),
        item_id: text("item_id"),
        name: required("name")?,
        item_type: text("item_type"),
        rank_type: required("rank_type")?,
        time: text("time"),
    })
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::mpsc::{self, Receiver},
        thread,
        time::Instant,
    };

    use serde_json::json;

    use super::*;

    const UID: &str = "100000001";
    /// 含有须经 URL 编码的字符。
    const SECRET: &str = "SECRET+auth/key==";

    type Query = HashMap<String, String>;

    fn authkey() -> GachaAuthKey {
        GachaAuthKey {
            authkey: SECRET.to_owned(),
            authkey_ver: "1".to_owned(),
            sign_type: "2".to_owned(),
            game_biz: "hk4e_cn".to_owned(),
            region: "cn_gf01".to_owned(),
            uid: UID.to_owned(),
        }
    }

    /// 本地假接口：以 `respond` 的返回值应答，并依次交出收到的查询参数。
    fn fake_service(
        respond: impl Fn(&Query) -> Value + Send + 'static,
    ) -> (String, Receiver<Query>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/getGachaLog", listener.local_addr().unwrap());
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = BufReader::new(stream.unwrap());
                let mut request = String::new();
                stream.read_line(&mut request).unwrap();
                let mut header = request.clone();
                while !header.trim().is_empty() {
                    header.clear();
                    stream.read_line(&mut header).unwrap();
                    let name = header.to_ascii_lowercase();
                    assert!(!name.starts_with("cookie"), "不应携带登录凭证");
                }
                let target = request.split(' ').nth(1).unwrap();
                let query: Query = reqwest::Url::parse(&format!("http://local{target}"))
                    .unwrap()
                    .query_pairs()
                    .into_owned()
                    .collect();
                let body = respond(&query).to_string();
                sender.send(query).unwrap();
                write!(
                    stream.get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        (url, receiver)
    }

    fn item(id: u64, gacha_type: &str) -> Value {
        json!({
            "uid": UID, "gacha_type": gacha_type, "item_id": "", "count": "1",
            "time": "2026-01-02 03:04:05", "name": "杂物", "lang": "zh-cn",
            "item_type": "武器", "rank_type": "3", "id": id.to_string()
        })
    }

    fn envelope(list: Vec<Value>) -> Value {
        json!({ "retcode": 0, "message": "OK", "data": { "list": list } })
    }

    /// 与真实接口一样由新到旧分页：返回流水号小于 `end_id` 的 20 条。
    fn paged(query: &Query, first: u64, last: u64) -> Value {
        let end_id: u64 = query["end_id"].parse().unwrap();
        let ids = (first..=last)
            .rev()
            .filter(|&id| end_id == 0 || id < end_id);
        envelope(
            ids.take(20)
                .map(|id| item(id, &query["gacha_type"]))
                .collect(),
        )
    }

    async fn fetch(
        sources: &[Source<'_>],
        latest_ids: &[(&str, &str)],
    ) -> Result<Vec<GachaRecord>, FetchError> {
        let latest_ids = latest_ids
            .iter()
            .map(|(key, id)| ((*key).to_owned(), (*id).to_owned()))
            .collect();
        // 直连本地服务，不受系统代理影响。
        let http = Client::builder().no_proxy().build().unwrap();
        let interval = Duration::ZERO;
        let game = Game::Genshin;
        fetch_sources(&http, &authkey(), game, &latest_ids, sources, interval).await
    }

    fn ids(records: &[GachaRecord]) -> Vec<u64> {
        records
            .iter()
            .map(|record| record.id.parse().unwrap())
            .collect()
    }

    #[tokio::test]
    async fn follows_every_page_of_every_pool() {
        let (url, requests) = fake_service(|query| match query["gacha_type"].as_str() {
            // 流水号的位数在途中变化。
            "301" => paged(query, 980, 1024),
            _ => paged(query, 1, 3),
        });
        let records = fetch(&[("301", &url), ("302", &url)], &[]).await.unwrap();
        let expected: Vec<_> = (980..=1024).rev().chain((1..=3).rev()).collect();
        assert_eq!(ids(&records), expected);

        let requests: Vec<_> = requests.try_iter().collect();
        let sent: Vec<_> = requests
            .iter()
            .map(|query| [&*query["gacha_type"], &*query["page"], &*query["end_id"]])
            .collect();
        assert_eq!(
            sent,
            [
                ["301", "1", "0"],
                ["301", "2", "1005"],
                ["301", "3", "985"],
                ["301", "4", "980"],
                ["302", "1", "0"],
                ["302", "2", "1"],
            ]
        );
        for (key, expected) in [
            ("authkey", SECRET),
            ("authkey_ver", "1"),
            ("sign_type", "2"),
            ("auth_appid", "webview_gacha"),
            ("game_biz", "hk4e_cn"),
            ("region", "cn_gf01"),
            ("size", "20"),
        ] {
            assert_eq!(requests[0][key], expected, "{key}");
        }
    }

    #[tokio::test]
    async fn stops_at_the_first_known_record() {
        let (url, requests) = fake_service(|query| paged(query, 1, 1010));
        // 已知的记录在第二页中间；它的位数更少，按文本比较会得出相反的结论。
        let records = fetch(&[("301", &url)], &[("301", "985"), ("302", "9999")])
            .await
            .unwrap();
        assert_eq!(ids(&records), (986..=1010).rev().collect::<Vec<_>>());
        assert_eq!(requests.try_iter().count(), 2, "不应继续读取更早的分页");

        // 没有新记录时只需要一次请求。
        let records = fetch(&[("301", &url)], &[("301", "1010")]).await.unwrap();
        assert!(records.is_empty());
        assert_eq!(requests.try_iter().count(), 1);
    }

    #[tokio::test]
    async fn shared_banner_keeps_its_own_type_under_one_pool() {
        let (url, _requests) = fake_service(|query| match query["end_id"].as_str() {
            "0" => envelope(vec![item(3, "400"), item(2, "301")]),
            _ => envelope(vec![]),
        });
        let records = fetch(&[("301", &url)], &[]).await.unwrap();
        let types: Vec<_> = records
            .iter()
            .map(|record| [&*record.gacha_type, &*record.pool_key])
            .collect();
        assert_eq!(types, [["400", "301"], ["301", "301"]]);
        assert_eq!(records[0].uid, UID);
        assert_eq!(records[0].time, "2026-01-02 03:04:05");
    }

    #[tokio::test]
    async fn api_errors_are_structured_never_retried_and_never_leak_the_authkey() {
        for (retcode, code) in [
            (-100, "AUTHKEY_EXPIRED"),
            (-101, "AUTHKEY_EXPIRED"),
            (-110, "RATE_LIMITED"),
            (-1, "API_ERROR"),
        ] {
            // 第二页才出错：已读到的第一页也不能返回。
            let (url, requests) = fake_service(move |query| match query["page"].as_str() {
                "1" => paged(query, 1, 100),
                _ => json!({ "retcode": retcode, "message": "m", "data": null }),
            });
            let err = fetch(&[("301", &url), ("302", &url)], &[])
                .await
                .unwrap_err();
            assert_eq!((err.code(), err.retcode()), (code, Some(retcode)));
            assert_eq!(requests.try_iter().count(), 2, "失败后不应再有请求");
            for text in [err.to_string(), format!("{err:?}")] {
                assert!(!text.contains("SECRET"), "{text}");
            }
        }
    }

    #[tokio::test]
    async fn network_errors_do_not_leak_the_authkey() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/getGachaLog", listener.local_addr().unwrap());
        // 接受连接后立即断开。
        thread::spawn(move || drop(listener.accept()));
        let err = fetch(&[("301", &url)], &[]).await.unwrap_err();
        assert_eq!(err.code(), "NETWORK_ERROR");
        let payload = serde_json::to_string(&err).unwrap();
        for text in [err.to_string(), format!("{err:?}"), payload] {
            assert!(
                !text.contains("SECRET") && !text.contains("authkey"),
                "{text}"
            );
        }
    }

    #[tokio::test]
    async fn malformed_pages_are_rejected_instead_of_saved_or_looped() {
        let broken = |key: &str, value: Value| {
            let mut item = item(5, "301");
            item[key] = value;
            envelope(vec![item])
        };
        for reply in [
            broken("id", Value::Null),
            broken("id", json!("12x")),
            broken("name", json!("")),
            broken("rank_type", Value::Null),
            broken("uid", json!("100000009")),
            json!({ "retcode": 0, "data": {} }),
            // 无论 end_id 是多少都返回同一页。
            envelope(vec![item(5, "301")]),
        ] {
            let (url, requests) = fake_service(move |_| reply.clone());
            let err = fetch(&[("301", &url)], &[]).await.unwrap_err();
            assert_eq!(err.code(), "INVALID_RESPONSE", "{err}");
            assert!(requests.try_iter().count() <= 2);
        }
    }

    #[tokio::test]
    async fn requests_are_spaced_out() {
        let (url, requests) = fake_service(|query| paged(query, 1, 21));
        let http = Client::builder().no_proxy().build().unwrap();
        let interval = Duration::from_millis(40);
        let started = Instant::now();
        let sources = [("301", &*url), ("302", &*url)];
        fetch_sources(
            &http,
            &authkey(),
            Game::Genshin,
            &HashMap::new(),
            &sources,
            interval,
        )
        .await
        .unwrap();
        assert_eq!(requests.try_iter().count(), 6);
        assert!(started.elapsed() >= interval * 5, "换卡池时同样要等待");
    }

    #[test]
    fn collaboration_pools_use_their_own_endpoint() {
        for (gacha_type, url) in STARRAIL_SOURCES {
            let is_collab = ["21", "22"].contains(&gacha_type);
            assert_eq!(url.ends_with("/getLdGachaLog"), is_collab, "{gacha_type}");
        }
    }
}
