//! 供列表展示的角色概要。

use std::cmp::Reverse;

use serde::Serialize;

use crate::models::{AccountSnapshot, BuildDetail, Character, Stat, Talent, WeaponInfo};

/// 角色概要包含面板、套装与装备双爆分。完整内容见 [`Character`]。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CharacterSummary {
    pub id: u32,
    pub name: String,
    pub rarity: u32,
    pub element: String,
    pub level: u32,
    pub rank: u32,
    pub weapon_info: Option<WeaponInfo>,
    pub talents: Vec<Talent>,
    /// 核心面板。
    pub panel: Vec<Stat>,
    /// 已凑齐两件以上的套装，见 [`set_counts`]。
    pub sets: Vec<SetCount>,
    /// 已装备的圣遗物，或遗器与位面饰品的总件数。
    pub equip_count: usize,
    /// 仅按已装备主词条和生效副词条计算，结果保留一位小数。
    pub equip_crit_score: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetCount {
    pub name: String,
    pub count: usize,
}

/// 全部角色的概要，按养成程度由高到低排列。
pub fn roster(snapshot: &AccountSnapshot) -> Vec<CharacterSummary> {
    most_built_first(snapshot)
        .into_iter()
        .map(summary)
        .collect()
}

/// 依次按等级、稀有度、命座 / 星魂排序，相同时较新的角色（ID 较大）在前。
pub(super) fn most_built_first(snapshot: &AccountSnapshot) -> Vec<&Character> {
    let mut characters: Vec<_> = snapshot.characters.values().collect();
    characters.sort_by_key(|character| {
        Reverse((
            character.level,
            character.rarity,
            character.rank,
            character.id,
        ))
    });
    characters
}

/// 凑齐两件以上的套装，按部位先后排列。单件没有套装效果，不列出。
pub(super) fn set_counts(detail: &BuildDetail) -> Vec<SetCount> {
    let mut sets: Vec<SetCount> = Vec::new();
    for equip in detail.equips() {
        let name = equip.set_name();
        match sets.iter_mut().find(|set| set.name == name) {
            Some(set) => set.count += 1,
            None => sets.push(SetCount {
                name: name.to_owned(),
                count: 1,
            }),
        }
    }
    sets.retain(|set| set.count >= 2);
    sets
}

/// 与前端的 `critScore` 一致，以百万分之一百分点累加，最后舍入到一位小数。
pub(crate) fn equip_crit_score(detail: &BuildDetail) -> f64 {
    const SCALE: f64 = 1_000_000.0;
    let points = |stat: &Stat| {
        let weight = match (detail, stat.property_type) {
            (BuildDetail::Genshin(_), 20) | (BuildDetail::StarRail(_), 5 | 52) => 2.0,
            (BuildDetail::Genshin(_), 22) | (BuildDetail::StarRail(_), 6 | 53) => 1.0,
            _ => return 0.0,
        };
        let value = stat.value.replace([',', '，'], "");
        let decimal = value.trim();
        let decimal = decimal.strip_suffix(['%', '％']).unwrap_or(decimal).trim();
        match decimal.parse::<f64>() {
            Ok(number) if number.is_finite() => (number * SCALE).round() * weight,
            _ => 0.0,
        }
    };
    let total: f64 = detail
        .equips()
        .flat_map(|equip| {
            std::iter::once(&equip.main_stat)
                .chain(equip.sub_stats.iter().filter(|stat| !stat.is_preview))
        })
        .map(points)
        .sum();
    if total.is_finite() {
        (total / (SCALE / 10.0)).round() / 10.0
    } else {
        0.0
    }
}

fn summary(character: &Character) -> CharacterSummary {
    CharacterSummary {
        id: character.id,
        name: character.name.clone(),
        rarity: character.rarity,
        element: character.element.clone(),
        level: character.level,
        rank: character.rank,
        weapon_info: character.weapon_info.clone(),
        talents: character.detail.talents().to_vec(),
        panel: character.detail.panel().to_vec(),
        sets: set_counts(&character.detail),
        equip_count: character.detail.equips().count(),
        equip_crit_score: equip_crit_score(&character.detail),
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::{Value, json};

    use super::{
        super::{convert_genshin, convert_starrail, samples},
        *,
    };

    fn starrail(entries: Vec<Value>) -> AccountSnapshot {
        convert_starrail(&samples::starrail_raw(entries), samples::UID, 0).unwrap()
    }

    #[test]
    fn roster_serializes_equipment_only_crit_score() {
        #[derive(Deserialize)]
        struct Case {
            detail: BuildDetail,
            weapon_info: WeaponInfo,
            expected: f64,
        }
        let cases: Vec<Case> = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/equip-crit-score.json"
        ))
        .unwrap();
        for case in cases {
            let detail = case.detail;
            let empty = match &detail {
                BuildDetail::Genshin(build) => BuildDetail::Genshin(crate::models::GenshinBuild {
                    panel: build.panel.clone(),
                    ..Default::default()
                }),
                BuildDetail::StarRail(build) => {
                    BuildDetail::StarRail(crate::models::StarRailBuild {
                        panel: build.panel.clone(),
                        ..Default::default()
                    })
                }
            };
            let mut character = Character {
                id: 1,
                name: "测试角色".to_owned(),
                rarity: 5,
                element: String::new(),
                icon: String::new(),
                level: 80,
                rank: 6,
                weapon_info: Some(case.weapon_info),
                build_hash: String::new(),
                detail,
            };
            let summarized = summary(&character);
            let encoded = serde_json::to_value(&summarized).unwrap();
            assert_eq!(encoded["equip_crit_score"], case.expected, "{character:?}");
            character.weapon_info = None;
            character.rank = 0;
            character.level = 1;
            assert_eq!(summary(&character).equip_crit_score, case.expected);
            character.detail = empty;
            assert_eq!(summary(&character).equip_crit_score, 0.0);
        }
    }

    #[test]
    fn real_samples_are_summarized_completely() {
        for snapshot in [
            convert_genshin(&samples::genshin(), samples::UID, 0).unwrap(),
            convert_starrail(&samples::starrail(), samples::UID, 0).unwrap(),
        ] {
            let roster = roster(&snapshot);
            assert_eq!(roster.len(), snapshot.characters.len());
            for summary in &roster {
                let detail = &snapshot.characters[&summary.id].detail;
                assert_eq!(summary.talents, detail.talents(), "{}", summary.name);
                assert_eq!(summary.panel, detail.panel(), "{}", summary.name);
                let in_sets: usize = summary.sets.iter().map(|set| set.count).sum();
                assert!(in_sets <= summary.equip_count, "{}", summary.name);
            }
            assert!(
                roster
                    .iter()
                    .any(|summary| summary.sets.iter().any(|set| set.count == 4)),
                "样本中应当有凑齐 4 件套的角色"
            );
        }
    }

    #[test]
    fn starrail_sets_are_recognized_by_piece_names() {
        let mut entry = samples::starrail_entry();
        entry["relics"] = json!([
            samples::starrail_relic(61_191, 1, "铁骑的索敌战盔"),
            samples::starrail_relic(61_192, 2, "铁骑的摧坚铁腕"),
            samples::starrail_relic(61_013, 3, "过客的残绣风衣")
        ]);
        entry["ornaments"] = json!([
            samples::starrail_relic(63_165, 5, "铸炼宫的莲华灯芯"),
            samples::starrail_relic(63_166, 6, "铸炼宫的焰轮天绸")
        ]);
        let summary = roster(&starrail(vec![entry])).remove(0);
        let sets: Vec<_> = summary
            .sets
            .iter()
            .map(|set| (set.name.as_str(), set.count))
            .collect();
        assert_eq!(sets, [("铁骑", 2), ("铸炼宫", 2)]);
        assert_eq!(summary.equip_count, 5);
    }

    #[test]
    fn genshin_sets_use_the_official_names() {
        let mut entry = samples::genshin_entry();
        let set = json!({ "id": 2_150_481, "name": "炉火融炼之心" });
        entry["relics"][0]["set"] = set;
        let mut plume = entry["relics"][0].clone();
        plume["pos"] = json!(2);
        entry["relics"].as_array_mut().unwrap().push(plume);
        let raw = samples::genshin_raw(vec![entry]);
        let snapshot = convert_genshin(&raw, samples::UID, 0).unwrap();
        assert_eq!(
            roster(&snapshot)[0].sets,
            [SetCount {
                name: "炉火融炼之心".to_owned(),
                count: 2
            }]
        );
    }

    #[test]
    fn most_built_characters_come_first() {
        let entry = |id: u32, level: u32, rarity: u32, rank: u32| {
            let mut entry = samples::starrail_entry();
            entry["id"] = json!(id);
            entry["level"] = json!(level);
            entry["rarity"] = json!(rarity);
            entry["rank"] = json!(rank);
            entry
        };
        let snapshot = starrail(vec![
            entry(1, 70, 5, 6),
            entry(2, 80, 4, 6),
            entry(3, 80, 5, 0),
            entry(4, 80, 5, 2),
            entry(5, 80, 5, 0),
        ]);
        let ids: Vec<_> = roster(&snapshot).iter().map(|summary| summary.id).collect();
        assert_eq!(ids, [4, 5, 3, 2, 1]);
    }
}
