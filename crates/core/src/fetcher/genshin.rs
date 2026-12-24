//! 《原神》全角色拉取：角色列表 + 详情（武器/圣遗物/天赋/命座/面板属性）。

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Channel, FetchError, MysClient, constants as c, data_array, names, parse_cn_uid};

/// 两个接口的原始响应信封，未做任何裁剪。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenshinRaw {
    pub character_list: Value,
    pub character_detail: Value,
}

impl GenshinRaw {
    pub fn character_names(&self) -> Result<Vec<&str>, FetchError> {
        Ok(names(data_array(&self.character_list, "list")?))
    }

    /// 详情接口实际返回的角色数，用于核对是否有遗漏。
    pub fn detail_count(&self) -> Result<usize, FetchError> {
        Ok(data_array(&self.character_detail, "list")?.len())
    }
}

impl MysClient {
    /// 拉取原神全角色详情，共 2 次请求：先取角色 ID，再一次性批量取详情。
    pub async fn fetch_genshin(&self, uid: &str) -> Result<GenshinRaw, FetchError> {
        let server = match parse_cn_uid(uid)? {
            Channel::Official => "cn_gf01",
            Channel::Bilibili => "cn_qd01",
        };

        let character_list = self
            .post(
                c::GENSHIN_CHARACTER_LIST_URL,
                Some(&c::GENSHIN_PAGE),
                &json!({ "role_id": uid, "server": server }),
            )
            .await?;
        let character_ids = character_ids(&character_list)?;

        let character_detail = self
            .post(
                c::GENSHIN_CHARACTER_DETAIL_URL,
                Some(&c::GENSHIN_PAGE),
                &json!({ "role_id": uid, "server": server, "character_ids": character_ids }),
            )
            .await?;

        let raw = GenshinRaw {
            character_list,
            character_detail,
        };
        let detail_count = raw.detail_count()?;
        if detail_count != character_ids.len() {
            tracing::warn!(
                expected = character_ids.len(),
                actual = detail_count,
                "原神详情数量与角色列表不一致"
            );
        }
        Ok(raw)
    }
}

fn character_ids(character_list: &Value) -> Result<Vec<i64>, FetchError> {
    let characters = data_array(character_list, "list")?;
    let ids: Vec<i64> = characters
        .iter()
        .filter_map(|character| character.get("id").and_then(Value::as_i64))
        .collect();
    if ids.len() != characters.len() {
        tracing::warn!(
            skipped = characters.len() - ids.len(),
            "部分原神角色缺少 id，已跳过"
        );
    }
    if ids.is_empty() {
        return Err(FetchError::InvalidResponse("原神角色列表为空".to_owned()));
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_ids_and_names_defensively() {
        let raw = GenshinRaw {
            character_list: json!({"data": {"list": [
                {"id": 10000089, "name": "芙宁娜"},
                {"name": "缺少ID"},
                {"id": 10000002}
            ]}}),
            character_detail: json!({"data": {"list": [{}, {}]}}),
        };
        assert_eq!(
            character_ids(&raw.character_list).unwrap(),
            [10000089, 10000002]
        );
        assert_eq!(
            raw.character_names().unwrap(),
            ["芙宁娜", "缺少ID", "<未知角色>"]
        );
        assert_eq!(raw.detail_count().unwrap(), 2);
    }

    #[test]
    fn missing_or_empty_list_is_an_error() {
        for envelope in [json!({"data": {}}), json!({"data": {"list": []}})] {
            assert_eq!(
                character_ids(&envelope).unwrap_err().code(),
                "INVALID_RESPONSE"
            );
        }
    }
}
