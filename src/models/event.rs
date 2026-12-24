//! 快照之间的变更事件。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 单个角色的一项变更。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffEvent {
    pub event_type: EventType,
    pub character_id: u32,
    pub character_name: String,
    /// 面向用户的中文描述。
    pub summary: String,
    /// 变更前的内容，结构见 [`EventType`]。
    pub before: Value,
    /// 变更后的内容，结构见 [`EventType`]。
    pub after: Value,
}

/// 变更类型。各变体注明了 `before` → `after` 的内容。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EventType {
    /// 新角色：`null` → 完整的 [`Character`](super::Character)。
    NewChar,
    /// 命座 / 星魂提升：数字 → 数字。
    RankUp,
    /// 等级提升：数字 → 数字。
    LevelUp,
    /// 天赋 / 行迹升级：[`Talent`](super::Talent) 数组，只含有提升的项目。命座 / 星魂带来的
    /// 等级加成不算升级。
    TalentUp,
    /// 武器 / 光锥更换、升级或精炼：[`WeaponInfo`](super::WeaponInfo)，未装备时为 `null`。
    WeaponChanged,
    /// 圣遗物 / 遗器更换、强化或装卸：[`Equip`](super::Equip) 数组，只含有变动的部位。
    EquipChanged,
}

impl EventType {
    /// 与序列化结果一致的标识，也是数据库中的取值。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NewChar => "NEW_CHAR",
            Self::RankUp => "RANK_UP",
            Self::LevelUp => "LEVEL_UP",
            Self::TalentUp => "TALENT_UP",
            Self::WeaponChanged => "WEAPON_CHANGED",
            Self::EquipChanged => "EQUIP_CHANGED",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_identifier_matches_serialization() {
        for event_type in [
            EventType::NewChar,
            EventType::RankUp,
            EventType::LevelUp,
            EventType::TalentUp,
            EventType::WeaponChanged,
            EventType::EquipChanged,
        ] {
            assert_eq!(
                serde_json::to_value(event_type).unwrap(),
                event_type.as_str()
            );
        }
    }
}
