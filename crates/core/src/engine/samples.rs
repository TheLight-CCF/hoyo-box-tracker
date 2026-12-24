//! 测试数据：真实离线样本，以及手写的最小条目。

use std::{fs, path::Path};

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::fetcher::{GenshinRaw, StarRailRaw};

pub(crate) const UID: &str = "100000001";

pub(crate) fn genshin() -> GenshinRaw {
    load("genshin.json")
}

pub(crate) fn starrail() -> StarRailRaw {
    load("starrail.json")
}

fn load<T: DeserializeOwned>(file: &str) -> T {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../data/raw_samples")
        .join(file);
    let text = fs::read_to_string(&path).unwrap_or_else(|err| {
        panic!(
            "读取 {} 失败（{err}）。样本不入库，请先运行 cargo run --example test_fetch",
            path.display()
        )
    });
    serde_json::from_str(&text).unwrap()
}

/// 篡改真实样本：挑一名有遗器且星魂未满的角色，星魂 +1，并换掉第一件遗器。
///
/// 返回该角色的 ID 与篡改后的响应。
pub(crate) fn tampered_starrail() -> (u32, StarRailRaw) {
    let mut raw = starrail();
    let avatar = raw.avatar_info["data"]["avatar_list"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|avatar| avatar["rank"].as_u64().unwrap() < 6 && avatar["relics"][0].is_object())
        .expect("样本中没有适合篡改的角色");
    avatar["rank"] = json!(avatar["rank"].as_u64().unwrap() + 1);
    let relic = &mut avatar["relics"][0];
    relic["id"] = json!(99_991);
    relic["name"] = json!("篡改的遗器");
    relic["properties"][0]["value"] = json!("99.9%");
    let id = avatar["id"].as_u64().unwrap();
    (id.try_into().unwrap(), raw)
}

/// 装备了一件生之花的旅行者。3 命提升元素爆发，5 命提升元素战技。
pub(crate) fn genshin_entry() -> Value {
    json!({
        "base": {
            "id": 10_000_007, "name": "旅行者", "element": "Cryo", "level": 80,
            "actived_constellation_num": 1
        },
        "weapon": { "id": 11_401, "name": "西风剑", "level": 80, "affix_level": 1 },
        "relics": [{
            "id": 48_544, "pos": 1, "name": "熔铸者的揣度", "level": 16,
            "main_property": { "property_type": 2, "value": "3967" },
            "sub_property_list": [{ "property_type": 20, "value": "3.9%" }]
        }],
        "skills": [
            { "skill_type": 1, "name": "异邦寒芒", "level": 1 },
            { "skill_type": 1, "name": "冰雾剑", "level": 6 },
            { "skill_type": 1, "name": "聚冰成锋", "level": 8 },
            { "skill_type": 2, "name": "自锐的凛冰", "level": 1 }
        ],
        "constellations": [
            {
                "pos": 3, "is_actived": false,
                "effect": "元素爆发<color=#FFD780FF>{LINK#S10128}聚冰成锋{/LINK}</color>的技能等级提高3级。\\n至多提升至15级。"
            },
            {
                "pos": 5, "is_actived": false,
                "effect": "元素战技<color=#FFD780FF>{LINK#S10127}冰雾剑{/LINK}</color>的技能等级提高3级。\\n至多提升至15级。"
            }
        ]
    })
}

pub(crate) fn genshin_raw(entries: Vec<Value>) -> GenshinRaw {
    GenshinRaw {
        character_list: Value::Null,
        character_detail: json!({ "data": { "list": entries } }),
    }
}

/// 装备了光锥、头部与手部遗器、位面球的流萤。
pub(crate) fn starrail_entry() -> Value {
    json!({
        "id": 1310, "name": "流萤", "element": "fire", "rarity": 5, "level": 70, "rank": 1,
        "equip": { "id": 23_025, "name": "梦应归于何处", "level": 80, "rank": 1 },
        "relics": [
            starrail_relic(61_191, 1, "铁骑的索敌战盔"),
            starrail_relic(61_192, 2, "铁骑的摧坚铁腕")
        ],
        "ornaments": [starrail_relic(63_165, 5, "铸炼宫的莲华灯芯")],
        "skills": [
            starrail_skill(2, "普攻", 4),
            starrail_skill(2, "战技", 8),
            starrail_skill(2, "终结技", 8),
            starrail_skill(2, "天赋", 8),
            starrail_skill(2, "秘技", 1)
        ],
        "servant_detail": { "servant_skills": [] },
        "ranks": [
            {
                "pos": 3, "is_unlocked": false,
                "desc": "战技等级+2，最多不超过15级；普攻等级+1，最多不超过10级。"
            },
            {
                "pos": 5, "is_unlocked": false,
                "desc": "终结技等级+2，最多不超过15级；天赋等级+2，最多不超过15级。"
            }
        ]
    })
}

pub(crate) fn starrail_skill(point_type: u32, kind: &str, level: u32) -> Value {
    json!({
        "point_type": point_type, "level": level, "skill_stages": [{ "remake": kind }]
    })
}

pub(crate) fn starrail_relic(id: u32, pos: u32, name: &str) -> Value {
    json!({
        "id": id, "pos": pos, "name": name, "level": 15,
        "main_property": { "property_type": 27, "value": "705" },
        "properties": [
            { "property_type": 59, "value": "16.8%", "times": 3 },
            { "property_type": 51, "value": "2", "times": 1 }
        ]
    })
}

pub(crate) fn starrail_raw(entries: Vec<Value>) -> StarRailRaw {
    StarRailRaw {
        avatar_info: json!({ "data": { "avatar_list": entries } }),
    }
}
