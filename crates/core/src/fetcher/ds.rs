//! 米游社 DS（Dynamic Secret）签名，使用哪种算法取决于接口：
//!
//! - DS1：`md5("salt={salt}&t={秒级时间戳}&r={6 位随机字符}")`，不涉及请求内容；
//! - DS2：`md5("salt={salt}&t={秒级时间戳}&r={随机数}&b={请求体}&q={按键排序的查询串}")`。

use std::time::{SystemTime, UNIX_EPOCH};

use md5::{Digest, Md5};

/// 生成 DS2 算法的 `DS` 请求头。
///
/// `salt` 须与请求头中的 `x-rpc-client_type` 配套。
/// `body` 必须与实际发送的请求体逐字节一致；`sorted_query` 须按键名升序拼接。
pub(crate) fn generate(salt: &str, body: &str, sorted_query: &str) -> String {
    let timestamp = now_secs();
    // 米游社客户端不会使用 100000 这个边界值，故从 100001 开始。
    let nonce = rand::random_range(100_001..=200_000);
    sign(salt, timestamp, nonce, body, sorted_query)
}

/// 生成 DS1 算法的 `DS` 请求头。`salt` 须与请求头中的 `x-rpc-app_version` 配套。
pub(crate) fn generate_ds1(salt: &str) -> String {
    const CHARSET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let nonce: String = (0..6)
        .map(|_| char::from(CHARSET[rand::random_range(0..CHARSET.len())]))
        .collect();
    sign_ds1(salt, now_secs(), &nonce)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn sign(salt: &str, timestamp: u64, nonce: u32, body: &str, sorted_query: &str) -> String {
    let hex = md5_hex(&format!(
        "salt={salt}&t={timestamp}&r={nonce}&b={body}&q={sorted_query}"
    ));
    format!("{timestamp},{nonce},{hex}")
}

fn sign_ds1(salt: &str, timestamp: u64, nonce: &str) -> String {
    let hex = md5_hex(&format!("salt={salt}&t={timestamp}&r={nonce}"));
    format!("{timestamp},{nonce},{hex}")
}

fn md5_hex(text: &str) -> String {
    let digest = Md5::digest(text);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
pub(crate) fn verify(salt: &str, ds: &str, body: &str, sorted_query: &str) -> bool {
    let mut parts = ds.split(',');
    let timestamp = parts.next().unwrap().parse().unwrap();
    let nonce = parts.next().unwrap().parse().unwrap();
    sign(salt, timestamp, nonce, body, sorted_query) == ds
}

#[cfg(test)]
pub(crate) fn verify_ds1(salt: &str, ds: &str) -> bool {
    let parts: Vec<_> = ds.split(',').collect();
    let [timestamp, nonce, _] = parts[..] else {
        return false;
    };
    nonce.len() == 6 && sign_ds1(salt, timestamp.parse().unwrap(), nonce) == ds
}

#[cfg(test)]
mod tests {
    use super::{super::constants::DS_SALT_X4, *};

    /// 期望值由 Python `hashlib.md5` 独立计算。
    #[test]
    fn matches_reference_vectors() {
        assert_eq!(
            sign(
                DS_SALT_X4,
                1_700_000_000,
                123_456,
                "",
                "role_id=100000001&server=cn_gf01"
            ),
            "1700000000,123456,0cea3ef09388c60574ce981a0a397a3d"
        );
        assert_eq!(
            sign(
                DS_SALT_X4,
                1_700_000_000,
                123_456,
                r#"{"role_id":"100000001","server":"cn_gf01"}"#,
                ""
            ),
            "1700000000,123456,0243206a4ea06a9a7ade2c2a3cc61d15"
        );
    }

    /// 期望值同样由 Python `hashlib.md5` 独立计算。
    #[test]
    fn ds1_matches_reference_vectors() {
        assert_eq!(
            sign_ds1("d07ea534b4de60624e6fdeaab893c2f6", 1_700_000_000, "a1b2c3"),
            "1700000000,a1b2c3,3b626f3d7ffa0207d407edec9ed93e1f"
        );
        assert_eq!(
            sign_ds1("salt", 1, "zzzzzz"),
            "1,zzzzzz,802e6fdc815ba6cb36ceeadf3234f916"
        );
    }

    #[test]
    fn generated_ds1_is_self_consistent() {
        let ds = generate_ds1("salt");
        assert!(verify_ds1("salt", &ds), "{ds}");
        assert!(!verify_ds1("other", &ds));
        let nonce = ds.split(',').nth(1).unwrap();
        assert!(
            nonce
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        );
    }

    #[test]
    fn generated_ds_is_self_consistent() {
        let ds = generate(DS_SALT_X4, "{}", "a=1");
        assert!(verify(DS_SALT_X4, &ds, "{}", "a=1"));
        assert!(!verify(DS_SALT_X4, &ds, "{ }", "a=1"));
    }
}
