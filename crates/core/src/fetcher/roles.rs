//! 查询登录账号绑定的国服游戏角色，用于自动取得 UID。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{FetchError, MysClient, constants as c, data_array};
use crate::models::Game;

/// 原神国服的 `game_biz`。
pub const GENSHIN_BIZ: &str = "hk4e_cn";
/// 星穹铁道国服的 `game_biz`。
pub const STARRAIL_BIZ: &str = "hkrpg_cn";

/// 某款游戏国服的 `game_biz`。
pub fn game_biz(game: Game) -> &'static str {
    match game {
        Game::Genshin => GENSHIN_BIZ,
        Game::StarRail => STARRAIL_BIZ,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameRole {
    pub game_biz: String,
    pub region: String,
    pub region_name: String,
    pub game_uid: String,
    pub nickname: String,
    pub level: u32,
    /// 是否为用户在米游社中选定的默认角色。
    pub is_chosen: bool,
}

impl MysClient {
    /// 查询绑定的原神与星铁角色，共 1 次请求；其他游戏会被忽略。
    pub async fn fetch_game_roles(&self) -> Result<Vec<GameRole>, FetchError> {
        parse_roles(&self.get(c::GAME_ROLES_URL, None, &[]).await?)
    }
}

fn parse_roles(envelope: &Value) -> Result<Vec<GameRole>, FetchError> {
    Ok(data_array(envelope, "list")?
        .iter()
        .filter_map(|role| GameRole::deserialize(role).ok())
        .filter(|role| [GENSHIN_BIZ, STARRAIL_BIZ].contains(&role.game_biz.as_str()))
        .filter(|role| !role.game_uid.is_empty())
        .collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn keeps_supported_games_and_tolerates_odd_entries() {
        let roles = parse_roles(&json!({"data": {"list": [
            {"game_biz": "hk4e_cn", "region": "cn_gf01", "game_uid": "100000001",
             "nickname": "旅行者", "level": 60, "is_chosen": true, "unknown": 1},
            {"game_biz": "hkrpg_cn", "game_uid": "100000002"},
            {"game_biz": "bh3_cn", "game_uid": "3"},
            {"game_biz": "hk4e_cn"},
            "garbage"
        ]}}))
        .unwrap();
        assert_eq!(roles.len(), 2);
        assert_eq!(roles[0].nickname, "旅行者");
        assert_eq!(roles[1].game_uid, "100000002");
    }
}
