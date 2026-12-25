//! 供大语言模型阅读的账号概况。

use std::borrow::Cow;

use serde_json::{Value, json};

use super::{
    diff::Terms,
    roster::{most_built_first, set_counts},
};
use crate::models::{AccountSnapshot, BuildDetail, Character, Game, Stat};

/// 导出一段紧凑的 JSON，可直接粘贴给大语言模型，询问配队或抽取建议。
///
/// 列名只在 `columns` 中出现一次，每名角色是 `rows` 中的一行，比逐个角色重复字段名节省大量
/// token。只保留与配队有关的内容，不含 UID、昵称等账号信息。
pub fn ai_context(snapshot: &AccountSnapshot) -> String {
    let terms = Terms::of(snapshot.game);
    let (talents, naming) = match snapshot.game {
        Game::Genshin => ("普攻/战技/爆发", ""),
        Game::StarRail => (
            "普攻/战技/终结技/天赋，第 5 项起为欢愉技或忆灵技/忆灵天赋",
            // 接口不返回星铁的套装名。
            "，并以部件名的前缀代表，如「铁骑」指「荡除蠹灾的铁骑」",
        ),
    };
    let note = format!(
        "{talent}依次为{talents}，是投入的等级，不含{rank}加成；\
         {equip}只列出凑齐 2 件以上的套装{naming}；未装备{equip}的角色省略面板",
        talent = terms.talent,
        rank = terms.rank,
        equip = terms.equip
    );
    let rows: Vec<_> = most_built_first(snapshot).into_iter().map(row).collect();
    json!({
        "game": snapshot.game.to_string(),
        "note": note,
        "columns": [
            "角色", terms.element, "等级", terms.rank, terms.talent,
            terms.weapon, terms.refinement, terms.equip, "面板"
        ],
        "rows": rows,
    })
    .to_string()
}

/// 把 [`ai_context`] 的紧凑 JSON 排成每名角色单独一行，末尾带换行，便于保存为文件后阅读。
///
/// 只在 `rows` 的各行之前插入换行，内容与原文完全等价。
pub fn format_ai_context_lines(compact: &str) -> String {
    let mut text = String::with_capacity(compact.len() + compact.len() / 32 + 1);
    let mut depth = 0_usize;
    let mut in_string = false;
    let mut escaped = false;
    for ch in compact.chars() {
        if in_string {
            // 名称中也可能出现括号，字符串里的内容一律原样保留。
            match ch {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
        } else {
            match ch {
                '"' => in_string = true,
                '{' | '[' => {
                    // 只有 `rows` 是数组的数组，因此第二层之内的 `[` 必定是一名角色的开头。
                    if ch == '[' && depth == 2 {
                        text.push('\n');
                    }
                    depth += 1;
                }
                '}' | ']' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        text.push(ch);
    }
    text.push('\n');
    text
}

fn row(character: &Character) -> Value {
    let weapon = character.weapon_info.as_ref();
    json!([
        character.name,
        // 旅行者、开拓者等角色有多种元素，仅凭名字无法区分。
        element_name(&character.element),
        character.level,
        character.rank,
        talents(&character.detail),
        weapon.map(|weapon| &weapon.name),
        weapon.map(|weapon| weapon.refinement),
        equips(&character.detail),
        panel(&character.detail),
    ])
}

/// 元素 / 属性的中文名，未知的沿用接口原文。两款游戏的标识没有重复。
fn element_name(element: &str) -> &str {
    match element {
        "Pyro" | "fire" => "火",
        "Hydro" => "水",
        "Anemo" | "wind" => "风",
        "Electro" | "lightning" => "雷",
        "Dendro" => "草",
        "Cryo" | "ice" => "冰",
        "Geo" => "岩",
        "physical" => "物理",
        "quantum" => "量子",
        "imaginary" => "虚数",
        other => other,
    }
}

/// 各项天赋 / 行迹投入的等级，如「9/9/10」。
fn talents(detail: &BuildDetail) -> String {
    let levels: Vec<_> = detail
        .talents()
        .iter()
        .map(|talent| talent.level.to_string())
        .collect();
    levels.join("/")
}

/// 如「黄金剧团×4」「追忆之注连×2+角斗士的终幕礼×2」；没有凑齐套装时为「散件×5」。
fn equips(detail: &BuildDetail) -> String {
    let sets = set_counts(detail);
    match (sets.as_slice(), detail.equips().count()) {
        ([], 0) => String::new(),
        ([], count) => format!("散件×{count}"),
        (sets, _) => {
            let sets: Vec<_> = sets
                .iter()
                .map(|set| format!("{}×{}", set.name, set.count))
                .collect();
            sets.join("+")
        }
    }
}

/// 如「生命22110 暴击率60.9%」，省略为零的属性。没有装备时面板没有参考价值，整体省略。
fn panel(detail: &BuildDetail) -> String {
    if detail.equips().next().is_none() {
        return String::new();
    }
    let stats: Vec<_> = detail
        .panel()
        .iter()
        .filter(|stat| !is_zero(stat))
        .map(|stat| {
            format!(
                "{}{}",
                short_name(&stat.name),
                stat.value.replace(".0%", "%")
            )
        })
        .collect();
    stats.join(" ")
}

fn is_zero(stat: &Stat) -> bool {
    stat.value.trim_end_matches('%').parse() == Ok(0.0)
}

/// 常见属性的简称，其余沿用原名。
fn short_name(name: &str) -> Cow<'_, str> {
    for suffix in ["元素伤害加成", "属性伤害提高"] {
        if let Some(element) = name.strip_suffix(suffix) {
            return format!("{element}伤").into();
        }
    }
    match name {
        "生命值上限" | "生命值" => "生命",
        "攻击力" => "攻击",
        "防御力" => "防御",
        "元素精通" => "精通",
        "暴击伤害" => "暴伤",
        "元素充能效率" | "能量恢复效率" => "充能",
        "治疗加成" | "治疗量加成" => "治疗",
        "击破特攻" => "击破",
        "效果命中" => "命中",
        "效果抵抗" => "抵抗",
        other => other,
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::{
        super::{convert_genshin, convert_starrail, samples},
        *,
    };

    #[test]
    fn exported_text_is_compact_and_self_explanatory() {
        let mut built = samples::starrail_entry();
        built["properties"] = json!([
            { "property_type": 1, "final": "3945" },
            { "property_type": 5, "final": "19.9%" },
            { "property_type": 6, "final": "207.0%" },
            { "property_type": 58, "final": "0.0%" },
            { "property_type": 14, "final": "38.8%" }
        ]);
        let mut unbuilt = samples::starrail_entry();
        unbuilt["id"] = json!(1001);
        unbuilt["name"] = json!("三月七");
        unbuilt["element"] = json!("ice");
        unbuilt["level"] = json!(20);
        unbuilt["properties"] = built["properties"].clone();
        for field in ["equip", "relics", "ornaments"] {
            unbuilt[field] = Value::Null;
        }
        let mut raw = samples::starrail_raw(vec![unbuilt, built]);
        raw.avatar_info["data"]["property_info"] = json!({
            "1": { "name": "生命值" }, "5": { "name": "暴击率" }, "6": { "name": "暴击伤害" },
            "58": { "name": "击破特攻" }, "14": { "name": "火属性伤害提高" }
        });
        let snapshot = convert_starrail(&raw, samples::UID, 0).unwrap();
        assert_eq!(
            ai_context(&snapshot),
            concat!(
                r#"{"game":"星穹铁道","#,
                r#""note":"行迹依次为普攻/战技/终结技/天赋，第 5 项起为欢愉技或忆灵技/忆灵天赋，"#,
                r#"是投入的等级，不含星魂加成；"#,
                r#"遗器只列出凑齐 2 件以上的套装，并以部件名的前缀代表，"#,
                r#"如「铁骑」指「荡除蠹灾的铁骑」；未装备遗器的角色省略面板","#,
                r#""columns":["角色","属性","等级","星魂","行迹","光锥","叠影","遗器","面板"],"#,
                r#""rows":["#,
                r#"["流萤","火",70,1,"4/8/8/8","梦应归于何处",1,"铁骑×2","#,
                r#""生命3945 暴击率19.9% 暴伤207% 火伤38.8%"],"#,
                r#"["三月七","冰",20,1,"4/8/8/8",null,null,"",""]]}"#
            )
        );
    }

    #[test]
    fn real_samples_export_every_character_without_account_or_media_data() {
        for snapshot in [
            convert_genshin(&samples::genshin(), samples::UID, 0).unwrap(),
            convert_starrail(&samples::starrail(), samples::UID, 0).unwrap(),
        ] {
            let text = ai_context(&snapshot);
            for unwanted in ["http", samples::UID, "受治疗", "未知属性"] {
                assert!(!text.contains(unwanted), "不应包含 {unwanted}");
            }
            let full = serde_json::to_string(&snapshot).unwrap();
            assert!(text.len() * 10 < full.len(), "应远小于完整快照");

            let context: Value = serde_json::from_str(&text).unwrap();
            let columns = context["columns"].as_array().unwrap();
            let rows = context["rows"].as_array().unwrap();
            assert_eq!(rows.len(), snapshot.characters.len());
            for row in rows {
                let row = row.as_array().unwrap();
                assert_eq!(row.len(), columns.len());
                let element = row[1].as_str().unwrap();
                assert!(!element.is_ascii(), "元素应为中文：{row:?}");
                let levels = row[4].as_str().unwrap().split('/');
                assert!(levels.clone().count() >= 3, "{row:?}");
                for level in levels {
                    assert!((1..=10).contains(&level.parse().unwrap()), "{row:?}");
                }
                // 装备与面板要么都有，要么都省略。
                assert_eq!(row[7] == "", row[8] == "", "{row:?}");
            }
        }
    }

    #[test]
    fn talents_are_invested_levels_without_constellation_bonus() {
        let mut entry = samples::genshin_entry();
        entry["constellations"][0]["is_actived"] = json!(true);
        entry["skills"][2]["level"] = json!(11);
        entry["base"]["element"] = json!("NewElement");
        let raw = samples::genshin_raw(vec![entry]);
        let snapshot = convert_genshin(&raw, samples::UID, 0).unwrap();
        let context: Value = serde_json::from_str(&ai_context(&snapshot)).unwrap();
        assert_eq!(context["columns"][1], "元素");
        assert_eq!(context["columns"][4], "天赋");
        assert_eq!(context["rows"][0][4], "1/6/8", "11 级中有 3 级来自命座");
        assert_eq!(context["rows"][0][1], "NewElement", "未知元素保留原文");
    }

    #[test]
    fn loose_pieces_are_counted_when_no_set_is_formed() {
        let raw = samples::genshin_raw(vec![samples::genshin_entry()]);
        let snapshot = convert_genshin(&raw, samples::UID, 0).unwrap();
        let context: Value = serde_json::from_str(&ai_context(&snapshot)).unwrap();
        assert_eq!(context["rows"][0][7], "散件×1");
    }

    /// 核对排版后的文本与原文等价，且每名角色恰好占一行。
    fn assert_one_line_per_character(snapshot: &AccountSnapshot) {
        let compact = ai_context(snapshot);
        let text = format_ai_context_lines(&compact);
        let context: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(context, serde_json::from_str::<Value>(&compact).unwrap());

        assert!(text.ends_with("]}\n") && !text.ends_with("\n\n"));
        let lines: Vec<_> = text.lines().collect();
        let rows = context["rows"].as_array().unwrap();
        assert_eq!(rows.len(), snapshot.characters.len());
        assert_eq!(lines.len(), rows.len() + 1, "首行是说明与列名");
        for (index, (line, row)) in lines[1..].iter().zip(rows).enumerate() {
            let end = if index + 1 == rows.len() { "]}" } else { "," };
            let line = line.strip_suffix(end).unwrap();
            assert_eq!(&serde_json::from_str::<Value>(line).unwrap(), row);
        }
    }

    #[test]
    fn formatted_text_has_one_line_per_character() {
        for snapshot in [
            convert_genshin(&samples::genshin(), samples::UID, 0).unwrap(),
            convert_starrail(&samples::starrail(), samples::UID, 0).unwrap(),
        ] {
            assert_one_line_per_character(&snapshot);
        }
    }

    #[test]
    fn formatting_handles_empty_rows_and_brackets_inside_names() {
        let raw = samples::genshin_raw(vec![samples::genshin_entry()]);
        let mut snapshot = convert_genshin(&raw, samples::UID, 0).unwrap();
        for character in snapshot.characters.values_mut() {
            character.name = r#"a"],["b\"#.to_owned();
        }
        assert_one_line_per_character(&snapshot);

        snapshot.characters.clear();
        assert_one_line_per_character(&snapshot);
        let text = format_ai_context_lines(&ai_context(&snapshot));
        assert!(text.ends_with("\"rows\":[]}\n"), "{text}");
    }
}
