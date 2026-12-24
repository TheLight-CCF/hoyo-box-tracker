//! 按游戏区分的配装细节。

use serde::{Deserialize, Serialize};

/// 配装细节，序列化后以 `game` 字段区分游戏。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "game", rename_all = "lowercase")]
pub enum BuildDetail {
    Genshin(GenshinBuild),
    StarRail(StarRailBuild),
}

impl BuildDetail {
    /// 全部已装备的圣遗物，或遗器与位面饰品，按部位排列。
    pub fn equips(&self) -> impl Iterator<Item = &Equip> {
        let (outer, inner): (&[Equip], &[Equip]) = match self {
            Self::Genshin(build) => (&build.artifacts, &[]),
            Self::StarRail(build) => (&build.relics, &build.ornaments),
        };
        outer.iter().chain(inner)
    }

    /// 核心面板。
    pub fn panel(&self) -> &[Stat] {
        match self {
            Self::Genshin(build) => &build.panel,
            Self::StarRail(build) => &build.panel,
        }
    }

    /// 全部可升级的天赋 / 行迹。
    pub fn talents(&self) -> &[Talent] {
        match self {
            Self::Genshin(build) => &build.talents,
            Self::StarRail(build) => &build.traces,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GenshinBuild {
    /// 战斗天赋，依次为普通攻击、元素战技、元素爆发。
    pub talents: Vec<Talent>,
    /// 圣遗物，最多 5 件：生之花、死之羽、时之沙、空之杯、理之冠。
    pub artifacts: Vec<Equip>,
    /// 核心面板：生命、攻击、防御、精通、双暴、充能、治疗与对应元素的伤害加成。
    pub panel: Vec<Stat>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StarRailBuild {
    /// 可升级的行迹：普攻、战技、终结技、天赋，以及部分命途特有的欢愉技、忆灵技、忆灵天赋。
    pub traces: Vec<Talent>,
    /// 外圈遗器，最多 4 件：头部、手部、躯干、脚部。
    pub relics: Vec<Equip>,
    /// 内圈位面饰品，最多 2 件：位面球、连结绳。
    pub ornaments: Vec<Equip>,
    /// 核心面板：生命、攻击、防御、速度、双暴、击破特攻、效果命中、效果抵抗、
    /// 能量恢复、治疗、欢愉度与对应属性的伤害加成。
    pub panel: Vec<Stat>,
}

/// 一项可升级的天赋 / 行迹。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Talent {
    /// 类型，如「元素战技」「终结技」，在同一角色内唯一。
    pub kind: String,
    /// 实际投入的等级，不含加成。游戏内显示的等级为 `level + bonus`。
    pub level: u32,
    /// 命座 / 星魂提供的额外等级。
    pub bonus: u32,
}

/// 一件圣遗物、遗器或位面饰品。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Equip {
    pub id: u32,
    /// 部位，从 1 开始。星铁的位面球与连结绳为 5 和 6。
    pub pos: u32,
    pub name: String,
    pub rarity: u32,
    pub level: u32,
    /// 所属套装。星铁接口不返回套装信息，始终为 `None`，展示时使用 [`Equip::set_name`]。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set: Option<EquipSet>,
    pub main_stat: Stat,
    /// 副词条，包括尚未解锁的预告词条，见 [`Stat::is_preview`]。
    pub sub_stats: Vec<Stat>,
}

impl Equip {
    /// 用于展示的套装名。
    ///
    /// 没有套装信息时以部件名中「的」之前的部分代替：星铁同一套装的部件都以相同的前缀命名，
    /// 如「铁骑的索敌战盔」「铁骑的摧坚铁腕」都得到「铁骑」。
    pub fn set_name(&self) -> &str {
        match &self.set {
            Some(set) => &set.name,
            None => self
                .name
                .split_once('的')
                .map_or(&self.name, |(prefix, _)| prefix),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EquipSet {
    pub id: u32,
    pub name: String,
}

/// 一条属性，主词条、副词条与面板共用。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stat {
    /// 接口的属性 ID，两款游戏的编号互不相通。
    pub property_type: u32,
    pub name: String,
    /// 接口给出的展示值，如 `4780`、`46.6%`。
    pub value: String,
    /// 副词条的强化次数，其他属性为 `None`。原神从 0 算起，星铁把初始词条计为 1。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub times: Option<u32>,
    /// 星铁预告的副词条：强化后才解锁，目前没有生效，不参与 `build_hash` 与 Diff。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_preview: bool,
}
