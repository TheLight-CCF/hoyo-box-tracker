//! 双游统一的领域模型。
//!
//! [`AccountSnapshot`]、[`Character`] 与 [`DiffEvent`] 由两款游戏共用，玩法差异只出现在
//! [`BuildDetail`] 中。快照会以 JSON 长期保存在本地数据库里，今后新增字段时须加
//! `#[serde(default)]`，否则读不出旧快照。

mod build;
mod event;
mod gacha;

use std::{collections::BTreeMap, fmt};

use serde::{Deserialize, Serialize};

pub use build::{BuildDetail, Equip, EquipSet, GenshinBuild, StarRailBuild, Stat, Talent};
pub use event::{DiffEvent, EventType};
pub use gacha::{
    FiveStarPull, GachaAuthKey, GachaCutoffs, GachaData, GachaFiveStarEntry, GachaOverview,
    GachaPoolPity, GachaPoolSummary, GachaRecord, GachaSource, GachaSyncMode, LatestGachaIds,
    gacha_id_order,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Game {
    Genshin,
    StarRail,
}

impl Game {
    pub const ALL: [Self; 2] = [Self::Genshin, Self::StarRail];

    /// 与序列化结果一致的标识，也是数据库中的取值。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Genshin => "genshin",
            Self::StarRail => "starrail",
        }
    }
}

/// 面向用户的中文名称。
impl fmt::Display for Game {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Genshin => "原神",
            Self::StarRail => "星穹铁道",
        })
    }
}

/// 某一时刻的账号全角色快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSnapshot {
    pub game: Game,
    pub uid: String,
    /// 拉取时间（毫秒时间戳）。
    pub fetched_at: i64,
    /// 以角色 ID 为键。
    pub characters: BTreeMap<u32, Character>,
}

impl AccountSnapshot {
    /// 装备着的全部武器 / 光锥，多人装备同一种时会重复出现。
    pub fn weapons(&self) -> impl Iterator<Item = &WeaponInfo> {
        self.characters
            .values()
            .filter_map(|character| character.weapon_info.as_ref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Character {
    pub id: u32,
    pub name: String,
    pub rarity: u32,
    /// 元素 / 属性，沿用接口的英文标识，如 `Cryo`、`ice`。
    pub element: String,
    /// 头像图片的地址，供 [`AvatarCache`](crate::avatars::AvatarCache) 下载。
    #[serde(default)]
    pub icon: String,
    pub level: u32,
    /// 命座 / 星魂数。
    pub rank: u32,
    /// 武器 / 光锥，未装备时为 `None`。
    pub weapon_info: Option<WeaponInfo>,
    /// 养成状态的指纹，见 [`build_hash`](crate::engine::build_hash)。
    pub build_hash: String,
    pub detail: BuildDetail,
}

/// 武器 / 光锥。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WeaponInfo {
    pub id: u32,
    pub name: String,
    pub rarity: u32,
    /// 图标图片的地址，供 [`AvatarCache`](crate::avatars::AvatarCache) 下载。旧快照中没有，为空。
    pub icon: String,
    pub level: u32,
    /// 精炼 / 叠影等级。
    pub refinement: u32,
}

/// 一件物品及其图标，供 [`AvatarCache`](crate::avatars::AvatarCache) 下载。通常是武器或光锥，也可能
/// 是抽到的角色。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemIcon {
    pub item_id: u32,
    pub name: String,
    /// 图标图片的地址。
    pub icon: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_identifier_matches_serialization() {
        for game in Game::ALL {
            assert_eq!(serde_json::to_value(game).unwrap(), game.as_str());
        }
    }

    #[test]
    fn weapons_of_older_snapshots_have_no_icon() {
        let saved =
            r#"{ "id": 11401, "name": "西风剑", "rarity": 4, "level": 90, "refinement": 5 }"#;
        let weapon: WeaponInfo = serde_json::from_str(saved).unwrap();
        assert_eq!((weapon.id, weapon.level, &*weapon.icon), (11_401, 90, ""));
    }
}
