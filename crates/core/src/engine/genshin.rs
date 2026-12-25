//! 《原神》响应 → 标准快照。

use serde::Deserialize;

use super::raw::{PropertyNames, RawProperty, characters, lenient, nullable};
use crate::{
    fetcher::{FetchError, GenshinRaw, data_array},
    models::{
        AccountSnapshot, BuildDetail, Character, Equip, EquipSet, Game, GenshinBuild, Talent,
        WeaponInfo,
    },
};

/// 战斗天赋的 `skill_type`。其余为固有天赋，没有等级之分。
const COMBAT_TALENT: u32 = 1;

const TALENT_KINDS: [&str; 3] = ["普通攻击", "元素战技", "元素爆发"];

/// 接口给出的天赋等级已含命座加成，但没有标明加了多少，只能从命座效果的文案推算。
/// 这类命座固定写作「<天赋名>的技能等级提高3级」。
const TALENT_BONUS_TEXT: &str = "技能等级提高3级";
const TALENT_BONUS: u32 = 3;

/// 转换《原神》的拉取结果。响应中不含 UID，须由调用方提供；`fetched_at` 为毫秒时间戳。
pub fn convert_genshin(
    raw: &GenshinRaw,
    uid: &str,
    fetched_at: i64,
) -> Result<AccountSnapshot, FetchError> {
    let envelope = &raw.character_detail;
    let names = PropertyNames::new(envelope, "property_map");
    Ok(AccountSnapshot {
        game: Game::Genshin,
        uid: uid.to_owned(),
        fetched_at,
        characters: characters(data_array(envelope, "list")?, |entry| {
            character(entry, &names)
        })?,
    })
}

#[derive(Deserialize)]
struct RawCharacter {
    base: RawBase,
    weapon: RawWeapon,
    #[serde(deserialize_with = "nullable")]
    relics: Vec<RawRelic>,
    #[serde(deserialize_with = "nullable")]
    skills: Vec<RawSkill>,
    /// 只用于推算天赋加成。缺失时加成按 0 计，Diff 会再核对显示的等级，不会因此误报升级。
    #[serde(default, deserialize_with = "lenient")]
    constellations: Vec<RawConstellation>,
    /// 米游社角色页展示的核心面板。
    #[serde(default, deserialize_with = "lenient")]
    selected_properties: Vec<RawProperty>,
}

#[derive(Deserialize)]
struct RawBase {
    id: u32,
    name: String,
    element: String,
    level: u32,
    /// 接口原文如此拼写。
    actived_constellation_num: u32,
    #[serde(default, deserialize_with = "lenient")]
    rarity: u32,
    #[serde(default, deserialize_with = "lenient")]
    icon: String,
}

#[derive(Deserialize)]
struct RawWeapon {
    id: u32,
    level: u32,
    affix_level: u32,
    #[serde(default, deserialize_with = "lenient")]
    name: String,
    #[serde(default, deserialize_with = "lenient")]
    rarity: u32,
    #[serde(default, deserialize_with = "lenient")]
    icon: String,
}

#[derive(Deserialize)]
struct RawRelic {
    id: u32,
    pos: u32,
    level: u32,
    main_property: RawProperty,
    #[serde(deserialize_with = "nullable")]
    sub_property_list: Vec<RawProperty>,
    #[serde(default, deserialize_with = "lenient")]
    name: String,
    #[serde(default, deserialize_with = "lenient")]
    rarity: u32,
    #[serde(default, deserialize_with = "lenient")]
    set: Option<EquipSet>,
}

#[derive(Deserialize)]
struct RawSkill {
    skill_type: u32,
    name: String,
    level: u32,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawConstellation {
    is_actived: bool,
    effect: String,
}

fn character(raw: RawCharacter, names: &PropertyNames) -> Character {
    let RawCharacter { base, weapon, .. } = raw;
    let mut artifacts: Vec<_> = raw
        .relics
        .into_iter()
        .map(|relic| artifact(relic, names))
        .collect();
    artifacts.sort_by_key(|artifact| artifact.pos);
    Character {
        id: base.id,
        name: base.name,
        rarity: base.rarity,
        element: base.element,
        icon: base.icon,
        level: base.level,
        rank: base.actived_constellation_num,
        weapon_info: Some(WeaponInfo {
            id: weapon.id,
            name: weapon.name,
            rarity: weapon.rarity,
            icon: weapon.icon,
            level: weapon.level,
            refinement: weapon.affix_level,
        }),
        build_hash: String::new(),
        detail: BuildDetail::Genshin(GenshinBuild {
            talents: talents(&raw.skills, &raw.constellations),
            artifacts,
            panel: names.panel(raw.selected_properties),
        }),
    }
}

fn artifact(raw: RawRelic, names: &PropertyNames) -> Equip {
    Equip {
        id: raw.id,
        pos: raw.pos,
        name: raw.name,
        rarity: raw.rarity,
        level: raw.level,
        set: raw.set,
        main_stat: names.stat(raw.main_property),
        sub_stats: names.sub_stats(raw.sub_property_list),
    }
}

fn talents(skills: &[RawSkill], constellations: &[RawConstellation]) -> Vec<Talent> {
    let combat: Vec<_> = skills
        .iter()
        .filter(|skill| skill.skill_type == COMBAT_TALENT)
        .collect();
    // 莫娜、神里绫华在战技与爆发之间还有一项不可升级的替代冲刺。
    let [normal_attack, elemental_skill, .., elemental_burst] = combat[..] else {
        return Vec::new();
    };
    TALENT_KINDS
        .into_iter()
        .zip([normal_attack, elemental_skill, elemental_burst])
        .map(|(kind, skill)| {
            let bonus = constellations
                .iter()
                .filter(|constellation| {
                    constellation.is_actived
                        && constellation.effect.contains(TALENT_BONUS_TEXT)
                        && constellation.effect.contains(&skill.name)
                })
                .map(|_| TALENT_BONUS)
                .sum();
            Talent {
                kind: kind.to_owned(),
                level: skill.level.saturating_sub(bonus),
                bonus,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{super::samples, *};

    #[test]
    fn real_sample_is_converted_completely() {
        let raw = samples::genshin();
        let snapshot = convert_genshin(&raw, samples::UID, 42).unwrap();
        assert_eq!(snapshot.game, Game::Genshin);
        assert_eq!(snapshot.uid, samples::UID);
        assert_eq!(snapshot.fetched_at, 42);

        let entries = data_array(&raw.character_detail, "list").unwrap();
        assert_eq!(snapshot.characters.len(), entries.len());
        // 按 ID 对齐后与原始 JSON 逐项核对。
        for entry in entries {
            let (base, raw_weapon) = (&entry["base"], &entry["weapon"]);
            let id = u32::deserialize(&base["id"]).unwrap();
            let character = &snapshot.characters[&id];
            let name = &character.name;
            assert_eq!(character.id, id);
            assert_eq!(*name, base["name"]);
            assert_eq!(character.element, base["element"], "{name}");
            assert_eq!(character.icon, base["icon"], "{name}");
            assert_eq!(character.rarity, base["rarity"], "{name}");
            assert_eq!(character.level, base["level"], "{name}");
            assert_eq!(character.rank, base["actived_constellation_num"], "{name}");
            assert_eq!(character.build_hash.len(), 64, "{name}");

            let weapon = character.weapon_info.as_ref().unwrap();
            assert_eq!(weapon.id, raw_weapon["id"], "{name}");
            assert_eq!(weapon.name, raw_weapon["name"], "{name}");
            assert_eq!(weapon.rarity, raw_weapon["rarity"], "{name}");
            assert_eq!(weapon.icon, raw_weapon["icon"], "{name}");
            assert_eq!(weapon.level, raw_weapon["level"], "{name}");
            assert_eq!(weapon.refinement, raw_weapon["affix_level"], "{name}");

            let BuildDetail::Genshin(build) = &character.detail else {
                panic!("{name} 的配装类型不符");
            };
            let relics = entry["relics"].as_array().unwrap();
            assert_eq!(build.artifacts.len(), relics.len(), "{name}");
            for (artifact, relic) in build.artifacts.iter().zip(relics) {
                assert_eq!(artifact.id, relic["id"], "{name}");
                assert_eq!(artifact.pos, relic["pos"], "{name}");
                assert_eq!(artifact.name, relic["name"], "{name}");
                assert_eq!(artifact.level, relic["level"], "{name}");
                assert_eq!(artifact.set.as_ref().unwrap().name, relic["set"]["name"]);
                assert_eq!(artifact.main_stat.value, relic["main_property"]["value"]);
                let sub_stats = relic["sub_property_list"].as_array().unwrap();
                assert_eq!(artifact.sub_stats.len(), sub_stats.len(), "{name}");
                for (stat, raw_stat) in artifact.sub_stats.iter().zip(sub_stats) {
                    assert_eq!(stat.value, raw_stat["value"], "{name}");
                    assert_eq!(stat.times.unwrap(), raw_stat["times"], "{name}");
                }
            }

            let combat: Vec<_> = entry["skills"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|skill| skill["skill_type"] == COMBAT_TALENT)
                .collect();
            let raw_talents = [combat[0], combat[1], combat[combat.len() - 1]];
            assert!(
                build
                    .talents
                    .iter()
                    .map(|talent| talent.kind.as_str())
                    .eq(TALENT_KINDS)
            );
            for (talent, raw_talent) in build.talents.iter().zip(raw_talents) {
                assert_eq!(talent.level + talent.bonus, raw_talent["level"], "{name}");
                assert!((1..=10).contains(&talent.level), "{name} {talent:?}");
            }
            // 加成由文案推算，这里用命座数独立验证：3 命与 5 命各提升一项天赋 3 级。
            let bonus: u32 = build.talents.iter().map(|talent| talent.bonus).sum();
            let boosted = [3, 5].iter().filter(|&&rank| character.rank >= rank);
            assert_eq!(bonus, 3 * boosted.count() as u32, "{name}");
            for stat in ["生命值上限", "元素精通", "暴击率", "元素充能效率"] {
                assert!(
                    build.panel.iter().any(|entry| entry.name == stat),
                    "{name} 的面板缺少{stat}"
                );
            }
        }
    }

    /// 转换后各项天赋的 `(投入等级, 加成)`。
    fn talent_levels(entry: Value) -> Vec<(u32, u32)> {
        let raw = samples::genshin_raw(vec![entry]);
        let snapshot = convert_genshin(&raw, samples::UID, 0).unwrap();
        snapshot.characters[&10_000_007]
            .detail
            .talents()
            .iter()
            .map(|talent| (talent.level, talent.bonus))
            .collect()
    }

    #[test]
    fn alternate_sprint_is_not_counted_as_a_talent() {
        let mut entry = samples::genshin_entry();
        let expected = [(1, 0), (6, 0), (8, 0)];
        assert_eq!(talent_levels(entry.clone()), expected);

        let sprint = json!({ "skill_type": COMBAT_TALENT, "name": "虚实流动", "level": 1 });
        entry["skills"].as_array_mut().unwrap().insert(2, sprint);
        assert_eq!(talent_levels(entry), expected);
    }

    #[test]
    fn constellation_bonus_is_separated_from_invested_levels() {
        let mut entry = samples::genshin_entry();
        entry["constellations"][0]["is_actived"] = json!(true);
        entry["skills"][2]["level"] = json!(11);
        assert_eq!(talent_levels(entry.clone()), [(1, 0), (6, 0), (8, 3)]);

        entry["constellations"][1]["is_actived"] = json!(true);
        entry["skills"][1]["level"] = json!(9);
        assert_eq!(talent_levels(entry), [(1, 0), (6, 3), (8, 3)]);
    }

    #[test]
    fn missing_or_mistyped_minor_fields_fall_back_to_defaults() {
        let mut entry = samples::genshin_entry();
        entry["base"]["rarity"] = json!("5");
        entry["weapon"]["name"] = json!(null);
        entry["weapon"]["icon"] = json!(5);
        entry["relics"][0]["set"] = json!("炉火融炼之心");
        entry["constellations"] = json!({ "unexpected": "object" });
        let snapshot =
            convert_genshin(&samples::genshin_raw(vec![entry]), samples::UID, 0).unwrap();

        let character = &snapshot.characters[&10_000_007];
        assert_eq!((character.level, character.rank), (80, 1));
        assert_eq!(character.rarity, 0);
        let weapon = character.weapon_info.as_ref().unwrap();
        assert_eq!((&*weapon.name, &*weapon.icon), ("", ""));
        let BuildDetail::Genshin(build) = &character.detail else {
            panic!("配装类型不符");
        };
        assert_eq!(build.talents[2].level, 8);
        assert!(build.panel.is_empty());
        assert_eq!(build.artifacts[0].set, None);
        assert_eq!(build.artifacts[0].main_stat.name, "未知属性 2");
    }
}
