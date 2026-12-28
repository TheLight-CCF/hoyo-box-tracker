//! 米游社战绩接口客户端：请求头、签名、响应信封解析。
//!
//! 每次调用只发出必要的请求，失败即返回，不做任何自动重试。

use std::time::Duration;

use md5::{Digest, Md5};
use reqwest::{
    Client, Request, RequestBuilder,
    header::{CONTENT_TYPE, COOKIE, HeaderMap, HeaderName, HeaderValue, USER_AGENT},
    redirect::Policy,
};
use serde::Deserialize;
use serde_json::Value;

use super::{
    constants::{self as c, RecordPage},
    ds,
    error::FetchError,
};
use crate::config::Cookie;

const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
const MAX_MESSAGE_CHARS: usize = 200;

const TOKEN_KEYS: [&str; 4] = ["ltoken_v2", "ltoken", "cookie_token_v2", "cookie_token"];
const ACCOUNT_KEYS: [&str; 6] = [
    "ltuid_v2",
    "ltuid",
    "account_id_v2",
    "account_id",
    "ltmid_v2",
    "account_mid_v2",
];

/// 国服米游社客户端。
pub struct MysClient {
    http: Client,
}

impl MysClient {
    /// `device_id` 与 `device_fp` 须来自同一台设备。缺省时取 Cookie 中的 `_MHYUUID` 与
    /// `DEVICEFP`；仍没有设备 ID 时由账号 ID 派生。
    pub fn new(
        cookie: &Cookie,
        device_id: Option<&str>,
        device_fp: Option<&str>,
    ) -> Result<Self, FetchError> {
        let http = Client::builder()
            .default_headers(default_headers(cookie, device_id, device_fp)?)
            .timeout(Duration::from_secs(c::REQUEST_TIMEOUT_SECS))
            .redirect(Policy::none())
            .build()?;
        Ok(Self { http })
    }

    /// 发送 GET 请求，返回完整响应信封（含 `retcode` / `message` / `data`）。
    ///
    /// `page` 为接口所属的官方战绩页，非战绩接口传 `None`。
    pub(super) async fn get(
        &self,
        url: &str,
        page: Option<&RecordPage>,
        query: &[(&str, &str)],
    ) -> Result<Value, FetchError> {
        execute(&self.http, self.build_get(url, page, query)?).await
    }

    /// 发送 JSON POST 请求，返回完整响应信封。
    pub(super) async fn post(
        &self,
        url: &str,
        page: Option<&RecordPage>,
        body: &Value,
    ) -> Result<Value, FetchError> {
        execute(&self.http, self.build_post(url, page, body)?).await
    }

    fn build_get(
        &self,
        url: &str,
        page: Option<&RecordPage>,
        query: &[(&str, &str)],
    ) -> Result<Request, FetchError> {
        let mut sorted = query.to_vec();
        sorted.sort_unstable();
        let joined = sorted
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("&");
        Ok(with_page(self.http.get(url), page)
            .query(&sorted)
            .header("DS", ds::generate(c::DS_SALT_X4, "", &joined))
            .build()?)
    }

    fn build_post(
        &self,
        url: &str,
        page: Option<&RecordPage>,
        body: &Value,
    ) -> Result<Request, FetchError> {
        // 签名与发送必须使用同一份序列化结果，不能交给 `.json()` 再序列化一次。
        let body = body.to_string();
        Ok(with_page(self.http.post(url), page)
            .header("DS", ds::generate(c::DS_SALT_X4, &body, ""))
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .build()?)
    }
}

fn with_page(builder: RequestBuilder, page: Option<&RecordPage>) -> RequestBuilder {
    let Some(RecordPage { version, route }) = page else {
        return builder;
    };
    builder
        // 官方就是这样拼写的（verison），不能改正。
        .header("x-rpc-tool_verison", *version)
        .header("x-rpc-page", format!("{version}_{route}"))
}

/// 执行请求并校验响应信封。日志只记录路径，不含查询参数、请求头与正文。
pub(crate) async fn execute(http: &Client, request: Request) -> Result<Value, FetchError> {
    let (_, envelope) = execute_with_headers(http, request).await?;
    Ok(envelope)
}

/// 与 [`execute`] 相同，并返回响应头。其中可能有 `Set-Cookie`，不能写入日志。
pub(super) async fn execute_with_headers(
    http: &Client,
    request: Request,
) -> Result<(HeaderMap, Value), FetchError> {
    execute_parsed(http, request, parse_envelope).await
}

/// 各接口共用响应大小限制、日志脱敏和 HTTP 错误处理。签到需要单独判断成功信封中的风控字段。
pub(super) async fn execute_parsed<T>(
    http: &Client,
    request: Request,
    parse: fn(&[u8]) -> Result<T, FetchError>,
) -> Result<(HeaderMap, T), FetchError> {
    let path = request.url().path().to_owned();
    tracing::debug!(%path, "请求米游社接口");

    let response = http.execute(request).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = read_limited(response, MAX_JSON_BYTES)
        .await?
        .ok_or_else(|| FetchError::InvalidResponse("响应超过 16 MiB".to_owned()))?;
    tracing::debug!(%path, %status, bytes = bytes.len(), "收到米游社响应");

    match parse(&bytes) {
        // 非 2xx 时仍优先采用业务返回码，它比 HTTP 状态更具体。
        Err(err) if status.is_success() || err.retcode().is_some() => Err(err),
        _ if !status.is_success() => Err(FetchError::HttpStatus(status.as_u16())),
        result => Ok((headers, result?)),
    }
}

/// 按解压后的实际字节数限制响应；超限返回 None，不解析残缺内容。
pub(crate) async fn read_limited(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Option<Vec<u8>>, reqwest::Error> {
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > limit - bytes.len() {
            return Ok(None);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(bytes))
}

fn clean_message(raw: &str) -> String {
    let separator = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    let text = raw.trim_matches(|c: char| c.is_whitespace() || separator(c));
    if text.is_empty() {
        return "无附加信息".to_owned();
    }
    let mut chars = text.chars().map(|c| if separator(c) { ' ' } else { c });
    let mut message: String = chars.by_ref().take(MAX_MESSAGE_CHARS).collect();
    if chars.next().is_some() {
        message.pop();
        message.push('…');
    }
    message
}

/// 校验响应信封；`retcode != 0` 时归类为结构化错误。
pub(super) fn parse_status(bytes: &[u8]) -> Result<Value, FetchError> {
    #[derive(Deserialize)]
    struct Status {
        retcode: i64,
        #[serde(default)]
        message: Option<String>,
    }

    let envelope: Value = serde_json::from_slice(bytes)
        .map_err(|_| FetchError::InvalidResponse("响应不是合法的 JSON".to_owned()))?;
    let status = Status::deserialize(&envelope)
        .map_err(|_| FetchError::InvalidResponse("缺少 retcode 字段".to_owned()))?;
    if status.retcode != 0 {
        let message = clean_message(status.message.as_deref().unwrap_or_default());
        return Err(FetchError::from_retcode(status.retcode, message));
    }
    Ok(envelope)
}

fn parse_envelope(bytes: &[u8]) -> Result<Value, FetchError> {
    let envelope = parse_status(bytes)?;
    if !envelope.get("data").is_some_and(Value::is_object) {
        return Err(FetchError::InvalidResponse("缺少 data 字段".to_owned()));
    }
    Ok(envelope)
}

/// 确认 Cookie 含有登录凭证，并转换为请求头。结果标记为敏感，不会出现在调试输出中。
pub(super) fn cookie_header(cookie: &Cookie) -> Result<HeaderValue, FetchError> {
    if !TOKEN_KEYS.iter().any(|key| cookie.get(key).is_some()) {
        return Err(FetchError::InvalidCookie(
            "缺少 ltoken_v2 或 cookie_token_v2，请重新扫码登录，或从浏览器开发者工具的 Network 面板复制完整 Cookie",
        ));
    }
    if account_id(cookie).is_none() {
        return Err(FetchError::InvalidCookie(
            "缺少 ltuid_v2 或 account_id_v2，请复制完整 Cookie",
        ));
    }

    let mut value = HeaderValue::from_str(cookie.expose())
        .map_err(|_| FetchError::InvalidCookie("含有中文或换行等非法字符"))?;
    value.set_sensitive(true);
    Ok(value)
}

fn default_headers(
    cookie: &Cookie,
    device_id: Option<&str>,
    device_fp: Option<&str>,
) -> Result<HeaderMap, FetchError> {
    let cookie_value = cookie_header(cookie)?;

    let user_agent = format!("{}{}", c::USER_AGENT_PREFIX, c::APP_VERSION);
    let user_agent =
        HeaderValue::from_str(&user_agent).map_err(|_| FetchError::InvalidDevice("User-Agent"))?;

    let device_id = device_id
        .or_else(|| cookie.get("_MHYUUID"))
        .map_or_else(|| derived_device_id(cookie), str::to_owned);

    let mut headers = HeaderMap::new();
    headers.insert(COOKIE, cookie_value);
    headers.insert(USER_AGENT, user_agent);
    for (name, value) in [
        ("accept", c::WEB_ACCEPT),
        ("origin", c::WEB_ORIGIN),
        ("referer", c::WEB_REFERER),
        ("x-rpc-app_version", c::APP_VERSION),
        ("x-rpc-client_type", c::CLIENT_TYPE),
        ("x-rpc-device_name", c::DEVICE_NAME),
        ("x-rpc-sys_version", c::SYS_VERSION),
    ] {
        headers.insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    headers.insert(
        HeaderName::from_static("x-rpc-device_id"),
        HeaderValue::from_str(&device_id)
            .map_err(|_| FetchError::InvalidDevice("MYS_DEVICE_ID"))?,
    );
    if let Some(device_fp) = device_fp.or_else(|| cookie.get("DEVICEFP")) {
        headers.insert(
            HeaderName::from_static("x-rpc-device_fp"),
            HeaderValue::from_str(device_fp)
                .map_err(|_| FetchError::InvalidDevice("MYS_DEVICE_FP"))?,
        );
    }
    Ok(headers)
}

fn account_id(cookie: &Cookie) -> Option<&str> {
    ACCOUNT_KEYS.iter().find_map(|key| cookie.get(key))
}

/// 没有真实设备 ID 时，由账号 ID 派生一个稳定值，避免每次运行都像一台新设备。
fn derived_device_id(cookie: &Cookie) -> String {
    let seed = account_id(cookie).unwrap_or_default();
    let digest = Md5::digest(format!("hoyo-box-tracker:{seed}"));
    uuid::Builder::from_md5_bytes(digest.into())
        .into_uuid()
        .to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn client() -> MysClient {
        MysClient::new(&Cookie::new("ltuid_v2=1; ltoken_v2=x"), None, None).unwrap()
    }

    fn headers(cookie: &str) -> Result<HeaderMap, FetchError> {
        default_headers(&Cookie::new(cookie), None, None)
    }

    fn header<'a>(request: &'a Request, name: &str) -> &'a str {
        request.headers()[name].to_str().unwrap()
    }

    #[test]
    fn post_signs_exactly_the_bytes_it_sends() {
        let client = client();
        let payload = json!({"server": "cn_gf01", "role_id": "100000001", "character_ids": [1, 2]});
        let request = client
            .build_post(
                c::GENSHIN_CHARACTER_DETAIL_URL,
                Some(&c::GENSHIN_PAGE),
                &payload,
            )
            .unwrap();
        let sent = std::str::from_utf8(request.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(sent).unwrap(), payload);
        assert!(ds::verify(c::DS_SALT_X4, header(&request, "DS"), sent, ""));
    }

    #[test]
    fn get_signs_sorted_query() {
        let client = client();
        let request = client
            .build_get(
                c::STARRAIL_AVATAR_INFO_URL,
                Some(&c::STARRAIL_PAGE),
                &[
                    ("server", "prod_gf_cn"),
                    ("role_id", "100000001"),
                    ("need_wiki", "true"),
                ],
            )
            .unwrap();
        let query = request.url().query().unwrap();
        assert_eq!(query, "need_wiki=true&role_id=100000001&server=prod_gf_cn");
        assert!(ds::verify(c::DS_SALT_X4, header(&request, "DS"), "", query));
    }

    #[test]
    fn record_requests_declare_one_consistent_windows_device() {
        let cookie = Cookie::new("ltuid_v2=1; ltoken_v2=x");
        let headers = default_headers(&cookie, Some("device-1"), Some("38d8000000001")).unwrap();
        for (name, expected) in [
            ("x-rpc-device_id", "device-1"),
            ("x-rpc-device_fp", "38d8000000001"),
            ("x-rpc-device_name", "Windows%20PC"),
            ("x-rpc-sys_version", "10.0"),
            ("x-rpc-app_version", c::APP_VERSION),
            ("x-rpc-client_type", "5"),
            ("origin", "https://webstatic.mihoyo.com"),
            ("referer", "https://webstatic.mihoyo.com/"),
        ] {
            assert_eq!(headers[name], expected, "{name}");
        }
        let user_agent = headers["user-agent"].to_str().unwrap();
        assert!(user_agent.contains("Windows NT 10.0"));
        assert!(user_agent.ends_with(&format!("miHoYoBBS/{}", c::APP_VERSION)));
        // 安卓应用包名与 Windows 身份矛盾，不应发送。
        assert!(!headers.contains_key("x-requested-with"));
    }

    #[test]
    fn page_markers_are_sent_only_to_record_endpoints() {
        let client = client();
        for (url, page, version, route) in [
            (
                c::GENSHIN_CHARACTER_LIST_URL,
                &c::GENSHIN_PAGE,
                "v7.2.2-gr-cn",
                "v7.2.2-gr-cn_#/ys/role/all",
            ),
            (
                c::STARRAIL_AVATAR_INFO_URL,
                &c::STARRAIL_PAGE,
                "v4.7.3",
                "v4.7.3_#/rpg/role",
            ),
        ] {
            let request = client.build_get(url, Some(page), &[]).unwrap();
            assert_eq!(header(&request, "x-rpc-tool_verison"), version);
            assert_eq!(header(&request, "x-rpc-page"), route);
        }
        let request = client.build_get(c::GAME_ROLES_URL, None, &[]).unwrap();
        assert!(!request.headers().contains_key("x-rpc-page"));
    }

    #[test]
    fn device_headers_prefer_argument_then_cookie_then_derived() {
        let web_cookie = Cookie::new("ltuid_v2=1; ltoken_v2=x; _MHYUUID=uuid-1; DEVICEFP=fp-1");
        let from_cookie = default_headers(&web_cookie, None, None).unwrap();
        assert_eq!(from_cookie["x-rpc-device_id"], "uuid-1");
        assert_eq!(from_cookie["x-rpc-device_fp"], "fp-1");

        let explicit = default_headers(&web_cookie, Some("uuid-2"), None).unwrap();
        assert_eq!(explicit["x-rpc-device_id"], "uuid-2");

        let first = headers("ltuid_v2=1; ltoken_v2=x").unwrap();
        let second = headers("ltuid_v2=1; ltoken_v2=x").unwrap();
        assert_eq!(first["x-rpc-device_id"], second["x-rpc-device_id"]);
        assert!(!first.contains_key("x-rpc-device_fp"));
    }

    #[test]
    fn rejects_incomplete_or_placeholder_cookie() {
        for cookie in [
            "ltuid_v2=1",
            "ltoken_v2=x",
            "ltuid_v2=1; ltoken_v2=你的ltoken",
        ] {
            let err = headers(cookie).unwrap_err();
            assert_eq!(err.code(), "INVALID_COOKIE", "{cookie}");
        }
    }

    #[test]
    fn cookie_header_is_marked_sensitive() {
        let headers = headers("ltuid_v2=1; ltoken_v2=top-secret").unwrap();
        assert!(!format!("{headers:?}").contains("top-secret"));
    }

    #[test]
    fn api_messages_are_single_line_and_bounded_by_character_count() {
        let body = json!({"retcode": -1, "message": " \r\n甲\t乙\0丙\u{2028}丁\u{2029} "});
        let error = parse_envelope(body.to_string().as_bytes()).unwrap_err();
        assert!(error.to_string().contains("甲 乙 丙 丁"));
        assert_eq!(clean_message("\0\r\n  "), "无附加信息");
        let exact = "界".repeat(200);
        assert_eq!(clean_message(&exact), exact);
        assert_eq!(
            clean_message(&"界".repeat(201)),
            format!("{}…", "界".repeat(199))
        );
    }

    #[test]
    fn maps_retcodes_to_structured_errors() {
        for (retcode, code) in [
            (10001, "LOGIN_EXPIRED"),
            (-100, "LOGIN_EXPIRED"),
            (1034, "VERIFICATION_REQUIRED"),
            (-101, "LOGIN_EXPIRED"),
            (-10001, "SIGNATURE_REJECTED"),
            (-464, "SIGNATURE_REJECTED"),
            (10101, "RATE_LIMITED"),
            (10102, "DATA_NOT_ACCESSIBLE"),
            (-502, "API_ERROR"),
        ] {
            let body = json!({"retcode": retcode, "message": "m", "data": null}).to_string();
            let err = parse_envelope(body.as_bytes()).unwrap_err();
            let payload = serde_json::to_value(&err).unwrap();
            assert_eq!(payload["code"], code);
            assert_eq!(payload["retcode"], retcode);
        }
    }

    #[test]
    fn malformed_responses_do_not_panic() {
        for body in [
            "",
            "<html></html>",
            "[]",
            "{}",
            r#"{"retcode":0,"data":null}"#,
        ] {
            let err = parse_envelope(body.as_bytes()).unwrap_err();
            assert_eq!(err.code(), "INVALID_RESPONSE", "{body}");
        }
    }
}
