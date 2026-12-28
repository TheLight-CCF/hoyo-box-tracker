//! 国服米游社拉取层：只负责 HTTP、DS 签名与原始 JSON，不涉及存储和 Diff。

mod checkin;
mod client;
pub mod constants;
pub(crate) mod ds;
mod error;
mod gacha;
mod genshin;
mod genshin_weapons;
mod roles;
mod starrail;
mod starrail_gacha_act;

use serde_json::Value;

use crate::models::ItemIcon;
pub use checkin::{CheckinAward, CheckinClient, CheckinHome, CheckinInfo, CheckinOutcome};
pub use client::MysClient;
pub(crate) use client::{execute, read_limited};
pub use error::FetchError;
pub(crate) use error::serialize_error;
pub use gacha::{FetchedGacha, fetch_gacha_logs};
pub use genshin::GenshinRaw;
pub(crate) use genshin_weapons::fetch_genshin_weapon_index;
pub use roles::{GENSHIN_BIZ, GameRole, STARRAIL_BIZ, game_biz};
pub use starrail::StarRailRaw;
pub use starrail_gacha_act::{FetchedFiveStars, fetch_starrail_five_star_summaries};

/// 国服区服渠道。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Channel {
    /// 官服
    Official,
    /// B 服等渠道服
    Bilibili,
}

/// 校验国服 UID（9 位数字）并按首位判断渠道。两款游戏规则一致。
fn parse_cn_uid(uid: &str) -> Result<Channel, FetchError> {
    if uid.len() != 9 || !uid.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(FetchError::InvalidUid("国服 UID 应为 9 位数字"));
    }
    match uid.as_bytes()[0] {
        b'1'..=b'4' => Ok(Channel::Official),
        b'5' => Ok(Channel::Bilibili),
        b'6'..=b'9' => Err(FetchError::InvalidUid("这是国际服 UID，本工具仅支持国服")),
        _ => Err(FetchError::InvalidUid("无法识别的 UID 前缀")),
    }
}

/// 取出响应信封中 `data.<key>` 数组。
pub(crate) fn data_array<'a>(envelope: &'a Value, key: &str) -> Result<&'a [Value], FetchError> {
    envelope
        .get("data")
        .and_then(|data| data.get(key))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| FetchError::InvalidResponse(format!("缺少 data.{key} 数组")))
}

/// 提取一件物品的图标。图标只影响展示，缺少任何一项时返回 `None`，不影响其他内容。
fn item_icon(item: &Value, id_key: &str, name_key: &str) -> Option<ItemIcon> {
    let text = |key| Some(gacha::text(item, key)).filter(|text| !text.is_empty());
    Some(ItemIcon {
        item_id: text(id_key)?.parse().ok()?,
        name: text(name_key)?.trim().to_owned(),
        icon: text("icon")?,
    })
}

/// 提取角色名；个别条目缺名时以占位符代替，不影响整体结果。
fn names(characters: &[Value]) -> Vec<&str> {
    characters
        .iter()
        .map(|character| {
            character
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<未知角色>")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_cn_uid_channels() {
        assert_eq!(parse_cn_uid("100000001").unwrap(), Channel::Official);
        assert_eq!(parse_cn_uid("300000001").unwrap(), Channel::Official);
        assert_eq!(parse_cn_uid("500000001").unwrap(), Channel::Bilibili);
        for uid in [
            "",
            "12345678",
            "1000000001",
            "800000001",
            "000000001",
            "10000000a",
            "一二三",
        ] {
            assert_eq!(
                parse_cn_uid(uid).unwrap_err().code(),
                "INVALID_UID",
                "{uid}"
            );
        }
    }
}
