//! 角色头像的本地缓存。
//!
//! 头像是米游社 CDN 上的公开图片，请求不带 Cookie 与设备标识。只应在用户手动同步成功之后调用
//! [`AvatarCache::download_missing`]；界面平时只读取本地文件，不会联网。

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use futures_util::{TryStreamExt, stream};
use reqwest::Client;

use crate::{
    fetcher::FetchError,
    models::{AccountSnapshot, Game},
};

/// 相对于 [`crate::paths::app_root`] 的默认缓存位置。
pub const DEFAULT_AVATAR_DIR: &str = "data/avatars";

const USER_AGENT: &str = concat!("hoyo-box-tracker/", env!("CARGO_PKG_VERSION"));
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CONCURRENT_DOWNLOADS: usize = 8;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

pub struct AvatarCache {
    http: Client,
    dir: PathBuf,
}

impl AvatarCache {
    pub fn new(dir: impl Into<PathBuf>) -> Result<Self, FetchError> {
        let http = Client::builder()
            .user_agent(USER_AGENT)
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        Ok(Self {
            http,
            dir: dir.into(),
        })
    }

    /// 已缓存的头像（PNG）；尚未下载时返回 `None`。
    pub fn read(&self, game: Game, character_id: u32) -> Option<Vec<u8>> {
        match fs::read(self.path(game, character_id)) {
            Ok(bytes) => Some(bytes),
            Err(err) => {
                if err.kind() != io::ErrorKind::NotFound {
                    tracing::warn!(%err, character_id, "读取头像失败");
                }
                None
            }
        }
    }

    /// 下载快照中尚未缓存的头像。
    ///
    /// 头像只影响展示，因此不返回错误：个别图片有问题时跳过，网络不通时直接结束，缺少的等到
    /// 下次同步再补。
    pub async fn download_missing(&self, snapshot: &AccountSnapshot) {
        let missing = snapshot
            .characters
            .values()
            .map(|character| (self.path(snapshot.game, character.id), &character.icon))
            .filter(|(path, url)| !url.is_empty() && !path.exists());
        let result = stream::iter(missing.map(Ok))
            .try_for_each_concurrent(CONCURRENT_DOWNLOADS, |(path, url)| async move {
                let saved = match self.download(url).await {
                    Ok(bytes) if bytes.starts_with(PNG_SIGNATURE) => {
                        save(&path, &bytes).map_err(|err| err.to_string())
                    }
                    Ok(_) => Err("内容不是 PNG 图片".to_owned()),
                    // 其余的多半同样会失败，不必逐个等到超时。
                    Err(err) if err.is_connect() || err.is_timeout() => return Err(err),
                    Err(err) => Err(err.to_string()),
                };
                if let Err(reason) = saved {
                    tracing::warn!(%url, reason, "跳过一张头像");
                }
                Ok(())
            })
            .await;
        if let Err(err) = result {
            tracing::warn!(%err, "网络不通，剩余的头像留待下次同步");
        }
    }

    async fn download(&self, url: &str) -> Result<Vec<u8>, reqwest::Error> {
        let response = self.http.get(url).send().await?.error_for_status()?;
        Ok(response.bytes().await?.into())
    }

    fn path(&self, game: Game, character_id: u32) -> PathBuf {
        self.dir
            .join(game.as_str())
            .join(format!("{character_id}.png"))
    }
}

/// 先写入临时文件再改名，中断时不会留下损坏的图片。
fn save(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension("tmp");
    fs::write(&temp, bytes)?;
    fs::rename(&temp, path)
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::mpsc::{self, Receiver},
        thread,
    };

    use serde_json::json;

    use super::*;
    use crate::engine::{convert_starrail, samples};

    /// 使用临时目录的缓存，测试结束后自动删除。
    struct TempCache(AvatarCache);

    impl TempCache {
        fn new() -> Self {
            Self(AvatarCache {
                // 直连本地服务，不受系统代理影响。
                http: Client::builder().no_proxy().build().unwrap(),
                dir: std::env::temp_dir().join(format!("hoyo-box-{}", uuid::Uuid::new_v4())),
            })
        }

        fn cached(&self) -> Vec<u32> {
            (1..=9)
                .filter(|&id| self.0.read(Game::StarRail, id).is_some())
                .collect()
        }
    }

    impl Drop for TempCache {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0.dir);
        }
    }

    /// 本地假图片服务，依次交出收到的请求路径。
    fn image_server() -> (String, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = BufReader::new(stream.unwrap());
                let mut request = String::new();
                stream.read_line(&mut request).unwrap();
                let mut header = request.clone();
                while !header.trim().is_empty() {
                    header.clear();
                    stream.read_line(&mut header).unwrap();
                    let name = header.to_ascii_lowercase();
                    assert!(!name.starts_with("cookie"), "不应携带凭证");
                }
                let path = request.split(' ').nth(1).unwrap().to_owned();
                let (status, body): (_, &[u8]) = match path.as_str() {
                    "/missing.png" => ("404 Not Found", b""),
                    "/page.png" => ("200 OK", b"<html></html>"),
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

    #[tokio::test]
    async fn only_missing_avatars_are_downloaded_and_bad_ones_are_skipped() {
        let cache = TempCache::new();
        let (origin, requests) = image_server();
        let requested = || {
            let mut paths: Vec<_> = requests.try_iter().collect();
            paths.sort_unstable();
            paths
        };
        let mut icons = vec![
            (1, format!("{origin}/1.png")),
            (2, format!("{origin}/page.png")),
            (3, format!("{origin}/missing.png")),
            (4, "不是网址".to_owned()),
            (5, String::new()),
        ];
        cache.0.download_missing(&snapshot(&icons)).await;
        assert_eq!(requested(), ["/1.png", "/missing.png", "/page.png"]);
        assert_eq!(cache.cached(), [1]);
        let image = cache.0.read(Game::StarRail, 1).unwrap();
        assert!(image.ends_with(b"image"));
        assert_eq!(cache.0.read(Game::Genshin, 1), None, "两款游戏互不混淆");

        // 已缓存的不再请求，新角色照常补齐。
        icons.truncate(1);
        icons.push((6, format!("{origin}/6.png")));
        cache.0.download_missing(&snapshot(&icons)).await;
        assert_eq!(requested(), ["/6.png"]);
        assert_eq!(cache.cached(), [1, 6]);
    }

    #[tokio::test]
    async fn unreachable_network_is_not_an_error() {
        let cache = TempCache::new();
        let icons: Vec<_> = (1..=9)
            .map(|id| (id, format!("http://127.0.0.1:1/{id}.png")))
            .collect();
        cache.0.download_missing(&snapshot(&icons)).await;
        assert_eq!(cache.cached(), [] as [u32; 0]);
    }
}
