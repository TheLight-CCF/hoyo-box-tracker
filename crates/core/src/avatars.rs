//! 角色头像、武器 / 光锥及签到奖励图标的本地缓存。
//!
//! 图片来自米游社 CDN，请求不带 Cookie 与设备标识。只应在用户手动同步成功之后下载；界面平时只读取
//! 本地文件，不会联网。

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use futures_util::{TryStreamExt, stream};
use reqwest::{Client, Url};
use sha2::{Digest, Sha256};

use crate::{
    fetcher::{
        CheckinAward, FetchError, constants::GENSHIN_WEAPON_INDEX_URL, fetch_genshin_weapon_index,
        read_limited,
    },
    models::{AccountSnapshot, Game, ItemIcon},
};

/// 相对于 [`crate::paths::app_root`] 的默认缓存位置。
pub const DEFAULT_AVATAR_DIR: &str = "data/avatars";

const USER_AGENT: &str = concat!("hoyo-box-tracker/", env!("CARGO_PKG_VERSION"));
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const CONCURRENT_DOWNLOADS: usize = 8;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

#[derive(Clone, Copy)]
enum ResourcePolicy {
    Official,
    #[cfg(test)]
    Loopback,
}

impl ResourcePolicy {
    fn parse(self, raw: &str) -> Option<Url> {
        let url = Url::parse(raw).ok()?;
        // URL 规范化会丢弃空的 userinfo，额外检查原始 authority。
        let authority = raw.split_once("://")?.1.split(['/', '?', '#']).next()?;
        if authority.is_empty()
            || authority.contains('@')
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        let host = url.host_str()?;
        #[cfg(test)]
        if matches!(self, Self::Loopback) {
            return (url.scheme() == "http" && host == "127.0.0.1").then_some(url);
        }
        // Url 会将显式默认端口 443 归一化为 None。
        let official = matches!(host, "mihoyo.com" | "miyoushe.com")
            || host.ends_with(".mihoyo.com")
            || host.ends_with(".miyoushe.com");
        let valid = host.len() <= 253
            && host.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        (url.scheme() == "https" && url.port().is_none() && official && valid).then_some(url)
    }
}

/// 头像保存为 `<游戏>/<角色 ID>.png`，武器 / 光锥的图标保存为 `<游戏>/items/<物品 ID>.png`。
///
/// 来自《原神》武器图鉴的图标以词条编号保存：它是 3、4 或 6 位，武器 ID 则固定为 5 位，不会重复。
/// 图鉴的图标带有背景，因此不占用武器 ID，等装备着的武器同步之后就会换成没有背景的图标。
pub struct AvatarCache {
    http: Client,
    policy: ResourcePolicy,
    dir: PathBuf,
    /// 《原神》武器图鉴的地址，仅在单元测试中替换为本地服务。
    weapon_index_url: String,
}

impl AvatarCache {
    pub fn new(dir: impl Into<PathBuf>) -> Result<Self, FetchError> {
        Self::with_policy(dir.into(), ResourcePolicy::Official)
    }

    fn with_policy(dir: PathBuf, policy: ResourcePolicy) -> Result<Self, FetchError> {
        let builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(USER_AGENT)
            .timeout(REQUEST_TIMEOUT);
        #[cfg(test)]
        let builder = builder.no_proxy();
        Ok(Self {
            http: builder.build()?,
            policy,
            dir,
            weapon_index_url: GENSHIN_WEAPON_INDEX_URL.to_owned(),
        })
    }

    /// 已缓存的头像（PNG）；尚未下载时返回 `None`。
    pub fn read(&self, game: Game, character_id: u32) -> Option<Vec<u8>> {
        read_image(&self.path(game, character_id))
    }

    /// 已缓存的武器 / 光锥图标（PNG）；尚未下载时返回 `None`。
    pub fn read_item(&self, game: Game, item_id: u32) -> Option<Vec<u8>> {
        read_image(&self.item_path(game, item_id))
    }

    /// 按奖励的原始 icon 地址读取本地 PNG，不联网。
    pub fn read_checkin_icon(&self, game: Game, icon: &str) -> Option<Vec<u8>> {
        read_image(&self.checkin_path(game, icon))
    }

    /// 复用匿名图片下载，同一地址的奖励即使出现多天也只下载一次。
    pub async fn cache_checkin_icons(&self, game: Game, awards: &[CheckinAward]) {
        let images = awards
            .iter()
            .map(|award| (self.checkin_path(game, &award.icon), award.icon.as_str()));
        self.download_all(images).await;
    }

    pub fn has_item(&self, game: Game, item_id: u32) -> bool {
        self.item_path(game, item_id).exists()
    }

    /// 下载快照中尚未缓存的头像，以及装备着的武器 / 光锥的图标。返回有图标的武器 / 光锥的名称与
    /// ID，供 [`Database::upsert_item_icons`](crate::db::Database::upsert_item_icons) 登记。
    ///
    /// 图片只影响展示，因此不返回错误：个别图片有问题时跳过，网络不通时直接结束，缺少的等到
    /// 下次同步再补。
    pub async fn download_missing(&self, snapshot: &AccountSnapshot) -> Vec<(String, u32)> {
        let game = snapshot.game;
        let avatars = snapshot
            .characters
            .values()
            .map(|character| (self.path(game, character.id), character.icon.as_str()));
        let weapons = snapshot
            .weapons()
            .map(|weapon| (self.item_path(game, weapon.id), weapon.icon.as_str()));
        self.download_all(avatars.chain(weapons)).await;
        let weapons = snapshot.weapons();
        self.available(
            game,
            weapons.map(|weapon| (weapon.name.as_str(), weapon.id)),
        )
    }

    /// 下载尚未缓存的图标，`items` 是物品 ID 与图片地址。与头像一样不返回错误。
    pub async fn download_missing_items(&self, game: Game, items: &[(u32, String)]) {
        let images = items
            .iter()
            .map(|(item_id, url)| (self.item_path(game, *item_id), url.as_str()));
        self.download_all(images).await;
    }

    /// 下载尚未缓存的图标，返回其中有图标的名称与 ID，供登记。
    pub async fn cache_items(&self, game: Game, items: &[ItemIcon]) -> Vec<(String, u32)> {
        let images: Vec<_> = items
            .iter()
            .map(|item| (item.item_id, item.icon.clone()))
            .collect();
        self.download_missing_items(game, &images).await;
        let items = items.iter().map(|item| (item.name.as_str(), item.item_id));
        self.available(game, items)
    }

    /// 从公开的武器图鉴补齐《原神》武器的图标，返回其中有图标的名称与 ID，供登记。
    ///
    /// `missing` 是缺少图标的武器的名称，为空时不会发出任何请求。
    pub async fn cache_genshin_weapons(&self, missing: &BTreeSet<String>) -> Vec<(String, u32)> {
        if missing.is_empty() {
            return Vec::new();
        }
        let Some(url) = self.policy.parse(&self.weapon_index_url) else {
            tracing::warn!("武器图鉴地址未通过白名单校验");
            return Vec::new();
        };
        let mut index = match fetch_genshin_weapon_index(&self.http, url).await {
            Ok(index) => index,
            Err(err) => {
                let code = err.code();
                tracing::warn!(code, "读取武器图鉴失败，缺少的图标留待下次同步");
                return Vec::new();
            }
        };
        index.retain(|weapon| missing.contains(&weapon.name));
        let cached = self.cache_items(Game::Genshin, &index).await;
        if cached.len() < missing.len() {
            let missing = missing.len() - cached.len();
            tracing::warn!(missing, "部分武器仍然没有图标");
        }
        cached
    }

    /// 只保留已经有图片的物品：没有图片却登记的话，可能会取代仍然可用的旧图标。
    fn available<'a>(
        &self,
        game: Game,
        items: impl Iterator<Item = (&'a str, u32)>,
    ) -> Vec<(String, u32)> {
        items
            .filter(|&(name, item_id)| !name.is_empty() && self.has_item(game, item_id))
            .map(|(name, item_id)| (name.to_owned(), item_id))
            .collect()
    }

    /// 下载尚未缓存的图片，各项是保存位置与图片地址。
    async fn download_all<'a>(&self, images: impl Iterator<Item = (PathBuf, &'a str)>) {
        // 多人装备同一种武器时只下载一次。
        let missing: BTreeMap<_, _> = images
            .filter(|(path, url)| !url.is_empty() && !path.exists())
            .collect();
        let result = stream::iter(missing.into_iter().map(Ok))
            .try_for_each_concurrent(CONCURRENT_DOWNLOADS, |(path, url)| async move {
                let resource = path
                    .strip_prefix(&self.dir)
                    .unwrap_or(Path::new("image"))
                    .display();
                let Some(target) = self.policy.parse(&as_png(url)) else {
                    tracing::warn!(%resource, "图片地址未通过白名单校验");
                    return Ok(());
                };
                let reason = match self.download(target).await {
                    Ok(Some(bytes)) if bytes.starts_with(PNG_SIGNATURE) => {
                        match save(&path, &bytes) {
                            Ok(()) => return Ok(()),
                            Err(err) => err.kind().to_string(),
                        }
                    }
                    Ok(Some(_)) => "内容不是 PNG 图片".to_owned(),
                    Ok(None) => "图片超过 10 MiB".to_owned(),
                    Err(err) => {
                        let err = err.without_url();
                        if err.is_connect() || err.is_timeout() {
                            return Err((resource.to_string(), err));
                        }
                        err.to_string()
                    }
                };
                tracing::warn!(%resource, reason, "跳过一张图片");
                Ok(())
            })
            .await;
        if let Err((resource, reason)) = result {
            tracing::warn!(resource, %reason, "网络不通，剩余的图片留待下次同步");
        }
    }

    async fn download(&self, url: Url) -> Result<Option<Vec<u8>>, reqwest::Error> {
        let response = self.http.get(url).send().await?.error_for_status()?;
        read_limited(response, MAX_IMAGE_BYTES).await
    }

    fn path(&self, game: Game, character_id: u32) -> PathBuf {
        self.dir
            .join(game.as_str())
            .join(format!("{character_id}.png"))
    }

    fn item_path(&self, game: Game, item_id: u32) -> PathBuf {
        self.dir
            .join(game.as_str())
            .join("items")
            .join(format!("{item_id}.png"))
    }

    // 奖励没有物品 ID。按 URL 摘要跨月复用，不把外部路径或查询参数写进文件名。
    fn checkin_path(&self, game: Game, icon: &str) -> PathBuf {
        let key: String = Sha256::digest(icon.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        self.dir
            .join(game.as_str())
            .join("checkin")
            .join(format!("{key}.png"))
    }
}

/// 个别图标的原图是 JPEG，由米游社 CDN 转换成 PNG。
fn as_png(url: &str) -> String {
    if url.contains('?') || url.to_ascii_lowercase().ends_with(".png") {
        return url.to_owned();
    }
    format!("{url}?x-oss-process=image/format,png")
}

fn read_image(path: &Path) -> Option<Vec<u8>> {
    match fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(err) => {
            if err.kind() != io::ErrorKind::NotFound {
                tracing::warn!(%err, file = ?path.file_name(), "读取图片失败");
            }
            None
        }
    }
}

/// 先写入临时文件再改名，中断时不会留下损坏的图片。
fn save(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    // 角色与抽卡记录可能同时同步，并下载同一张图片，因此各自使用不同的临时文件。
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    let result = fs::write(&temp, bytes).and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        // 清理失败不掩盖原始错误。
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::mpsc::{self, Receiver},
        thread,
    };

    use serde_json::{Value, json};

    use super::*;
    use crate::engine::{convert_genshin, convert_starrail, samples};

    /// 使用临时目录的缓存，测试结束后自动删除。
    struct TempCache(AvatarCache);

    impl TempCache {
        fn new() -> Self {
            Self::with_index("http://127.0.0.1:1/index")
        }

        fn with_index(url: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("hoyo-box-{}", uuid::Uuid::new_v4()));
            let mut cache = AvatarCache::with_policy(dir, ResourcePolicy::Loopback).unwrap();
            cache.weapon_index_url = url.to_owned();
            Self(cache)
        }

        fn cached(&self) -> Vec<u32> {
            (1..=9)
                .filter(|&id| self.0.read(Game::StarRail, id).is_some())
                .collect()
        }

        fn cached_items(&self, game: Game) -> Vec<u32> {
            (1..=9)
                .filter(|&id| {
                    let image = self.0.read_item(game, id);
                    assert_eq!(image.is_some(), self.0.has_item(game, id));
                    image.is_some_and(|image| image.ends_with(b"image"))
                })
                .collect()
        }
    }

    impl Drop for TempCache {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0.dir);
        }
    }

    /// 本地假图片服务，依次交出收到的请求路径。`/index` 返回武器图鉴，其中的 `icon` 会补上地址。
    fn image_server(index: Value) -> (String, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let index = index.to_string().replace("ORIGIN", &origin);
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = BufReader::new(stream.unwrap());
                let mut request = String::new();
                stream.read_line(&mut request).unwrap();
                let mut headers = Vec::new();
                loop {
                    let mut header = String::new();
                    stream.read_line(&mut header).unwrap();
                    let Some((name, _)) = header.split_once(':') else {
                        break;
                    };
                    headers.push(name.to_ascii_lowercase());
                }
                headers.sort_unstable();
                // 除了这些，任何凭证与设备标识都不应出现。
                assert_eq!(headers, ["accept", "accept-encoding", "host", "user-agent"]);
                let path = request.split(' ').nth(1).unwrap().to_owned();
                if let Some(size) = path.strip_prefix("/chunks/") {
                    let size = size.parse::<usize>().unwrap();
                    sender.send(path).unwrap();
                    let _ = chunked_response(stream.get_mut(), size);
                    continue;
                }
                let (status, body): (_, &[u8]) = match path.as_str() {
                    "/missing.png" | "/missing.png?key=SECRET" => ("404 Not Found", b""),
                    "/page.png" => ("200 OK", b"<html></html>"),
                    "/redirect.png" => ("302 Found\r\nLocation: /target.png", b""),
                    "/index" => ("200 OK", index.as_bytes()),
                    _ => ("200 OK", b"\x89PNG\r\n\x1a\nimage"),
                };
                sender.send(path).unwrap();
                let stream = stream.get_mut();
                let length = body.len();
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                stream.write_all(body).unwrap();
            }
        });
        (origin, receiver)
    }

    // 不声明长度，覆盖仅靠 Content-Length 无法防护的响应。
    fn chunked_response(out: &mut impl Write, mut size: usize) -> io::Result<()> {
        write!(
            out,
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        )?;
        let block = [b' '; 16384];
        while size > 0 {
            let n = size.min(block.len());
            write!(out, "{n:x}\r\n")?;
            out.write_all(&block[..n])?;
            out.write_all(b"\r\n")?;
            size -= n;
        }
        out.write_all(b"0\r\n\r\n")
    }

    #[tokio::test]
    async fn chunked_images_and_api_responses_have_separate_limits() {
        let (origin, _requests) = image_server(json!({}));
        let cache = TempCache::new();
        let url = |size: usize| Url::parse(&format!("{origin}/chunks/{size}")).unwrap();
        let exact = cache.0.download(url(10 * 1024 * 1024)).await.unwrap();
        assert_eq!(exact.unwrap().len(), MAX_IMAGE_BYTES);
        assert!(
            cache
                .0
                .download(url(MAX_IMAGE_BYTES + 1))
                .await
                .unwrap()
                .is_none()
        );
        let http = &cache.0.http;
        let request = http.get(url(16 * 1024 * 1024 + 1)).build().unwrap();
        let error = crate::fetcher::execute(http, request).await.unwrap_err();
        assert!(matches!(error, FetchError::InvalidResponse(reason) if reason.contains("16 MiB")));
    }

    #[tokio::test]
    async fn download_warnings_omit_urls_and_local_directories() {
        let (origin, _requests) = image_server(json!({}));
        let cache = TempCache::new();
        fs::create_dir_all(&cache.0.dir).unwrap();
        let log = cache.0.dir.join("warnings.txt");
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer(std::sync::Mutex::new(fs::File::create(&log).unwrap()))
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);
        cache
            .0
            .download_missing_items(
                Game::Genshin,
                &[
                    (1, format!("{origin}/missing.png?key=SECRET")),
                    (2, "https://example.com/test.png?key=SECRET".to_owned()),
                ],
            )
            .await;
        drop(guard);
        let warnings = fs::read_to_string(log).unwrap();
        assert!(warnings.contains("1.png") && warnings.contains("404"));
        assert!(warnings.contains("2.png") && warnings.contains("白名单"));
        for private in ["SECRET", "://", "example.com", "127.0.0.1", "hoyo-box-"] {
            assert!(!warnings.contains(private));
        }
    }

    #[test]
    fn only_official_https_resources_are_allowed() {
        let policy = ResourcePolicy::Official;
        for url in [
            GENSHIN_WEAPON_INDEX_URL,
            "https://mihoyo.com/",
            "https://miyoushe.com/",
            "https://a.b.mihoyo.com:443/icon.png",
            "https://img-1.miyoushe.com/image.jpg",
        ] {
            assert!(policy.parse(url).is_some());
        }
        assert_eq!(
            policy
                .parse(&as_png("https://img.mihoyo.com/x.jpg"))
                .unwrap()
                .query(),
            Some("x-oss-process=image/format,png")
        );
        for url in [
            "http://img.mihoyo.com/",
            "https://evilmihoyo.com/",
            "https://evilmiyoushe.com/",
            "https://example.com/",
            "https://mihoyo.com.example.com/",
            "https://a..mihoyo.com/",
            "https://-a.mihoyo.com/",
            "https://user@mihoyo.com/",
            "https://user:pw@miyoushe.com/",
            "https://@mihoyo.com/",
            "https://mihoyo.com:8443/",
            "https://127.0.0.1/",
            "http://127.0.0.1/",
        ] {
            assert!(policy.parse(url).is_none());
        }
    }

    #[test]
    fn sample_character_and_weapon_icons_pass_official_policy() {
        for snapshot in [
            convert_genshin(&samples::genshin(), samples::UID, 0).unwrap(),
            convert_starrail(&samples::starrail(), samples::UID, 0).unwrap(),
        ] {
            let avatars = snapshot.characters.values().map(|c| &c.icon);
            let equipment = snapshot.weapons().map(|w| &w.icon);
            for icon in avatars.chain(equipment).filter(|s| !s.is_empty()) {
                assert!(ResourcePolicy::Official.parse(icon).is_some());
                assert!(ResourcePolicy::Official.parse(&as_png(icon)).is_some());
            }
        }
    }

    #[tokio::test]
    async fn official_policy_blocks_loopback_before_sending() {
        let (origin, requests) = image_server(weapon_index());
        let mut cache = TempCache::with_index(&format!("{origin}/index"));
        cache.0.policy = ResourcePolicy::Official;
        cache
            .0
            .download_missing_items(Game::Genshin, &[(1, format!("{origin}/x.png"))])
            .await;
        cache.0.cache_genshin_weapons(&missing(&["test"])).await;
        assert!(requested(&requests).is_empty());
    }

    #[tokio::test]
    async fn images_and_index_never_follow_redirects() {
        let (origin, requests) = image_server(weapon_index());
        let url = format!("{origin}/redirect.png");
        let cache = TempCache::with_index(&url);
        cache
            .0
            .download_missing_items(Game::Genshin, &[(1, url)])
            .await;
        cache.0.cache_genshin_weapons(&missing(&["test"])).await;
        assert_eq!(requested(&requests), ["/redirect.png", "/redirect.png"]);
        assert!(!cache.0.has_item(Game::Genshin, 1));
    }

    /// 到目前为止收到的请求，按路径排序。
    fn requested(requests: &Receiver<String>) -> Vec<String> {
        let mut paths: Vec<_> = requests.try_iter().collect();
        paths.sort_unstable();
        paths
    }

    /// 由 `(角色 ID, 头像地址)` 生成快照。
    fn snapshot(icons: &[(u32, String)]) -> AccountSnapshot {
        let entries = icons.iter().map(|(id, icon)| {
            let mut entry = samples::starrail_entry();
            entry["id"] = json!(id);
            entry["icon"] = json!(icon);
            entry
        });
        convert_starrail(&samples::starrail_raw(entries.collect()), samples::UID, 0).unwrap()
    }

    /// 由 `(光锥 ID, 图标地址)` 生成快照，每件由一名没有头像的角色装备。
    fn equipped(weapons: &[(u32, String)]) -> AccountSnapshot {
        let icons = (1..).zip(weapons).map(|(id, _)| (id, String::new()));
        let mut snapshot = snapshot(&icons.collect::<Vec<_>>());
        for (character, (id, icon)) in snapshot.characters.values_mut().zip(weapons) {
            let weapon = character.weapon_info.as_mut().unwrap();
            weapon.id = *id;
            weapon.name = format!("光锥{id}");
            weapon.icon.clone_from(icon);
        }
        snapshot
    }

    fn named(ids: &[u32]) -> Vec<(String, u32)> {
        ids.iter().map(|id| (format!("光锥{id}"), *id)).collect()
    }

    #[tokio::test]
    async fn only_missing_avatars_are_downloaded_and_bad_ones_are_skipped() {
        let cache = TempCache::new();
        let (origin, requests) = image_server(Value::Null);
        let mut icons = vec![
            (1, format!("{origin}/1.png")),
            (2, format!("{origin}/page.png")),
            (3, format!("{origin}/missing.png")),
            (4, "不是网址".to_owned()),
            (5, String::new()),
        ];
        cache.0.download_missing(&snapshot(&icons)).await;
        assert_eq!(
            requested(&requests),
            ["/1.png", "/missing.png", "/page.png"]
        );
        assert_eq!(cache.cached(), [1]);
        let image = cache.0.read(Game::StarRail, 1).unwrap();
        assert!(image.ends_with(b"image"));
        assert_eq!(cache.0.read(Game::Genshin, 1), None, "两款游戏互不混淆");
        assert!(!cache.0.has_item(Game::StarRail, 1), "角色与物品互不混淆");

        // 已缓存的不再请求，新角色照常补齐。
        icons.truncate(1);
        icons.push((6, format!("{origin}/6.png")));
        cache.0.download_missing(&snapshot(&icons)).await;
        assert_eq!(requested(&requests), ["/6.png"]);
        assert_eq!(cache.cached(), [1, 6]);
    }

    #[tokio::test]
    async fn equipped_weapons_are_downloaded_once_and_reported_when_available() {
        let cache = TempCache::new();
        let (origin, requests) = image_server(Value::Null);
        // 旧快照没有图标地址；两人装备同一件；个别图片有问题。
        let mut weapons = vec![
            (1, format!("{origin}/1.png")),
            (1, format!("{origin}/1.png")),
            (2, String::new()),
            (3, format!("{origin}/missing.png")),
        ];
        let available = cache.0.download_missing(&equipped(&weapons)).await;
        assert_eq!(available, named(&[1, 1]), "没有图片的不能登记");
        assert_eq!(requested(&requests), ["/1.png", "/missing.png"]);
        assert_eq!(cache.cached_items(Game::StarRail), [1]);
        assert!(cache.cached_items(Game::Genshin).is_empty());
        assert!(cache.cached().is_empty(), "不会当作角色头像");

        weapons.truncate(1);
        let available = cache.0.download_missing(&equipped(&weapons)).await;
        assert_eq!(available, named(&[1]), "已缓存的同样可以登记");
        assert!(requested(&requests).is_empty());
    }

    #[tokio::test]
    async fn icons_that_are_not_png_are_converted_by_the_cdn() {
        let cache = TempCache::new();
        let (origin, requests) = image_server(Value::Null);
        let items = [
            (1, format!("{origin}/a.jpg")),
            (2, format!("{origin}/b.PNG")),
            (3, format!("{origin}/c.webp?size=1")),
        ];
        cache.0.download_missing_items(Game::Genshin, &items).await;
        assert_eq!(
            requested(&requests),
            [
                "/a.jpg?x-oss-process=image/format,png",
                "/b.PNG",
                "/c.webp?size=1"
            ]
        );
        assert_eq!(cache.cached_items(Game::Genshin), [1, 2, 3]);
    }

    #[tokio::test]
    async fn checkin_icons_are_anonymous_deduplicated_and_separate_from_items() {
        let cache = TempCache::new();
        let (origin, requests) = image_server(Value::Null);
        let game = Game::Genshin;
        let award = |file: &str| CheckinAward {
            name: "奖励".into(),
            cnt: 1,
            icon: format!("{origin}/{file}"),
        };
        let awards = [
            award("1.png"),
            award("1.png"),
            award("page.png"),
            award("redirect.png"),
        ];
        cache.0.cache_checkin_icons(game, &awards).await;
        assert_eq!(
            requested(&requests),
            ["/1.png", "/page.png", "/redirect.png"]
        );
        let icon = &awards[0].icon;
        assert_eq!(
            cache.0.read_checkin_icon(game, icon).unwrap(),
            b"\x89PNG\r\n\x1a\nimage"
        );
        assert!(cache.0.read_checkin_icon(Game::StarRail, icon).is_none());
        assert!(cache.0.read_checkin_icon(game, &awards[2].icon).is_none());
        assert!(cache.0.read_checkin_icon(game, &awards[3].icon).is_none());
        assert!(cache.0.read(game, 1).is_none());
        assert!(cache.0.read_item(game, 1).is_none());
        assert_eq!(
            fs::read_dir(cache.0.dir.join("genshin/checkin"))
                .unwrap()
                .count(),
            1
        );
        cache.0.cache_checkin_icons(game, &awards[..2]).await;
        assert!(requested(&requests).is_empty());
    }

    /// 角色与抽卡记录的冷却互相独立，两次同步可能同时下载同一张图片。
    #[tokio::test]
    async fn simultaneous_downloads_of_the_same_icon_do_not_conflict() {
        let cache = TempCache::new();
        let (origin, _requests) = image_server(Value::Null);
        let items: Vec<_> = (1..=9)
            .map(|id| (id, format!("{origin}/{id}.png")))
            .collect();
        let download = || cache.0.download_missing_items(Game::Genshin, &items);
        tokio::join!(download(), download(), download());
        assert_eq!(cache.cached_items(Game::Genshin).len(), 9);
        let dir = cache.0.dir.join("genshin/items");
        assert_eq!(fs::read_dir(dir).unwrap().count(), 9, "不应残留临时文件");
    }

    #[tokio::test]
    async fn unreachable_network_is_not_an_error() {
        let cache = TempCache::new();
        let icons: Vec<_> = (1..=9)
            .map(|id| (id, format!("http://127.0.0.1:1/{id}.png")))
            .collect();
        let mut snapshot = equipped(&icons);
        for (character, (_, icon)) in snapshot.characters.values_mut().zip(&icons) {
            character.icon.clone_from(icon);
        }
        assert!(cache.0.download_missing(&snapshot).await.is_empty());
        assert!(cache.cached().is_empty());
        assert!(cache.cached_items(Game::StarRail).is_empty());
    }

    fn weapon_index() -> Value {
        let entry = |id: u32, name: &str, icon: &str| {
            let icon = format!("ORIGIN{icon}");
            json!({ "content_id": id, "title": name, "icon": icon })
        };
        json!({
            "retcode": 0, "message": "OK",
            "data": { "list": [{ "id": 5, "name": "武器", "list": [
                entry(4, "天空之翼", "/4.png"),
                entry(5, "风鹰剑", "/5.png"),
                entry(6, "苍耀", "/6.jpg"),
                entry(7, "西风剑", "/7.png"),
                entry(8, "图片有问题", "/page.png"),
            ] }] }
        })
    }

    fn missing(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[tokio::test]
    async fn missing_genshin_weapons_are_found_in_the_public_index() {
        let (origin, requests) = image_server(weapon_index());
        let cache = TempCache::with_index(&format!("{origin}/index"));
        assert!(
            cache
                .0
                .cache_genshin_weapons(&missing(&[]))
                .await
                .is_empty()
        );
        assert!(requested(&requests).is_empty(), "没有缺少时不发出请求");

        let weapons = missing(&["天空之翼", "苍耀", "图片有问题", "图鉴中没有"]);
        let cached = cache.0.cache_genshin_weapons(&weapons).await;
        assert_eq!(cached, [("天空之翼".to_owned(), 4), ("苍耀".to_owned(), 6)]);
        assert_eq!(cache.cached_items(Game::Genshin), [4, 6]);
        assert_eq!(
            requested(&requests),
            [
                "/4.png",
                "/6.jpg?x-oss-process=image/format,png",
                "/index",
                "/page.png"
            ],
            "只下载缺少的武器"
        );
    }

    #[tokio::test]
    async fn unusable_weapon_index_is_not_an_error() {
        let weapons = missing(&["天空之翼"]);
        let unreachable = TempCache::new();
        assert!(
            unreachable
                .0
                .cache_genshin_weapons(&weapons)
                .await
                .is_empty()
        );
        for index in [
            json!({ "retcode": -1, "message": "m", "data": null }),
            json!({ "retcode": 0, "data": { "list": [] } }),
            json!({ "retcode": 0, "data": { "renamed": [] } }),
            json!("不是对象"),
        ] {
            let (origin, requests) = image_server(index);
            let cache = TempCache::with_index(&format!("{origin}/index"));
            assert!(cache.0.cache_genshin_weapons(&weapons).await.is_empty());
            assert_eq!(requested(&requests), ["/index"], "失败后不重试");
        }
    }
}
