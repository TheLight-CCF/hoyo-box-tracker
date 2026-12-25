//! 星穹铁道的五星统计，来自米游社「跃迁记录统计」页。
//!
//! 接口直接给出每个五星所用的抽数、是否为 UP，以及各卡池已垫的抽数，但没有抽取时间与其他星级的
//! 记录。只需要米游社 Cookie，不需要启动游戏。
//!
//! 先以 Cookie 选定游戏角色，换取会话凭证，再逐池分页读取。会话凭证只在一次拉取期间存在于内存中。
//! 与逐条拉取一样，任何一页失败都会放弃整次拉取，否则下次增量拉取会留下补不上的缺口。

use std::time::Duration;

use reqwest::{
    Client, Request, RequestBuilder,
    header::{CONTENT_TYPE, COOKIE, HeaderMap, ORIGIN, REFERER, SET_COOKIE, USER_AGENT},
    redirect::Policy,
};
use serde_json::{Value, json};

use super::{
    FetchError, GameRole, STARRAIL_BIZ,
    client::{cookie_header, execute, execute_with_headers},
    constants as c, data_array,
    gacha::{PAGE_INTERVAL, missing_field, record_id, required_text, text},
    item_icon,
    starrail::starrail_region,
};
use crate::{
    config::Cookie,
    models::{GachaFiveStarEntry, GachaPoolPity, ItemIcon, LatestGachaIds, gacha_id_order},
};

/// 一次拉取的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchedFiveStars {
    pub uid: String,
    /// 全部卡池目前已垫的抽数。
    pub pities: Vec<GachaPoolPity>,
    /// 只含本地没有的新记录。
    pub entries: Vec<GachaFiveStarEntry>,
    /// 读取过的全部五星的图标，包括本地已有的记录，因此以前同步的五星也能补上图标。可能重复。
    pub items: Vec<ItemIcon>,
}

/// 拉取各卡池已垫的抽数，以及比 `latest_ids` 更新的全部五星；本地没有时拉取接口保留的全部五星。
///
/// `cookie` 必须属于绑定了 `role` 的米游社账号；`role` 的区服未知时由 UID 得知。失败时不重试。
pub async fn fetch_starrail_five_star_summaries(
    cookie: &Cookie,
    role: &GameRole,
    latest_ids: &LatestGachaIds,
) -> Result<FetchedFiveStars, FetchError> {
    let uid = &role.game_uid;
    let region = match role.region.as_str() {
        "" => starrail_region(uid)?,
        region => region,
    };
    let page = ActPage {
        http: Client::builder()
            .timeout(Duration::from_secs(c::REQUEST_TIMEOUT_SECS))
            .redirect(Policy::none())
            .build()?,
        login_url: c::BADGE_LOGIN_URL,
        list_url: c::STARRAIL_FIVE_STAR_LIST_URL,
        interval: PAGE_INTERVAL,
        uid,
        region,
    };
    page.fetch(cookie, latest_ids).await
}

/// 以某个游戏角色打开的统计页。接口地址与请求间隔仅在单元测试中替换。
struct ActPage<'a> {
    http: Client,
    login_url: &'a str,
    list_url: &'a str,
    interval: Duration,
    uid: &'a str,
    region: &'a str,
}

/// 下一页的位置。
struct Cursor {
    max_id: String,
    /// 数据的版本，翻页时原样带回。
    version_id: String,
}

impl ActPage<'_> {
    async fn fetch(
        &self,
        cookie: &Cookie,
        latest_ids: &LatestGachaIds,
    ) -> Result<FetchedFiveStars, FetchError> {
        let session = self.log_in(cookie).await?;
        let latest_ids = latest_ids.get(self.uid);
        let mut fetched = FetchedFiveStars {
            uid: self.uid.to_owned(),
            ..FetchedFiveStars::default()
        };
        let mut is_first_page = true;
        for (pool_key, gacha_type) in c::STARRAIL_FIVE_STAR_POOLS {
            let latest = latest_ids
                .and_then(|ids| ids.get(pool_key))
                .map(|id| gacha_id_order(id));
            let mut cursor: Option<Cursor> = None;
            loop {
                if !is_first_page {
                    tokio::time::sleep(self.interval).await;
                }
                is_first_page = false;

                let request = self.page_request(&session, gacha_type, cursor.as_ref())?;
                let envelope = execute(&self.http, request).await?;
                let page = parse_page(&envelope, pool_key)?;
                // 已垫的抽数随时会变，即使没有新的五星也要更新。
                if cursor.is_none() {
                    fetched.pities.push(GachaPoolPity {
                        pool_key: pool_key.to_owned(),
                        current_pity: page.current_pity,
                    });
                }

                fetched.items.extend(page.items);
                let received = page.entries.len();
                let is_new = |entry: &GachaFiveStarEntry| {
                    latest.is_none_or(|latest| gacha_id_order(&entry.id) > latest)
                };
                let reached_known = !page.entries.iter().all(is_new);
                fetched
                    .entries
                    .extend(page.entries.into_iter().take_while(is_new));
                tracing::debug!(pool_key, received, "已读取一页五星记录");

                let Some(next) = page.next.filter(|_| !reached_known) else {
                    break;
                };
                // 游标应当越来越早，否则会无休止地请求下去；而接口声称还有更多，因此也不能当作读完。
                if cursor.is_some_and(|current| {
                    gacha_id_order(&next.max_id) >= gacha_id_order(&current.max_id)
                }) {
                    return Err(FetchError::InvalidResponse(
                        "五星记录的分页没有前进".to_owned(),
                    ));
                }
                cursor = Some(next);
            }
        }
        Ok(fetched)
    }

    /// 选定游戏角色，返回加入了会话凭证的 Cookie。
    async fn log_in(&self, cookie: &Cookie) -> Result<Cookie, FetchError> {
        let (headers, envelope) =
            execute_with_headers(&self.http, self.login_request(cookie)?).await?;
        // 五星记录不含 UID，只能在这里确认是同一个角色。
        let selected = text(&envelope["data"], "game_uid");
        if !selected.is_empty() && selected != self.uid {
            return Err(FetchError::InvalidResponse(
                "米游社选定了另一个游戏角色".to_owned(),
            ));
        }
        let token = session_token(&headers).ok_or_else(|| {
            FetchError::InvalidResponse("没有取得「跃迁记录统计」页的会话".to_owned())
        })?;
        Ok(cookie.with(c::BADGE_TOKEN_COOKIE, token))
    }

    fn login_request(&self, cookie: &Cookie) -> Result<Request, FetchError> {
        let body = json!({
            "uid": self.uid,
            "region": self.region,
            "game_biz": STARRAIL_BIZ,
            "lang": "zh-cn",
        });
        Ok(with_headers(self.http.post(self.login_url), cookie)?
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .build()?)
    }

    fn page_request(
        &self,
        session: &Cookie,
        gacha_type: &str,
        cursor: Option<&Cursor>,
    ) -> Result<Request, FetchError> {
        let mut query = vec![
            ("game_biz", STARRAIL_BIZ),
            ("badge_region", self.region),
            ("badge_uid", self.uid),
            ("region", self.region),
            ("uid", self.uid),
            ("gacha_type", gacha_type),
        ];
        if let Some(Cursor { max_id, version_id }) = cursor {
            query.extend([("version_id", version_id.as_str()), ("max_id", max_id)]);
        }
        Ok(with_headers(self.http.get(self.list_url), session)?
            .query(&query)
            .build()?)
    }
}

fn with_headers(builder: RequestBuilder, cookie: &Cookie) -> Result<RequestBuilder, FetchError> {
    Ok(builder
        .header(
            USER_AGENT,
            format!("{}{}", c::USER_AGENT_PREFIX, c::APP_VERSION),
        )
        .header(ORIGIN, c::ACT_ORIGIN)
        .header(REFERER, c::ACT_REFERER)
        .header(COOKIE, cookie_header(cookie)?))
}

/// `Set-Cookie` 中的会话凭证。同名的有多个时，与浏览器一样以最后一个为准。
fn session_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(SET_COOKIE)
        .iter()
        .rev()
        .filter_map(|value| value.to_str().ok()?.split(';').next()?.split_once('='))
        .find(|(name, value)| name.trim() == c::BADGE_TOKEN_COOKIE && !value.trim().is_empty())
        .map(|(_, value)| value.trim())
}

struct Page {
    current_pity: u32,
    /// 由新到旧。
    entries: Vec<GachaFiveStarEntry>,
    items: Vec<ItemIcon>,
    /// 没有更多时为 `None`。
    next: Option<Cursor>,
}

/// 影响统计的字段缺一不可：记录一经保存就不会再更新，不能存入残缺的内容。
fn parse_page(envelope: &Value, pool_key: &str) -> Result<Page, FetchError> {
    let data = &envelope["data"];
    // 与官方页面一样，把 null 当作空列表；而缺少这个字段说明格式有变，不能误认为没有记录。
    let list: &[Value] = match data.get("list") {
        Some(Value::Null) => &[],
        _ => data_array(envelope, "list")?,
    };
    let flag = |item: &Value, key: &str| {
        let flag = item.get(key).and_then(Value::as_bool);
        flag.ok_or_else(|| missing_field(key))
    };

    // 刚抽到五星、还没有继续抽时，没有「已垫」这一项。
    let mut current_pity = None;
    let mut entries = Vec::new();
    let mut items = Vec::new();
    for item in list {
        let pity = item
            .get("gacha_count")
            .and_then(Value::as_u64)
            .and_then(|count| u32::try_from(count).ok())
            .ok_or_else(|| missing_field("gacha_count"))?;
        if !flag(item, "got_item")? {
            current_pity.get_or_insert(pity);
            continue;
        }
        let details = &item["item"];
        items.extend(item_icon(details, "item_id", "name"));
        entries.push(GachaFiveStarEntry {
            id: record_id(item)?,
            pool_key: pool_key.to_owned(),
            name: required_text(details, "name")?,
            item_type: text(details, "item_type"),
            pity,
            is_up: flag(item, "is_up")?,
        });
    }

    // 官方页面同样以空或 "0" 表示没有下一页，版本缺失时发送 "0"。
    let id = |key| Some(text(data, key)).filter(|id| !id.is_empty() && id != "0");
    let next = match flag(data, "has_more")? {
        true => id("next_max_id").map(|max_id| Cursor {
            max_id,
            version_id: id("version_id").unwrap_or_else(|| "0".to_owned()),
        }),
        false => None,
    };
    Ok(Page {
        current_pity: current_pity.unwrap_or_default(),
        entries,
        items,
        next,
    })
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        io::{self, BufRead, BufReader, Write},
        net::TcpListener,
        sync::{
            Arc, Mutex,
            mpsc::{self, Receiver},
        },
        thread,
        time::Instant,
    };

    use tracing_subscriber::fmt::MakeWriter;

    use super::*;

    const UID: &str = "100000001";
    const REGION: &str = "prod_gf_cn";
    const COOKIE_TEXT: &str = "account_id_v2=1; cookie_token_v2=v2_SECRET-cookie";
    const TOKEN: &str = "SECRET-session+/=";

    type Query = HashMap<String, String>;

    /// 假服务收到的一次请求。请求头的名称均为小写。
    struct Received {
        /// 如 `POST /login`。
        target: String,
        query: Query,
        headers: HashMap<String, String>,
        body: String,
    }

    /// 本地假接口，依次交出收到的请求。
    struct FakeAct {
        login_url: String,
        list_url: String,
        requests: Receiver<Received>,
    }

    /// `login` 返回附加的响应头与正文，`list` 返回一页五星。没有带上新会话的查询一律按未登录处理。
    fn fake_act(
        login: impl Fn() -> (String, Value) + Send + 'static,
        list: impl Fn(&Query) -> Value + Send + 'static,
    ) -> FakeAct {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let (sender, requests) = mpsc::channel();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = BufReader::new(stream.unwrap());
                let request = receive(&mut stream);
                let (extra_headers, reply) = if request.target == "POST /login" {
                    login()
                } else if has_session(&request) {
                    (String::new(), list(&request.query))
                } else {
                    (String::new(), failure(-100))
                };
                sender.send(request).unwrap();
                let reply = reply.to_string();
                write!(
                    stream.get_mut(),
                    "HTTP/1.1 200 OK\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
        });
        FakeAct {
            login_url: format!("{root}/login"),
            list_url: format!("{root}/list"),
            requests,
        }
    }

    fn receive(stream: &mut impl BufRead) -> Received {
        let mut line = String::new();
        stream.read_line(&mut line).unwrap();
        let (method, url) = line.trim().split_once(' ').unwrap();
        let url = url.split(' ').next().unwrap();
        let url = reqwest::Url::parse(&format!("http://local{url}")).unwrap();
        let mut request = Received {
            target: format!("{method} {}", url.path()),
            query: url.query_pairs().into_owned().collect(),
            headers: HashMap::new(),
            body: String::new(),
        };
        loop {
            let mut line = String::new();
            stream.read_line(&mut line).unwrap();
            let Some((name, value)) = line.trim().split_once(": ") else {
                break;
            };
            let previous = request
                .headers
                .insert(name.to_ascii_lowercase(), value.to_owned());
            assert_eq!(previous, None, "重复的请求头 {name}");
        }
        let length = request.headers.get("content-length");
        let mut body = vec![0; length.map_or(0, |length| length.parse().unwrap())];
        stream.read_exact(&mut body).unwrap();
        request.body = String::from_utf8(body).unwrap();
        request
    }

    fn has_session(request: &Received) -> bool {
        let sessions: Vec<_> = request.headers["cookie"]
            .split("; ")
            .filter_map(|pair| pair.strip_prefix("e_hkrpg_token="))
            .collect();
        sessions == [TOKEN]
    }

    /// 与真实接口一样，同时返回其他 Cookie 与各种属性。
    fn logged_in() -> (String, Value) {
        let headers = format!(
            "Set-Cookie: other=1; Path=/\r\n\
             Set-Cookie: e_hkrpg_token={TOKEN}; Path=/; Domain=mihoyo.com; Max-Age=86400; HttpOnly; Secure\r\n"
        );
        let role = json!({ "game": "hkrpg", "game_uid": UID, "region": REGION, "level": 70 });
        (headers, envelope(role))
    }

    fn envelope(data: Value) -> Value {
        json!({ "retcode": 0, "message": "OK", "data": data })
    }

    fn failure(retcode: i64) -> Value {
        json!({ "retcode": retcode, "message": "m", "data": null })
    }

    /// 一页五星；`next` 为空字符串时没有下一页。
    fn page(list: Vec<Value>, next: &str) -> Value {
        envelope(json!({
            "version_id": "77", "next_max_id": next, "has_more": !next.is_empty(), "list": list
        }))
    }

    fn five_star(id: u64) -> Value {
        json!({
            "item": {
                "item_id": 1310, "name": "流萤", "icon": "https://example.com/a.png",
                "item_type": "角色", "rarity": 5, "big_icon": ""
            },
            "is_up": id.is_multiple_of(2), "got_item": true, "gacha_count": id % 90 + 1,
            "uuid": format!("uuid-{id}"), "id": id.to_string()
        })
    }

    fn pending(count: u32) -> Value {
        json!({
            "item": null, "is_up": false, "got_item": false, "gacha_count": count,
            "uuid": "", "id": "0"
        })
    }

    /// 与真实接口一样由新到旧分页：首页先给出已垫的抽数，每页 5 个五星。
    fn paged(query: &Query, count: u32, first: u64, last: u64) -> Value {
        let max_id = query.get("max_id").map(|id| id.parse::<u64>().unwrap());
        let ids: Vec<_> = (first..=last)
            .rev()
            .filter(|&id| max_id.is_none_or(|max_id| id < max_id))
            .collect();
        let shown = &ids[..ids.len().min(5)];
        let mut list: Vec<_> = shown.iter().map(|&id| five_star(id)).collect();
        if max_id.is_none() {
            list.insert(0, pending(count));
        }
        let next = shown.last().filter(|_| ids.len() > shown.len());
        page(list, &next.map(u64::to_string).unwrap_or_default())
    }

    fn is_character_pool(query: &Query) -> bool {
        query["gacha_type"] == "GachaType_AvatarUp"
    }

    /// `latest_ids` 属于 [`UID`]。
    async fn fetch(
        fake: &FakeAct,
        latest_ids: &[(&str, &str)],
    ) -> Result<FetchedFiveStars, FetchError> {
        fetch_with(fake, &Cookie::new(COOKIE_TEXT), latest_ids, Duration::ZERO).await
    }

    async fn fetch_with(
        fake: &FakeAct,
        cookie: &Cookie,
        latest_ids: &[(&str, &str)],
        interval: Duration,
    ) -> Result<FetchedFiveStars, FetchError> {
        let latest_ids = latest_ids
            .iter()
            .map(|(key, id)| ((*key).to_owned(), (*id).to_owned()))
            .collect();
        let page = ActPage {
            // 直连本地服务，不受系统代理影响。
            http: Client::builder().no_proxy().build().unwrap(),
            login_url: &fake.login_url,
            list_url: &fake.list_url,
            interval,
            uid: UID,
            region: REGION,
        };
        page.fetch(cookie, &HashMap::from([(UID.to_owned(), latest_ids)]))
            .await
    }

    fn ids(fetched: &FetchedFiveStars, pool_key: &str) -> Vec<u64> {
        let own = fetched.entries.iter().filter(|it| it.pool_key == pool_key);
        own.map(|entry| entry.id.parse().unwrap()).collect()
    }

    fn pities(fetched: &FetchedFiveStars) -> Vec<(&str, u32)> {
        let pities = fetched.pities.iter();
        pities
            .map(|it| (it.pool_key.as_str(), it.current_pity))
            .collect()
    }

    #[tokio::test]
    async fn session_is_exchanged_once_and_used_to_read_every_pool() {
        let fake = fake_act(logged_in, |query| match query["gacha_type"].as_str() {
            "GachaType_AvatarUp" => page(vec![pending(23), five_star(1002), five_star(999)], ""),
            "GachaType_Standard" => page(vec![five_star(5)], ""),
            "GachaType_CollabAvatarUp" => page(vec![pending(0)], ""),
            // 没有记录时列表可能是 null。
            "GachaType_CollabEquipmentUp" => envelope(json!({ "list": null, "has_more": false })),
            _ => page(vec![], ""),
        });
        let fetched = fetch(&fake, &[]).await.unwrap();
        assert_eq!(fetched.uid, UID);
        assert_eq!(
            pities(&fetched),
            [("11", 23), ("12", 0), ("1", 0), ("21", 0), ("22", 0)],
            "刚抽到五星或没有记录时，已垫的抽数为 0"
        );
        let entry = |id: &str, pool_key: &str, pity, is_up| GachaFiveStarEntry {
            id: id.to_owned(),
            pool_key: pool_key.to_owned(),
            name: "流萤".to_owned(),
            item_type: "角色".to_owned(),
            pity,
            is_up,
        };
        assert_eq!(
            fetched.entries,
            [
                entry("1002", "11", 13, true),
                entry("999", "11", 10, false),
                entry("5", "1", 6, false),
            ]
        );
        let firefly = ItemIcon {
            item_id: 1310,
            name: "流萤".to_owned(),
            icon: "https://example.com/a.png".to_owned(),
        };
        assert_eq!(fetched.items, vec![firefly; 3]);

        let requests: Vec<_> = fake.requests.try_iter().collect();
        assert_eq!(requests.len(), 6);
        let login = &requests[0];
        assert_eq!(login.target, "POST /login");
        assert_eq!(login.headers["content-type"], "application/json");
        assert_eq!(login.headers["cookie"], COOKIE_TEXT);
        assert_eq!(
            serde_json::from_str::<Value>(&login.body).unwrap(),
            json!({ "uid": UID, "region": REGION, "game_biz": "hkrpg_cn", "lang": "zh-cn" })
        );
        for request in &requests {
            for (name, expected) in [
                ("origin", "https://act.mihoyo.com"),
                ("referer", "https://act.mihoyo.com/"),
            ] {
                assert_eq!(request.headers[name], expected);
            }
            assert!(request.headers["user-agent"].starts_with("Mozilla/5.0 (Windows NT 10.0"));
            assert!(!request.headers.contains_key("ds"), "不需要签名");
        }

        let session = format!("{COOKIE_TEXT}; e_hkrpg_token={TOKEN}");
        for (request, (_, gacha_type)) in requests[1..].iter().zip(c::STARRAIL_FIVE_STAR_POOLS) {
            assert_eq!(request.target, "GET /list");
            assert_eq!(request.headers["cookie"], session, "保留原有的 Cookie");
            let expected = [
                ("game_biz", "hkrpg_cn"),
                ("badge_region", REGION),
                ("badge_uid", UID),
                ("region", REGION),
                ("uid", UID),
                ("gacha_type", gacha_type),
            ];
            let expected = expected.map(|(key, value)| (key.to_owned(), value.to_owned()));
            assert_eq!(request.query, HashMap::from(expected), "首页没有游标");
        }
    }

    #[tokio::test]
    async fn follows_the_cursor_through_every_page() {
        let fake = fake_act(logged_in, |query| match query["gacha_type"].as_str() {
            // 流水号的位数在途中变化。
            "GachaType_AvatarUp" => paged(query, 7, 993, 1004),
            _ => paged(query, 1, 1, 5),
        });
        let fetched = fetch(&fake, &[]).await.unwrap();
        assert_eq!(
            ids(&fetched, "11"),
            (993..=1004).rev().collect::<Vec<_>>(),
            "没有遗漏或重复"
        );
        assert_eq!(ids(&fetched, "22"), [5, 4, 3, 2, 1], "恰好一页");
        assert_eq!(pities(&fetched)[0], ("11", 7), "只取自首页");

        let requests: Vec<_> = fake.requests.try_iter().skip(1).collect();
        let cursors: Vec<_> = requests[..3]
            .iter()
            .map(|it| (it.query.get("max_id"), it.query.get("version_id")))
            .map(|(max_id, version)| (max_id.map(String::as_str), version.map(String::as_str)))
            .collect();
        assert_eq!(
            cursors,
            [
                (None, None),
                (Some("1000"), Some("77")),
                (Some("995"), Some("77"))
            ]
        );
        assert_eq!(requests.len(), 3 + 4);
    }

    /// 官方页面遇到空或 "0" 的游标时同样视为读完，即使 `has_more` 为 true。
    #[tokio::test]
    async fn blank_cursors_end_the_pool() {
        for next in [json!(""), json!("0"), json!(0), Value::Null] {
            let fake = fake_act(logged_in, move |_| {
                envelope(json!({ "next_max_id": next, "has_more": true, "list": [five_star(9)] }))
            });
            assert_eq!(fetch(&fake, &[]).await.unwrap().entries.len(), 5);
            assert_eq!(fake.requests.try_iter().count(), 6, "每个卡池只有一页");
        }
    }

    #[tokio::test]
    async fn incremental_sync_stops_at_known_entries_but_always_updates_the_pity() {
        let fake = fake_act(logged_in, |query| match query["gacha_type"].as_str() {
            "GachaType_AvatarUp" => paged(query, 42, 1, 1010),
            _ => paged(query, 3, 1, 5),
        });
        // 已知的记录在第三页中间；它的位数更少，按文本比较会得出相反的结论。
        let fetched = fetch(&fake, &[("11", "999"), ("12", "5"), ("1", "2")])
            .await
            .unwrap();
        let expected: Vec<_> = (1000..=1010).rev().collect();
        assert_eq!(ids(&fetched, "11"), expected);
        assert!(ids(&fetched, "12").is_empty());
        assert_eq!(ids(&fetched, "1"), [5, 4, 3]);
        assert_eq!(ids(&fetched, "21"), [5, 4, 3, 2, 1], "本地没有时读取全部");
        let requests = fake.requests.try_iter().count();
        assert_eq!(requests, 1 + 3 + 4, "不应继续读取更早的分页");

        // 没有新的五星时每个卡池只需要一次请求，已垫的抽数仍然更新，已知的五星也能补上图标。
        let latest = ["11", "12", "1", "21", "22"].map(|key| (key, "1010"));
        let fetched = fetch(&fake, &latest).await.unwrap();
        assert!(fetched.entries.is_empty());
        assert_eq!(fetched.items.len(), 5 * 5);
        assert_eq!(
            pities(&fetched),
            [("11", 42), ("12", 3), ("1", 3), ("21", 3), ("22", 3)]
        );
        assert_eq!(fake.requests.try_iter().count(), 6);
    }

    /// 从浏览器完整复制的 Cookie 可能带有过期的会话，两个同时发送时接口可能采用旧的。
    #[tokio::test]
    async fn stale_session_in_the_cookie_is_replaced() {
        let fake = fake_act(logged_in, |query| paged(query, 1, 1, 1));
        let cookie = Cookie::new(format!("e_hkrpg_token=SECRET-stale; {COOKIE_TEXT}"));
        fetch_with(&fake, &cookie, &[], Duration::ZERO)
            .await
            .unwrap();
        let requests: Vec<_> = fake.requests.try_iter().collect();
        assert!(!requests[1].headers["cookie"].contains("stale"));
    }

    #[test]
    fn session_token_is_read_from_among_other_cookies() {
        let token = |values: &[&str]| {
            let mut headers = HeaderMap::new();
            for value in values {
                headers.append(SET_COOKIE, value.parse().unwrap());
            }
            session_token(&headers).map(str::to_owned)
        };
        assert_eq!(token(&["e_hkrpg_token=a=b==; Path=/"]).unwrap(), "a=b==");
        // 先清除旧域名下的，再设置新的。
        let replaced = ["e_hkrpg_token=; Max-Age=0", "x=1", "e_hkrpg_token=new"];
        assert_eq!(token(&replaced).unwrap(), "new");
        assert_eq!(
            token(&["e_hkrpg_token=old", "e_hkrpg_token=new"]).unwrap(),
            "new"
        );
        for missing in [
            &[][..],
            &["e_hkrpg_token=; Path=/"],
            &["e_hk4e_token=x"],
            &["x"],
        ] {
            assert_eq!(token(missing), None, "{missing:?}");
        }
    }

    /// 失败时放弃全部卡池：先读到的内容也不能返回，更不能重试。
    #[tokio::test]
    async fn api_errors_abort_the_whole_fetch_without_retrying() {
        for (retcode, code) in [
            (-100, "LOGIN_EXPIRED"),
            (1034, "VERIFICATION_REQUIRED"),
            (-110, "RATE_LIMITED"),
            (-1, "API_ERROR"),
        ] {
            let outcome = |err: FetchError| (err.code(), err.retcode());
            let expected = (code, Some(retcode));

            let fake = fake_act(
                move || (String::new(), failure(retcode)),
                |_| panic!("没有取得会话时不应继续"),
            );
            assert_eq!(outcome(fetch(&fake, &[]).await.unwrap_err()), expected);
            assert_eq!(fake.requests.try_iter().count(), 1);

            // 第一个卡池的第二页出错。
            let fake = fake_act(logged_in, move |query| match query.get("max_id") {
                None => paged(query, 1, 1, 20),
                Some(_) => failure(retcode),
            });
            assert_eq!(outcome(fetch(&fake, &[]).await.unwrap_err()), expected);
            assert_eq!(fake.requests.try_iter().count(), 3);

            // 第一个卡池已经完整读取，第二个才出错。
            let fake = fake_act(logged_in, move |query| match is_character_pool(query) {
                true => paged(query, 1, 1, 3),
                false => failure(retcode),
            });
            assert_eq!(outcome(fetch(&fake, &[]).await.unwrap_err()), expected);
            assert_eq!(fake.requests.try_iter().count(), 3);
        }
    }

    #[tokio::test]
    async fn incomplete_login_is_rejected() {
        let role = |uid: &str| envelope(json!({ "game_uid": uid }));
        let session = "Set-Cookie: e_hkrpg_token=x\r\n".to_owned();
        for (headers, reply) in [
            (String::new(), role(UID)),
            ("Set-Cookie: other=1\r\n".to_owned(), role(UID)),
            (session, role("100000009")),
        ] {
            let fake = fake_act(
                move || (headers.clone(), reply.clone()),
                |_| panic!("不应继续查询"),
            );
            let err = fetch(&fake, &[]).await.unwrap_err();
            assert_eq!(err.code(), "INVALID_RESPONSE", "{err}");
        }
    }

    #[tokio::test]
    async fn malformed_pages_are_rejected_instead_of_saved_or_looped() {
        let broken = |key: &str, value: Value| {
            let mut entry = five_star(5);
            entry[key] = value;
            page(vec![pending(1), entry], "")
        };
        for reply in [
            broken("id", Value::Null),
            broken("id", json!("12x")),
            broken("item", Value::Null),
            broken("item", json!({ "name": "" })),
            broken("is_up", Value::Null),
            broken("got_item", json!("true")),
            broken("gacha_count", Value::Null),
            broken("gacha_count", json!(-1)),
            envelope(json!({ "has_more": false })),
            envelope(json!({ "has_more": false, "list": {} })),
            envelope(json!({ "list": [] })),
            // 无论游标是多少都返回同一页。
            page(vec![five_star(5)], "5"),
        ] {
            let fake = fake_act(logged_in, move |_| reply.clone());
            let err = fetch(&fake, &[]).await.unwrap_err();
            assert_eq!(err.code(), "INVALID_RESPONSE", "{err}");
            assert!(fake.requests.try_iter().count() <= 3);
        }
    }

    /// 不影响统计的字段缺失时照常同步。
    #[tokio::test]
    async fn missing_optional_fields_are_tolerated() {
        let fake = fake_act(logged_in, |_| {
            let list = json!([
                { "got_item": false, "gacha_count": 12 },
                { "got_item": true, "gacha_count": 70, "is_up": true, "id": 5, "item": { "name": "甲" } }
            ]);
            envelope(json!({ "list": list, "has_more": false }))
        });
        let fetched = fetch(&fake, &[]).await.unwrap();
        assert_eq!(fetched.pities[0].current_pity, 12);
        let entry = &fetched.entries[0];
        assert_eq!(
            (&*entry.id, &*entry.name, &*entry.item_type),
            ("5", "甲", "")
        );
        assert!(fetched.items.is_empty(), "没有图标时忽略");
    }

    #[tokio::test]
    async fn requests_are_spaced_out() {
        let fake = fake_act(logged_in, |query| paged(query, 1, 1, 6));
        let interval = Duration::from_millis(20);
        let started = Instant::now();
        fetch_with(&fake, &Cookie::new(COOKIE_TEXT), &[], interval)
            .await
            .unwrap();
        // 五个卡池各两页，换卡池时同样要等待。
        assert_eq!(fake.requests.try_iter().count(), 1 + 10);
        assert!(started.elapsed() >= interval * 9);
    }

    /// 收集日志，供测试检查。
    #[derive(Clone, Default)]
    struct Logs(Arc<Mutex<Vec<u8>>>);

    impl Write for Logs {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Logs {
        type Writer = Self;

        fn make_writer(&'a self) -> Self {
            self.clone()
        }
    }

    /// 最详细的日志、错误与调试输出都不含 Cookie、会话凭证与 UID。
    #[tokio::test]
    async fn secrets_never_reach_logs_or_errors() {
        // 只登记了一个订阅者时，某条日志是否启用由首先执行到它的线程决定，会被并行的其他测试关掉。
        let _other = tracing::Dispatch::new(tracing_subscriber::registry());
        let logs = Logs::default();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(logs.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let mut outputs = Vec::new();
        let fake = fake_act(logged_in, |query| paged(query, 1, 1, 12));
        fetch(&fake, &[]).await.unwrap();

        // 登录失败、查询失败、格式有变与连接中断。
        let rejected = fake_act(|| (String::new(), failure(-100)), |_| panic!());
        let denied = fake_act(logged_in, |_| failure(-1));
        let malformed = fake_act(logged_in, |_| envelope(json!({})));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || drop(listener.accept()));
        let disconnected = FakeAct {
            login_url: format!("{root}/login"),
            list_url: format!("{root}/list"),
            requests: mpsc::channel().1,
        };
        let mut codes = Vec::new();
        for fake in [rejected, denied, malformed, disconnected] {
            let err = fetch(&fake, &[]).await.unwrap_err();
            codes.push(err.code());
            outputs.extend([
                err.to_string(),
                format!("{err:?}"),
                serde_json::to_string(&err).unwrap(),
            ]);
        }
        assert_eq!(
            codes,
            [
                "LOGIN_EXPIRED",
                "API_ERROR",
                "INVALID_RESPONSE",
                "NETWORK_ERROR"
            ]
        );

        // 换取会话之后的请求同样标记为敏感。
        let cookie = Cookie::new(COOKIE_TEXT).with(c::BADGE_TOKEN_COOKIE, TOKEN);
        let request = with_headers(Client::new().get("http://localhost/"), &cookie)
            .unwrap()
            .build()
            .unwrap();
        outputs.push(format!("{cookie:?}{:?}", request.headers()));

        let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
        for expected in ["请求米游社接口", "收到米游社响应", "已读取一页五星记录"]
        {
            assert!(logs.contains(expected), "没有收集到日志「{expected}」");
        }
        outputs.push(logs);
        for output in outputs {
            for secret in ["SECRET", UID, "e_hkrpg_token"] {
                assert!(!output.contains(secret), "{output}");
            }
        }
    }

    #[tokio::test]
    async fn invalid_accounts_are_reported_before_any_request() {
        let fetch = async |cookie: &str, uid: &str| {
            let role = GameRole {
                game_uid: uid.to_owned(),
                ..GameRole::default()
            };
            let cookie = Cookie::new(cookie);
            fetch_starrail_five_star_summaries(&cookie, &role, &LatestGachaIds::new())
                .await
                .unwrap_err()
                .code()
        };
        assert_eq!(fetch(COOKIE_TEXT, "12345").await, "INVALID_UID");
        assert_eq!(fetch(COOKIE_TEXT, "800000001").await, "INVALID_UID");
        assert_eq!(fetch("account_id=1", UID).await, "INVALID_COOKIE");
        assert_eq!(fetch("", UID).await, "INVALID_COOKIE");
    }

    #[test]
    fn region_follows_the_uid() {
        assert_eq!(starrail_region("100000001").unwrap(), "prod_gf_cn");
        assert_eq!(starrail_region("500000001").unwrap(), "prod_qd_cn");
    }

    /// 枚举写错时接口可能只返回空列表而不报错，因此逐一核对。
    #[test]
    fn constants_match_the_official_page() {
        assert_eq!(
            c::BADGE_LOGIN_URL,
            "https://api-takumi.mihoyo.com/common/badge/v1/login/account"
        );
        assert_eq!(
            c::STARRAIL_FIVE_STAR_LIST_URL,
            "https://act-api-takumi.mihoyo.com/event/rpg_gacha_record/five_star_list"
        );
        assert_eq!(
            c::STARRAIL_FIVE_STAR_POOLS,
            [
                ("11", "GachaType_AvatarUp"),
                ("12", "GachaType_EquipmentUp"),
                ("1", "GachaType_Standard"),
                ("21", "GachaType_CollabAvatarUp"),
                ("22", "GachaType_CollabEquipmentUp"),
            ]
        );
    }
}
