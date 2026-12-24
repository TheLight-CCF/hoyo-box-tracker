//! 新旧快照对比。

use serde_json::{Value, json};

use super::hash::{equip_key, weapon_key};
use crate::models::{AccountSnapshot, Character, DiffEvent, Equip, EventType, Game, WeaponInfo};

/// 对比同一账号的新旧快照，返回变更事件；没有变化时为空。
///
/// `build_hash` 相同的角色直接跳过。只出现在旧快照中的角色不产生事件，见 [`carry_over`]。
pub fn diff(previous: &AccountSnapshot, current: &AccountSnapshot) -> Vec<DiffEvent> {
    let terms = Terms::of(current.game);
    current
        .characters
        .values()
        .flat_map(|new| match previous.characters.get(&new.id) {
            None => vec![terms.new_char(new, previous)],
            Some(old) if old.build_hash == new.build_hash => Vec::new(),
            Some(old) => [
                terms.rank_up(old, new),
                terms.level_up(old, new),
                terms.talent_up(old, new),
                terms.weapon_changed(old, new),
                terms.equip_changed(old, new),
            ]
            .into_iter()
            .flatten()
            .collect(),
        })
        .collect()
}

/// 把旧快照中本次缺席的角色并入新快照，在保存前调用。
///
/// 角色不会从账号中消失，缺席只有两种可能：数据格式异常被跳过；或者星铁的多命途角色
/// （开拓者、三月七）切换了命途，而接口只返回当前命途，各命途的角色 ID 又不相同。
/// 如果不沿用，它们再次出现时会被误报为新角色。
pub fn carry_over(previous: AccountSnapshot, current: &mut AccountSnapshot) {
    for (id, character) in previous.characters {
        current.characters.entry(id).or_insert(character);
    }
}

/// 面向用户的文案所用的游戏术语。
pub(super) struct Terms {
    pub(super) element: &'static str,
    pub(super) rank: &'static str,
    pub(super) talent: &'static str,
    pub(super) weapon: &'static str,
    pub(super) refinement: &'static str,
    pub(super) equip: &'static str,
    /// 部位名称，依次对应 `pos` 1、2、3……
    slots: &'static [&'static str],
}

const GENSHIN: Terms = Terms {
    element: "元素",
    rank: "命座",
    talent: "天赋",
    weapon: "武器",
    refinement: "精炼",
    equip: "圣遗物",
    slots: &["生之花", "死之羽", "时之沙", "空之杯", "理之冠"],
};

const STARRAIL: Terms = Terms {
    element: "属性",
    rank: "星魂",
    talent: "行迹",
    weapon: "光锥",
    refinement: "叠影",
    equip: "遗器",
    slots: &["头部", "手部", "躯干", "脚部", "位面球", "连结绳"],
};

const UNEQUIPPED: &str = "未装备";

impl Terms {
    pub(super) fn of(game: Game) -> &'static Self {
        match game {
            Game::Genshin => &GENSHIN,
            Game::StarRail => &STARRAIL,
        }
    }

    fn new_char(&self, new: &Character, previous: &AccountSnapshot) -> DiffEvent {
        let known = previous.characters.values().any(|old| old.name == new.name);
        let title = if known {
            // 多命途角色首次切换到该命途。
            format!("{} 新增命途", new.name)
        } else {
            format!("获得新角色 {}", new.name)
        };
        let summary = format!(
            "{title}（{}★ Lv.{} {} {}）",
            new.rarity, new.level, self.rank, new.rank
        );
        event(new, EventType::NewChar, summary, Value::Null, json!(new))
    }

    fn rank_up(&self, old: &Character, new: &Character) -> Option<DiffEvent> {
        if new.rank <= old.rank || switched_element(old, new) {
            return None;
        }
        let summary = format!("{} {} {} → {}", new.name, self.rank, old.rank, new.rank);
        Some(event(
            new,
            EventType::RankUp,
            summary,
            json!(old.rank),
            json!(new.rank),
        ))
    }

    fn level_up(&self, old: &Character, new: &Character) -> Option<DiffEvent> {
        if new.level <= old.level {
            return None;
        }
        let summary = format!("{} 等级 {} → {}", new.name, old.level, new.level);
        Some(event(
            new,
            EventType::LevelUp,
            summary,
            json!(old.level),
            json!(new.level),
        ))
    }

    fn talent_up(&self, old: &Character, new: &Character) -> Option<DiffEvent> {
        if switched_element(old, new) {
            return None;
        }
        let upgrades: Vec<_> = new
            .detail
            .talents()
            .iter()
            .filter_map(|after| {
                let mut talents = old.detail.talents().iter();
                let before = talents.find(|before| before.kind == after.kind)?;
                // 加成靠文案推算，所以还要求显示的等级也提高，以免文案改版时把加成误算成升级。
                let upgraded = after.level > before.level
                    && after.level + after.bonus > before.level + before.bonus;
                upgraded.then_some((before, after))
            })
            .collect();
        if upgrades.is_empty() {
            return None;
        }
        let details: Vec<_> = upgrades
            .iter()
            .map(|(before, after)| format!("{} {} → {}", after.kind, before.level, after.level))
            .collect();
        let summary = format!("{} {}升级：{}", new.name, self.talent, details.join("、"));
        let (before, after): (Vec<_>, Vec<_>) = upgrades.into_iter().unzip();
        Some(event(
            new,
            EventType::TalentUp,
            summary,
            json!(before),
            json!(after),
        ))
    }

    fn weapon_changed(&self, old: &Character, new: &Character) -> Option<DiffEvent> {
        let (before, after) = (old.weapon_info.as_ref(), new.weapon_info.as_ref());
        if before.map(weapon_key) == after.map(weapon_key) {
            return None;
        }
        let growth = |weapon: &WeaponInfo| {
            format!(
                "Lv.{} {} {}",
                weapon.level, self.refinement, weapon.refinement
            )
        };
        let describe = |weapon: Option<&WeaponInfo>| {
            weapon.map_or_else(
                || UNEQUIPPED.to_owned(),
                |weapon| format!("「{}」{}", weapon.name, growth(weapon)),
            )
        };
        let target = match (before, after) {
            (Some(before), Some(after)) if before.id == after.id => growth(after),
            _ => describe(after),
        };
        let summary = format!(
            "{} {}{} → {target}",
            new.name,
            self.weapon,
            describe(before)
        );
        Some(event(
            new,
            EventType::WeaponChanged,
            summary,
            json!(before),
            json!(after),
        ))
    }

    fn equip_changed(&self, old: &Character, new: &Character) -> Option<DiffEvent> {
        let changes: Vec<_> = self
            .slots
            .iter()
            .zip(1..)
            .map(|(slot, pos)| (slot, equip_at(old, pos), equip_at(new, pos)))
            .filter(|(_, before, after)| before.map(equip_key) != after.map(equip_key))
            .collect();
        if changes.is_empty() {
            return None;
        }
        let details: Vec<_> = changes
            .iter()
            .map(|(slot, before, after)| describe_equip_change(slot, *before, *after))
            .collect();
        let summary = format!(
            "{} {}变动 {} 件：{}",
            new.name,
            self.equip,
            changes.len(),
            details.join("；")
        );
        let before: Vec<_> = changes.iter().filter_map(|change| change.1).collect();
        let after: Vec<_> = changes.iter().filter_map(|change| change.2).collect();
        Some(event(
            new,
            EventType::EquipChanged,
            summary,
            json!(before),
            json!(after),
        ))
    }
}

/// 旅行者的命座与天赋按元素各自独立，切换元素后的数值不能与之前的比较。
fn switched_element(old: &Character, new: &Character) -> bool {
    new.element != old.element
}

fn equip_at(character: &Character, pos: u32) -> Option<&Equip> {
    character.detail.equips().find(|equip| equip.pos == pos)
}

fn describe_equip_change(slot: &str, before: Option<&Equip>, after: Option<&Equip>) -> String {
    match (before, after) {
        (Some(before), Some(after)) if before.id == after.id => {
            if before.level == after.level {
                // 重置词条，或换上了同名的另一件。
                format!("{slot}「{}」+{} 词条变化", after.name, after.level)
            } else {
                format!(
                    "{slot}「{}」+{} → +{}",
                    after.name, before.level, after.level
                )
            }
        }
        _ => {
            let describe = |equip: Option<&Equip>| {
                equip.map_or_else(
                    || UNEQUIPPED.to_owned(),
                    |equip| format!("「{}」+{}", equip.name, equip.level),
                )
            };
            format!("{slot}{} → {}", describe(before), describe(after))
        }
    }
}

fn event(
    character: &Character,
    event_type: EventType,
    summary: String,
    before: Value,
    after: Value,
) -> DiffEvent {
    DiffEvent {
        event_type,
        character_id: character.id,
        character_name: character.name.clone(),
        summary,
        before,
        after,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::{convert_genshin, convert_starrail, samples},
        *,
    };

    fn starrail(entries: Vec<Value>) -> AccountSnapshot {
        convert_starrail(&samples::starrail_raw(entries), samples::UID, 0).unwrap()
    }

    fn genshin(entry: Value) -> AccountSnapshot {
        convert_genshin(&samples::genshin_raw(vec![entry]), samples::UID, 0).unwrap()
    }

    fn kinds(events: &[DiffEvent]) -> Vec<(u32, EventType)> {
        events
            .iter()
            .map(|event| (event.character_id, event.event_type))
            .collect()
    }

    /// 断言修改前后只产生一个事件，并核对类型与描述。
    fn assert_event(
        before: impl FnOnce(&mut Value),
        after: impl FnOnce(&mut Value),
        event_type: EventType,
        summary: &str,
    ) -> DiffEvent {
        let (mut old, mut new) = (samples::starrail_entry(), samples::starrail_entry());
        before(&mut old);
        after(&mut new);
        let mut events = diff(&starrail(vec![old]), &starrail(vec![new]));
        assert_eq!(events.len(), 1, "{events:?}");
        let event = events.remove(0);
        assert_eq!(
            (event.event_type, event.summary.as_str()),
            (event_type, summary)
        );
        event
    }

    #[test]
    fn unchanged_real_samples_have_no_events() {
        for convert in [
            |fetched_at| convert_genshin(&samples::genshin(), samples::UID, fetched_at),
            |fetched_at| convert_starrail(&samples::starrail(), samples::UID, fetched_at),
        ] {
            assert_eq!(diff(&convert(1).unwrap(), &convert(2).unwrap()), []);
        }
    }

    #[test]
    fn tampered_real_sample_reports_only_the_tampered_character() {
        let before = convert_starrail(&samples::starrail(), samples::UID, 1).unwrap();
        let (id, tampered) = samples::tampered_starrail();
        let after = convert_starrail(&tampered, samples::UID, 2).unwrap();
        let (old, new) = (&before.characters[&id], &after.characters[&id]);

        let events = diff(&before, &after);
        assert_eq!(
            kinds(&events),
            [(id, EventType::RankUp), (id, EventType::EquipChanged)]
        );
        assert_eq!(events[0].before, old.rank);
        assert_eq!(events[0].after, old.rank + 1);
        // 详情只列出被换掉的那一件。
        assert_eq!(events[1].before, json!([old.detail.equips().next()]));
        assert_eq!(events[1].after, json!([new.detail.equips().next()]));
        assert!(
            events[1].summary.contains("变动 1 件"),
            "{}",
            events[1].summary
        );
        assert!(events[1].summary.contains("「篡改的遗器」"));
    }

    #[test]
    fn describes_rank_and_level_growth() {
        let event = assert_event(
            |_| {},
            |entry| entry["rank"] = json!(3),
            EventType::RankUp,
            "流萤 星魂 1 → 3",
        );
        assert_eq!((event.before, event.after), (json!(1), json!(3)));

        let event = assert_event(
            |_| {},
            |entry| entry["level"] = json!(80),
            EventType::LevelUp,
            "流萤 等级 70 → 80",
        );
        assert_eq!((event.before, event.after), (json!(70), json!(80)));
    }

    #[test]
    fn describes_talent_upgrades() {
        let event = assert_event(
            |_| {},
            |entry| {
                entry["skills"][1]["level"] = json!(9);
                entry["skills"][3]["level"] = json!(10);
            },
            EventType::TalentUp,
            "流萤 行迹升级：战技 8 → 9、天赋 8 → 10",
        );
        // 详情只列出提升的项目。
        assert_eq!(
            event.before,
            json!([
                { "kind": "战技", "level": 8, "bonus": 0 },
                { "kind": "天赋", "level": 8, "bonus": 0 }
            ])
        );
        assert_eq!(
            event.after,
            json!([
                { "kind": "战技", "level": 9, "bonus": 0 },
                { "kind": "天赋", "level": 10, "bonus": 0 }
            ])
        );
    }

    /// 激活 3 魂：接口返回的战技等级 +2、普攻等级 +1。
    fn unlock_third_eidolon(entry: &mut Value) {
        entry["rank"] = json!(3);
        entry["ranks"][0]["is_unlocked"] = json!(true);
        for (index, bonus) in [(0, 1), (1, 2)] {
            let level = &mut entry["skills"][index]["level"];
            *level = json!(level.as_u64().unwrap() + bonus);
        }
    }

    #[test]
    fn bonus_levels_from_constellations_are_not_upgrades() {
        assert_event(
            |_| {},
            unlock_third_eidolon,
            EventType::RankUp,
            "流萤 星魂 1 → 3",
        );

        let mut entry = samples::genshin_entry();
        let before = genshin(entry.clone());
        entry["base"]["actived_constellation_num"] = json!(3);
        entry["constellations"][0]["is_actived"] = json!(true);
        entry["skills"][2]["level"] = json!(11);
        let events = diff(&before, &genshin(entry));
        assert_eq!(kinds(&events), [(10_000_007, EventType::RankUp)]);
    }

    #[test]
    fn upgrade_made_together_with_a_constellation_excludes_the_bonus() {
        let mut entry = samples::starrail_entry();
        let before = starrail(vec![entry.clone()]);
        unlock_third_eidolon(&mut entry);
        entry["skills"][1]["level"] = json!(11);
        let events = diff(&before, &starrail(vec![entry]));
        assert_eq!(
            kinds(&events),
            [(1310, EventType::RankUp), (1310, EventType::TalentUp)]
        );
        assert_eq!(events[1].summary, "流萤 行迹升级：战技 8 → 9");
        assert_eq!(
            events[1].after,
            json!([{ "kind": "战技", "level": 9, "bonus": 2 }])
        );
    }

    /// 加成靠文案推算。文案改版会让推算出的投入等级变大，但显示的等级没变，不应报告。
    #[test]
    fn reworded_bonus_text_is_not_an_upgrade() {
        let mut entry = samples::starrail_entry();
        unlock_third_eidolon(&mut entry);
        let before = starrail(vec![entry.clone()]);
        entry["ranks"][0]["desc"] = json!("战技等级提高2级，普攻等级提高1级。");
        let after = starrail(vec![entry]);
        assert_eq!(after.characters[&1310].detail.talents()[1].level, 10);
        assert_eq!(diff(&before, &after), []);
    }

    /// 真实样本中每名角色都把全部天赋 / 行迹升一级，各自应当恰好产生一个事件。
    #[test]
    fn talent_upgrades_are_detected_for_every_character_in_the_samples() {
        let raise = |skill: &mut Value| {
            skill["level"] = json!(skill["level"].as_u64().unwrap() + 1);
        };
        let mut genshin = samples::genshin();
        let mut starrail = samples::starrail();
        let before = [
            convert_genshin(&genshin, samples::UID, 1).unwrap(),
            convert_starrail(&starrail, samples::UID, 1).unwrap(),
        ];
        let characters = &mut genshin.character_detail["data"]["list"];
        for character in characters.as_array_mut().unwrap() {
            character["skills"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .for_each(raise);
        }
        let avatars = &mut starrail.avatar_info["data"]["avatar_list"];
        for avatar in avatars.as_array_mut().unwrap() {
            for list in ["/skills", "/servant_detail/servant_skills"] {
                let skills = avatar.pointer_mut(list).unwrap();
                skills.as_array_mut().unwrap().iter_mut().for_each(raise);
            }
        }
        let after = [
            convert_genshin(&genshin, samples::UID, 2).unwrap(),
            convert_starrail(&starrail, samples::UID, 2).unwrap(),
        ];

        for (before, after) in before.iter().zip(&after) {
            let events = diff(before, after);
            assert_eq!(events.len(), after.characters.len());
            for (event, character) in events.iter().zip(after.characters.values()) {
                assert_eq!(event.event_type, EventType::TalentUp);
                assert_eq!(event.character_id, character.id);
                assert_eq!(event.after, json!(character.detail.talents()));
            }
        }
    }

    #[test]
    fn describes_weapon_changes() {
        let event = assert_event(
            |_| {},
            |entry| entry["equip"]["rank"] = json!(2),
            EventType::WeaponChanged,
            "流萤 光锥「梦应归于何处」Lv.80 叠影 1 → Lv.80 叠影 2",
        );
        assert_eq!(event.before["refinement"], 1);
        assert_eq!(event.after["refinement"], 2);

        let other = json!({ "id": 21_042, "name": "铭记于心的约定", "level": 60, "rank": 5 });
        assert_event(
            |_| {},
            |entry| entry["equip"] = other,
            EventType::WeaponChanged,
            "流萤 光锥「梦应归于何处」Lv.80 叠影 1 → 「铭记于心的约定」Lv.60 叠影 5",
        );

        let event = assert_event(
            |entry| entry["equip"] = Value::Null,
            |_| {},
            EventType::WeaponChanged,
            "流萤 光锥未装备 → 「梦应归于何处」Lv.80 叠影 1",
        );
        assert_eq!(event.before, Value::Null);
        assert_eq!(event.after["id"], 23_025);
    }

    #[test]
    fn describes_equipment_changes() {
        assert_event(
            |entry| entry["relics"][0]["level"] = json!(0),
            |_| {},
            EventType::EquipChanged,
            "流萤 遗器变动 1 件：头部「铁骑的索敌战盔」+0 → +15",
        );
        assert_event(
            |_| {},
            |entry| entry["relics"][0]["properties"][0]["value"] = json!("23.3%"),
            EventType::EquipChanged,
            "流萤 遗器变动 1 件：头部「铁骑的索敌战盔」+15 词条变化",
        );

        // 同时卸下、装上、更换各一件。
        let event = assert_event(
            |_| {},
            |entry| {
                entry["relics"] = json!([
                    entry["relics"][1],
                    samples::starrail_relic(61_104, 4, "翔鹰的绒羽绑带")
                ]);
                entry["ornaments"] =
                    json!([samples::starrail_relic(63_085, 5, "翁瓦克的诞生之岛")]);
            },
            EventType::EquipChanged,
            "流萤 遗器变动 3 件：头部「铁骑的索敌战盔」+15 → 未装备；\
             脚部未装备 → 「翔鹰的绒羽绑带」+15；\
             位面球「铸炼宫的莲华灯芯」+15 → 「翁瓦克的诞生之岛」+15",
        );
        let ids = |equips: &Value| -> Vec<u64> {
            let equips = equips.as_array().unwrap();
            equips
                .iter()
                .filter_map(|equip| equip["id"].as_u64())
                .collect()
        };
        assert_eq!(ids(&event.before), [61_191, 63_165]);
        assert_eq!(ids(&event.after), [61_104, 63_085]);
    }

    #[test]
    fn genshin_changes_use_genshin_terms() {
        let mut entry = samples::genshin_entry();
        let before = genshin(entry.clone());
        entry["base"]["level"] = json!(90);
        entry["base"]["actived_constellation_num"] = json!(2);
        entry["skills"][1]["level"] = json!(7);
        entry["weapon"]["affix_level"] = json!(5);
        entry["relics"][0]["level"] = json!(20);
        let summaries: Vec<_> = diff(&before, &genshin(entry))
            .into_iter()
            .map(|event| event.summary)
            .collect();
        assert_eq!(
            summaries,
            [
                "旅行者 命座 1 → 2",
                "旅行者 等级 80 → 90",
                "旅行者 天赋升级：元素战技 6 → 7",
                "旅行者 武器「西风剑」Lv.80 精炼 1 → Lv.80 精炼 5",
                "旅行者 圣遗物变动 1 件：生之花「熔铸者的揣度」+16 → +20",
            ]
        );
    }

    #[test]
    fn traveler_switching_element_is_not_growth() {
        let cryo = samples::genshin_entry();
        let mut anemo = cryo.clone();
        anemo["base"]["element"] = json!("Anemo");
        anemo["base"]["actived_constellation_num"] = json!(6);
        anemo["skills"][1]["level"] = json!(10);
        assert_eq!(diff(&genshin(cryo), &genshin(anemo)), []);
    }

    #[test]
    fn decreases_are_not_reported_as_growth() {
        let mut entry = samples::starrail_entry();
        let before = starrail(vec![entry.clone()]);
        entry["level"] = json!(1);
        entry["rank"] = json!(0);
        entry["skills"][1]["level"] = json!(1);
        assert_eq!(diff(&before, &starrail(vec![entry])), []);
    }

    #[test]
    fn new_character_carries_its_full_detail() {
        let known = samples::starrail_entry();
        let mut acquired = known.clone();
        acquired["id"] = json!(1309);
        acquired["name"] = json!("知更鸟");
        let before = starrail(vec![known.clone()]);
        let after = starrail(vec![known, acquired]);

        let events = diff(&before, &after);
        assert_eq!(kinds(&events), [(1309, EventType::NewChar)]);
        assert_eq!(events[0].character_name, "知更鸟");
        assert_eq!(events[0].summary, "获得新角色 知更鸟（5★ Lv.70 星魂 1）");
        assert_eq!(events[0].before, Value::Null);
        assert_eq!(events[0].after, json!(after.characters[&1309]));
        // 反过来，缺席的角色不产生事件。
        assert_eq!(diff(&after, &before), []);
    }

    #[test]
    fn unseen_path_of_a_known_character_is_worded_as_a_path() {
        let trailblazer = |id: u32| {
            let mut entry = samples::starrail_entry();
            entry["id"] = json!(id);
            entry["name"] = json!("开拓者");
            starrail(vec![entry])
        };
        let events = diff(&trailblazer(8006), &trailblazer(8008));
        assert_eq!(kinds(&events), [(8008, EventType::NewChar)]);
        assert_eq!(events[0].summary, "开拓者 新增命途（5★ Lv.70 星魂 1）");
    }
}
