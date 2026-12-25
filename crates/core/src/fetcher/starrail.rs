//! 《崩坏：星穹铁道》全角色拉取。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Channel, FetchError, MysClient, constants as c, data_array, names, parse_cn_uid};

/// `avatar/info` 的原始响应信封，未做任何裁剪。
///
/// 该接口一次返回角色列表及各自的光锥、遗器、位面饰品、行迹、星魂与面板属性。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StarRailRaw {
    pub avatar_info: Value,
}

impl StarRailRaw {
    pub fn character_names(&self) -> Result<Vec<&str>, FetchError> {
        Ok(names(data_array(&self.avatar_info, "avatar_list")?))
    }
}

/// 由国服 UID 得知所在的区服。
pub(super) fn starrail_region(uid: &str) -> Result<&'static str, FetchError> {
    Ok(match parse_cn_uid(uid)? {
        Channel::Official => "prod_gf_cn",
        Channel::Bilibili => "prod_qd_cn",
    })
}

impl MysClient {
    /// 拉取星铁全角色详情，共 1 次请求。
    pub async fn fetch_starrail(&self, uid: &str) -> Result<StarRailRaw, FetchError> {
        let server = starrail_region(uid)?;
        let avatar_info = self
            .get(
                c::STARRAIL_AVATAR_INFO_URL,
                Some(&c::STARRAIL_PAGE),
                &[("need_wiki", "true"), ("role_id", uid), ("server", server)],
            )
            .await?;
        if data_array(&avatar_info, "avatar_list")?.is_empty() {
            return Err(FetchError::InvalidResponse("星铁角色列表为空".to_owned()));
        }
        Ok(StarRailRaw { avatar_info })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_names_from_avatar_list() {
        let raw = StarRailRaw {
            avatar_info: json!({"data": {"avatar_list": [{"id": 1310, "name": "流萤"}]}}),
        };
        assert_eq!(raw.character_names().unwrap(), ["流萤"]);

        let broken = StarRailRaw {
            avatar_info: json!({"data": {}}),
        };
        assert_eq!(
            broken.character_names().unwrap_err().code(),
            "INVALID_RESPONSE"
        );
    }
}
