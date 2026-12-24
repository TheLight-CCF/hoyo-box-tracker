//! 设备指纹（`x-rpc-device_fp`）的登记。
//!
//! 战绩接口会核对设备指纹，缺少时返回人机验证错误（retcode 5003 / 10035 等）。指纹由米游社
//! `getFp` 接口签发并与设备 ID 绑定，此后的请求始终带上同一个指纹。
//!
//! 本程序以接口支持的 PC 类型如实登记：只提交处理器、系统版本等概略信息，主机名、网卡地址等
//! 隐私信息和未采集的项目一律填 `unknown`（接口不接受空值）。不要改成编造的手机型号或传感器
//! 读数：那是在欺骗风控，也会与扫码登录时声明的 Windows 设备自相矛盾。

use std::{
    env, thread,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{constants as c, data_str};
use crate::fetcher::{FetchError, constants::SYS_VERSION};

/// 本机的设备身份，在凭证文件中与账号的其他字段平铺存放。
///
/// 各字段互相绑定，更新时必须整体替换。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Device {
    /// 扫码登录时生成，后续请求始终沿用同一个。
    pub device_id: String,
    /// 米游社签发的设备指纹。
    pub device_fp: String,
    /// 首次登记时生成的种子，刷新指纹时须原样提交。
    pub seed_id: String,
    /// 首次登记的时间（毫秒时间戳）。
    pub seed_time: u64,
    /// 指纹最近一次签发的时间（毫秒时间戳）。
    pub device_fp_time: u64,
}

impl Device {
    pub(super) fn new(device_id: &str) -> Self {
        Self {
            device_id: device_id.to_owned(),
            ..Self::default()
        }
    }

    pub fn id(&self) -> Option<&str> {
        Some(self.device_id.as_str()).filter(|id| !id.is_empty())
    }

    pub fn fp(&self) -> Option<&str> {
        Some(self.device_fp.as_str()).filter(|fp| !fp.is_empty())
    }

    /// 指纹缺失或已过期。
    pub(super) fn needs_fingerprint(&self) -> bool {
        self.needs_fingerprint_at(now_millis())
    }

    /// 签发时间晚于当前时间说明系统时钟被调整过，同样视为过期。
    fn needs_fingerprint_at(&self, now: u64) -> bool {
        let fresh = now
            .checked_sub(self.device_fp_time)
            .is_some_and(|age| u128::from(age) < c::DEVICE_FP_MAX_AGE.as_millis());
        self.fp().is_none() || !fresh
    }

    /// 补齐登记所需的设备 ID 与种子，已有的保持不变。
    pub(super) fn seeded(mut self) -> Self {
        if self.device_id.is_empty() {
            self.device_id = uuid::Uuid::new_v4().to_string();
        }
        if self.seed_id.is_empty() {
            self.seed_id = uuid::Uuid::new_v4().to_string();
            self.seed_time = now_millis();
        }
        self
    }

    /// `getFp` 的请求体。
    pub(super) fn registration(&self) -> Value {
        // 首次登记须以 13 位十六进制随机值占位，由服务端换成正式指纹。
        let device_fp = self.fp().map_or_else(
            || format!("{:013x}", rand::random_range(0..1_u64 << 52)),
            str::to_owned,
        );
        json!({
            "device_id": self.device_id,
            "bbs_device_id": self.device_id,
            "seed_id": self.seed_id,
            "seed_time": self.seed_time.to_string(),
            "platform": c::FP_PLATFORM_PC,
            "device_fp": device_fp,
            "app_name": c::GAME_BIZ,
            "ext_fields": pc_profile().to_string(),
        })
    }

    /// 写入 `getFp` 签发的指纹。
    pub(super) fn with_issued(mut self, envelope: &Value) -> Result<Self, FetchError> {
        // 业务状态在 data.code 中，外层 retcode 即使失败也是 0。
        let code = envelope.pointer("/data/code").and_then(Value::as_i64);
        match code {
            Some(200) => {}
            Some(retcode) => {
                let message =
                    data_str(envelope, "/msg").unwrap_or_else(|_| "无附加信息".to_owned());
                return Err(FetchError::Api { retcode, message });
            }
            None => return Err(FetchError::InvalidResponse("缺少 data/code".to_owned())),
        }
        self.device_fp = data_str(envelope, "/device_fp")?;
        self.device_fp_time = now_millis();
        Ok(self)
    }
}

/// PC 类型要求的全部字段（取自 `getExtList?platform=3`），缺一不可且不能为空。
fn pc_profile() -> Value {
    const UNKNOWN: &str = "unknown";
    let cpu_name = env::var("PROCESSOR_IDENTIFIER")
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| UNKNOWN.to_owned());
    let cpu_cores =
        thread::available_parallelism().map_or_else(|_| UNKNOWN.to_owned(), |n| n.to_string());
    json!({
        "deviceType": "Desktop",
        "osVersion": format!("Windows NT {SYS_VERSION}"),
        "cpuName": cpu_name,
        "cpuCores": cpu_cores,
        "packageVersion": env!("CARGO_PKG_VERSION"),
        "cpuFrequency": UNKNOWN,
        "deviceModel": UNKNOWN,
        "deviceName": UNKNOWN,
        "deviceUID": UNKNOWN,
        "addressMAC": UNKNOWN,
        "memorySize": UNKNOWN,
        "screenSize": UNKNOWN,
        "engineName": UNKNOWN,
        "gpuID": UNKNOWN,
        "gpuName": UNKNOWN,
        "gpuAPI": UNKNOWN,
        "gpuVendor": UNKNOWN,
        "gpuVendorID": UNKNOWN,
        "gpuVersion": UNKNOWN,
        "gpuMemory": UNKNOWN,
        "isGpuMultiTread": UNKNOWN,
    })
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 60 * 60 * 1000;

    #[test]
    fn fingerprint_expires_after_max_age() {
        let issued = 1_800_000_000_000;
        let mut device = Device::new("device-1");
        assert!(device.needs_fingerprint_at(issued), "从未登记");

        device.device_fp = "38d8000000001".to_owned();
        device.device_fp_time = issued;
        assert!(!device.needs_fingerprint_at(issued));
        assert!(!device.needs_fingerprint_at(issued + 6 * DAY));
        assert!(device.needs_fingerprint_at(issued + 7 * DAY));
        assert!(device.needs_fingerprint_at(issued - 1), "时钟回拨");
    }

    #[test]
    fn first_registration_uses_placeholder_and_current_device_id() {
        let device = Device::new("device-1").seeded();
        let body = device.registration();
        assert_eq!(body["device_id"], "device-1");
        assert_eq!(body["bbs_device_id"], "device-1");
        assert_eq!(body["platform"], "3");
        assert_eq!(body["seed_time"], device.seed_time.to_string());
        let placeholder = body["device_fp"].as_str().unwrap();
        assert_eq!(placeholder.len(), 13);
        assert!(placeholder.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn refresh_reuses_seed_and_issued_fingerprint() {
        let device = Device {
            device_id: "device-1".to_owned(),
            device_fp: "38d8000000001".to_owned(),
            seed_id: "seed-1".to_owned(),
            seed_time: 42,
            device_fp_time: 0,
        };
        assert_eq!(device.clone().seeded(), device);
        let body = device.registration();
        assert_eq!(body["device_fp"], "38d8000000001");
        assert_eq!(body["seed_id"], "seed-1");
        assert_eq!(body["seed_time"], "42");
    }

    #[test]
    fn profile_has_every_required_field_and_no_private_data() {
        let profile = pc_profile();
        let profile = profile.as_object().unwrap();
        assert_eq!(profile.len(), 21);
        for (key, value) in profile {
            assert!(!value.as_str().unwrap().is_empty(), "{key} 不能为空");
        }
        for key in ["deviceName", "deviceUID", "addressMAC"] {
            assert_eq!(profile[key], "unknown", "{key} 不应提交真实值");
        }
        assert_eq!(profile["osVersion"], "Windows NT 10.0");
    }

    #[test]
    fn rejected_or_malformed_registration_is_an_error() {
        let device = Device::new("device-1");
        let rejected = json!({"data": {"code": 403, "msg": "传入的参数有误", "device_fp": "x"}});
        let err = device.clone().with_issued(&rejected).unwrap_err();
        assert_eq!(err.retcode(), Some(403));
        assert!(err.to_string().contains("传入的参数有误"));

        for data in [
            json!({}),
            json!({"code": 200}),
            json!({"code": 200, "device_fp": ""}),
        ] {
            let err = device
                .clone()
                .with_issued(&json!({ "data": data }))
                .unwrap_err();
            assert_eq!(err.code(), "INVALID_RESPONSE");
        }
    }
}
