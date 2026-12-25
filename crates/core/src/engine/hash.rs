//! 角色养成状态的指纹。

use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::models::{Character, Equip, Stat, Talent, WeaponInfo};

/// 计算 `build_hash`：等级、命座 / 星魂、天赋 / 行迹、武器、装备及其词条的 SHA-256（十六进制）。
///
/// 只收录 [`diff`](super::diff()) 会比较的数值，因此哈希相同就一定没有变更事件。名称等文案和
/// 副词条的返回顺序不影响结果；面板没有对应的事件类型，也不计入。
pub fn build_hash(character: &Character) -> String {
    let state = json!([
        character.level,
        character.rank,
        character
            .detail
            .talents()
            .iter()
            .map(talent_key)
            .collect::<Vec<_>>(),
        character.weapon_info.as_ref().map(weapon_key),
        character.detail.equips().map(equip_key).collect::<Vec<_>>(),
    ]);
    Sha256::digest(state.to_string())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// 天赋 / 行迹中参与比较的数值。加成随命座 / 星魂而定，不单独计入。
fn talent_key(talent: &Talent) -> (&str, u32) {
    (&talent.kind, talent.level)
}

/// 武器中参与比较的数值。
pub(super) fn weapon_key(weapon: &WeaponInfo) -> [u32; 3] {
    [weapon.id, weapon.level, weapon.refinement]
}

/// 装备中参与比较的数值。
#[derive(PartialEq, Serialize)]
pub(super) struct EquipKey<'a> {
    id: u32,
    level: u32,
    main_stat: (u32, &'a str),
    sub_stats: Vec<(u32, &'a str)>,
}

pub(super) fn equip_key(equip: &Equip) -> EquipKey<'_> {
    let active = equip.sub_stats.iter().filter(|stat| !stat.is_preview);
    let mut sub_stats: Vec<_> = active.map(stat_key).collect();
    sub_stats.sort_unstable();
    EquipKey {
        id: equip.id,
        level: equip.level,
        main_stat: stat_key(&equip.main_stat),
        sub_stats,
    }
}

fn stat_key(stat: &Stat) -> (u32, &str) {
    (stat.property_type, &stat.value)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::Value;

    use super::{
        super::{convert_starrail, samples},
        *,
    };

    fn hash(edit: impl FnOnce(&mut Value)) -> String {
        let mut entry = samples::starrail_entry();
        edit(&mut entry);
        let raw = samples::starrail_raw(vec![entry]);
        let snapshot = convert_starrail(&raw, samples::UID, 0).unwrap();
        snapshot.characters[&1310].build_hash.clone()
    }

    /// 期望值由 Python `hashlib.sha256` 独立计算。
    #[test]
    fn matches_reference_vector() {
        assert_eq!(
            hash(|_| {}),
            "f506a6483f908636d14f37eb6fa6e5bd3acf96cfa7293a6afe2e78b8ec72d487"
        );
    }

    #[test]
    fn every_tracked_value_changes_the_hash() {
        let edits: [fn(&mut Value); 13] = [
            |_| {},
            |entry| entry["level"] = json!(80),
            |entry| entry["rank"] = json!(2),
            |entry| entry["skills"][0]["level"] = json!(5),
            |entry| entry["equip"] = Value::Null,
            |entry| entry["equip"]["id"] = json!(23_026),
            |entry| entry["equip"]["level"] = json!(70),
            |entry| entry["equip"]["rank"] = json!(2),
            |entry| entry["relics"][0]["id"] = json!(61_181),
            |entry| entry["relics"][0]["level"] = json!(12),
            |entry| entry["relics"][0]["main_property"]["value"] = json!("604"),
            |entry| entry["relics"][0]["properties"][0]["value"] = json!("23.3%"),
            |entry| entry["ornaments"] = json!([]),
        ];
        let hashes: BTreeSet<_> = edits.iter().map(hash).collect();
        assert_eq!(hashes.len(), edits.len());
    }

    #[test]
    fn text_order_and_untracked_values_do_not_change_the_hash() {
        let edits: [fn(&mut Value); 7] = [
            |entry| entry["name"] = json!("改名"),
            |entry| entry["equip"]["name"] = json!("改名"),
            |entry| entry["equip"]["icon"] = json!("https://example.com/a.png"),
            |entry| entry["relics"][0]["properties"][0]["times"] = json!(9),
            |entry| {
                let preview = json!({ "property_type": 52, "value": "3.2%", "is_preview": true });
                let properties = &mut entry["relics"][0]["properties"];
                properties.as_array_mut().unwrap().push(preview);
            },
            |entry| {
                for list in ["/relics", "/relics/0/properties"] {
                    let list = entry.pointer_mut(list).unwrap();
                    list.as_array_mut().unwrap().reverse();
                }
            },
            |entry| entry["properties"] = json!([{ "property_type": 4, "final": "138" }]),
        ];
        for (index, edit) in edits.iter().enumerate() {
            assert_eq!(hash(edit), hash(|_| {}), "第 {index} 项");
        }
    }
}
