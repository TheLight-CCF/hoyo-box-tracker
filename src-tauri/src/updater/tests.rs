use super::*;
use std::{
    io::{BufRead, BufReader},
    net::TcpListener,
    sync::mpsc,
    thread,
};
use tempfile::tempdir;
use zip::{ZipWriter, write::SimpleFileOptions};

#[test]
fn only_portable_restarts_wait_before_single_instance_registration() {
    let command = portable_command(Path::new(EXE));
    assert_eq!(command.get_program(), EXE);
    let args = || command.get_args().map(ToOwned::to_owned);
    assert!(is_handoff(RunMode::Portable, args()));
    assert!(!is_handoff(RunMode::Installed, args()));
    assert!(!is_handoff(RunMode::Development, args()));
    assert!(!is_handoff(RunMode::Portable, std::iter::empty()));
    assert!(!is_handoff(
        RunMode::Portable,
        args().chain(["extra".into()])
    ));

    let dir = tempdir().unwrap();
    let old = dir.path().join("test.exe.old");
    fs::write(&old, b"old").unwrap();
    let mut attempts = 0;
    wait_for_release(
        || {
            attempts += 1;
            attempts >= 3 && remove_old(&old)
        },
        |_| {},
    );
    assert_eq!(attempts, 3);
    assert!(!old.exists());
    assert!(remove_old(&old));
    let elapsed = std::cell::Cell::new(Duration::ZERO);
    wait_for_release(|| false, |time| elapsed.set(elapsed.get() + time));
    assert_eq!(elapsed.get(), Duration::from_secs(5));
}

fn release(tag: &str) -> Release {
    Release {
        tag_name: tag.into(),
        draft: false,
        prerelease: false,
        body: None,
    }
}

#[test]
fn semver_ignores_build_metadata_and_skips_unpublished_versions() {
    for (current, tag, newer) in [
        ("0.3.9", "v0.3.10", true),
        ("1.0.0-rc.3", "1.0.0", true),
        ("1.0.0+dev", "v1.0.0+xyz", false),
        ("1.0.0", "1.0.0", false),
        ("1.0.0", "v0.99.99", false),
        ("1.0.0", "v2.0.0-beta.1", false),
    ] {
        assert_eq!(
            release(tag).newer(current).unwrap().is_some(),
            newer,
            "{tag}"
        );
    }
    for tag in ["v1.2", "1.02.3", "1.0.0/../evil", "vv2.0.0", " v1.0.0"] {
        assert!(release(tag).newer("0.1.0").is_err());
    }
    for (draft, prerelease) in [(true, false), (false, true)] {
        let r = Release {
            draft,
            prerelease,
            ..release("2.0.0")
        };
        assert!(r.newer("1.0.0").unwrap().is_none());
    }
}

#[test]
fn custom_then_default_then_official() {
    let sources = Updates::sources("https://custom.example/path/").unwrap();
    assert_eq!(sources.len(), 3);
    assert_eq!(
        sources[0].latest,
        "https://custom.example/path/releases/latest"
    );
    assert_eq!(
        sources[1].latest,
        "https://update.123847.xyz/releases/latest"
    );
    assert_eq!(
        sources[2].latest,
        format!("https://api.github.com/repos/{REPO}/releases/latest")
    );
    assert_eq!(
        sources[2].downloads,
        format!("https://github.com/{REPO}/releases/download")
    );
    assert_eq!(Updates::sources(DEFAULT_UPDATE_MIRROR).unwrap().len(), 2);
}

#[test]
fn only_secure_mirrors_and_known_release_hosts() {
    for bad in [
        "http://example.org",
        "https://a@b",
        "https://@b",
        "https:///b",
        "https://b?x",
        "https://b/#a",
        "file:///c:/",
    ] {
        assert!(validate_mirror(bad).is_err(), "{bad}");
    }
    let mirror = Url::parse("https://mirror.example:8443").unwrap();
    for bad in [
        "https://mirror.example",
        "http://github.com",
        "https://a:b@github.com",
        "https://github.com.example",
        "https://evil.githubusercontent.com",
        "https://github.com:444/",
    ] {
        assert!(
            !allowed_redirect(&Url::parse(bad).unwrap(), &mirror),
            "{bad}"
        );
    }
    for good in [
        "https://mirror.example:8443/content",
        "https://release-assets.githubusercontent.com/item?sig=1",
    ] {
        assert!(allowed_redirect(&Url::parse(good).unwrap(), &mirror));
    }
}

// 只在测试中注入回环 HTTP 客户端。禁用代理和重定向，任何响应都不能引发外部请求。
fn mock(responses: Vec<(u16, Vec<u8>)>) -> (Updates, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for (status, body) in responses {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = BufReader::new(&socket).lines().map(Result::unwrap);
            let path = request
                .next()
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap()
                .to_owned();
            for line in request.take_while(|s| !s.is_empty()) {
                assert!(!line.to_ascii_lowercase().starts_with("cookie:"));
            }
            tx.send(path).unwrap();
            // 不声明长度，从而也能测试流式大小上限。
            write!(
                socket,
                "HTTP/1.1 {status} mock\r\nConnection: close\r\nSet-Cookie: mock=1\r\n\r\n"
            )
            .unwrap();
            let _ = socket.write_all(&body);
        }
    });
    let http = Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let mut sources = Updates::sources("").unwrap();
    for source in &mut sources {
        for url in [&mut source.latest, &mut source.downloads] {
            *url = format!("{origin}{}", Url::parse(url).unwrap().path());
        }
    }
    (Updates { http, sources }, rx)
}

const ASSET: &str = "hoyo-box-tracker-v9.1.0-windows-x64-setup.exe";

#[tokio::test]
async fn busy_updater_rejects_both_commands_before_network_access() {
    use tauri::{
        Manager,
        test::{mock_builder, mock_context, noop_assets},
    };

    let dir = tempdir().unwrap();
    let state = AppState::new(dir.path(), RunMode::Portable, None).unwrap();
    let app = crate::commands::register(mock_builder().manage(state))
        .build(mock_context(noop_assets()))
        .unwrap();
    let updater = app.state::<Updater>();
    let _guard = updater.0.lock().await;
    let check = check_for_updates(app.state(), app.state()).await;
    assert!(matches!(check, Err(Update(BUSY))));
    let install = install_update(
        app.handle().clone(),
        app.state(),
        app.state(),
        "1.0.0".into(),
    )
    .await;
    assert!(matches!(install, Err(Update(BUSY))));
}

#[tokio::test]
async fn mirror_failure_falls_back_to_github_for_check_and_verified_download() {
    let bytes = b"MZ offline test";
    let hash = hex::encode_upper(Sha256::digest(bytes));
    let (updates, paths) = mock(vec![
        (502, vec![]),
        (200, br#"{"tag_name":"v9.1.0","body":"notes","browser_download_url":"https://evil.example"}"#.to_vec()),
        (200, format!("{hash}  {ASSET}\r\n").into_bytes()),
        (200, bytes.to_vec()),
    ]);
    let info = updates.check().await.unwrap().unwrap();
    assert_eq!(info.notes, "notes");
    let dir = tempdir().unwrap();
    let file = updates
        .download(&info, RunMode::Installed, dir.path())
        .await
        .unwrap();
    assert_eq!(fs::read(file.path()).unwrap(), bytes);
    assert_eq!(
        paths.try_iter().collect::<Vec<_>>(),
        [
            "/releases/latest".to_owned(),
            format!("/repos/{REPO}/releases/latest"),
            format!("/{REPO}/releases/download/v9.1.0/SHA256SUMS.txt"),
            format!("/{REPO}/releases/download/v9.1.0/{ASSET}"),
        ]
    );
}

#[tokio::test]
async fn portable_download_retries_transport_errors_with_same_tag_and_new_manifest() {
    let info = release("9.1.0").newer("1.0.0").unwrap().unwrap();
    let bytes = fs::read(archive(&[(EXE, b"MZ test")]).path()).unwrap();
    let hash = hex::encode(Sha256::digest(&bytes));
    let asset = ASSET.replace("setup.exe", "portable.zip");
    let manifest = format!("{hash} *{asset}\n").into_bytes();
    let (updates, paths) = mock(vec![
        (200, manifest.clone()),
        (503, vec![]),
        (200, manifest),
        (200, bytes),
    ]);
    let dir = tempdir().unwrap();
    let file = updates
        .download(&info, RunMode::Portable, dir.path())
        .await
        .unwrap();
    let staged = extract(file, dir.path()).unwrap();
    assert_eq!(fs::read(&staged).unwrap(), b"MZ test");
    assert_eq!(
        paths.try_iter().collect::<Vec<_>>(),
        [
            "/releases/download/9.1.0/SHA256SUMS.txt".to_owned(),
            format!("/releases/download/9.1.0/{asset}"),
            format!("/{REPO}/releases/download/9.1.0/SHA256SUMS.txt"),
            format!("/{REPO}/releases/download/9.1.0/{asset}"),
        ]
    );
}

#[tokio::test]
async fn missing_ambiguous_or_bad_hash_aborts_without_leftovers() {
    let info = release("v9.1.0").newer("1.0.0").unwrap().unwrap();
    let line = format!("{}  {ASSET}\n", "0".repeat(64));
    for responses in [
        vec![(404, vec![])],
        vec![(200, format!("{line}{line}").into_bytes())],
        vec![(200, line.replace(ASSET, "other.exe").into_bytes())],
        vec![
            (200, line.as_bytes().to_vec()),
            (200, b"MZ tampered".to_vec()),
        ],
    ] {
        let count = responses.len();
        let (updates, paths) = mock(responses);
        let dir = tempdir().unwrap();
        let error = updates
            .download(&info, RunMode::Installed, dir.path())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("校验"));
        assert_eq!(paths.try_iter().count(), count);
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }
}

#[tokio::test]
async fn bounds_are_enforced_even_without_content_length() {
    let (updates, _paths) = mock(vec![(200, vec![0; SMALL_LIMIT as usize + 1])]);
    let err = updates.small(&updates.sources[0].latest).await.unwrap_err();
    assert!(err.to_string().contains("大小限制"));
}

fn archive(files: &[(&str, &[u8])]) -> NamedTempFile {
    let mut zip = ZipWriter::new(NamedTempFile::new().unwrap());
    for &(name, bytes) in files {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap()
}

#[test]
fn extraction_matches_exactly_and_never_writes_archive_paths() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir(&app).unwrap();
    for name in [
        "../hoyo-box-tracker.exe",
        r"..\hoyo-box-tracker.exe",
        "sub/hoyo-box-tracker.exe",
        "/hoyo-box-tracker.exe",
        "HOYO-BOX-TRACKER.EXE",
    ] {
        assert!(extract(archive(&[(name, b"MZ")]), &app).is_err(), "{name}");
    }
    assert!(extract(archive(&[(EXE, b"wrong")]), &app).is_err());
    let package = archive(&[
        ("../escape", b"bad"),
        (".portable", b"bad"),
        ("data/settings.json", b"bad"),
        (EXE, b"MZ new"),
    ]);
    let staged = extract(package, &app).unwrap();
    assert_eq!(fs::read(&staged).unwrap(), b"MZ new");
    assert!(!dir.path().join("escape").exists());
    assert_eq!(app.read_dir().unwrap().count(), 1);
}

#[test]
fn portable_replacement_rolls_back_move_or_launch_failure() {
    let dir = tempdir().unwrap();
    let exe = dir.path().join(EXE);
    let old = exe.with_added_extension("old");
    fs::write(&exe, b"old").unwrap();
    let stage = || extract(archive(&[(EXE, b"MZ new")]), dir.path()).unwrap();
    let missing = stage();
    fs::remove_file(&missing).unwrap();
    assert!(replace_portable(&exe, missing, |_| panic!("must not launch")).is_err());
    assert_eq!(fs::read(&exe).unwrap(), b"old");
    assert!(!old.exists());
    assert!(replace_portable(&exe, stage(), |_| Err(io::Error::other("mock"))).is_err());
    assert_eq!(fs::read(&exe).unwrap(), b"old");
    assert!(!old.exists());
    replace_portable(&exe, stage(), |path| {
        assert_eq!(fs::read(path)?, b"MZ new");
        Ok(())
    })
    .unwrap();
    assert_eq!(fs::read(&old).unwrap(), b"old");
}
