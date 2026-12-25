//! 抽卡记录（祈愿 / 跃迁）及其统计结果。

use std::{collections::HashMap, fmt};

use serde::{Deserialize, Serialize};

use super::Game;

/// 一次抽取。除 `game` 与 `pool_key` 外，字段与接口返回的同名字段一致。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GachaRecord {
    /// 十进制的流水号，越晚的越大。长度可能不同，须用 [`gacha_id_order`] 比较。
    pub id: String,
    pub game: Game,
    #[serde(default)]
    pub uid: String,
    pub gacha_type: String,
    /// 共用保底的卡池，如原神的 `301` 与 `400` 都是 `301`。
    pub pool_key: String,
    #[serde(default)]
    pub item_id: String,
    pub name: String,
    #[serde(default)]
    pub item_type: String,
    /// 星级：`3`、`4` 或 `5`。
    pub rank_type: String,
    /// 服务器当地时间，如 `2026-01-02 03:04:05`。
    #[serde(default)]
    pub time: String,
}

/// 米游社统计的一次五星。没有抽取时间，但直接给出所用的抽数与是否为 UP。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GachaFiveStarEntry {
    /// 与 [`GachaRecord::id`] 同样的流水号。
    pub id: String,
    /// 与 [`GachaRecord::pool_key`] 取值相同。
    pub pool_key: String,
    pub name: String,
    pub item_type: String,
    /// 距上一个五星的抽数，含本次。
    pub pity: u32,
    /// 是否为当期 UP，即没有「歪」。不是 UP 池时没有意义。
    pub is_up: bool,
}

/// 一个卡池已垫的抽数，即最近一个五星之后的抽数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GachaPoolPity {
    pub pool_key: String,
    pub current_pity: u32,
}

/// 流水号的比较依据：先比较长度，再比较内容，等同于按数值比较，又不必担心超出整数的范围。
pub fn gacha_id_order(id: &str) -> (usize, &str) {
    (id.len(), id)
}

/// 本地各账号、各卡池最新的流水号：UID → [`GachaRecord::pool_key`] → 流水号。
pub type LatestGachaIds = HashMap<String, HashMap<String, String>>;

/// 增量拉取的截止点。两种数据各自保存，截止点不能混用：最新的一抽通常晚于最新的五星。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GachaCutoffs {
    /// 逐条的抽卡记录。
    pub records: LatestGachaIds,
    /// 米游社统计的五星。
    pub five_stars: LatestGachaIds,
}

/// 本地保存的抽卡数据，两种来源的格式不同。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GachaData {
    /// 逐条的抽卡记录。
    Records(Vec<GachaRecord>),
    /// 米游社统计的五星。
    FiveStars {
        pities: Vec<GachaPoolPity>,
        entries: Vec<GachaFiveStarEntry>,
    },
}

/// 抽卡数据的来源。前两种都需要登录，原神使用 `Stoken`，星铁使用 `Miyoushe`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GachaSource {
    /// 用扫码登录保存的 stoken 换取访问凭证，得到逐条的抽卡记录。
    Stoken,
    /// 米游社的「跃迁记录统计」页，只有五星与已垫的抽数。
    Miyoushe,
    /// 使用本机游戏网页缓存中的访问凭证，得到逐条的抽卡记录。
    Cache,
}

/// 同步抽卡记录时使用哪种来源。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GachaSyncMode {
    /// 先用登录凭证，它不可用时改读游戏缓存。
    #[default]
    Auto,
    /// 只用登录凭证：原神是 [`GachaSource::Stoken`]，星铁是 [`GachaSource::Miyoushe`]。
    Stoken,
    /// 只读游戏缓存。
    Cache,
}

impl GachaSyncMode {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Stoken, Self::Cache];

    /// 与序列化结果一致的标识。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Stoken => "stoken",
            Self::Cache => "cache",
        }
    }
}

/// 访问抽卡记录接口的临时凭证。
///
/// 凭证的来源（见 [`GachaSource`]）与之后的拉取、存储和统计无关。
/// 任何人凭 `authkey` 都能读取该角色的抽卡记录，因此 `Debug` 已脱敏，并且不实现 `Display` 与
/// `Serialize`，防止进入日志、错误信息或前端。
#[derive(Clone)]
pub struct GachaAuthKey {
    /// 未经 URL 编码的原文。
    pub authkey: String,
    pub authkey_ver: String,
    pub sign_type: String,
    pub game_biz: String,
    /// 区服；来源中没有时为空。
    pub region: String,
    /// 凭证所属的游戏角色。游戏缓存中没有 UID，此时为 `None`，只能从返回的记录得知。
    pub uid: Option<String>,
}

impl fmt::Debug for GachaAuthKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GachaAuthKey(***)")
    }
}

/// 一次五星。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FiveStarPull {
    pub id: String,
    pub name: String,
    pub item_type: String,
    /// 来源没有提供时为空，见 [`GachaFiveStarEntry`]。
    pub time: String,
    /// 距上一个五星的抽数，含本次，从 1 算起。
    pub pity: u32,
    /// 是否「歪」了，即在 UP 池中抽到常驻五星。
    pub is_off_banner: bool,
    /// 是否为大保底：上一个五星歪了，这次必定是 UP。
    pub is_guaranteed: bool,
    /// 本地快照中同名角色的 ID，用于显示头像；武器、光锥与未知角色为 `None`。
    pub character_id: Option<u32>,
    /// 不是本地快照中的角色时，同名物品图标的 ID；没有图标时为 `None`。通常是武器或光锥。
    pub weapon_id: Option<u32>,
}

/// 一个卡池的统计。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GachaPoolSummary {
    pub pool_key: String,
    pub name: String,
    /// 最多多少抽必出五星。
    pub pity_limit: u32,
    pub total_pulls: u32,
    /// 已垫的抽数，即最近一个五星之后的抽数。
    pub current_pity: u32,
    pub five_star_count: u32,
    /// 平均多少抽一个五星，不含已垫的抽数；没有五星时为 `None`。
    pub avg_pulls: Option<f64>,
    pub is_up_pool: bool,
    /// 不歪率（百分比），不计大保底；不是 UP 池或没有可统计的五星时为 `None`。
    pub win_rate: Option<f64>,
    /// 由新到旧。
    pub five_stars: Vec<FiveStarPull>,
}

/// 一款游戏的抽卡统计。从未同步过时 `last_synced_at` 为 `None`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GachaOverview {
    pub game: Game,
    pub uid: Option<String>,
    /// 最近一次同步抽卡记录的时间（毫秒时间戳）。
    pub last_synced_at: Option<i64>,
    /// 剩余的冷却秒数，为 0 时可以同步。
    pub cooldown_secs: u64,
    pub pools: Vec<GachaPoolSummary>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authkey_is_redacted_in_debug_output() {
        let authkey = GachaAuthKey {
            authkey: "SECRET-authkey".to_owned(),
            authkey_ver: "1".to_owned(),
            sign_type: "2".to_owned(),
            game_biz: "hk4e_cn".to_owned(),
            region: "cn_gf01".to_owned(),
            uid: Some("100000001".to_owned()),
        };
        assert_eq!(format!("{authkey:?}"), "GachaAuthKey(***)");
        assert_eq!(format!("{:?}", Some(authkey)), "Some(GachaAuthKey(***))");
    }

    #[test]
    fn mode_identifier_matches_serialization() {
        for mode in GachaSyncMode::ALL {
            assert_eq!(serde_json::to_value(mode).unwrap(), mode.as_str());
        }
        for (source, expected) in [
            (GachaSource::Stoken, "stoken"),
            (GachaSource::Miyoushe, "miyoushe"),
            (GachaSource::Cache, "cache"),
        ] {
            assert_eq!(serde_json::to_value(source).unwrap(), expected);
        }
    }

    #[test]
    fn ids_are_compared_as_numbers() {
        let mut ids = ["1000", "999", "1001", "99999999999999999999999"];
        ids.sort_by_key(|id| gacha_id_order(id));
        assert_eq!(ids, ["999", "1000", "1001", "99999999999999999999999"]);
    }
}
