//! 从本机游戏的网页缓存中取得抽卡记录的访问凭证。
//!
//! 在游戏内打开「历史记录」时，内置浏览器会把带有 `authkey` 的地址写入 `data_2`。这里依次从
//! 游戏日志找到安装目录、从安装目录找到最新的 `data_2`、再从中取出最后一个匹配的地址。
//!
//! 全程只读，不会复制缓存文件，以免凭证留在别处。错误与日志不含地址、凭证与本机路径。

use std::{
    collections::HashSet,
    env, fs, io,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

use reqwest::Url;
use thiserror::Error;

use crate::{
    auth::constants::AUTH_APPID,
    fetcher::game_biz,
    models::{GachaAuthKey, Game},
};

const MAX_CACHE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_LOG_BYTES: u64 = 16 * 1024 * 1024;
const MAX_LINE_BYTES: u64 = 64 * 1024;
const URL_SCHEME: &[u8] = b"https://";

#[derive(Debug, Error)]
pub enum GachaCacheError {
    #[error(
        "没有找到{0}的游戏缓存，请先在这台电脑上启动游戏，打开「{wish} → 历史记录」后重试",
        wish = wish_name(*.0)
    )]
    CacheNotFound(Game),
    #[error("无法读取{game}的游戏缓存，请关闭游戏后重试（{kind}）")]
    Unreadable { game: Game, kind: io::ErrorKind },
    #[error(
        "{0}的游戏缓存中没有抽卡记录的地址，请在游戏内打开「{wish} → 历史记录」，等记录显示出来后重试",
        wish = wish_name(*.0)
    )]
    UrlNotFound(Game),
}

impl GachaCacheError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::CacheNotFound(_) => "GAME_CACHE_NOT_FOUND",
            Self::Unreadable { .. } => "GAME_CACHE_UNREADABLE",
            Self::UrlNotFound(_) => "GACHA_URL_NOT_FOUND",
        }
    }
}

fn wish_name(game: Game) -> &'static str {
    match game {
        Game::Genshin => "祈愿",
        Game::StarRail => "跃迁",
    }
}

/// 国服客户端的日志与数据目录。
struct Client {
    log_dir: &'static str,
    /// 本次与上次运行的日志，依次尝试。
    logs: [&'static str; 2],
    data_dir: &'static str,
}

fn client(game: Game) -> Client {
    match game {
        Game::Genshin => Client {
            log_dir: "原神",
            logs: ["output_log.txt", "output_log.txt.last"],
            data_dir: "YuanShen_Data",
        },
        Game::StarRail => Client {
            log_dir: "崩坏：星穹铁道",
            logs: ["Player.log", "Player-prev.log"],
            data_dir: "StarRail_Data",
        },
    }
}

/// 国服游戏存放日志的目录：`%USERPROFILE%\AppData\LocalLow\miHoYo`。
pub fn default_log_root() -> Option<PathBuf> {
    let home = env::var_os("USERPROFILE").filter(|home| !home.is_empty())?;
    Some(Path::new(&home).join("AppData/LocalLow/miHoYo"))
}

/// 读取本机最近一次打开「历史记录」时的凭证。`log_root` 通常是 [`default_log_root`]。
///
/// 缓存的地址不含 UID，因此结果的 `uid` 为 `None`；地址中没有区服时 `region` 为空。
pub fn read_gacha_authkey(log_root: &Path, game: Game) -> Result<GachaAuthKey, GachaCacheError> {
    let not_found = || GachaCacheError::CacheNotFound(game);
    let data_dir = find_data_dir(log_root, game).ok_or_else(not_found)?;
    let cache = find_cache_file(&data_dir).ok_or_else(not_found)?;
    let bytes = read_shared(&cache).map_err(|err| GachaCacheError::Unreadable {
        game,
        kind: err.kind(),
    })?;
    latest_authkey(&bytes, game).ok_or(GachaCacheError::UrlNotFound(game))
}

/// 从日志中找到仍然存在的 `<游戏>_Data` 目录。
fn find_data_dir(log_root: &Path, game: Game) -> Option<PathBuf> {
    let client = client(game);
    let log_dir = log_root.join(client.log_dir);
    client.logs.iter().find_map(|log| {
        let file = open_shared(&log_dir.join(log)).ok()?;
        if file.metadata().ok()?.len() > MAX_LOG_BYTES {
            return None;
        }
        // 日志可能在扫描期间增长，限制底层读取量，额外一字节用于识别截断。
        let mut reader = BufReader::new(file.take(MAX_LOG_BYTES + 1));
        let mut checked = HashSet::new();
        let mut line = Vec::new();
        // 日志可能很大，而路径通常在开头，因此逐行读取，找到即止。
        loop {
            line.clear();
            let size = reader
                .by_ref()
                .take(MAX_LINE_BYTES + 1)
                .read_until(b'\n', &mut line)
                .ok()?;
            if size == 0 || (reader.get_ref().limit() == 0 && reader.buffer().is_empty()) {
                return None;
            }
            if size as u64 > MAX_LINE_BYTES {
                if !line.ends_with(b"\n") {
                    reader.skip_until(b'\n').ok()?;
                }
                continue;
            }
            for path in data_dirs_in(&String::from_utf8_lossy(&line), client.data_dir) {
                if checked.insert(path.to_owned()) && Path::new(path).is_dir() {
                    return Some(PathBuf::from(path));
                }
            }
        }
    })
}

/// 一行日志中全部以 `name` 结尾的绝对路径，如 `D:/游戏/Genshin Impact Game/YuanShen_Data`。
fn data_dirs_in<'a>(line: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> {
    let is_separator = |ch: char| ch == '/' || ch == '\\';
    line.match_indices(name).filter_map(move |(index, _)| {
        let (before, end) = (&line[..index], index + name.len());
        let is_whole_name = before.ends_with(is_separator)
            && !line[end..].starts_with(|ch: char| ch.is_alphanumeric() || "_-.".contains(ch));
        let start = drive_start(before)?;
        is_whole_name.then(|| &line[start..end])
    })
}

/// 最后一个盘符（如 `D:/`）的位置。
fn drive_start(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    (0..bytes.len().saturating_sub(2)).rev().find(|&index| {
        bytes[index].is_ascii_alphabetic()
            && bytes[index + 1] == b':'
            && matches!(bytes[index + 2], b'/' | b'\\')
            // 排除 `https://` 这样的地址。
            && !(index > 0 && bytes[index - 1].is_ascii_alphanumeric())
    })
}

/// 版本号最高的网页缓存。游戏更新后会新建一个以版本号命名的目录，旧目录仍然保留。
fn find_cache_file(data_dir: &Path) -> Option<PathBuf> {
    const CACHE_FILE: &str = "Cache/Cache_Data/data_2";
    let root = data_dir.join("webCaches");
    let newest = fs::read_dir(&root)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let version = parse_version(entry.file_name().to_str()?)?;
            let file = entry.path().join(CACHE_FILE);
            file.is_file().then_some((version, file))
        })
        .max()
        .map(|(_, file)| file);
    newest.or_else(|| Some(root.join(CACHE_FILE)).filter(|file| file.is_file()))
}

/// 逐段按数值比较，`2.30.0.1` 高于 `2.9.0.0`。
fn parse_version(name: &str) -> Option<Vec<u64>> {
    name.split('.').map(|part| part.parse().ok()).collect()
}

fn read_shared(path: &Path) -> io::Result<Vec<u8>> {
    let file = open_shared(path)?;
    if file.metadata()?.len() > MAX_CACHE_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    read_cache(file, MAX_CACHE_BYTES)
}

fn read_cache(mut reader: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.by_ref().take(limit).read_to_end(&mut bytes)?;
    if bytes.len() as u64 == limit && reader.read(&mut [0])? != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

/// 以只读方式打开，并允许其他程序同时读写与删除：游戏运行时会一直占用这些文件。
fn open_shared(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;

        const FILE_SHARE_READ: u32 = 0x1;
        const FILE_SHARE_WRITE: u32 = 0x2;
        const FILE_SHARE_DELETE: u32 = 0x4;
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
    }
    options.open(path)
}

/// 缓存中最后一个可用的凭证：较新的地址写在后面。
fn latest_authkey(bytes: &[u8], game: Game) -> Option<GachaAuthKey> {
    let mut end = bytes.len();
    while let Some(start) = bytes[..end]
        .windows(URL_SCHEME.len())
        .rposition(|window| window == URL_SCHEME)
    {
        // 地址以控制字符、空白或 NUL 结尾，其后是缓存文件的其他内容。
        let url = &bytes[start..end];
        let length = url.iter().position(|byte| !byte.is_ascii_graphic());
        let url = &url[..length.unwrap_or(url.len())];
        if let Some(authkey) = parse_authkey(url, game) {
            return Some(authkey);
        }
        end = start;
    }
    None
}

/// 解析一个地址；不是所求游戏国服的抽卡记录时返回 `None`。
fn parse_authkey(url: &[u8], game: Game) -> Option<GachaAuthKey> {
    let url = std::str::from_utf8(url).ok()?;
    if !url.contains("authkey=") {
        return None;
    }
    // 查询参数按表单规则解码，`+` 会变成空格，而它是 authkey 中的合法字符。
    let url = Url::parse(&url.replace('+', "%2B")).ok()?;
    let param = |name: &str| {
        url.query_pairs()
            .find(|(key, value)| key == name && !value.is_empty())
            .map(|(_, value)| value.into_owned())
    };
    // 公告等页面的地址同样带有 authkey，但用途不同，不能读取抽卡记录。
    let is_gacha = match param("auth_appid") {
        Some(appid) => appid == AUTH_APPID,
        None => url.path().to_ascii_lowercase().contains("gacha"),
    };
    let is_official = url.host_str()?.ends_with(".mihoyo.com");
    let game_biz = param("game_biz").filter(|biz| biz == game_biz(game))?;
    if !is_gacha || !is_official {
        return None;
    }
    Some(GachaAuthKey {
        authkey: param("authkey")?,
        authkey_ver: param("authkey_ver").unwrap_or_else(|| "1".to_owned()),
        sign_type: param("sign_type").unwrap_or_else(|| "2".to_owned()),
        game_biz,
        region: param("region").unwrap_or_default(),
        uid: None,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 虚构的游戏安装与日志目录，测试结束后自动删除。不会接触真实的 `AppData`。
    pub(crate) struct FakeGame {
        root: PathBuf,
        game: Game,
    }

    impl FakeGame {
        pub(crate) fn new(game: Game) -> Self {
            let name = format!("hoyo-box-cache-{}", uuid::Uuid::new_v4());
            let root = env::temp_dir().join(name);
            fs::create_dir_all(root.join("logs").join(client(game).log_dir)).unwrap();
            Self { root, game }
        }

        pub(crate) fn log_root(&self) -> PathBuf {
            self.root.join("logs")
        }

        /// 含有空格与中文的安装目录。
        fn data_dir(&self) -> PathBuf {
            let dir = self.root.join("米哈游 游戏/Game Files");
            dir.join(client(self.game).data_dir)
        }

        fn write_log(&self, index: usize, text: &str) {
            let client = client(self.game);
            let dir = self.log_root().join(client.log_dir);
            fs::write(dir.join(client.logs[index]), text).unwrap();
        }

        fn write_cache(&self, version: &str, bytes: &[u8]) {
            let dir = self.data_dir().join("webCaches").join(version);
            fs::create_dir_all(dir.join("Cache/Cache_Data")).unwrap();
            fs::write(dir.join("Cache/Cache_Data/data_2"), bytes).unwrap();
        }

        fn log_line(&self) -> String {
            let dir = self.data_dir().display().to_string().replace('\\', "/");
            format!("[Subsystems] Loading\r\nLoading player data from {dir}/data.unity3d\r\n")
        }

        fn read(&self) -> Result<GachaAuthKey, GachaCacheError> {
            read_gacha_authkey(&self.log_root(), self.game)
        }
    }

    impl Drop for FakeGame {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn page_url(biz: &str, authkey: &str) -> String {
        format!(
            "https://webstatic.mihoyo.com/{biz}/event/gacha/index.html?win_mode=fullscreen\
             &authkey_ver=1&sign_type=2&auth_appid=webview_gacha&lang=zh-cn&region=region-1\
             &authkey={authkey}&game_biz={biz}#/log"
        )
    }

    /// 与真实文件一样，地址之间夹杂着二进制内容。
    fn cache_file(urls: &[String]) -> Vec<u8> {
        let mut bytes = vec![0xC3, 0xCA, 0x04, 0xC1, 0, 0];
        for url in urls {
            bytes.extend_from_slice(b"\xFF\xFE1/0/");
            bytes.extend_from_slice(url.as_bytes());
            bytes.extend_from_slice(b"\0\x01\x80\xFFgarbage");
        }
        bytes
    }

    fn latest(urls: &[String], game: Game) -> Option<String> {
        latest_authkey(&cache_file(urls), game).map(|authkey| authkey.authkey)
    }

    #[test]
    fn cache_limit_rejects_growth_and_oversized_files() {
        assert_eq!(read_cache(&b"abcd"[..], 4).unwrap(), b"abcd");
        assert_eq!(
            read_cache(&b"abcde"[..], 4).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let fake = FakeGame::new(Game::Genshin);
        fake.write_log(0, &fake.log_line());
        fake.write_cache("1", b"");
        let path = find_cache_file(&fake.data_dir()).unwrap();
        fs::File::create(path)
            .unwrap()
            .set_len(MAX_CACHE_BYTES + 1)
            .unwrap();
        assert!(matches!(
            fake.read(),
            Err(GachaCacheError::Unreadable {
                kind: io::ErrorKind::InvalidData,
                ..
            })
        ));
    }

    #[test]
    fn oversized_log_lines_are_skipped_and_previous_log_is_used_for_large_files() {
        let fake = FakeGame::new(Game::StarRail);
        fs::create_dir_all(fake.data_dir()).unwrap();
        let locate = || find_data_dir(&fake.log_root(), fake.game);
        let long = format!(
            "{} {}\n",
            "x".repeat(MAX_LINE_BYTES as usize),
            fake.data_dir().display()
        );
        fake.write_log(0, &long);
        assert!(locate().is_none());
        fake.write_log(0, &format!("{long}{}", fake.log_line()));
        assert_eq!(locate(), Some(fake.data_dir()));
        let game = client(fake.game);
        let path = fake.log_root().join(game.log_dir).join(game.logs[0]);
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_len(MAX_LOG_BYTES).unwrap();
        assert_eq!(locate(), Some(fake.data_dir()));
        file.set_len(MAX_LOG_BYTES + 1).unwrap();
        assert!(locate().is_none());
        fake.write_log(1, &fake.log_line());
        assert_eq!(locate(), Some(fake.data_dir()));
    }

    #[test]
    fn reads_the_authkey_of_both_games_through_their_logs() {
        for (game, biz) in [(Game::Genshin, "hk4e_cn"), (Game::StarRail, "hkrpg_cn")] {
            let fake = FakeGame::new(game);
            fake.write_log(0, &fake.log_line());
            fake.write_cache("2.9.0.0", &cache_file(&[page_url(biz, "older-version")]));
            fake.write_cache("2.30.0.1", &cache_file(&[page_url(biz, "KEY%2b1")]));
            fake.write_cache("not-a-version", &cache_file(&[page_url(biz, "unrelated")]));
            // 版本更高但没有缓存文件的目录不算。
            fs::create_dir_all(fake.data_dir().join("webCaches/9.0.0.0")).unwrap();

            let authkey = fake.read().unwrap();
            assert_eq!(authkey.authkey, "KEY+1");
            assert_eq!(authkey.game_biz, biz);
            assert_eq!(authkey.region, "region-1");
            assert_eq!((&*authkey.authkey_ver, &*authkey.sign_type), ("1", "2"));
            assert_eq!(authkey.uid, None);
        }
    }

    #[test]
    fn previous_log_and_unversioned_cache_are_fallbacks() {
        for game in Game::ALL {
            let fake = FakeGame::new(game);
            // 本次的日志中只有已经不存在的目录。
            let name = client(game).data_dir;
            fake.write_log(
                0,
                &format!("from D:/hoyo-box-missing/{name}/data.unity3d\n"),
            );
            fake.write_log(1, &fake.log_line());
            let urls = [page_url(game_biz(game), "KEY")];
            fake.write_cache("", &cache_file(&urls));
            assert_eq!(fake.read().unwrap().authkey, "KEY");
        }
    }

    #[test]
    fn data_directory_is_extracted_from_various_log_lines() {
        let name = "YuanShen_Data";
        for (line, expected) in [
            (
                "Warmup file E:/Genshin Impact/Game/YuanShen_Data/StreamingAssets/a.blk",
                &["E:/Genshin Impact/Game/YuanShen_Data"][..],
            ),
            (
                r"path=[D:\游戏\原神 国服\YuanShen_Data\Native] ok",
                &[r"D:\游戏\原神 国服\YuanShen_Data"],
            ),
            (
                "copy C:/temp/a.txt to F:/YuanShen_Data",
                &["F:/YuanShen_Data"],
            ),
            (
                "C:/a/YuanShen_Data -> D:/b/YuanShen_Data",
                &["C:/a/YuanShen_Data", "D:/b/YuanShen_Data"],
            ),
            ("https://example.com/YuanShen_Data/", &[]),
            ("D:/a/YuanShen_Data_backup/x", &[]),
            ("D:/a/OldYuanShen_Data/x", &[]),
            ("relative/YuanShen_Data/x", &[]),
            ("YuanShen_Data", &[]),
            ("", &[]),
        ] {
            let found: Vec<_> = data_dirs_in(line, name).collect();
            assert_eq!(found, expected, "{line}");
        }
    }

    #[test]
    fn versions_are_compared_numerically() {
        let version = |name| parse_version(name).unwrap();
        assert!(version("2.30.0.1") > version("2.9.0.0"));
        assert!(version("10.0") > version("9.9.9.9"));
        assert!(version("2.30.0.1") > version("2.30.0.0"));
        for name in ["", "Cache", "2..1", "2.x", "2.0-beta"] {
            assert_eq!(parse_version(name), None, "{name}");
        }
    }

    #[test]
    fn last_matching_url_wins_and_unrelated_ones_are_ignored() {
        let genshin = "hk4e_cn";
        let announcement = page_url(genshin, "announcement")
            .replace("webview_gacha", "announcement")
            .replace("/gacha/", "/notice/");
        let urls = [
            page_url(genshin, "first"),
            page_url(genshin, "second"),
            page_url("hkrpg_cn", "starrail"),
            page_url("hk4e_global", "global"),
            announcement,
            page_url(genshin, "phishing").replace(".mihoyo.com", ".mihoyo.com.example.com"),
            page_url(genshin, ""),
            "https://webstatic.mihoyo.com/gacha/index.html".to_owned(),
        ];
        assert_eq!(latest(&urls, Game::Genshin).as_deref(), Some("second"));
        assert_eq!(latest(&urls, Game::StarRail).as_deref(), Some("starrail"));
        assert_eq!(latest(&urls[3..], Game::Genshin), None);
        assert!(latest_authkey(b"", Game::Genshin).is_none());
        assert!(latest_authkey(b"https://", Game::Genshin).is_none());
    }

    /// 接口地址的键以空格分隔前缀，并且没有 `auth_appid`、版本与区服。
    #[test]
    fn api_urls_with_missing_optional_parameters_use_defaults() {
        let bytes = b"1/0/_dk_https://mihoyo.com https://mihoyo.com \
            https://public-operation-hkrpg.mihoyo.com/common/hkrpg_gacha_record/api/getGachaLog\
            ?authkey=KEY&game_biz=hkrpg_cn&size=5";
        let authkey = latest_authkey(bytes, Game::StarRail).unwrap();
        assert_eq!(authkey.authkey, "KEY");
        assert_eq!((&*authkey.authkey_ver, &*authkey.sign_type), ("1", "2"));
        assert_eq!(authkey.region, "");
    }

    #[test]
    fn authkey_is_decoded_exactly_and_survives_re_encoding() {
        for encoded in ["ab%2bcd%2fef%3d%3d", "ab%2Bcd%2Fef%3D%3D", "ab+cd/ef=="] {
            let urls = [page_url("hk4e_cn", encoded)];
            let authkey = latest(&urls, Game::Genshin).unwrap();
            assert_eq!(authkey, "ab+cd/ef==", "{encoded}");

            let request = reqwest::Client::new()
                .get("http://localhost/")
                .query(&[("authkey", &authkey)])
                .build()
                .unwrap();
            assert_eq!(
                request.url().query(),
                Some("authkey=ab%2Bcd%2Fef%3D%3D"),
                "发送时须重新编码"
            );
        }
    }

    #[test]
    fn cache_in_use_by_the_game_is_still_readable() {
        let fake = FakeGame::new(Game::Genshin);
        fake.write_log(0, &fake.log_line());
        fake.write_cache("1.0", &cache_file(&[page_url("hk4e_cn", "KEY")]));
        let file = find_cache_file(&fake.data_dir()).unwrap();
        let _held_by_game = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&file)
            .unwrap();
        assert_eq!(fake.read().unwrap().authkey, "KEY");
        let dir = file.parent().unwrap();
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1, "不应留下副本");
    }

    #[test]
    fn failures_are_structured_and_contain_no_path_or_secret() {
        let fake = FakeGame::new(Game::StarRail);
        let mut errors = vec![fake.read().unwrap_err()]; // 没有日志
        fake.write_log(0, "nothing useful");
        errors.push(fake.read().unwrap_err());
        fake.write_log(0, &fake.log_line());
        fs::create_dir_all(fake.data_dir()).unwrap();
        errors.push(fake.read().unwrap_err()); // 没有网页缓存
        for err in &errors {
            assert_eq!(err.code(), "GAME_CACHE_NOT_FOUND");
        }

        let wrong_game = [page_url("hk4e_cn", "SECRET-authkey")];
        fake.write_cache("1.0", &cache_file(&wrong_game));
        let err = fake.read().unwrap_err();
        assert_eq!(err.code(), "GACHA_URL_NOT_FOUND");
        assert!(err.to_string().contains("跃迁 → 历史记录"), "{err}");
        errors.push(err);
        errors.push(GachaCacheError::Unreadable {
            game: Game::StarRail,
            kind: io::ErrorKind::PermissionDenied,
        });
        for err in errors {
            let text = format!("{err}{err:?}");
            for unwanted in ["SECRET", "https", "authkey", "hoyo-box-cache", ":\\", ":/"] {
                assert!(!text.contains(unwanted), "{text}");
            }
        }
    }
}
