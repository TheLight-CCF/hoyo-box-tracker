//! 抽卡记录的增量分页拉取。
//!
//! 只依赖 [`GachaAuthKey`]，不关心它的来源。任何一页失败都会放弃整次拉取：接口由新到旧返回，
//! 如果保存了前几页，下次增量拉取会从这里截止，更早的缺口就再也补不上了。

use std::time::Duration;

use reqwest::{Client, Request, header::USER_AGENT, redirect::Policy};
use serde_json::Value;

use super::{FetchError, constants as c, data_array, execute};
use crate::{
    auth::constants::AUTH_APPID,
    models::{GachaAuthKey, GachaRecord, Game, LatestGachaIds, gacha_id_order},
};

const PAGE_SIZE: &str = "20";
/// 相邻两次请求的间隔。过快会返回 -110（visit too frequently）。
pub(super) const PAGE_INTERVAL: Duration = Duration::from_millis(350);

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

/// 一次拉取的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchedGacha {
    /// 记录所属的游戏角色。事先不知道，接口也没有返回任何记录时为 `None`。
    pub uid: Option<String>,
    /// 只含本地没有的新记录。
    pub records: Vec<GachaRecord>,
}

/// 拉取比 `latest_ids` 更新的全部抽卡记录，本地没有时拉取接口保留的全部记录。失败时不重试。
///
/// 每条记录都必须属于同一个角色：凭证自带的 UID，其次是 `expected_uid`；二者都没有时，以返回的
/// 第一条记录为准。
pub async fn fetch_gacha_logs(
    authkey: &GachaAuthKey,
    game: Game,
    expected_uid: Option<&str>,
    latest_ids: &LatestGachaIds,
) -> Result<FetchedGacha, FetchError> {
    let http = Client::builder()
        .timeout(Duration::from_secs(c::REQUEST_TIMEOUT_SECS))
        .redirect(Policy::none())
        .build()?;
    let sources: &[Source] = match game {
        Game::Genshin => &GENSHIN_SOURCES,
        Game::StarRail => &STARRAIL_SOURCES,
    };
    let interval = PAGE_INTERVAL;
    fetch_sources(
        &http,
        authkey,
        game,
        expected_uid,
        latest_ids,
        sources,
        interval,
    )
    .await
}

async fn fetch_sources(
    http: &Client,
    authkey: &GachaAuthKey,
    game: Game,
    expected_uid: Option<&str>,
    latest_ids: &LatestGachaIds,
    sources: &[Source<'_>],
    interval: Duration,
) -> Result<FetchedGacha, FetchError> {
    let mut uid = authkey
        .uid
        .clone()
        .or_else(|| expected_uid.map(str::to_owned));
    let mut records = Vec::new();
    let mut is_first_request = true;
    for &(pool_key, url) in sources {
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

            for record in &list {
                if *uid.get_or_insert_with(|| record.uid.clone()) != record.uid {
                    return Err(FetchError::CacheAccountMismatch);
                }
            }
            let latest = uid
                .as_ref()
                .and_then(|uid| latest_ids.get(uid)?.get(pool_key))
                .map(|id| gacha_id_order(id));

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
    Ok(FetchedGacha { uid, records })
}

fn page_request(
    http: &Client,
    url: &str,
    authkey: &GachaAuthKey,
    gacha_type: &str,
    page: u32,
    end_id: &str,
) -> Result<Request, FetchError> {
    // 接口不要求区服，未知时不发送。
    let region = Some(("region", &authkey.region)).filter(|(_, region)| !region.is_empty());
    Ok(http
        .get(url)
        .header(
            USER_AGENT,
            format!("{}{}", c::USER_AGENT_PREFIX, c::APP_VERSION),
        )
        .query(region.as_slice())
        .query(&[
            ("authkey_ver", authkey.authkey_ver.as_str()),
            ("sign_type", &authkey.sign_type),
            ("auth_appid", AUTH_APPID),
            ("lang", "zh-cn"),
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
    let id = record_id(item)?;
    let text = |key| text(item, key);
    let required = |key| required_text(item, key);
    let uid = match &authkey.uid {
        // 凭证是为这个角色换取的，返回的只能是它的记录。
        Some(uid) if text("uid").is_empty() || text("uid") == *uid => uid.clone(),
        Some(_) => {
            return Err(FetchError::InvalidResponse(
                "返回的抽卡记录属于另一个游戏角色".to_owned(),
            ));
        }
        None => required("uid")?,
    };
    let gacha_type = Some(text("gacha_type")).filter(|value| !value.is_empty());
    Ok(GachaRecord {
        id,
        game,
        uid,
        gacha_type: gacha_type.unwrap_or_else(|| pool_key.to_owned()),
        pool_key: pool_key.to_owned(),
        item_id: text("item_id"),
        name: required("name")?,
        item_type: text("item_type"),
        rank_type: required("rank_type")?,
        time: text("time"),
    })
}

/// 读取字符串，数字会转成字符串；缺失或类型不符时为空。
pub(super) fn text(item: &Value, key: &str) -> String {
    match item.get(key) {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Number(value)) => value.to_string(),
        _ => String::new(),
    }
}

/// 读取不能为空的字符串。
pub(super) fn required_text(item: &Value, key: &str) -> Result<String, FetchError> {
    Some(text(item, key))
        .filter(|value| !value.is_empty())
        .ok_or_else(|| missing_field(key))
}

pub(super) fn missing_field(key: &str) -> FetchError {
    FetchError::InvalidResponse(format!("抽卡记录缺少 {key}"))
}

/// 读取流水号。它决定先后顺序，因此必须是数字。
pub(super) fn record_id(item: &Value) -> Result<String, FetchError> {
    let id = required_text(item, "id")?;
    if !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(FetchError::InvalidResponse(
            "抽卡记录的流水号不是数字".to_owned(),
        ));
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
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
            uid: Some(UID.to_owned()),
        }
    }

    /// 取自游戏缓存的凭证，不知道属于哪个角色。
    fn cached_authkey() -> GachaAuthKey {
        GachaAuthKey {
            uid: None,
            region: String::new(),
            ..authkey()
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
        let fetched = fetch_with(&authkey(), None, sources, latest_ids).await?;
        assert_eq!(fetched.uid.as_deref(), Some(UID));
        Ok(fetched.records)
    }

    /// `latest_ids` 属于 [`UID`]。
    async fn fetch_with(
        authkey: &GachaAuthKey,
        expected_uid: Option<&str>,
        sources: &[Source<'_>],
        latest_ids: &[(&str, &str)],
    ) -> Result<FetchedGacha, FetchError> {
        let latest_ids = latest_ids
            .iter()
            .map(|(key, id)| ((*key).to_owned(), (*id).to_owned()))
            .collect();
        let latest_ids = HashMap::from([(UID.to_owned(), latest_ids)]);
        // 直连本地服务，不受系统代理影响。
        let http = Client::builder().no_proxy().build().unwrap();
        let interval = Duration::ZERO;
        let game = Game::Genshin;
        fetch_sources(
            &http,
            authkey,
            game,
            expected_uid,
            &latest_ids,
            sources,
            interval,
        )
        .await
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
    async fn cached_authkey_discovers_the_account_and_stays_incremental() {
        let (url, requests) = fake_service(|query| match query["gacha_type"].as_str() {
            "500" => envelope(vec![]),
            _ => paged(query, 1, 30),
        });
        // 第一个卡池没有记录，由之后的卡池得知 UID；得知之后同样在已有的记录处停下。
        let sources = [("500", &*url), ("301", &*url)];
        let fetched = fetch_with(&cached_authkey(), None, &sources, &[("301", "28")])
            .await
            .unwrap();
        assert_eq!(fetched.uid.as_deref(), Some(UID));
        assert_eq!(ids(&fetched.records), [30, 29]);
        let requests: Vec<_> = requests.try_iter().collect();
        assert_eq!(requests.len(), 2);
        assert!(!requests[0].contains_key("region"), "未知的区服不发送");

        // 没有新记录时仍然知道是哪个账号。
        let fetched = fetch_with(&cached_authkey(), None, &sources, &[("301", "30")])
            .await
            .unwrap();
        assert_eq!(fetched.uid.as_deref(), Some(UID));
        assert!(fetched.records.is_empty());

        // 一条记录都没有时无从得知。
        let fetched = fetch_with(&cached_authkey(), None, &sources[..1], &[])
            .await
            .unwrap();
        assert_eq!(fetched, FetchedGacha::default());
    }

    #[tokio::test]
    async fn cached_records_of_another_account_are_never_mixed_in() {
        let (url, requests) = fake_service(|query| paged(query, 1, 30));
        let sources = [("301", &*url), ("302", &*url)];
        let err = fetch_with(&cached_authkey(), Some("100000009"), &sources, &[])
            .await
            .unwrap_err();
        assert_eq!(err.code(), "CACHE_ACCOUNT_MISMATCH");
        assert_eq!(requests.try_iter().count(), 1);
        let fetched = fetch_with(&cached_authkey(), Some(UID), &sources, &[]).await;
        assert_eq!(fetched.unwrap().records.len(), 60);

        // 事先不知道 UID 时，前后也必须一致。
        let (url, _requests) = fake_service(|query| {
            let mut other = item(1, "301");
            other["uid"] = json!("100000009");
            match query["page"].as_str() {
                "1" => envelope(vec![item(2, "301")]),
                _ => envelope(vec![other]),
            }
        });
        let err = fetch_with(&cached_authkey(), None, &[("301", &url)], &[])
            .await
            .unwrap_err();
        assert_eq!(err.code(), "CACHE_ACCOUNT_MISMATCH");

        // 没有 UID 的记录无法确认归属。
        let (url, _requests) = fake_service(|_| {
            let mut unknown = item(1, "301");
            unknown["uid"] = json!("");
            envelope(vec![unknown])
        });
        let err = fetch_with(&cached_authkey(), Some(UID), &[("301", &url)], &[])
            .await
            .unwrap_err();
        assert_eq!(err.code(), "INVALID_RESPONSE");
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
            None,
            &HashMap::new(),
            &sources,
            interval,
        )
        .await
        .unwrap();
        assert_eq!(requests.try_iter().count(), 6);
        assert!(started.elapsed() >= interval * 5, "换卡池时同样要等待");
    }

    /// 路径不对时接口不会报错，只会少返回记录，因此逐一核对完整的请求。
    #[test]
    fn requests_match_the_official_endpoints_exactly() {
        let genshin = "https://public-operation-hk4e.mihoyo.com/gacha_info/api/getGachaLog";
        let starrail =
            "https://public-operation-hkrpg.mihoyo.com/common/hkrpg_gacha_record/api/getGachaLog";
        let collab =
            "https://public-operation-hkrpg.mihoyo.com/common/hkrpg_gacha_record/api/getLdGachaLog";
        assert_eq!(
            GENSHIN_SOURCES,
            ["301", "302", "200", "500"].map(|gacha_type| (gacha_type, genshin))
        );
        assert_eq!(
            STARRAIL_SOURCES,
            [
                ("11", starrail),
                ("12", starrail),
                ("1", starrail),
                ("21", collab),
                ("22", collab)
            ]
        );

        let http = Client::new();
        for (sources, game_biz, region) in [
            (&GENSHIN_SOURCES[..], "hk4e_cn", "cn_gf01"),
            (&STARRAIL_SOURCES[..], "hkrpg_cn", "prod_gf_cn"),
        ] {
            let authkey = GachaAuthKey {
                game_biz: game_biz.to_owned(),
                region: region.to_owned(),
                ..authkey()
            };
            for &(gacha_type, source) in sources {
                let request = page_request(&http, source, &authkey, gacha_type, 3, "985").unwrap();
                let (url, _) = request.url().as_str().split_once('?').unwrap();
                assert_eq!(url, source);
                let query: Vec<_> = request.url().query_pairs().into_owned().collect();
                let expected = [
                    ("region", region),
                    ("authkey_ver", "1"),
                    ("sign_type", "2"),
                    ("auth_appid", "webview_gacha"),
                    ("lang", "zh-cn"),
                    ("authkey", SECRET),
                    ("game_biz", game_biz),
                    ("gacha_type", gacha_type),
                    ("page", "3"),
                    ("size", "20"),
                    ("end_id", "985"),
                ]
                .map(|(key, value)| (key.to_owned(), value.to_owned()));
                assert_eq!(query, expected);
            }
        }
    }
}
