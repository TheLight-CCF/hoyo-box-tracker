//! 更新请求不复用账号客户端。只接受后端查到的正式版，下载路径由标签和本地运行模式决定。
use std::{
    env, fs,
    io::{self, Read, Write},
    path::Path,
    process::Command,
    time::Duration,
};

use hoyo_box_core::paths::RunMode;
use reqwest::{Client, Response, Url, redirect};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Runtime, State, async_runtime::Mutex};
use tempfile::NamedTempFile;

use crate::{
    error::{CommandError::Update, CommandResult},
    state::AppState,
};

#[cfg(test)]
mod tests;

pub const DEFAULT_UPDATE_MIRROR: &str = "https://update.123847.xyz";
const REPO: &str = "TheLight-CCF/hoyo-box-tracker";
const EXE: &str = "hoyo-box-tracker.exe";
const HANDOFF: &str = "--updated-handoff";
const SUMS: &str = "SHA256SUMS.txt";
const SMALL_LIMIT: u64 = 1024 * 1024;
const PACKAGE_LIMIT: u64 = 128 * SMALL_LIMIT;
const BUSY: &str = "正在检查或安装更新，请稍候";
const DEV: &str = "开发态仅支持检查更新和查看更新说明";
const BAD_SUMS: &str = "缺少有效的 SHA256SUMS.txt 校验记录，已取消更新";
const BAD_ZIP: &str = "便携包中没有有效的 hoyo-box-tracker.exe";
const NETWORK: &str = "无法获取更新，请检查网络或更新中转地址";

fn secure(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}

pub fn validate_mirror(value: &str) -> CommandResult<()> {
    if value.is_empty() {
        return Ok(());
    }
    if !value.contains(['@', '\\', '?', '#'])
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
        && value
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
        && !value[8..].starts_with('/')
        && Url::parse(value).is_ok_and(|url| secure(&url))
    {
        Ok(())
    } else {
        Err(Update(
            "请填写不含账号、密码、查询参数或片段的 HTTPS 中转地址，或留空使用默认中转",
        ))
    }
}

fn allowed_redirect(url: &Url, mirror: &Url) -> bool {
    secure(url)
        && (url.origin() == mirror.origin()
            || (url.port().is_none()
                && matches!(
                    url.host_str(),
                    Some(
                        "api.github.com"
                            | "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                            | "github-releases.githubusercontent.com"
                    )
                )))
}

// reqwest 默认处理环境代理。未指定时补上 Windows Internet 设置中的 HTTPS 代理及例外。
#[cfg(windows)]
fn windows_proxy() -> Option<reqwest::Proxy> {
    if ["HTTPS_PROXY", "ALL_PROXY"]
        .iter()
        .any(|key| env::var_os(key).is_some())
    {
        return None;
    }
    let key = windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
        .ok()?;
    if key.get_u32("ProxyEnable").ok()? == 0 {
        return None;
    }
    let servers = key.get_string("ProxyServer").ok()?;
    let address = servers
        .split(';')
        .map(str::trim)
        .find_map(|s| match s.split_once('=') {
            Some((scheme, proxy)) if scheme.eq_ignore_ascii_case("https") => Some(proxy),
            None if !s.is_empty() => Some(s),
            _ => None,
        })?;
    let bypass = key
        .get_string("ProxyOverride")
        .unwrap_or_default()
        .replace(';', ",")
        .replace("*.", ".");
    let exclusions =
        reqwest::NoProxy::from_env().or_else(|| reqwest::NoProxy::from_string(&bypass));
    Some(reqwest::Proxy::https(address).ok()?.no_proxy(exclusions))
}

struct Source {
    latest: String,
    downloads: String,
}

struct Updates {
    http: Client,
    sources: Vec<Source>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    body: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct UpdateInfo {
    version: String,
    notes: String,
    #[serde(skip)]
    tag: String,
    #[serde(skip)]
    source_index: usize,
}

impl Release {
    fn newer(self, current: &str) -> CommandResult<Option<UpdateInfo>> {
        if self.draft || self.prerelease {
            return Ok(None);
        }
        let parse = |s: &str| Version::parse(s).map_err(|_| Update("更新版本号不符合 SemVer 规范"));
        let version = parse(self.tag_name.strip_prefix('v').unwrap_or(&self.tag_name))?;
        if !version.pre.is_empty() || !version.cmp_precedence(&parse(current)?).is_gt() {
            return Ok(None);
        }
        Ok(Some(UpdateInfo {
            version: version.to_string(),
            tag: self.tag_name,
            source_index: 0,
            notes: self
                .body
                .unwrap_or_default()
                .trim()
                .chars()
                .take(2000)
                .collect(),
        }))
    }
}

impl Updates {
    fn sources(custom: &str) -> CommandResult<Vec<Source>> {
        validate_mirror(custom)?;
        let mut sources = Vec::new();
        let mut mirrors = vec![custom.trim_end_matches('/'), DEFAULT_UPDATE_MIRROR];
        mirrors.dedup();
        for base in mirrors {
            if !base.is_empty() {
                sources.push(Source {
                    latest: format!("{base}/releases/latest"),
                    downloads: format!("{base}/releases/download"),
                });
            }
        }
        sources.push(Source {
            latest: format!("https://api.github.com/repos/{REPO}/releases/latest"),
            downloads: format!("https://github.com/{REPO}/releases/download"),
        });
        Ok(sources)
    }

    fn new(custom: &str) -> CommandResult<Self> {
        let sources = Self::sources(custom)?;
        // 仅跟随当前请求所属中转的同源跳转，或 GitHub 的发布资源跳转。
        let builder = Client::builder()
            .user_agent(concat!("hoyo-box-tracker/", env!("CARGO_PKG_VERSION")))
            .https_only(true)
            .referer(false)
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(180))
            .redirect(redirect::Policy::custom(|attempt| {
                if attempt.previous().len() <= 5
                    && attempt
                        .previous()
                        .first()
                        .is_some_and(|first| allowed_redirect(attempt.url(), first))
                {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }));
        #[cfg(windows)]
        let builder = match windows_proxy() {
            Some(proxy) => builder.proxy(proxy),
            None => builder,
        };
        Ok(Self {
            http: builder.build().map_err(|_| Update(NETWORK))?,
            sources,
        })
    }

    async fn get(&self, url: &str, limit: u64) -> CommandResult<Response> {
        let mut request = self.http.get(url);
        if limit == SMALL_LIMIT {
            request = request.timeout(Duration::from_secs(15));
        }
        let response = request.send().await.map_err(|_| Update(NETWORK))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND && url.ends_with(SUMS) {
            return Err(Update(BAD_SUMS));
        }
        if response.status() != reqwest::StatusCode::OK {
            return Err(Update(NETWORK));
        }
        if response.content_length().is_some_and(|size| size > limit) {
            return Err(Update("更新文件超过大小限制"));
        }
        Ok(response)
    }

    async fn small(&self, url: &str) -> CommandResult<Vec<u8>> {
        let response = self.get(url, SMALL_LIMIT).await?;
        let mut data = Vec::new();
        receive(response, SMALL_LIMIT, &mut data).await?;
        Ok(data)
    }

    async fn check(&self) -> CommandResult<Option<UpdateInfo>> {
        let mut error = Update(NETWORK);
        for (index, source) in self.sources.iter().enumerate() {
            let result = self.small(&source.latest).await.and_then(|data| {
                let release: Release =
                    serde_json::from_slice(&data).map_err(|_| Update("无法解析更新信息"))?;
                release.newer(env!("CARGO_PKG_VERSION"))
            });
            match result {
                Ok(Some(mut info)) => {
                    info.source_index = index;
                    return Ok(Some(info));
                }
                Ok(None) => return Ok(None),
                Err(e) => error = e,
            }
        }
        Err(error)
    }

    async fn download(
        &self,
        info: &UpdateInfo,
        mode: RunMode,
        dir: &Path,
    ) -> CommandResult<NamedTempFile> {
        let suffix = match mode {
            RunMode::Development => return Err(Update(DEV)),
            RunMode::Portable => "portable.zip",
            RunMode::Installed => "setup.exe",
        };
        let asset = format!("hoyo-box-tracker-v{}-windows-x64-{suffix}", info.version);
        let mut error = Update(NETWORK);
        // 不再向检查时已经失败的中转索取可执行文件。
        for source in self.sources.iter().skip(info.source_index) {
            let base = format!("{}/{}", source.downloads, info.tag);
            // 先取清单，缺项、格式错误和散列不符都直接拒装，不从其他来源重试校验。
            let sums = match self.small(&format!("{base}/{SUMS}")).await {
                Ok(sums) => sums,
                Err(Update(NETWORK)) => {
                    error = Update(BAD_SUMS);
                    continue;
                }
                Err(e) => return Err(e),
            };
            let expected = checksum(&sums, &asset)?;
            let response = match self.get(&format!("{base}/{asset}"), PACKAGE_LIMIT).await {
                Ok(response) => response,
                Err(e) => {
                    error = e;
                    continue;
                }
            };
            let mut package = tempfile::Builder::new()
                .prefix("hoyo-update-")
                .suffix(suffix)
                .tempfile_in(dir)?;
            let actual = match receive(response, PACKAGE_LIMIT, &mut package).await {
                Ok(hash) => hash,
                Err(Update(NETWORK)) => {
                    error = Update(NETWORK);
                    continue;
                }
                Err(e) => return Err(e),
            };
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(Update("安装包 SHA-256 校验失败，已取消更新"));
            }
            package.as_file().sync_all()?;
            return Ok(package);
        }
        Err(error)
    }
}

// Content-Length 可能不存在或与解压后的长度不同，实际接收时再次检查大小。
async fn receive(
    mut response: Response,
    mut remaining: u64,
    output: &mut impl Write,
) -> CommandResult<String> {
    let mut hash = Sha256::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Update(NETWORK))? {
        remaining = remaining
            .checked_sub(chunk.len() as u64)
            .ok_or(Update("更新文件超过大小限制"))?;
        output.write_all(&chunk)?;
        hash.update(&chunk);
    }
    Ok(hex::encode(hash.finalize()))
}

fn checksum<'a>(data: &'a [u8], asset: &str) -> CommandResult<&'a str> {
    let text = std::str::from_utf8(data).map_err(|_| Update(BAD_SUMS))?;
    let mut found = None;
    for line in text.lines().filter(|s| !s.is_empty()) {
        let (hash, rest) = line.split_once(' ').ok_or(Update(BAD_SUMS))?;
        let name = rest.strip_prefix([' ', '*']).ok_or(Update(BAD_SUMS))?;
        if hash.len() != 64 || !hash.bytes().all(|c| c.is_ascii_hexdigit()) || name.is_empty() {
            return Err(Update(BAD_SUMS));
        }
        if name == asset && found.replace(hash).is_some() {
            return Err(Update(BAD_SUMS));
        }
    }
    found.ok_or(Update(BAD_SUMS))
}

fn extract(package: NamedTempFile, dir: &Path) -> CommandResult<tempfile::TempPath> {
    let mut zip = zip::ZipArchive::new(package).map_err(|_| Update(BAD_ZIP))?;
    // 绝不把压缩包中的路径拼到磁盘路径上。只按原始字节精确匹配根目录下的文件。
    let index = zip
        .index_for_name_raw(EXE.as_bytes())
        .ok_or(Update(BAD_ZIP))?;
    let mut entry = zip.by_index(index).map_err(|_| Update(BAD_ZIP))?;
    let size = entry.size();
    if !entry.is_file() || !(2..=PACKAGE_LIMIT).contains(&size) {
        return Err(Update(BAD_ZIP));
    }
    let mut magic = [0; 2];
    entry.read_exact(&mut magic).map_err(|_| Update(BAD_ZIP))?;
    if &magic != b"MZ" {
        return Err(Update(BAD_ZIP));
    }
    let mut staged = NamedTempFile::new_in(dir)?;
    staged.write_all(&magic)?;
    if io::copy(&mut entry.take(size - 1), &mut staged)? != size - 2 {
        return Err(Update(BAD_ZIP));
    }
    staged.as_file().sync_all()?;
    Ok(staged.into_temp_path())
}

fn portable_command(path: &Path) -> Command {
    let mut command = Command::new(path);
    command.arg(HANDOFF);
    command
}

/// 旧进程先启动新版，再请求退出。Windows 在旧进程退出前通常不允许删除其映像。
/// 只对便携版的内部重启等待，普通双击不受残留备份影响，也不允许参数绕开单实例检查。
pub fn wait_for_handoff(mode: RunMode) -> io::Result<()> {
    if is_handoff(mode, env::args_os().skip(1)) {
        let old = env::current_exe()?.with_added_extension("old");
        wait_for_release(|| remove_old(&old), std::thread::sleep);
    }
    Ok(())
}

fn is_handoff(mode: RunMode, args: impl Iterator<Item = std::ffi::OsString>) -> bool {
    matches!(mode, RunMode::Portable) && args.eq([HANDOFF])
}

fn remove_old(old: &Path) -> bool {
    match fs::remove_file(old) {
        Ok(()) => true,
        Err(err) => err.kind() == io::ErrorKind::NotFound,
    }
}

fn wait_for_release(mut released: impl FnMut() -> bool, sleep: impl Fn(Duration)) {
    for _ in 0..100 {
        if released() {
            // 文件句柄与单实例互斥量的释放顺序不固定。
            sleep(Duration::from_millis(100));
            return;
        }
        sleep(Duration::from_millis(50));
    }
}

fn replace_portable(
    current: &Path,
    staged: tempfile::TempPath,
    start: impl FnOnce(&Path) -> io::Result<()>,
) -> CommandResult<()> {
    let old = current.with_added_extension("old");
    if old.try_exists()? {
        return Err(Update("旧版备份仍被占用，请重启程序后重试"));
    }
    fs::rename(current, &old)?;
    let result = staged
        .persist_noclobber(current)
        .map_err(|e| e.error)
        .and_then(|()| start(current));
    if let Err(e) = result {
        fs::rename(old, current)
            .map_err(|_| Update("回滚失败，请手动将程序旁的 .exe.old 恢复为 .exe"))?;
        return Err(Update(match e.kind() {
            io::ErrorKind::PermissionDenied => "没有替换或启动程序的权限，已恢复旧版",
            _ => "替换或启动失败，已恢复旧版",
        }));
    }
    Ok(())
}

pub fn cleanup_old(mode: RunMode) {
    if matches!(mode, RunMode::Portable)
        && let Ok(current) = env::current_exe()
    {
        let old = current.with_added_extension("old");
        // 新进程启动时 Windows 可能还没释放旧进程的文件句柄。
        if old.is_file() {
            std::thread::spawn(move || {
                for _ in 0..10 {
                    if remove_old(&old) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(300));
                }
            });
        }
    }
}

fn install(package: NamedTempFile, mode: RunMode) -> CommandResult<()> {
    match mode {
        RunMode::Development => Err(Update(DEV)),
        RunMode::Installed => {
            let mut installer = package.into_temp_path();
            Command::new(&installer)
                .spawn()
                .map_err(|_| Update("无法启动安装程序，请检查系统权限"))?;
            // 安装程序运行时仍需读取自身，交给系统临时目录管理。
            installer.disable_cleanup(true);
            Ok(())
        }
        RunMode::Portable => {
            let current = env::current_exe()?;
            let dir = current.parent().ok_or(Update("无法确定便携版目录"))?;
            let staged = extract(package, dir)?;
            replace_portable(&current, staged, |path| {
                portable_command(path).spawn().map(|_| ())
            })
        }
    }
}

#[derive(Default)]
pub struct Updater(Mutex<Option<(String, UpdateInfo)>>);

#[tauri::command]
pub async fn check_for_updates(
    state: State<'_, AppState>,
    updater: State<'_, Updater>,
) -> CommandResult<Option<UpdateInfo>> {
    let mut pending = updater.0.try_lock().map_err(|_| Update(BUSY))?;
    *pending = None;
    let mirror = state.settings.update_mirror();
    let info = Updates::new(&mirror)?.check().await?;
    *pending = info.clone().map(|info| (mirror, info));
    Ok(info)
}

#[tauri::command]
pub async fn install_update<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    updater: State<'_, Updater>,
    version: String,
) -> CommandResult<()> {
    let mode = state.settings.mode();
    if matches!(mode, RunMode::Development) {
        return Err(Update(DEV));
    }
    let mut pending = updater.0.try_lock().map_err(|_| Update(BUSY))?;
    let (mirror, info) = pending
        .as_ref()
        .filter(|(mirror, info)| {
            *mirror == state.settings.update_mirror() && info.version == version
        })
        .ok_or(Update("更新信息已变更，请重新检查更新"))?;
    let package = Updates::new(mirror)?
        .download(info, mode, &env::temp_dir())
        .await?;
    tauri::async_runtime::spawn_blocking(move || install(package, mode))
        .await
        .map_err(|_| Update("安装更新失败"))??;
    *pending = None;
    app.exit(0);
    Ok(())
}
