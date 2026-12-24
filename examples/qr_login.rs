//! 米游社扫码登录，凭证与双游 UID 保存到 `data/credentials.json`：
//!
//! ```text
//! cargo run --example qr_login
//! ```

use std::{fs, path::Path, process::ExitCode, time::Duration};

use anyhow::{Context, bail};
use hoyo_box_tracker::{
    auth::{AccountView, CredentialStore, DEFAULT_CREDENTIALS_PATH, MhyAuth, QrLoginStatus},
    fetcher::{GENSHIN_BIZ, STARRAIL_BIZ},
};
use qrcode::{
    QrCode,
    render::{svg, unicode},
};
use tokio::time::{Instant, sleep};
use tracing_subscriber::EnvFilter;

const POLL_INTERVAL: Duration = Duration::from_secs(2);
/// 一次扫码登录最长持续多久。
const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);
const QR_IMAGE: &str = "data/qr_login.svg";

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    let image = Path::new(env!("CARGO_MANIFEST_DIR")).join(QR_IMAGE);
    let result = run(&image).await;
    // 二维码含一次性登录票据，用完即删；文件可能尚未生成，忽略失败。
    let _ = fs::remove_file(&image);

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("登录未完成：{err:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(image: &Path) -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let auth = MhyAuth::new(CredentialStore::new(root.join(DEFAULT_CREDENTIALS_PATH)))?;
    // 先确认已有的凭证文件可读，避免扫码确认之后才发现无法保存。
    auth.store().active_account()?;

    let session = auth.create_qr_login().await.context("创建二维码失败")?;
    show_qr(session.url(), image)?;

    let deadline = Instant::now() + LOGIN_TIMEOUT;
    let mut scanned = false;
    while Instant::now() < deadline {
        sleep(POLL_INTERVAL).await;
        match auth.poll_qr_status(&session).await {
            Ok(QrLoginStatus::Init) => {}
            Ok(QrLoginStatus::Scanned) => {
                if !scanned {
                    println!("已扫码，请在手机上点击确认登录……");
                    scanned = true;
                }
            }
            Ok(QrLoginStatus::Confirmed { account }) => {
                report(&account);
                return Ok(());
            }
            Ok(QrLoginStatus::Expired) => bail!("二维码已失效，请重新运行"),
            Err(err) if err.is_transient() => eprintln!("{err}，继续等待……"),
            Err(err) => return Err(err).context("查询扫码状态失败"),
        }
    }
    bail!("等待扫码超时，请重新运行")
}

fn show_qr(url: &str, image: &Path) -> anyhow::Result<()> {
    let code = QrCode::new(url).context("生成二维码失败")?;

    let text = code
        .render::<unicode::Dense1x2>()
        .dark_color(unicode::Dense1x2::Dark)
        .light_color(unicode::Dense1x2::Light)
        .build();
    println!();
    // 显式指定白底黑码，Dark 模块由实心字符绘制，因此前景为黑。
    for line in text.lines() {
        println!("\x1b[38;2;0;0;0;48;2;255;255;255m{line}\x1b[0m");
    }

    if let Some(parent) = image.parent() {
        fs::create_dir_all(parent)?;
    }
    let svg = code.render::<svg::Color>().min_dimensions(360, 360).build();
    fs::write(image, svg).with_context(|| format!("无法写入 {}", image.display()))?;

    println!("\n请用米游社 App 扫描上方二维码，并在手机上确认登录。");
    println!(
        "如果终端里的二维码无法识别，可用浏览器打开：{}\n",
        image.display()
    );
    Ok(())
}

fn report(account: &AccountView) {
    let name = if account.name.is_empty() {
        "未取到昵称"
    } else {
        &account.name
    };
    println!("登录成功：{name}");
    for (game, biz) in [("原神", GENSHIN_BIZ), ("星铁", STARRAIL_BIZ)] {
        let mut roles = account
            .game_roles
            .iter()
            .filter(|role| role.game_biz == biz)
            .peekable();
        if roles.peek().is_none() {
            println!("[{game}] 未查询到绑定角色");
        }
        for role in roles {
            println!(
                "[{game}] {} Lv.{} UID {}（{}）",
                role.nickname, role.level, role.game_uid, role.region_name
            );
        }
    }
    println!("凭证已保存：{DEFAULT_CREDENTIALS_PATH}");
    println!("下一步：cargo run --example test_fetch");
}
