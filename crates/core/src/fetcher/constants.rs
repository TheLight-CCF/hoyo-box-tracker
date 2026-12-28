//! 米游社请求常量。
//!
//! 米游社更新后如果接口开始返回 `SIGNATURE_REJECTED`（retcode -10001），
//! 只需要核对并修改本文件。

/// 米游社 App 版本，同时用于 `x-rpc-app_version` 与 User-Agent。
pub const APP_VERSION: &str = "2.119.0";

/// `x-rpc-client_type`：5 = App 内嵌网页（战绩页），与 [`DS_SALT_X4`] 配套。
pub const CLIENT_TYPE: &str = "5";

/// DS2 签名所用的 X4 salt。它与 `client_type = 5` 绑定，一般不随 App 版本变化。
pub const DS_SALT_X4: &str = "xV8v4Qu54lUKrEYFZkJhB8cuOh9Asafs";

// 设备身份：扫码登录、指纹登记与战绩请求共用以下常量，始终声明为同一台 Windows 电脑。
// 如果同一个设备 ID 时而是电脑、时而是手机，会自相矛盾并触发风控。

/// User-Agent 中版本号之前的部分。
pub const USER_AGENT_PREFIX: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) miHoYoBBS/";
/// `x-rpc-sys_version`。Windows 10 与 11 的内核版本号都是 10.0。
pub const SYS_VERSION: &str = "10.0";
/// `x-rpc-device_name`，与官方页面一样经过 URL 编码，即 "Windows PC"。
pub const DEVICE_NAME: &str = "Windows%20PC";

/// 官方战绩页的标识，发送为 `x-rpc-tool_verison` 与 `x-rpc-page`。
///
/// 版本号取自官方页面的脚本，页面更新后可在脚本中搜索 `x-rpc-tool_verison` 核对。
pub struct RecordPage {
    pub version: &'static str,
    /// 页面路由，含开头的 `#`。
    pub route: &'static str,
}

/// <https://webstatic.mihoyo.com/app/community-game-records/index.html>
pub const GENSHIN_PAGE: RecordPage = RecordPage {
    version: "v7.2.2-gr-cn",
    route: "#/ys/role/all",
};
/// <https://webstatic.mihoyo.com/app/community-game-records/rpg/index.html>
pub const STARRAIL_PAGE: RecordPage = RecordPage {
    version: "v4.7.3",
    route: "#/rpg/role",
};

pub const WEB_ACCEPT: &str = "application/json, text/plain, */*";
pub const WEB_ORIGIN: &str = "https://webstatic.mihoyo.com";
pub const WEB_REFERER: &str = "https://webstatic.mihoyo.com/";

pub const GENSHIN_CHARACTER_LIST_URL: &str =
    "https://api-takumi-record.mihoyo.com/game_record/app/genshin/api/character/list";
pub const GENSHIN_CHARACTER_DETAIL_URL: &str =
    "https://api-takumi-record.mihoyo.com/game_record/app/genshin/api/character/detail";
pub const STARRAIL_AVATAR_INFO_URL: &str =
    "https://api-takumi-record.mihoyo.com/game_record/app/hkrpg/api/avatar/info";

/// 查询当前登录账号绑定的全部游戏角色。
pub const GAME_ROLES_URL: &str =
    "https://api-takumi.mihoyo.com/binding/api/getUserGameRolesByCookie";

/// 祈愿记录。以 authkey 验证身份，不需要 Cookie 与 DS。
pub const GENSHIN_GACHA_LOG_URL: &str =
    "https://public-operation-hk4e.mihoyo.com/gacha_info/api/getGachaLog";
/// 跃迁记录，不含联动跃迁。
///
/// 必须是 `hkrpg_gacha_record`：旧路径 `gacha_record` 仍可访问，但只返回最近 6 个月的记录，而不是
/// 游戏内能看到的 12 个月。
pub const STARRAIL_GACHA_LOG_URL: &str =
    "https://public-operation-hkrpg.mihoyo.com/common/hkrpg_gacha_record/api/getGachaLog";
/// 联动跃迁（`gacha_type` 为 21、22）的记录，参数与返回格式同上。
pub const STARRAIL_COLLAB_GACHA_LOG_URL: &str =
    "https://public-operation-hkrpg.mihoyo.com/common/hkrpg_gacha_record/api/getLdGachaLog";

/// 活动页的 `Origin`。
pub const ACT_ORIGIN: &str = "https://act.mihoyo.com";
pub const ACT_REFERER: &str = "https://act.mihoyo.com/";

/// 每日签到。路径中的游戏标识也用作 `x-rpc-signgame`。
pub const CHECKIN_BASE_URL: &str = "https://api-takumi.mihoyo.com/event/luna";
pub const CHECKIN_LANG: &str = "zh-cn";
pub const GENSHIN_CHECKIN: CheckinEvent = CheckinEvent {
    signgame: "hk4e",
    act_id: "e202311201442471",
};
pub const STARRAIL_CHECKIN: CheckinEvent = CheckinEvent {
    signgame: "hkrpg",
    act_id: "e202304121516551",
};

pub struct CheckinEvent {
    pub signgame: &'static str,
    pub act_id: &'static str,
}

// 米游社「跃迁记录统计」页，核对自官方页面的脚本与文案配置：
// <https://act.mihoyo.com/sr/event/gt-aio/gacha-records/index.html>

/// 以米游社 Cookie 选定一个游戏角色，换取活动页的会话凭证 [`BADGE_TOKEN_COOKIE`]。不需要 DS。
pub const BADGE_LOGIN_URL: &str = "https://api-takumi.mihoyo.com/common/badge/v1/login/account";
/// 会话凭证的 Cookie 名称，由 [`BADGE_LOGIN_URL`] 的 `Set-Cookie` 返回。
pub const BADGE_TOKEN_COOKIE: &str = "e_hkrpg_token";
/// 某个卡池的已垫抽数与每个五星所用的抽数，由新到旧分页。
pub const STARRAIL_FIVE_STAR_LIST_URL: &str =
    "https://act-api-takumi.mihoyo.com/event/rpg_gacha_record/five_star_list";
/// 各卡池的 `gacha_type`，与 [`STARRAIL_FIVE_STAR_LIST_URL`] 所用的枚举一一对应。
///
/// 枚举取自页面的文案配置（脚本中的 `appId` 对应的 mi18n 文件）里的 `wrap_configs`，脚本本身并不
/// 齐全。页面还能查询始发跃迁（`GachaType_Newbie`），本程序不展示它。
pub const STARRAIL_FIVE_STAR_POOLS: [(&str, &str); 5] = [
    ("11", "GachaType_AvatarUp"),
    ("12", "GachaType_EquipmentUp"),
    ("1", "GachaType_Standard"),
    ("21", "GachaType_CollabAvatarUp"),
    ("22", "GachaType_CollabEquipmentUp"),
];

/// 《原神》武器图鉴，来自米游社「观测枢」，含全部武器的名称与图标。公开接口，不需要任何凭证。
///
/// 频道 5 是「武器」。它的上级频道 189 含有全部图鉴，体积是它的五十多倍，不要改用。
pub const GENSHIN_WEAPON_INDEX_URL: &str = "https://api-static.mihoyo.com/common/blackboard/ys_obc/v1/home/content/list?app_sn=ys_obc&channel_id=5";

pub const REQUEST_TIMEOUT_SECS: u64 = 30;
