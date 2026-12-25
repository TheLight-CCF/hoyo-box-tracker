//! 《崩坏：星穹铁道》响应 → 标准快照。

use serde::Deserialize;

use super::raw::{PropertyNames, RawProperty, characters, lenient, nullable};
use crate::{
    fetcher::{FetchError, StarRailRaw, data_array},
    models::{
        AccountSnapshot, BuildDetail, Character, Equip, Game, StarRailBuild, Talent, WeaponInfo,
    },
};

/// 有等级的行迹的 `point_type`：2 为角色技能，4 为忆灵与欢愉技能。
/// 1（属性加成）与 3（额外能力）只有是否解锁之分。
const LEVELED_POINT_TYPES: [u32; 2] = [2, 4];

/// 秘技也属于角色技能，但不可升级。
const TECHNIQUE: &str = "秘技";

/// 转换《星穹铁道》的拉取结果。响应中不含 UID，须由调用方提供；`fetched_at` 为毫秒时间戳。
pub fn convert_starrail(
    raw: &StarRailRaw,
    uid: &str,
    fetched_at: i64,
) -> Result<AccountSnapshot, FetchError> {
    let envelope = &raw.avatar_info;
    let names = PropertyNames::new(envelope, "property_info");
    Ok(AccountSnapshot {
        game: Game::StarRail,
        uid: uid.to_owned(),
        fetched_at,
        characters: characters(data_array(envelope, "avatar_list")?, |entry| {
            character(entry, &names)
        })?,
    })
}

#[derive(Deserialize)]
struct RawCharacter {
    id: u32,
    name: String,
    element: String,
    level: u32,
    rank: u32,
    /// 光锥，未装备时为 null。
    #[serde(deserialize_with = "nullable")]
    equip: Option<RawLightCone>,
    #[serde(deserialize_with = "nullable")]
    relics: Vec<RawRelic>,
    #[serde(deserialize_with = "nullable")]
    ornaments: Vec<RawRelic>,
    #[serde(deserialize_with = "nullable")]
    skills: Vec<RawSkill>,
    #[serde(deserialize_with = "nullable")]
    servant_detail: RawServant,
    /// 只用于推算行迹加成。缺失时加成按 0 计，Diff 会再核对显示的等级，不会因此误报升级。
    #[serde(default, deserialize_with = "lenient")]
    ranks: Vec<RawRank>,
    #[serde(default, deserialize_with = "lenient")]
    rarity: u32,
    #[serde(default, deserialize_with = "lenient")]
    icon: String,
    #[serde(default, deserialize_with = "lenient")]
    properties: Vec<RawProperty>,
}

#[derive(Deserialize)]
struct RawLightCone {
    id: u32,
    level: u32,
    rank: u32,
    #[serde(default, deserialize_with = "lenient")]
    name: String,
    #[serde(default, deserialize_with = "lenient")]
    rarity: u32,
    #[serde(default, deserialize_with = "lenient")]
    icon: String,
}

/// 遗器或位面饰品。
#[derive(Deserialize)]
struct RawRelic {
    id: u32,
    pos: u32,
    level: u32,
    main_property: RawProperty,
    #[serde(deserialize_with = "nullable")]
    properties: Vec<RawProperty>,
    #[serde(default, deserialize_with = "lenient")]
    name: String,
    #[serde(default, deserialize_with = "lenient")]
    rarity: u32,
}

/// 忆灵。没有忆灵的角色也有此字段，只是技能列表为空。
#[derive(Default, Deserialize)]
struct RawServant {
    #[serde(deserialize_with = "nullable")]
    servant_skills: Vec<RawSkill>,
}

#[derive(Deserialize)]
struct RawSkill {
    point_type: u32,
    level: u32,
    skill_stages: Vec<RawStage>,
}

#[derive(Deserialize)]
struct RawStage {
    /// 技能类型，如「普攻」。
    remake: String,
}

/// 一个星魂。
#[derive(Default, Deserialize)]
#[serde(default)]
struct RawRank {
    is_unlocked: bool,
    desc: String,
}

fn character(raw: RawCharacter, names: &PropertyNames) -> Character {
    Character {
        id: raw.id,
        name: raw.name,
        rarity: raw.rarity,
        element: raw.element,
        icon: raw.icon,
        level: raw.level,
        rank: raw.rank,
        weapon_info: raw.equip.map(|light_cone| WeaponInfo {
            id: light_cone.id,
            name: light_cone.name,
            rarity: light_cone.rarity,
            icon: light_cone.icon,
            level: light_cone.level,
            refinement: light_cone.rank,
        }),
        build_hash: String::new(),
        detail: BuildDetail::StarRail(StarRailBuild {
            traces: raw
                .skills
                .into_iter()
                .chain(raw.servant_detail.servant_skills)
                .filter_map(|skill| trace(skill, &raw.ranks))
                .collect(),
            relics: relics(raw.relics, names),
            ornaments: relics(raw.ornaments, names),
            panel: names.panel(raw.properties),
        }),
    }
}

fn relics(raw: Vec<RawRelic>, names: &PropertyNames) -> Vec<Equip> {
    let mut relics: Vec<_> = raw
        .into_iter()
        .map(|relic| Equip {
            id: relic.id,
            pos: relic.pos,
            name: relic.name,
            rarity: relic.rarity,
            level: relic.level,
            set: None,
            main_stat: names.stat(relic.main_property),
            sub_stats: names.sub_stats(relic.properties),
        })
        .collect();
    relics.sort_by_key(|relic| relic.pos);
    relics
}

/// 提取有等级的行迹，其余返回 `None`。
fn trace(skill: RawSkill, ranks: &[RawRank]) -> Option<Talent> {
    let kind = skill.skill_stages.into_iter().next()?.remake;
    if !LEVELED_POINT_TYPES.contains(&skill.point_type) || kind == TECHNIQUE {
        return None;
    }
    let bonus = rank_bonus(&kind, ranks);
    Some(Talent {
        kind,
        level: skill.level.saturating_sub(bonus),
        bonus,
    })
}

/// 已激活的星魂给某项行迹加了多少级。
///
/// 接口给出的行迹等级已含加成，但没有标明加了多少，只能从星魂效果的文案推算，格式如
/// 「战技等级+2，最多不超过15级；忆灵天赋等级+1，最多不超过10级。」
fn rank_bonus(kind: &str, ranks: &[RawRank]) -> u32 {
    ranks
        .iter()
        .filter(|rank| rank.is_unlocked)
        .flat_map(|rank| rank.desc.split(['，', '；', '。', '\n']))
        .filter_map(|clause| clause.trim().split_once("等级+"))
        // 必须整词相等，否则「忆灵天赋」会被算进「天赋」。
        .filter(|(name, _)| *name == kind)
        .filter_map(|(_, amount)| amount.parse::<u32>().ok())
        .sum()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{super::samples, *};

    fn build(character: &Character) -> &StarRailBuild {
        let BuildDetail::StarRail(build) = &character.detail else {
            panic!("{} 的配装类型不符", character.name);
        };
        build
    }

    fn convert(entry: Value) -> Character {
        let raw = samples::starrail_raw(vec![entry]);
        let snapshot = convert_starrail(&raw, samples::UID, 0).unwrap();
        snapshot.characters.into_values().next().unwrap()
    }

    #[test]
    fn real_sample_is_converted_completely() {
        let raw = samples::starrail();
        let snapshot = convert_starrail(&raw, samples::UID, 42).unwrap();
        assert_eq!(snapshot.game, Game::StarRail);
        assert_eq!(snapshot.uid, samples::UID);
        assert_eq!(snapshot.fetched_at, 42);

        let entries = data_array(&raw.avatar_info, "avatar_list").unwrap();
        assert_eq!(snapshot.characters.len(), entries.len());
        // 按 ID 对齐后与原始 JSON 逐项核对。
        for entry in entries {
            let id = u32::deserialize(&entry["id"]).unwrap();
            let character = &snapshot.characters[&id];
            let name = &character.name;
            assert_eq!(character.id, id);
            assert_eq!(*name, entry["name"]);
            assert_eq!(character.element, entry["element"], "{name}");
            assert_eq!(character.icon, entry["icon"], "{name}");
            assert_eq!(character.rarity, entry["rarity"], "{name}");
            assert_eq!(character.level, entry["level"], "{name}");
            assert_eq!(character.rank, entry["rank"], "{name}");
            assert_eq!(character.build_hash.len(), 64, "{name}");

            match &character.weapon_info {
                None => assert!(entry["equip"].is_null(), "{name}"),
                Some(weapon) => {
                    assert_eq!(weapon.id, entry["equip"]["id"], "{name}");
                    assert_eq!(weapon.name, entry["equip"]["name"], "{name}");
                    assert_eq!(weapon.icon, entry["equip"]["icon"], "{name}");
                    assert_eq!(weapon.level, entry["equip"]["level"], "{name}");
                    assert_eq!(weapon.refinement, entry["equip"]["rank"], "{name}");
                }
            }

            let build = build(character);
            for (relics, key, slots) in [
                (&build.relics, "relics", 1..=4),
                (&build.ornaments, "ornaments", 5..=6),
            ] {
                let raw_relics = entry[key].as_array().unwrap();
                assert_eq!(relics.len(), raw_relics.len(), "{name}");
                for (relic, raw_relic) in relics.iter().zip(raw_relics) {
                    assert!(slots.contains(&relic.pos), "{name}");
                    assert_eq!(relic.id, raw_relic["id"], "{name}");
                    assert_eq!(relic.pos, raw_relic["pos"], "{name}");
                    assert_eq!(relic.name, raw_relic["name"], "{name}");
                    assert_eq!(relic.level, raw_relic["level"], "{name}");
                    assert_eq!(relic.main_stat.value, raw_relic["main_property"]["value"]);
                    let properties = raw_relic["properties"].as_array().unwrap();
                    assert_eq!(relic.sub_stats.len(), properties.len(), "{name}");
                    for (stat, property) in relic.sub_stats.iter().zip(properties) {
                        assert_eq!(stat.value, property["value"], "{name}");
                        assert_eq!(stat.times.unwrap(), property["times"], "{name}");
                        assert_eq!(stat.is_preview, property["is_preview"], "{name}");
                    }
                }
            }

            let kinds: Vec<_> = build
                .traces
                .iter()
                .map(|trace| trace.kind.as_str())
                .collect();
            assert!(
                kinds.starts_with(&["普攻", "战技", "终结技", "天赋"]),
                "{name}"
            );
            assert!(!kinds.contains(&TECHNIQUE), "{name}");
            let raw_skills = [&entry["skills"], &entry["servant_detail"]["servant_skills"]];
            for trace in &build.traces {
                let raw_skill = raw_skills
                    .iter()
                    .flat_map(|skills| skills.as_array().unwrap())
                    .find(|skill| skill["skill_stages"][0]["remake"] == trace.kind)
                    .unwrap();
                assert_eq!(trace.level + trace.bonus, raw_skill["level"], "{name}");
                assert!((1..=10).contains(&trace.level), "{name} {trace:?}");
                // 加成由文案推算，这里用接口自带的「受星魂影响」标志独立验证。
                assert_eq!(
                    trace.bonus > 0,
                    raw_skill["is_rank_work"],
                    "{name} {trace:?}"
                );
            }
            for stat in ["速度", "击破特攻", "效果命中", "效果抵抗"] {
                assert!(
                    build.panel.iter().any(|entry| entry.name == stat),
                    "{name} 的面板缺少{stat}"
                );
            }
        }
    }

    #[test]
    fn keeps_only_traces_that_have_levels() {
        use samples::starrail_skill as skill;
        let mut entry = samples::starrail_entry();
        entry["skills"] = json!([
            skill(2, "普攻", 7),
            skill(2, "秘技", 1),
            skill(3, "额外能力", 1),
            skill(1, "属性加成", 1),
            skill(4, "欢愉技", 10),
            { "point_type": 2, "level": 1, "skill_stages": [] }
        ]);
        entry["servant_detail"] = json!({ "servant_skills": [skill(4, "忆灵技", 6)] });

        let character = convert(entry);
        let traces: Vec<_> = build(&character)
            .traces
            .iter()
            .map(|trace| (trace.kind.as_str(), trace.level))
            .collect();
        assert_eq!(traces, [("普攻", 7), ("欢愉技", 10), ("忆灵技", 6)]);
    }

    #[test]
    fn eidolon_bonus_matches_the_whole_trace_name() {
        let rank = |is_unlocked: bool, desc: &str| RawRank {
            is_unlocked,
            desc: desc.to_owned(),
        };
        let ranks = [
            rank(
                true,
                "战技等级+2，最多不超过15级；天赋等级+2，最多不超过15级。",
            ),
            rank(
                true,
                "普攻等级+1，最多不超过10级；忆灵天赋等级+1，最多不超过10级。",
            ),
            rank(true, "施放终结技时，使我方全体速度提高10%。"),
            rank(false, "终结技等级+2，最多不超过15级。"),
        ];
        for (kind, bonus) in [
            ("战技", 2),
            ("天赋", 2),
            ("普攻", 1),
            ("忆灵天赋", 1),
            ("终结技", 0),
            ("忆灵技", 0),
        ] {
            assert_eq!(rank_bonus(kind, &ranks), bonus, "{kind}");
        }
    }

    #[test]
    fn locked_preview_affixes_are_marked() {
        let mut entry = samples::starrail_entry();
        entry["relics"][0]["properties"][1]["is_preview"] = json!(true);
        let character = convert(entry);
        let sub_stats: Vec<_> = build(&character).relics[0]
            .sub_stats
            .iter()
            .map(|stat| (stat.property_type, stat.times, stat.is_preview))
            .collect();
        assert_eq!(sub_stats, [(59, Some(3), false), (51, Some(1), true)]);
    }

    #[test]
    fn character_without_equipment_is_valid() {
        let mut entry = samples::starrail_entry();
        entry["equip"] = Value::Null;
        entry["relics"] = Value::Null;
        entry["ornaments"] = json!([]);
        let character = convert(entry);
        assert_eq!(character.weapon_info, None);
        assert_eq!(character.detail.equips().count(), 0);
    }
}
