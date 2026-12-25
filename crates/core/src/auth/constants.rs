//! 米哈游通行证（扫码登录）与设备指纹请求常量，前者取自已验证可用的参数。
//!
//! 如果换取凭证时返回 `SIGNATURE_REJECTED`（retcode -464 / -10001），核对本文件。

use std::time::Duration;

pub const PASSPORT_APP_ID: &str = "bll8iq97cem8";
pub const GAME_BIZ: &str = "bbs_cn";
/// `x-rpc-client_type`：2 = 安卓 App。
pub const CLIENT_TYPE: &str = "2";

/// 创建与查询登录二维码时的版本号。
pub const QR_APP_VERSION: &str = "2.76.1";
pub const QR_SDK_VERSION: &str = "2.16.0";

/// 换取凭证时的版本号，过低会返回 -464。
pub const EXCHANGE_APP_VERSION: &str = "2.119.0";
pub const EXCHANGE_SDK_VERSION: &str = "2.44.0";
/// 换取凭证时 DS2 签名所用的 X6 salt。
pub const DS_SALT_X6: &str = "t0qEgfub6cvueAPgR5m9aQWWVciEer7v";

pub const CREATE_QR_LOGIN_URL: &str =
    "https://passport-api.mihoyo.com/account/ma-cn-passport/app/createQRLogin";
pub const QUERY_QR_LOGIN_URL: &str =
    "https://passport-api.mihoyo.com/account/ma-cn-passport/app/queryQRLoginStatus";
pub const EXCHANGE_URL: &str = "https://passport-api.mihoyo.com/account/ma-cn-session/app/exchange";
pub const USER_INFO_URL: &str = "https://bbs-api.miyoushe.com/user/api/getUserFullInfo";

pub const TOKEN_TYPE_STOKEN: i64 = 1;
pub const TOKEN_TYPE_LTOKEN: i64 = 2;
pub const TOKEN_TYPE_COOKIE_TOKEN: i64 = 4;

/// 申请设备指纹。各设备类型要求的字段见同服务的 `getExtList?platform=N`。
pub const GET_FP_URL: &str = "https://public-data-api.mihoyo.com/device-fp/api/getFp";
/// 设备指纹接口的设备类型：3 = PC。
pub const FP_PLATFORM_PC: &str = "3";
/// 设备指纹的本地有效期。服务端没有公布期限，取值与 Snap.Hutao 一致。
pub const DEVICE_FP_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// 用 stoken 换取抽卡记录的访问凭证（authkey）。
pub const GEN_AUTHKEY_URL: &str = "https://api-takumi.mihoyo.com/binding/api/genAuthKey";
/// authkey 的用途：抽卡记录页。
pub const AUTH_APPID: &str = "webview_gacha";
/// 换取 authkey 时的版本号。它与 [`DS_SALT_LK2`] 一一对应，必须同时更新，但不必是最新版本。
pub const AUTHKEY_APP_VERSION: &str = "2.121.0";
/// 换取 authkey 时的 `x-rpc-client_type`：5 = App 内嵌网页，与 LK2 salt 配套。
pub const AUTHKEY_CLIENT_TYPE: &str = "5";
/// 换取 authkey 时 DS1 签名所用的 LK2 salt，每个米游社版本都不同。
pub const DS_SALT_LK2: &str = "d07ea534b4de60624e6fdeaab893c2f6";

/// 二维码过期的返回码。
pub const RETCODE_QR_EXPIRED: i64 = -3501;
/// 一次扫码登录最长持续多久。服务端通常会更早让二维码过期。
pub const QR_LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

pub const REQUEST_TIMEOUT_SECS: u64 = 10;
