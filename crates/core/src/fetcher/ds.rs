//! 米游社 DS（Dynamic Secret）签名，DS2 算法：
//! `md5("salt={salt}&t={秒级时间戳}&r={随机数}&b={请求体}&q={按键排序的查询串}")`。

use std::time::{SystemTime, UNIX_EPOCH};

use md5::{Digest, Md5};

/// 生成 `DS` 请求头。
///
/// `salt` 须与请求头中的 `x-rpc-client_type` 配套。
/// `body` 必须与实际发送的请求体逐字节一致；`sorted_query` 须按键名升序拼接。
pub(crate) fn generate(salt: &str, body: &str, sorted_query: &str) -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    // 米游社客户端不会使用 100000 这个边界值，故从 100001 开始。
    let nonce = rand::random_range(100_001..=200_000);
    sign(salt, timestamp, nonce, body, sorted_query)
}

fn sign(salt: &str, timestamp: u64, nonce: u32, body: &str, sorted_query: &str) -> String {
    let digest = Md5::digest(format!(
        "salt={salt}&t={timestamp}&r={nonce}&b={body}&q={sorted_query}"
    ));
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{timestamp},{nonce},{hex}")
}

#[cfg(test)]
pub(crate) fn verify(salt: &str, ds: &str, body: &str, sorted_query: &str) -> bool {
    let mut parts = ds.split(',');
    let timestamp = parts.next().unwrap().parse().unwrap();
    let nonce = parts.next().unwrap().parse().unwrap();
    sign(salt, timestamp, nonce, body, sorted_query) == ds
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

    #[test]
    fn generated_ds_is_self_consistent() {
        let ds = generate(DS_SALT_X4, "{}", "a=1");
        assert!(verify(DS_SALT_X4, &ds, "{}", "a=1"));
        assert!(!verify(DS_SALT_X4, &ds, "{ }", "a=1"));
    }
}
