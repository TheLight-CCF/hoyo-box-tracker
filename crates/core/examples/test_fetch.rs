//! 拉取一次双游原始数据并保存为离线样本。
//!
//! 使用 `qr_login` 示例保存的登录凭证，设备指纹缺失或过期时自动补齐；`.env` 中的同名配置优先。
//!
//! ```text
//! cargo run --example test_fetch
//! ```

use std::{fs, path::Path, process::ExitCode};

use anyhow::Context;
use hoyo_box_core::{
    auth::{CredentialStore, DEFAULT_CREDENTIALS_PATH, MhyAuth},
    config::AppConfig,
    fetcher::{FetchError, MysClient},
};
use serde::Serialize;
use tracing_subscriber::EnvFilter;

const SAMPLE_DIR: &str = "data/raw_samples";

/// 项目根目录。凭证与样本保存在其中的 `data/`，与桌面程序共用。
fn project_root() -> &'static Path {
    let core = Path::new(env!("CARGO_MANIFEST_DIR"));
    core.ancestors().nth(2).unwrap_or(core)
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    match run().await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("错误：{err:#}");
            ExitCode::FAILURE
        }
    }
}

/// 返回是否全部成功。单个游戏失败不影响另一个。
async fn run() -> anyhow::Result<bool> {
    let auth = MhyAuth::new(CredentialStore::new(
        project_root().join(DEFAULT_CREDENTIALS_PATH),
    ))?;
    let mut config = AppConfig::load(auth.store(), &project_root().join(".env"))
        .context("请先运行 cargo run --example qr_login")?;
    anyhow::ensure!(
        config.genshin_uid.is_some() || config.starrail_uid.is_some(),
        "没有可用的游戏 UID：请重新扫码登录，或在 .env 中填写 GENSHIN_UID / STARRAIL_UID"
    );
    auth.ensure_device_fp(&mut config).await?;
    let client = MysClient::new(
        &config.cookie,
        config.device_id.as_deref(),
        config.device_fp.as_deref(),
    )?;
    let mut all_ok = true;

    match &config.genshin_uid {
        None => println!("[原神] 账号未绑定原神角色，跳过"),
        Some(uid) => match client.fetch_genshin(uid).await {
            Ok(raw) => report("原神", "genshin.json", &raw.character_names()?, &raw)?,
            Err(err) => {
                all_ok = false;
                report_failure("原神", &err);
            }
        },
    }

    match &config.starrail_uid {
        None => println!("[星铁] 账号未绑定星铁角色，跳过"),
        Some(uid) => match client.fetch_starrail(uid).await {
            Ok(raw) => report("星铁", "starrail.json", &raw.character_names()?, &raw)?,
            Err(err) => {
                all_ok = false;
                report_failure("星铁", &err);
            }
        },
    }

    Ok(all_ok)
}

fn report(game: &str, file: &str, names: &[&str], raw: &impl Serialize) -> anyhow::Result<()> {
    println!("[{game}] 角色数量：{}", names.len());
    println!(
        "[{game}] 前 3 个角色：{}",
        names.iter().take(3).copied().collect::<Vec<_>>().join("、")
    );

    let dir = project_root().join(SAMPLE_DIR);
    fs::create_dir_all(&dir).with_context(|| format!("无法创建目录 {}", dir.display()))?;
    let path = dir.join(file);
    fs::write(&path, serde_json::to_vec_pretty(raw)?)
        .with_context(|| format!("无法写入 {}", path.display()))?;
    println!("[{game}] 原始数据已保存：{SAMPLE_DIR}/{file}");
    Ok(())
}

fn report_failure(game: &str, err: &FetchError) {
    eprintln!("[{game}] 拉取失败 [{}] {err}", err.code());
}
