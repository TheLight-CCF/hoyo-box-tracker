//! 双游原始 JSON 反序列化的公共部分。
//!
//! 字段按是否影响变更历史分为两类：
//!
//! - **关键字段**（参与 `build_hash` 与 Diff）必填。缺失或类型不符时跳过该角色，由
//!   [`carry_over`](super::carry_over) 沿用上次的数据。若改为取默认值，「0 级」「没有遗器」
//!   这样的假数据就会被当成变更写进历史。
//! - **其他字段**以 `#[serde(default, deserialize_with = "lenient")]` 兜底，缺失、为 null 或
//!   类型不符时取默认值，不影响角色本身。

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::Value;

use super::build_hash;
use crate::{
    fetcher::FetchError,
    models::{Character, Stat},
};

/// 关键字段：必须存在，但允许以 null 表示「空」。
pub(super) fn nullable<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

/// 非关键字段：为 null 或类型不符时取默认值。
pub(super) fn lenient<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    let value = Value::deserialize(deserializer)?;
    Ok(Option::deserialize(value)
        .unwrap_or_else(|err| {
            tracing::warn!(%err, "米游社字段类型有变，已取默认值");
            None
        })
        .unwrap_or_default())
}

/// 逐个转换角色并计算 `build_hash`。个别角色解析失败时跳过，全部失败才报错。
pub(super) fn characters<T: DeserializeOwned>(
    entries: &[Value],
    convert: impl Fn(T) -> Character,
) -> Result<BTreeMap<u32, Character>, FetchError> {
    let mut failure = "角色列表为空".to_owned();
    let mut characters = BTreeMap::new();
    for entry in entries {
        match T::deserialize(entry) {
            Ok(raw) => {
                let mut character = convert(raw);
                character.build_hash = build_hash(&character);
                characters.insert(character.id, character);
            }
            Err(err) => {
                tracing::warn!(%err, "角色数据格式有变，已跳过该角色");
                failure = format!("角色数据格式有变（{err}）");
            }
        }
    }
    if characters.is_empty() {
        return Err(FetchError::InvalidResponse(failure));
    }
    Ok(characters)
}

/// 主词条、副词条或面板属性。
#[derive(Deserialize)]
pub(super) struct RawProperty {
    property_type: u32,
    /// 面板属性的字段名是 `final`，即包含加成的最终值。
    #[serde(alias = "final")]
    value: String,
    #[serde(default, deserialize_with = "lenient")]
    times: u32,
    /// 星铁会预告强化后才解锁的副词条，此时尚未生效。
    #[serde(default, deserialize_with = "lenient")]
    is_preview: bool,
}

/// 响应自带的属性名称表，形如 `{ "20": { "name": "暴击率" } }`。
pub(super) struct PropertyNames<'a>(Option<&'a Value>);

impl<'a> PropertyNames<'a> {
    pub(super) fn new(envelope: &'a Value, key: &str) -> Self {
        Self(envelope.get("data").and_then(|data| data.get(key)))
    }

    pub(super) fn stat(&self, raw: RawProperty) -> Stat {
        let name = self
            .0
            .and_then(|table| table.get(raw.property_type.to_string()))
            .and_then(|info| info.get("name"))
            .and_then(Value::as_str)
            .map_or_else(|| format!("未知属性 {}", raw.property_type), str::to_owned);
        Stat {
            property_type: raw.property_type,
            name,
            value: raw.value,
            times: None,
            is_preview: false,
        }
    }

    pub(super) fn panel(&self, raw: Vec<RawProperty>) -> Vec<Stat> {
        raw.into_iter()
            .map(|property| self.stat(property))
            .collect()
    }

    /// 副词条，包括尚未解锁的预告词条。
    pub(super) fn sub_stats(&self, raw: Vec<RawProperty>) -> Vec<Stat> {
        raw.into_iter()
            .map(|property| Stat {
                times: Some(property.times),
                is_preview: property.is_preview,
                ..self.stat(property)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::{convert_starrail, samples};

    #[test]
    fn only_the_broken_character_is_skipped() {
        let good = samples::starrail_entry();
        for (field, value) in [
            ("level", json!("80")),
            ("relics", json!([{ "id": 61_191 }])),
            ("equip", json!({ "id": 23_025, "level": 80 })),
        ] {
            let mut broken = good.clone();
            broken["id"] = json!(1005);
            broken[field] = value;
            let raw = samples::starrail_raw(vec![broken, good.clone(), json!("garbage")]);
            let snapshot = convert_starrail(&raw, samples::UID, 0).unwrap();
            assert!(snapshot.characters.keys().eq(&[1310]), "{field}");
        }
    }

    /// 关键字段改名时必须报错。若静默取默认值，所有角色都会被误报为卸下装备。
    #[test]
    fn renamed_key_field_is_an_error_instead_of_fake_data() {
        for field in [
            "id",
            "name",
            "element",
            "level",
            "rank",
            "equip",
            "relics",
            "ornaments",
            "skills",
            "servant_detail",
        ] {
            let mut entry = samples::starrail_entry();
            entry.as_object_mut().unwrap().remove(field);
            let raw = samples::starrail_raw(vec![entry]);
            let err = convert_starrail(&raw, samples::UID, 0).unwrap_err();
            assert_eq!(err.code(), "INVALID_RESPONSE", "{field}");
            assert!(err.to_string().contains(&format!("`{field}`")), "{err}");
        }
    }

    #[test]
    fn empty_or_missing_list_is_an_error() {
        for raw in [
            samples::starrail_raw(Vec::new()),
            crate::fetcher::StarRailRaw {
                avatar_info: json!({ "data": {} }),
            },
        ] {
            let err = convert_starrail(&raw, samples::UID, 0).unwrap_err();
            assert_eq!(err.code(), "INVALID_RESPONSE");
        }
    }
}
