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

pub const REQUEST_TIMEOUT_SECS: u64 = 30;
