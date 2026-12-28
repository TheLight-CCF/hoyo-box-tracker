//! 通过 Tauri 的模拟运行时调用真实登记的命令，核对前端实际收到的 JSON。全程离线。

mod checkin;

use std::{collections::BTreeMap, env, fs, path::PathBuf, thread};

use hoyo_box_core::{
    fetcher::{FetchError, FetchedFiveStars, FetchedGacha},
    models::{
        AccountSnapshot, BuildDetail, Character, Equip, EquipSet, GachaCutoffs, GachaFiveStarEntry,
        GachaPoolPity, GachaRecord, GachaSource, Game, GenshinBuild, ItemIcon, Stat, Talent,
        WeaponInfo,
    },
    sync::{GachaFetch, SyncError},
};
use serde_json::{Value, json};
use tauri::{
    App, Manager, WebviewWindow, WebviewWindowBuilder,
    ipc::{CallbackFn, InvokeBody, InvokeResponseBody},
    test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets},
    webview::InvokeRequest,
};

use super::{
    gacha, icons,
    query::{export_file_name, write_ai_context_file},
    register,
    sync::sync,
};
use crate::{error::CommandError, state::AppState};

const UID: &str = "100000001";
const FURINA: u32 = 10_000_089;

/// 使用临时数据目录的程序，测试结束后自动删除。
struct TestApp {
    app: App<MockRuntime>,
    window: WebviewWindow<MockRuntime>,
    root: PathBuf,
}

impl TestApp {
    fn new() -> Self {
        let root = env::temp_dir().join(format!("hoyo-box-ipc-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("data")).unwrap();
        // 指向不存在的目录：读取游戏缓存必定失败，不会接触本机真实的游戏，也就不会联网。
        let state = AppState::isolated(&root).unwrap();
        let app = register(mock_builder().manage(state))
            .build(mock_context(noop_assets()))
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Self { app, window, root }
    }

    /// 写入一份带有明文凭证的登录信息，绑定了原神角色，没有绑定星铁。
    fn log_in(self) -> Self {
        self.log_in_with_stoken("v2_SECRET-stoken")
    }

    fn log_in_with_stoken(self, stoken: &str) -> Self {
        let credentials = json!({
            "active_uid": "1",
            "mhy_accounts": [{
                "uid": "1", "name": "旅行者", "server_type": "official", "note": "",
                "stoken": stoken, "mid": "SECRETmid_mhy",
                "cookie_token": "v2_SECRET-cookie", "ltoken": "v2_SECRET-ltoken",
                "device_id": "device-1",
                "game_roles": [{
                    "game_biz": "hk4e_cn", "region": "cn_gf01", "region_name": "天空岛",
                    "game_uid": UID, "nickname": "荧", "level": 60, "is_chosen": true
                }]
            }]
        });
        fs::write(self.credentials(), credentials.to_string()).unwrap();
        self
    }

    fn credentials(&self) -> PathBuf {
        self.root.join("data/credentials.json")
    }

    fn state(&self) -> &AppState {
        self.app.state::<AppState>().inner()
    }

    /// 模拟前端的 `invoke`：成功与失败都以前端收到的 JSON 表示。
    fn invoke(&self, cmd: &str, args: Value) -> Result<Value, Value> {
        self.invoke_raw(cmd, args)
            .map(|body| body.deserialize().unwrap())
    }

    fn invoke_raw(&self, cmd: &str, args: Value) -> Result<InvokeResponseBody, Value> {
        self.invoke_body(cmd, InvokeBody::Json(args), None)
    }

    fn invoke_body(
        &self,
        cmd: &str,
        body: InvokeBody,
        game: Option<&str>,
    ) -> Result<InvokeResponseBody, Value> {
        let mut headers = tauri::http::HeaderMap::new();
        if let Some(game) = game {
            headers.insert("x-game", game.parse().unwrap());
        }
        let request = InvokeRequest {
            cmd: cmd.to_owned(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: "http://tauri.localhost".parse().unwrap(),
            body,
            headers,
            invoke_key: INVOKE_KEY.to_owned(),
        };
        get_ipc_response(&self.window, request)
    }

    fn ok(&self, cmd: &str, args: Value) -> Value {
        self.invoke(cmd, args)
            .unwrap_or_else(|err| panic!("{cmd} 失败：{err}"))
    }

    fn error_code(&self, cmd: &str, args: Value) -> String {
        let err = self.invoke(cmd, args).unwrap_err();
        assert!(!err["message"].as_str().unwrap().is_empty(), "{err}");
        err["code"].as_str().unwrap().to_owned()
    }

    /// 放入一个已下载的武器 / 光锥图标，内容是它的 ID。
    fn put_item_icon(&self, game: Game, item_id: u32) {
        let dir = self.root.join("data/avatars").join(game.as_str());
        fs::create_dir_all(dir.join("items")).unwrap();
        let path = dir.join(format!("items/{item_id}.png"));
        fs::write(path, item_id.to_string()).unwrap();
    }

    fn register_icons(&self, game: Game, icons: &[(&str, u32)]) {
        let icons: Vec<_> = icons
            .iter()
            .map(|(name, id)| ((*name).to_owned(), *id))
            .collect();
        self.state()
            .with_db(|db| db.upsert_item_icons(game, &icons))
            .unwrap();
    }

    /// 某个卡池中各五星的 `[名称, 角色 ID, 图标 ID]`，由旧到新。
    fn pull_ids(&self, game: Game, pool_key: &str) -> Vec<Value> {
        let overview = self.ok("get_gacha_summary", json!({ "game": game }));
        let pools = overview["pools"].as_array().unwrap();
        let pool = pools.iter().find(|pool| pool["pool_key"] == pool_key);
        let pulls = pool.unwrap()["five_stars"].as_array().unwrap().iter();
        pulls
            .rev()
            .map(|pull| json!([pull["name"], pull["character_id"], pull["weapon_id"]]))
            .collect()
    }

    /// 以给定的拉取结果走完一次同步。
    async fn sync(
        &self,
        game: Game,
        fetched: Result<AccountSnapshot, SyncError>,
    ) -> Result<Value, Value> {
        sync(self.state(), game, async { fetched })
            .await
            .map(|result| json!(result))
            .map_err(|err| json!(err))
    }
}

impl Drop for TestApp {
    fn drop(&mut self) {
        self.state().close_db();
        let removed = fs::remove_dir_all(&self.root);
        assert!(removed.is_ok() || thread::panicking(), "{removed:?}");
    }
}

/// 只有芙宁娜一名角色的快照。
fn snapshot(uid: &str, fetched_at: i64, rank: u32) -> AccountSnapshot {
    let stat = |name: &str, value: &str| Stat {
        name: name.to_owned(),
        value: value.to_owned(),
        ..Stat::default()
    };
    let artifacts = (1..=4)
        .map(|pos| Equip {
            pos,
            name: format!("部件{pos}"),
            level: 20,
            set: Some(EquipSet {
                id: 1,
                name: "黄金剧团".to_owned(),
            }),
            main_stat: stat("生命值", "4780"),
            sub_stats: vec![stat("暴击率", "3.9%")],
            ..Equip::default()
        })
        .collect();
    let talent = |kind: &str, level, bonus| Talent {
        kind: kind.to_owned(),
        level,
        bonus,
    };
    let character = Character {
        id: FURINA,
        name: "芙宁娜".to_owned(),
        rarity: 5,
        element: "Hydro".to_owned(),
        icon: String::new(),
        level: 90,
        rank,
        weapon_info: Some(WeaponInfo {
            id: 11_513,
            name: "静水流涌之辉".to_owned(),
            rarity: 5,
            icon: String::new(),
            level: 90,
            refinement: 1,
        }),
        build_hash: format!("hash-{rank}"),
        detail: BuildDetail::Genshin(GenshinBuild {
            talents: vec![talent("普通攻击", 1, 0), talent("元素战技", 9, 3)],
            artifacts,
            panel: vec![stat("生命值上限", "38012")],
        }),
    };
    AccountSnapshot {
        game: Game::Genshin,
        uid: uid.to_owned(),
        fetched_at,
        characters: BTreeMap::from([(FURINA, character)]),
    }
}

#[tokio::test]
async fn synced_data_is_available_through_every_query() {
    let app = TestApp::new().log_in();
    let status = app.ok("get_status", json!({}));
    assert_eq!(status["genshin"]["last_synced_at"], Value::Null);
    assert_eq!(status["genshin"]["cooldown_secs"], 0);

    // 首次同步是基线。
    let result = app.sync(Game::Genshin, Ok(snapshot(UID, 1000, 2))).await;
    assert_eq!(
        result.unwrap(),
        json!({ "status": "ok", "synced_at": 1000, "new_snapshot": true, "events": [] })
    );
    // 冷却中：不执行拉取，返回剩余秒数。
    let err = sync(app.state(), Game::Genshin, async {
        panic!("冷却期间不应拉取")
    })
    .await
    .unwrap_err();
    let err = json!(err);
    assert_eq!(err["code"], "SYNC_COOLDOWN");
    assert!((59..=60).contains(&err["retry_after_secs"].as_u64().unwrap()));
    assert_eq!(err["retcode"], Value::Null);
    let status = app.ok("get_status", json!({}));
    assert!(status["genshin"]["cooldown_secs"].as_u64().unwrap() >= 59);
    assert_eq!(status["starrail"]["cooldown_secs"], 0);

    // 直接写库，相当于冷却结束后又同步了一次。
    app.state()
        .with_db(|db| db.record(snapshot(UID, 2000, 3)))
        .unwrap();

    let view = app.ok("get_box", json!({ "game": "genshin" }));
    assert_eq!(
        (&view["uid"], &view["synced_at"]),
        (&json!(UID), &json!(2000))
    );
    let summary = &view["characters"][0];
    assert_eq!(summary["name"], "芙宁娜");
    assert_eq!(summary["rank"], 3);
    assert_eq!(summary["sets"], json!([{ "name": "黄金剧团", "count": 4 }]));
    assert_eq!(summary["weapon_info"]["refinement"], 1);

    let args = json!({ "game": "genshin", "char_id": FURINA });
    let detail = app.ok("get_character_detail", args);
    assert_eq!(detail, json!(snapshot(UID, 0, 3).characters[&FURINA]));
    // 天赋同时保留投入等级与命座加成。
    assert_eq!(
        detail["detail"]["talents"][1],
        json!({ "kind": "元素战技", "level": 9, "bonus": 3 })
    );
    assert_eq!(detail["detail"]["game"], "genshin");
    assert_eq!(
        detail["detail"]["artifacts"][0]["main_stat"]["value"],
        "4780"
    );
    assert_eq!(detail["detail"]["panel"][0]["value"], "38012");

    let events = app.ok("get_events", json!({ "game": "genshin", "limit": 10 }));
    assert_eq!(events.as_array().unwrap().len(), 1);
    assert_eq!(events[0]["event_type"], "RANK_UP");
    assert_eq!(events[0]["summary"], "芙宁娜 命座 2 → 3");
    assert_eq!(events[0]["fetched_at"], 2000);
    let none = app.ok("get_events", json!({ "game": "genshin", "limit": 0 }));
    assert_eq!(none, json!([]));

    let context = app.ok("export_ai_context", json!({ "game": "genshin" }));
    let context: Value = serde_json::from_str(context.as_str().unwrap()).unwrap();
    assert_eq!(
        context["rows"],
        json!([[
            "芙宁娜",
            "水",
            90,
            3,
            "1/9",
            "静水流涌之辉",
            1,
            "黄金剧团×4",
            "生命38012"
        ]])
    );

    let status = app.ok("get_status", json!({}));
    assert_eq!(status["genshin"]["last_synced_at"], 2000);
    assert_eq!(status["starrail"]["last_synced_at"], Value::Null);
    assert_eq!(status["db"]["snapshots"], 2);
    assert_eq!(status["db"]["events"], 1);
}

#[test]
fn cached_avatars_are_returned_as_raw_bytes() {
    let app = TestApp::new();
    let avatar = || {
        let args = json!({ "game": "genshin", "char_id": FURINA });
        match app.invoke_raw("get_avatar", args).unwrap() {
            InvokeResponseBody::Raw(bytes) => bytes,
            InvokeResponseBody::Json(json) => panic!("应当返回原始字节，实际为 {json}"),
        }
    };
    assert!(avatar().is_empty(), "尚未下载时为空");

    let dir = app.root.join("data/avatars/genshin");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{FURINA}.png")), b"png").unwrap();
    assert_eq!(avatar(), b"png");
}

#[test]
fn cached_item_icons_are_returned_as_raw_bytes() {
    let app = TestApp::new();
    let icon = |game: &str, item_id: u32| {
        let args = json!({ "game": game, "item_id": item_id });
        match app.invoke_raw("get_item_icon", args).unwrap() {
            InvokeResponseBody::Raw(bytes) => bytes,
            InvokeResponseBody::Json(json) => panic!("应当返回原始字节，实际为 {json}"),
        }
    };
    assert!(icon("genshin", 11_513).is_empty(), "尚未下载时为空");
    app.put_item_icon(Game::Genshin, 11_513);
    assert_eq!(icon("genshin", 11_513), b"11513");
    assert!(icon("starrail", 11_513).is_empty(), "两款游戏互不混淆");
    let args = json!({ "game": "genshin", "char_id": 11_513 });
    let InvokeResponseBody::Raw(avatar) = app.invoke_raw("get_avatar", args).unwrap() else {
        panic!("应当返回原始字节");
    };
    assert!(avatar.is_empty(), "角色与物品互不混淆");
    let args = json!({ "game": "zzz", "item_id": 1 });
    assert_eq!(app.error_code("get_item_icon", args), "INVALID_GAME");
}

#[tokio::test]
async fn failed_fetch_is_reported_and_does_not_start_the_cooldown() {
    let app = TestApp::new().log_in();
    let rejected = || {
        Err(SyncError::Fetch(FetchError::VerificationRequired {
            retcode: 1034,
            message: "m".to_owned(),
        }))
    };
    let err = app.sync(Game::Genshin, rejected()).await.unwrap_err();
    assert_eq!(err["code"], "VERIFICATION_REQUIRED");
    assert_eq!(err["retcode"], 1034);
    assert_eq!(err["retry_after_secs"], Value::Null);

    let status = app.ok("get_status", json!({}));
    assert_eq!(status["genshin"]["cooldown_secs"], 0);
    assert_eq!(status["db"]["snapshots"], 0);
    app.sync(Game::Genshin, Ok(snapshot(UID, 1, 0)))
        .await
        .unwrap();
}

#[test]
fn frontend_never_receives_credentials() {
    let app = TestApp::new().log_in();
    let auth = app.ok("get_auth_status", json!({}));
    assert_eq!(auth["logged_in"], true);
    assert_eq!(auth["account"]["name"], "旅行者");
    assert_eq!(auth["genshin"]["game_uid"], UID);
    assert_eq!(auth["genshin"]["nickname"], "荧");
    assert_eq!(auth["genshin"]["region_name"], "天空岛");
    assert_eq!(auth["starrail"], Value::Null);
    let status = app.ok("get_status", json!({}));
    assert_eq!(status["auth"], auth);
    for response in [auth, status] {
        assert!(!response.to_string().contains("SECRET"), "{response}");
    }

    // 凭证文件损坏时，错误信息同样不能带出内容，并且可以通过退出登录恢复。
    fs::write(app.credentials(), r#"{"mhy_accounts": "v2_SECRET"}"#).unwrap();
    let err = app.invoke("get_auth_status", json!({})).unwrap_err();
    assert_eq!(err["code"], "CREDENTIAL_STORE");
    assert!(!err.to_string().contains("SECRET"), "{err}");
    app.ok("logout", json!({}));
    assert_eq!(app.ok("get_auth_status", json!({}))["logged_in"], false);
}

#[test]
fn cancel_qr_login_is_idempotent_and_keeps_saved_credentials() {
    let app = TestApp::new().log_in();
    for args in [
        json!({"ticket": "unknown"}),
        json!({"ticket": null}),
        json!({}),
    ] {
        app.ok("cancel_qr_login", args);
        assert!(app.state().auth_status().unwrap().logged_in);
    }
    assert_eq!(
        app.error_code("poll_qr_login", json!({"ticket": "unknown"})),
        "QR_LOGIN_NOT_FOUND"
    );
}

#[test]
fn logout_deletes_credentials_but_keeps_local_data() {
    let app = TestApp::new().log_in();
    app.state()
        .with_db(|db| db.record(snapshot(UID, 1000, 2)))
        .unwrap();
    assert_eq!(app.ok("logout", json!({})), Value::Null);
    assert!(!app.credentials().exists());
    app.ok("logout", json!({}));

    let status = app.ok("get_status", json!({}));
    assert_eq!(
        status["auth"],
        json!({ "logged_in": false, "account": null, "genshin": null, "starrail": null })
    );
    // 未登录时展示最近同步过的账号。
    assert_eq!(status["genshin"]["last_synced_at"], 1000);
    let view = app.ok("get_box", json!({ "game": "genshin" }));
    assert_eq!(view["uid"], UID);
    assert_eq!(view["characters"].as_array().unwrap().len(), 1);
}

#[test]
fn event_queries_only_expose_local_account_panels_and_filter_before_paging() {
    let app = TestApp::new().log_in();
    let args = json!({"game":"genshin", "char_id":FURINA, "fetched_at":20, "uid":"other"});
    let query = |args| app.ok("get_event_diff", args);
    for rank in 1..=2 {
        app.state()
            .with_db(|db| db.record(snapshot("other", i64::from(rank) * 10, rank)))
            .unwrap();
    }
    assert_eq!(query(args.clone()), Value::Null);
    assert_eq!(
        app.ok("get_event_characters", json!({"game":"genshin"})),
        json!([])
    );
    let mut updated = snapshot(UID, 20, 2);
    let BuildDetail::Genshin(build) = &mut updated.characters.get_mut(&FURINA).unwrap().detail
    else {
        unreachable!()
    };
    build.panel[0].value = "39210".into();
    build.artifacts[0].sub_stats[0].property_type = 20;
    let mut latest = updated.clone();
    latest.fetched_at = 30;
    let mut other = latest.characters[&FURINA].clone();
    other.id = 12;
    other.name = "旅行者".into();
    latest.characters.insert(other.id, other);
    for data in [snapshot(UID, 10, 1), updated, latest] {
        app.state().with_db(|db| db.record(data)).unwrap();
    }
    let panel = |value, score| {
        json!({
            "panel":[{"property_type":0,"name":"生命值上限","value":value}],
            "equip_crit_score":score
        })
    };
    assert_eq!(
        query(args),
        json!({
            "before":panel("38012", 0.0), "after":panel("39210", 7.8)
        })
    );
    for (game, id, time) in [
        ("genshin", FURINA, 10),
        ("genshin", 12, 30),
        ("starrail", FURINA, 20),
    ] {
        assert_eq!(
            query(json!({"game":game,"char_id":id,"fetched_at":time})),
            Value::Null
        );
    }
    assert_eq!(
        app.error_code(
            "get_event_diff",
            json!({"game":"bad","char_id":1,"fetched_at":20})
        ),
        "INVALID_GAME"
    );
    assert_eq!(
        app.ok("get_event_characters", json!({"game":"genshin"})),
        json!([{"id":12,"name":"旅行者"},{"id":FURINA,"name":"芙宁娜"}])
    );
    let events = app.ok(
        "get_events",
        json!({"game":"genshin","limit":1,"char_id":FURINA}),
    );
    assert_eq!(events[0]["character_id"], FURINA);
    assert_eq!(events[0]["fetched_at"], 20);
}

#[test]
fn another_account_never_sees_data_of_the_previous_one() {
    let app = TestApp::new().log_in();
    app.state()
        .with_db(|db| db.record(snapshot("100000009", 1000, 2)))
        .unwrap();
    let empty = json!({ "game": "genshin", "uid": null, "synced_at": null, "characters": [] });
    assert_eq!(app.ok("get_box", json!({ "game": "genshin" })), empty);
    let events = app.ok("get_events", json!({ "game": "genshin", "limit": 10 }));
    assert_eq!(events, json!([]));
}

#[test]
fn every_failure_is_a_structured_error() {
    let app = TestApp::new();
    for (cmd, args, code) in [
        ("sync_game", json!({ "game": "zzz" }), "INVALID_GAME"),
        ("sync_game", json!({ "game": "genshin" }), "NOT_LOGGED_IN"),
        ("get_box", json!({ "game": "all" }), "INVALID_GAME"),
        (
            "get_character_detail",
            json!({ "game": "genshin", "char_id": 1 }),
            "NO_SNAPSHOT",
        ),
        (
            "export_ai_context",
            json!({ "game": "starrail" }),
            "NO_SNAPSHOT",
        ),
        // 以下两种情况都在弹出保存对话框之前返回。
        (
            "save_ai_context",
            json!({ "game": "zzz", "default_name": "a.json" }),
            "INVALID_GAME",
        ),
        (
            "save_ai_context",
            json!({ "game": "genshin", "default_name": null }),
            "NO_SNAPSHOT",
        ),
        (
            "get_gacha_summary",
            json!({ "game": "zzz" }),
            "INVALID_GAME",
        ),
        ("sync_gacha", json!({ "game": "all" }), "INVALID_GAME"),
        (
            "sync_gacha",
            json!({ "game": "genshin", "mode": "other" }),
            "INVALID_GACHA_MODE",
        ),
        (
            "sync_gacha",
            json!({ "game": "genshin", "mode": "stoken" }),
            "NOT_LOGGED_IN",
        ),
        (
            "sync_gacha",
            json!({ "game": "genshin", "mode": "cache" }),
            "GAME_CACHE_NOT_FOUND",
        ),
        (
            "sync_gacha",
            json!({ "game": "starrail", "mode": "auto", "full": true }),
            "GAME_CACHE_NOT_FOUND",
        ),
        // 没有指定时是 auto：未登录也会改读游戏缓存。
        (
            "sync_gacha",
            json!({ "game": "genshin" }),
            "GAME_CACHE_NOT_FOUND",
        ),
        (
            "poll_qr_login",
            json!({ "ticket": "unknown" }),
            "QR_LOGIN_NOT_FOUND",
        ),
    ] {
        assert_eq!(app.error_code(cmd, args), code, "{cmd}");
    }

    app.state()
        .with_db(|db| db.record(snapshot(UID, 1, 0)))
        .unwrap();
    let args = json!({ "game": "genshin", "char_id": 1 });
    assert_eq!(
        app.error_code("get_character_detail", args),
        "CHARACTER_NOT_FOUND"
    );
}

#[test]
fn export_file_name_is_safe_and_never_contains_a_uid() {
    for (requested, expected) in [
        (
            Some("hoyo-box-genshin-20261225.json"),
            "hoyo-box-genshin-20261225.json",
        ),
        (Some("box"), "box.json"),
        (Some("box.JSON"), "box.json"),
        (Some("box.txt"), "box.txt.json"),
        (Some(r"..\..\a/b:c*?.json"), "abc.json"),
        (Some("荧-box\r\n\0.json"), "-box.json"),
        (None, "hoyo-box-genshin.json"),
        (Some(""), "hoyo-box-genshin.json"),
        (Some(".json"), "hoyo-box-genshin.json"),
        (Some("../.."), "hoyo-box-genshin.json"),
        (Some("box-100000001.json"), "hoyo-box-genshin.json"),
    ] {
        let name = export_file_name(requested, Game::Genshin);
        assert_eq!(name, expected, "{requested:?}");
    }
    assert_eq!(
        export_file_name(None, Game::StarRail),
        "hoyo-box-starrail.json"
    );
}

#[test]
fn exported_file_is_utf8_and_write_failures_are_structured() {
    let app = TestApp::new();
    let path = app.root.join("导出.json");
    write_ai_context_file(&path, "更长的旧内容，应当被完整覆盖").unwrap();
    write_ai_context_file(&path, "{\"角色\":1}\n").unwrap();
    assert_eq!(fs::read(&path).unwrap(), "{\"角色\":1}\n".as_bytes());

    let missing = app.root.join("missing/box.json");
    let err = write_ai_context_file(&missing, "{}").unwrap_err();
    let err = json!(CommandError::from(err));
    assert_eq!(err["code"], "FILE_WRITE");
    assert!(err["message"].as_str().unwrap().contains("保存失败"));
    assert!(!missing.exists());
}

/// 由旧到新的抽卡记录，每项是 `(流水号, 名称, 星级)`。
fn gacha_records(items: &[(u32, &str, &str)]) -> Vec<GachaRecord> {
    items
        .iter()
        .map(|(id, name, rank_type)| GachaRecord {
            id: id.to_string(),
            game: Game::Genshin,
            uid: UID.to_owned(),
            gacha_type: "301".to_owned(),
            pool_key: "301".to_owned(),
            item_id: String::new(),
            name: (*name).to_owned(),
            item_type: "角色".to_owned(),
            rank_type: (*rank_type).to_owned(),
            time: "2026-01-02 03:04:05".to_owned(),
        })
        .collect()
}

fn fetched(
    source: GachaSource,
    uid: Option<&str>,
    records: Vec<GachaRecord>,
) -> Result<GachaFetch, SyncError> {
    let uid = uid.map(str::to_owned);
    let fetched = FetchedGacha { uid, records };
    Ok(GachaFetch::Records { source, fetched })
}

#[tokio::test]
async fn synced_gacha_records_are_summarized_with_local_avatars() {
    let app = TestApp::new().log_in();
    let genshin = || json!({ "game": "genshin" });
    let empty = app.ok("get_gacha_summary", genshin());
    assert_eq!(empty["uid"], UID);
    assert_eq!(empty["last_synced_at"], Value::Null);
    assert_eq!(empty["cooldown_secs"], 0);
    assert_eq!(empty["pools"].as_array().unwrap().len(), 3);
    assert_eq!(empty["pools"][0]["avg_pulls"], Value::Null);

    // 芙宁娜在本地快照中，刻晴不在。
    app.state()
        .with_db(|db| db.record(snapshot(UID, 1000, 2)))
        .unwrap();
    let report = gacha::sync(app.state(), Game::Genshin, false, |cutoffs| async move {
        assert_eq!(cutoffs, GachaCutoffs::default(), "首次同步拉取全部记录");
        let records = gacha_records(&[
            (1, "杂物", "3"),
            (2, "刻晴", "5"),
            (3, "芙宁娜", "5"),
            (4, "杂物", "4"),
        ]);
        fetched(GachaSource::Stoken, Some(UID), records)
    })
    .await
    .unwrap();
    let report = json!(report);
    assert_eq!(report["source"], "stoken");
    assert_eq!((&report["added"], &report["total"]), (&json!(4), &json!(4)));

    let overview = app.ok("get_gacha_summary", genshin());
    assert_eq!(overview["last_synced_at"], report["synced_at"]);
    assert!((59..=60).contains(&overview["cooldown_secs"].as_u64().unwrap()));
    let pool = &overview["pools"][0];
    assert_eq!(pool["name"], "角色活动祈愿");
    assert_eq!(pool["pity_limit"], 90);
    assert_eq!(
        (&pool["total_pulls"], &pool["current_pity"]),
        (&json!(4), &json!(1))
    );
    assert_eq!(pool["avg_pulls"], 1.5);
    assert_eq!(pool["win_rate"], 0.0);
    assert_eq!(
        pool["five_stars"],
        json!([
            {
                "id": "3", "name": "芙宁娜", "item_type": "角色", "time": "2026-01-02 03:04:05",
                "pity": 1, "is_off_banner": false, "is_guaranteed": true, "character_id": FURINA,
                "weapon_id": null
            },
            {
                "id": "2", "name": "刻晴", "item_type": "角色", "time": "2026-01-02 03:04:05",
                "pity": 2, "is_off_banner": true, "is_guaranteed": false, "character_id": null,
                "weapon_id": null
            }
        ])
    );

    // 冷却只影响这款游戏的抽卡记录，不影响角色同步，反之亦然。
    for mode in [json!(null), json!("stoken"), json!("cache")] {
        let args = json!({ "game": "genshin", "mode": mode });
        let err = app.invoke("sync_gacha", args).unwrap_err();
        assert_eq!(err["code"], "SYNC_COOLDOWN", "各种方式共用冷却");
        assert!((59..=60).contains(&err["retry_after_secs"].as_u64().unwrap()));
    }
    let status = app.ok("get_status", json!({}));
    assert_eq!(status["genshin"]["cooldown_secs"], 0);
    let starrail = app.ok("get_gacha_summary", json!({ "game": "starrail" }));
    assert_eq!(starrail["cooldown_secs"], 0);
}

#[tokio::test]
async fn gacha_sync_is_incremental_and_failures_do_not_start_the_cooldown() {
    let app = TestApp::new().log_in();
    let saved = gacha_records(&[(1, "杂物", "3"), (2, "杂物", "3")]);
    app.state()
        .with_db(|db| db.upsert_gacha_records(Game::Genshin, UID, 1, &saved))
        .unwrap();

    let err = gacha::sync(app.state(), Game::Genshin, false, |_| async {
        Err(SyncError::Fetch(FetchError::AuthKeyExpired {
            retcode: -101,
            message: "authkey timeout".to_owned(),
        }))
    })
    .await
    .unwrap_err();
    let err = json!(err);
    assert_eq!(
        (&err["code"], &err["retcode"]),
        (&json!("AUTHKEY_EXPIRED"), &json!(-101))
    );
    let overview = app.ok("get_gacha_summary", json!({ "game": "genshin" }));
    assert_eq!(overview["cooldown_secs"], 0);
    assert_eq!(overview["last_synced_at"], 1);

    let report = gacha::sync(app.state(), Game::Genshin, false, |cutoffs| async move {
        assert_eq!(cutoffs.records[UID]["301"], "2");
        let records = gacha_records(&[(3, "杂物", "3")]);
        fetched(GachaSource::Stoken, Some(UID), records)
    })
    .await
    .unwrap();
    let report = json!(report);
    assert_eq!((&report["added"], &report["total"]), (&json!(1), &json!(3)));
}

/// 增量同步到不了比本地更早的记录，`full` 应当忽略截止点并把它们补上。
#[tokio::test]
async fn full_sync_backfills_older_records_without_duplicates() {
    let app = TestApp::new().log_in();
    let saved = gacha_records(&[(5, "芙宁娜", "5"), (6, "杂物", "3")]);
    app.state()
        .with_db(|db| db.upsert_gacha_records(Game::Genshin, UID, 1, &saved))
        .unwrap();

    let report = gacha::sync(app.state(), Game::Genshin, true, |cutoffs| async move {
        assert_eq!(cutoffs, GachaCutoffs::default(), "不应有截止点");
        let records = gacha_records(&[
            (3, "杂物", "3"),
            (4, "刻晴", "5"),
            (5, "改名", "5"),
            (6, "杂物", "3"),
            (7, "杂物", "3"),
        ]);
        fetched(GachaSource::Cache, Some(UID), records)
    })
    .await
    .unwrap();
    let report = json!(report);
    assert_eq!((&report["added"], &report["total"]), (&json!(3), &json!(5)));

    // 补上更早的五星后，之后的保底与大小保底随之更正，已有的记录保持不变。
    let overview = app.ok("get_gacha_summary", json!({ "game": "genshin" }));
    let pool = &overview["pools"][0];
    assert_eq!(
        (&pool["total_pulls"], &pool["current_pity"]),
        (&json!(5), &json!(2))
    );
    let pulls: Vec<_> = pool["five_stars"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pull| (&pull["name"], &pull["pity"], &pull["is_guaranteed"]))
        .collect();
    assert_eq!(
        pulls,
        [
            (&json!("芙宁娜"), &json!(1), &json!(true)),
            (&json!("刻晴"), &json!(2), &json!(false)),
        ]
    );

    // 与其他方式共用冷却。
    let args = json!({ "game": "genshin", "mode": "auto", "full": true });
    assert_eq!(app.error_code("sync_gacha", args), "SYNC_COOLDOWN");
}

/// 以下情况都在联网之前返回，也不会占用冷却。
#[test]
fn gacha_sync_without_the_required_login_is_a_structured_error() {
    let app = TestApp::new().log_in();
    let starrail = || json!({ "game": "starrail", "mode": "stoken" });
    assert_eq!(app.error_code("sync_gacha", starrail()), "NO_GAME_ROLE");
    assert_eq!(app.error_code("sync_gacha", starrail()), "NO_GAME_ROLE");

    let app = TestApp::new().log_in_with_stoken("");
    let err = app
        .invoke("sync_gacha", json!({ "game": "genshin", "mode": "stoken" }))
        .unwrap_err();
    assert_eq!(err["code"], "NO_STOKEN");
    assert!(
        err["message"].as_str().unwrap().contains("扫码登录"),
        "{err}"
    );
    assert!(!err.to_string().contains("SECRET"), "{err}");

    // auto 改读游戏缓存仍失败时，同时说明两方面的原因。
    let err = app
        .invoke("sync_gacha", json!({ "game": "genshin" }))
        .unwrap_err();
    assert_eq!(err["code"], "GAME_CACHE_NOT_FOUND");
    let message = err["message"].as_str().unwrap();
    for part in ["缺少扫码登录的凭证", "没有找到原神的游戏缓存"] {
        assert!(message.contains(part), "{message}");
    }
    assert!(!message.contains("game-logs"), "不应含有本机路径");
}

/// 未登录时从游戏缓存同步：保存在由记录得知的 UID 之下，并且能够查询到。
#[tokio::test]
async fn cache_sync_works_without_login() {
    let app = TestApp::new();
    let genshin = || json!({ "game": "genshin" });
    let report = gacha::sync(app.state(), Game::Genshin, false, |_| async {
        fetched(
            GachaSource::Cache,
            Some(UID),
            gacha_records(&[(1, "芙宁娜", "5")]),
        )
    })
    .await
    .unwrap();
    let report = json!(report);
    assert_eq!(report["source"], "cache");
    assert_eq!((&report["added"], &report["total"]), (&json!(1), &json!(1)));
    let overview = app.ok("get_gacha_summary", genshin());
    assert_eq!(overview["uid"], UID);
    assert_eq!(overview["last_synced_at"], report["synced_at"]);
    assert_eq!(overview["pools"][0]["five_star_count"], 1);

    // 登录的账号没有绑定星铁角色时，同样可以查询从缓存同步的记录。
    let app = TestApp::new().log_in();
    gacha::sync(app.state(), Game::StarRail, false, |_| async {
        fetched(GachaSource::Cache, Some("100000007"), Vec::new())
    })
    .await
    .unwrap();
    let overview = app.ok("get_gacha_summary", json!({ "game": "starrail" }));
    assert_eq!(overview["uid"], "100000007");
}

#[tokio::test]
async fn empty_cache_sync_without_a_known_account_saves_nothing() {
    let app = TestApp::new();
    let report = gacha::sync(app.state(), Game::StarRail, false, |_| async {
        fetched(GachaSource::Cache, None, Vec::new())
    })
    .await
    .unwrap();
    let report = json!(report);
    assert_eq!(report["source"], "cache");
    assert_eq!((&report["added"], &report["total"]), (&json!(0), &json!(0)));
    assert!(report["synced_at"].as_i64().unwrap() > 0);
    let overview = app.ok("get_gacha_summary", json!({ "game": "starrail" }));
    assert_eq!(overview["uid"], Value::Null);
    assert_eq!(overview["last_synced_at"], Value::Null);
    assert!(overview["cooldown_secs"].as_u64().unwrap() >= 59);
}

/// 缓存属于另一个账号时整次放弃，已有的记录不受影响。
#[tokio::test]
async fn cache_of_another_account_is_rejected() {
    let app = TestApp::new().log_in();
    let err = gacha::sync(app.state(), Game::Genshin, false, |_| async {
        Err(SyncError::Fetch(FetchError::CacheAccountMismatch))
    })
    .await
    .unwrap_err();
    assert_eq!(json!(err)["code"], "CACHE_ACCOUNT_MISMATCH");
    let overview = app.ok("get_gacha_summary", json!({ "game": "genshin" }));
    assert_eq!(overview["last_synced_at"], Value::Null);
    assert_eq!(overview["cooldown_secs"], 0);
}

#[tokio::test]
async fn gacha_records_stay_available_after_logout() {
    let app = TestApp::new().log_in();
    let report = gacha::sync(app.state(), Game::Genshin, false, |_| async {
        let records = gacha_records(&[(1, "芙宁娜", "5")]);
        fetched(GachaSource::Stoken, Some(UID), records)
    })
    .await
    .unwrap();
    let before = app.ok("get_gacha_summary", json!({ "game": "genshin" }));
    app.ok("logout", json!({}));
    let after = app.ok("get_gacha_summary", json!({ "game": "genshin" }));
    assert_eq!(after["uid"], UID);
    assert_eq!(after["pools"], before["pools"]);
    for output in [json!(report), before, after] {
        let output = output.to_string();
        assert!(
            !output.contains("SECRET") && !output.contains("authkey"),
            "{output}"
        );
    }
}

fn five_star(id: u32, pool_key: &str, name: &str, pity: u32, is_up: bool) -> GachaFiveStarEntry {
    GachaFiveStarEntry {
        id: id.to_string(),
        pool_key: pool_key.to_owned(),
        name: name.to_owned(),
        item_type: "角色".to_owned(),
        pity,
        is_up,
    }
}

/// 米游社统计的五星，`pity` 是角色活动跃迁已垫的抽数。
fn five_stars(pity: u32, entries: &[GachaFiveStarEntry]) -> FetchedFiveStars {
    let pities = [("11", pity), ("12", 0), ("1", 7), ("21", 0), ("22", 0)];
    FetchedFiveStars {
        uid: UID.to_owned(),
        pities: pities
            .map(|(pool_key, current_pity)| GachaPoolPity {
                pool_key: pool_key.to_owned(),
                current_pity,
            })
            .to_vec(),
        entries: entries.to_vec(),
        items: Vec::new(),
    }
}

/// 保存五星统计，相当于冷却结束后又同步了一次。
fn save_five_stars(app: &TestApp, synced_at: i64, fetched: &FetchedFiveStars) {
    app.state()
        .with_db(|db| {
            let FetchedFiveStars {
                uid,
                pities,
                entries,
                ..
            } = fetched;
            db.upsert_five_stars(Game::StarRail, uid, synced_at, pities, entries)
        })
        .unwrap();
}

#[tokio::test]
async fn starrail_five_star_summary_is_rendered_like_ordinary_records() {
    let app = TestApp::new();
    let starrail = || json!({ "game": "starrail" });
    // 流萤在本地快照中，布洛妮娅不在。
    let mut roster = snapshot(UID, 1000, 2);
    roster.game = Game::StarRail;
    for character in roster.characters.values_mut() {
        character.name = "流萤".to_owned();
    }
    app.state().with_db(|db| db.record(roster)).unwrap();

    let entries = [
        five_star(1000, "11", "流萤", 70, true),
        five_star(999, "11", "布洛妮娅", 80, false),
        five_star(5, "1", "姬子", 60, false),
    ];
    let report = gacha::sync(app.state(), Game::StarRail, false, |cutoffs| async move {
        assert_eq!(cutoffs, GachaCutoffs::default(), "首次同步拉取全部五星");
        Ok(GachaFetch::FiveStars(five_stars(23, &entries)))
    })
    .await
    .unwrap();
    let report = json!(report);
    assert_eq!(report["source"], "miyoushe");
    assert_eq!(report["added"], 3, "新增的五星数");
    assert_eq!(report["total"], 70 + 80 + 23 + 60 + 7, "总抽数");

    let overview = app.ok("get_gacha_summary", starrail());
    assert_eq!(overview["uid"], UID, "未登录时同样可以查看");
    assert_eq!(overview["last_synced_at"], report["synced_at"]);
    assert!((59..=60).contains(&overview["cooldown_secs"].as_u64().unwrap()));
    let pools = overview["pools"].as_array().unwrap();
    let keys: Vec<_> = pools.iter().map(|pool| &pool["pool_key"]).collect();
    assert_eq!(keys, ["11", "12", "1"], "没有抽过的联动跃迁不展示");
    assert_eq!(
        pools[0],
        json!({
            "pool_key": "11", "name": "角色活动跃迁", "pity_limit": 90,
            "total_pulls": 173, "current_pity": 23, "five_star_count": 2, "avg_pulls": 75.0,
            "is_up_pool": true, "win_rate": 0.0,
            "five_stars": [
                {
                    "id": "1000", "name": "流萤", "item_type": "角色", "time": "", "pity": 70,
                    "is_off_banner": false, "is_guaranteed": true, "character_id": FURINA,
                    "weapon_id": null
                },
                {
                    "id": "999", "name": "布洛妮娅", "item_type": "角色", "time": "", "pity": 80,
                    "is_off_banner": true, "is_guaranteed": false, "character_id": null,
                    "weapon_id": null
                }
            ]
        })
    );
    assert_eq!(pools[2]["win_rate"], Value::Null);
    assert_eq!(pools[2]["five_stars"][0]["is_off_banner"], false);

    // 两种来源共用冷却，与角色同步及另一款游戏互不影响。
    for mode in ["auto", "stoken", "cache"] {
        let args = json!({ "game": "starrail", "mode": mode });
        assert_eq!(app.error_code("sync_gacha", args), "SYNC_COOLDOWN");
    }
    let status = app.ok("get_status", json!({}));
    assert_eq!(status["starrail"]["cooldown_secs"], 0);
    let genshin = app.ok("get_gacha_summary", json!({ "game": "genshin" }));
    assert_eq!(genshin["cooldown_secs"], 0);
}

/// 两种数据各自增量同步：最新的一抽不能成为五星的截止点，否则会漏掉五星。
#[tokio::test]
async fn starrail_five_stars_are_synced_incrementally_with_their_own_cutoffs() {
    let saved = five_stars(50, &[five_star(100, "11", "流萤", 70, true)]);
    let records: Vec<_> = gacha_records(&[(900, "杂物", "3")])
        .into_iter()
        .map(|record| GachaRecord {
            pool_key: "11".to_owned(),
            ..record
        })
        .collect();
    let prepared = || {
        let app = TestApp::new();
        save_five_stars(&app, 1, &saved);
        app.state()
            .with_db(|db| db.upsert_gacha_records(Game::StarRail, UID, 2, &records))
            .unwrap();
        app
    };

    let app = prepared();
    let report = gacha::sync(app.state(), Game::StarRail, false, |cutoffs| async move {
        assert_eq!(cutoffs.five_stars[UID]["11"], "100");
        assert_eq!(cutoffs.records[UID]["11"], "900");
        let entries = [five_star(200, "11", "黄泉", 55, true)];
        Ok(GachaFetch::FiveStars(five_stars(0, &entries)))
    })
    .await
    .unwrap();
    let report = json!(report);
    assert_eq!(report["added"], 1);
    assert_eq!(report["total"], 70 + 55 + 7, "包括以前同步的五星");

    // 没有新的五星时，已垫的抽数仍然更新。
    save_five_stars(&app, i64::MAX, &five_stars(12, &[]));
    let overview = app.ok("get_gacha_summary", json!({ "game": "starrail" }));
    assert_eq!(overview["pools"][0]["current_pity"], 12);
    assert_eq!(overview["pools"][0]["five_star_count"], 2);

    let app = prepared();
    let report = gacha::sync(app.state(), Game::StarRail, true, |cutoffs| async move {
        assert_eq!(cutoffs, GachaCutoffs::default(), "补全历史时不应有截止点");
        let entries = [
            five_star(100, "11", "改名", 1, false),
            five_star(50, "11", "布洛妮娅", 80, false),
        ];
        Ok(GachaFetch::FiveStars(five_stars(50, &entries)))
    })
    .await
    .unwrap();
    assert_eq!(json!(report)["added"], 1);
    let overview = app.ok("get_gacha_summary", json!({ "game": "starrail" }));
    let pulls = &overview["pools"][0]["five_stars"];
    assert_eq!(pulls[0]["name"], "流萤", "已有的五星保持不变");
    assert_eq!(pulls[0]["is_guaranteed"], true, "补上更早的五星后随之更正");
}

/// 展示最近同步的一种数据，另一种原样保留，不会混在一起统计。
#[tokio::test]
async fn starrail_shows_the_latest_source_and_keeps_the_other() {
    let app = TestApp::new();
    let summary = || {
        let overview = app.ok("get_gacha_summary", json!({ "game": "starrail" }));
        let pool = overview["pools"][0].clone();
        (
            pool["total_pulls"].as_u64().unwrap(),
            pool["five_stars"][0]["name"].clone(),
            overview["last_synced_at"].as_i64().unwrap(),
        )
    };
    let entries = [five_star(100, "11", "流萤", 70, true)];
    save_five_stars(&app, 1, &five_stars(23, &entries));
    assert_eq!(summary(), (93, json!("流萤"), 1));

    // 米游社不可用、改读游戏缓存成功：保存为逐条的记录。
    let report = gacha::sync(app.state(), Game::StarRail, false, |_| async {
        let records = gacha_records(&[(1, "杂物", "3"), (2, "黄泉", "5")]);
        let records = records.into_iter().map(|record| GachaRecord {
            game: Game::StarRail,
            gacha_type: "11".to_owned(),
            pool_key: "11".to_owned(),
            ..record
        });
        fetched(GachaSource::Cache, Some(UID), records.collect())
    })
    .await
    .unwrap();
    let report = json!(report);
    assert_eq!(report["source"], "cache");
    assert_eq!((&report["added"], &report["total"]), (&json!(2), &json!(2)));
    let synced_at = report["synced_at"].as_i64().unwrap();
    assert_eq!(summary(), (2, json!("黄泉"), synced_at));

    save_five_stars(&app, synced_at + 1, &five_stars(24, &[]));
    assert_eq!(summary(), (94, json!("流萤"), synced_at + 1));
    let (records, five_stars) = app
        .state()
        .with_db(|db| {
            Ok::<_, hoyo_box_core::db::DbError>((
                db.gacha_records(Game::StarRail, UID)?.len(),
                db.five_stars(Game::StarRail, UID)?.1.len(),
            ))
        })
        .unwrap();
    assert_eq!((records, five_stars), (2, 1), "两种数据都没有丢失");
}

/// 登录凭证不可用时改读游戏缓存；缓存同样不可用时说明两方面的原因。以下情况都在联网之前返回。
#[test]
fn starrail_falls_back_to_the_game_cache_without_leaking_credentials() {
    let failure = |app: &TestApp, mode: &str| {
        let args = json!({ "game": "starrail", "mode": mode });
        let err = app.invoke("sync_gacha", args).unwrap_err();
        for secret in ["SECRET", "game-logs", UID] {
            assert!(!err.to_string().contains(secret), "{err}");
        }
        let code = err["code"].as_str().unwrap().to_owned();
        (code, err["message"].as_str().unwrap().to_owned())
    };
    let no_cache = "没有找到星穹铁道的游戏缓存";

    // 没有登录，以及登录的账号没有绑定星铁角色。
    for (app, code, reason) in [
        (TestApp::new(), "NOT_LOGGED_IN", "尚未扫码登录"),
        (
            TestApp::new().log_in(),
            "NO_GAME_ROLE",
            "没有绑定这个游戏角色",
        ),
    ] {
        assert_eq!(failure(&app, "stoken").0, code);
        let (code, message) = failure(&app, "auto");
        assert_eq!(code, "GAME_CACHE_NOT_FOUND");
        assert!(message.contains(reason), "{message}");
        assert!(message.contains(no_cache), "{message}");
        assert!(failure(&app, "cache").1.starts_with(no_cache));
    }

    // `.env` 中的 Cookie 不完整。它没有 stoken，但问题只在于缺少 cookie_token。
    let app = TestApp::new();
    let env = format!("MYS_COOKIE='account_id=1; other=SECRET-value'\nSTARRAIL_UID={UID}");
    fs::write(app.root.join(".env"), env).unwrap();
    assert_eq!(failure(&app, "stoken").0, "INVALID_COOKIE");
    let (code, message) = failure(&app, "auto");
    assert_eq!(code, "INVALID_COOKIE", "补全 Cookie 就能解决");
    assert!(message.contains(no_cache), "{message}");

    // 失败不会进入冷却，也不会留下任何数据。
    let overview = app.ok("get_gacha_summary", json!({ "game": "starrail" }));
    assert_eq!(overview["cooldown_secs"], 0);
    assert_eq!(overview["last_synced_at"], Value::Null);
}

#[tokio::test]
async fn five_star_summary_stays_available_after_logout() {
    let app = TestApp::new().log_in();
    let entries = [five_star(1, "11", "流萤", 70, true)];
    let report = gacha::sync(app.state(), Game::StarRail, false, |_| async move {
        Ok(GachaFetch::FiveStars(five_stars(3, &entries)))
    })
    .await
    .unwrap();
    let before = app.ok("get_gacha_summary", json!({ "game": "starrail" }));
    app.ok("logout", json!({}));
    let after = app.ok("get_gacha_summary", json!({ "game": "starrail" }));
    assert_eq!(after["uid"], UID);
    assert_eq!(after["pools"], before["pools"]);
    assert_eq!(after["pools"][0]["total_pulls"], 73);
    for output in [json!(report), before, after] {
        let output = output.to_string();
        for secret in ["SECRET", "e_hkrpg_token", "cookie"] {
            assert!(!output.contains(secret), "{output}");
        }
    }
}

/// 原神的五星，每项是 `(名称, 类型)`，由旧到新。
fn save_genshin_five_stars(app: &TestApp, items: &[(&str, &str)]) {
    let records: Vec<_> = (1..)
        .zip(items)
        .map(|(id, (name, item_type))| GachaRecord {
            item_type: (*item_type).to_owned(),
            ..gacha_records(&[(id, name, "5")]).remove(0)
        })
        .collect();
    app.state()
        .with_db(|db| db.upsert_gacha_records(Game::Genshin, UID, 1, &records))
        .unwrap();
}

#[test]
fn weapons_in_the_gacha_history_find_their_icons_by_name() {
    const GAME: Game = Game::Genshin;
    let app = TestApp::new();
    // 芙宁娜装备着静水流涌之辉（11513）。
    app.state()
        .with_db(|db| db.record(snapshot(UID, 1000, 2)))
        .unwrap();
    app.register_icons(GAME, &[("天空之翼", 2109), ("芙宁娜", 1)]);
    save_genshin_five_stars(
        &app,
        &[
            ("芙宁娜", "角色"),
            ("静水流涌之辉", "武器"),
            ("天空之翼", "武器"),
            ("风鹰剑", "武器"),
        ],
    );
    let expected = |equipped: u32| {
        [
            json!(["芙宁娜", FURINA, null]),
            json!(["静水流涌之辉", null, equipped]),
            json!(["天空之翼", null, 2109]),
            json!(["风鹰剑", null, null]),
        ]
    };
    assert_eq!(app.pull_ids(GAME, "301"), expected(11_513));

    // 装备着的武器还没有图片时，使用已登记的图标；下载之后以它为准。
    app.register_icons(GAME, &[("静水流涌之辉", 2200)]);
    app.put_item_icon(GAME, 2200);
    assert_eq!(app.pull_ids(GAME, "301"), expected(2200));
    app.put_item_icon(GAME, 11_513);
    assert_eq!(app.pull_ids(GAME, "301"), expected(11_513));

    // 只有本地确实没有图片的五星武器才需要查找图鉴。
    let missing = icons::missing_genshin_weapons(app.state()).unwrap();
    assert!(missing.iter().eq(["天空之翼", "风鹰剑"]), "{missing:?}");
}

/// 图标登记之后，武器即使不再装备也能找到。图片都已在本地，因此不会联网。
#[tokio::test]
async fn weapon_icons_survive_being_unequipped() {
    const GAME: Game = Game::Genshin;
    let app = TestApp::new();
    let equipped = snapshot(UID, 1000, 2);
    app.state()
        .with_db(|db| db.record(equipped.clone()))
        .unwrap();
    save_genshin_five_stars(&app, &[("静水流涌之辉", "武器")]);

    // 图片下载失败时不登记。
    let registered = || app.state().with_db(|db| db.item_icon_ids(GAME)).unwrap();
    icons::cache_box_icons(app.state(), GAME).await;
    assert!(registered().is_empty());

    app.put_item_icon(GAME, 11_513);
    icons::cache_gacha_icons(app.state(), GAME, Vec::new()).await;
    assert_eq!(registered()["静水流涌之辉"], 11_513);

    let mut unequipped = equipped;
    unequipped.fetched_at = 2000;
    for character in unequipped.characters.values_mut() {
        character.weapon_info = None;
        character.build_hash = "unequipped".to_owned();
    }
    app.state().with_db(|db| db.record(unequipped)).unwrap();
    assert_eq!(
        app.pull_ids(GAME, "301"),
        [json!(["静水流涌之辉", null, 11_513])]
    );
}

/// 星铁的图标随五星一起返回：保存光锥与还不在快照中的角色，已有头像的角色不重复保存。
#[tokio::test]
async fn starrail_icons_returned_with_the_five_stars_are_cached() {
    const GAME: Game = Game::StarRail;
    let app = TestApp::new();
    let mut roster = snapshot(UID, 1000, 2);
    roster.game = GAME;
    for character in roster.characters.values_mut() {
        character.name = "流萤".to_owned();
        character.weapon_info = None;
    }
    app.state().with_db(|db| db.record(roster)).unwrap();

    let entries = [
        five_star(1, "11", "流萤", 70, true),
        five_star(2, "11", "黄泉", 70, true),
        five_star(3, "12", "梦应归于何处", 60, true),
        five_star(4, "12", "如泥酣眠", 60, false),
    ];
    let item = |item_id, name: &str| ItemIcon {
        item_id,
        name: name.to_owned(),
        // 图片都已在本地；即使程序有误，也不会联网。
        icon: "http://127.0.0.1:1/icon.png".to_owned(),
    };
    let fetched = FetchedFiveStars {
        items: vec![
            item(1310, "流萤"),
            item(1308, "黄泉"),
            item(23_025, "梦应归于何处"),
        ],
        ..five_stars(3, &entries)
    };
    let items = fetched.items.clone();
    for item in &items {
        app.put_item_icon(GAME, item.item_id);
    }
    let report = gacha::sync(app.state(), GAME, false, |_| async move {
        Ok(GachaFetch::FiveStars(fetched))
    })
    .await
    .unwrap();
    let report = json!(report);
    assert_eq!(report["added"], 4);
    assert!(
        !report.to_string().contains("icon"),
        "不返回给前端：{report}"
    );

    icons::cache_gacha_icons(app.state(), GAME, items).await;
    let registered = app.state().with_db(|db| db.item_icon_ids(GAME)).unwrap();
    assert_eq!(registered.len(), 2, "{registered:?}");
    assert_eq!(
        app.pull_ids(GAME, "11"),
        [json!(["流萤", FURINA, null]), json!(["黄泉", null, 1308])]
    );
    assert_eq!(
        app.pull_ids(GAME, "12"),
        [
            json!(["梦应归于何处", null, 23_025]),
            json!(["如泥酣眠", null, null])
        ]
    );
}

/// `all` 中各游戏的失败记录在各自的结果里，不会使整条命令失败。
#[test]
fn syncing_all_reports_each_game_separately() {
    let app = TestApp::new();
    let reports = app.ok("sync_game", json!({ "game": "all" }));
    for (report, game) in reports.as_array().unwrap().iter().zip(Game::ALL) {
        assert_eq!(report["game"], json!(game));
        assert_eq!(report["status"], "failed");
        assert_eq!(report["error"]["code"], "NOT_LOGGED_IN");
    }
    assert_eq!(reports.as_array().unwrap().len(), 2);
}

/// 数据库打不开时程序仍可使用，也不会白白向米游社发出请求；修复后无需重启。
#[tokio::test]
async fn unusable_database_is_reported_and_recoverable() {
    let app = TestApp::new();
    let path = app.root.join("data/tracker.db");
    fs::write(
        &path,
        "这不是数据库文件，只是一段足够长的普通文本。".repeat(50),
    )
    .unwrap();
    assert_eq!(app.error_code("get_status", json!({})), "DATABASE_ERROR");
    assert_eq!(app.ok("get_auth_status", json!({}))["logged_in"], false);
    let err = sync(app.state(), Game::Genshin, async {
        panic!("数据库不可用时不应拉取")
    })
    .await
    .unwrap_err();
    assert_eq!(err.code(), "DATABASE_ERROR");

    fs::remove_file(&path).unwrap();
    let status = app.ok("get_status", json!({}));
    assert_eq!(status["db"]["snapshots"], 0);
    assert_eq!(status["genshin"]["cooldown_secs"], 0);
}

#[test]
fn game_switch_ipc_routes_queries_and_respects_selection_locks() {
    let app = TestApp::new().log_in();
    let mut file: Value = serde_json::from_slice(&fs::read(app.credentials()).unwrap()).unwrap();
    let other_uid = "100000009";
    let mut other = file["mhy_accounts"][0].clone();
    other["uid"] = json!("2");
    other["game_roles"][0]["game_uid"] = json!(other_uid);
    file["mhy_accounts"].as_array_mut().unwrap().push(other);
    fs::write(app.credentials(), file.to_string()).unwrap();
    app.state().with_db(|db| db.record(snapshot(other_uid, 1234, 0))).unwrap();

    let args = json!({"game":"genshin", "uid":"2"});
    let list = || app.ok("list_accounts", json!({}));
    assert_eq!(list()["active_by_game"], json!({"genshin":"1", "starrail":"1"}));
    assert_eq!(app.error_code("switch_account", json!({"game":"all","uid":"2"})), "INVALID_GAME");
    {
        let _sync = app.state().selection.try_read().unwrap();
        assert_eq!(app.error_code("switch_account", args.clone()), "ACCOUNT_BUSY");
    }
    app.ok("switch_account", args);
    let split = json!({"genshin":"2", "starrail":"1"});
    assert_eq!(list()["active_uid"], "1");
    assert_eq!(list()["active_by_game"], split);
    let status = app.ok("get_status", json!({}));
    assert_eq!(status["auth"]["active_by_game"], split);
    assert_eq!(status["auth"]["genshin"]["game_uid"], other_uid);
    assert_eq!(status["genshin"]["last_synced_at"], 1234);
    for cmd in ["get_box", "get_gacha_summary"] {
        assert_eq!(app.ok(cmd, json!({"game":"genshin"}))["uid"], other_uid);
    }
    fs::write(app.root.join(".env"), "MYS_COOKIE=ltoken=manual").unwrap();
    assert_eq!(app.error_code("switch_account", json!({"uid":"1"})), "COOKIE_OVERRIDE");
    assert_eq!(list()["active_by_game"], split);
    fs::remove_file(app.root.join(".env")).unwrap();
    app.ok("switch_account", json!({"uid":"1"}));
    assert_eq!(list()["active_by_game"], json!({"genshin":"1", "starrail":"1"}));
    app.ok("switch_account", json!({"uid":"2", "game":"starrail"}));
    app.ok("remove_account", json!({"uid":"2"}));
    assert_eq!(list()["active_by_game"]["starrail"], "1");
    app.ok("logout", json!({}));
    assert_eq!(list()["active_by_game"], json!({}));
}

#[test]
fn split_accounts_use_independent_cooldowns_for_both_sync_commands() {
    let app = TestApp::new();
    // 两个测试账号均无角色，即使冷却失效也不会发起网络请求。
    let file = json!({"active_uid":"1", "mhy_accounts":[{"uid":"1"}, {"uid":"2"}]});
    fs::write(app.credentials(), file.to_string()).unwrap();
    app.ok("switch_account", json!({"uid":"2", "game":"starrail"}));
    for (game, uid) in [(Game::Genshin, "1"), (Game::StarRail, "2")] {
        for channel in [&app.state().cooldown, &app.state().gacha_cooldown] {
            channel.acquire(game, uid).unwrap().start_cooldown();
        }
        let overview = app.ok("get_gacha_summary", json!({"game":game}));
        assert!(overview["cooldown_secs"].as_u64().unwrap() > 0);
        assert_eq!(app.error_code("sync_gacha", json!({"game":game})), "SYNC_COOLDOWN");
    }
    let reports = app.ok("sync_game", json!({"game":"all"}));
    assert_eq!(reports[0]["error"]["code"], "SYNC_COOLDOWN");
    assert_eq!(reports[1]["error"]["code"], "SYNC_COOLDOWN");
}

#[test]
fn account_management_ipc_is_redacted_and_scopes_cooldowns() {
    let app = TestApp::new().log_in();
    let mut file: Value = serde_json::from_slice(&fs::read(app.credentials()).unwrap()).unwrap();
    let mut other = file["mhy_accounts"][0].clone();
    other["uid"] = json!("2");
    other["game_roles"] = json!([]);
    file["mhy_accounts"].as_array_mut().unwrap().push(other);
    fs::write(app.credentials(), file.to_string()).unwrap();
    for channel in [&app.state().cooldown, &app.state().gacha_cooldown] {
        channel.acquire(Game::Genshin, "1").unwrap().start_cooldown();
    }
    app.ok("set_account_note", json!({"uid":"2", "note":"小号"}));
    let list = app.ok("list_accounts", json!({}));
    assert!(!list.to_string().contains("SECRET"));
    assert_eq!(list["accounts"][1]["note"], "小号");
    assert_eq!(list["active_uid"], "1");
    let auth = app.state().auth_status().unwrap();
    app.state().remember_gacha_uid(&auth, Game::StarRail, UID.to_owned());
    let star_uid = || app.ok("get_gacha_summary", json!({"game":"starrail"}))["uid"].clone();
    assert_eq!(star_uid(), UID);
    app.ok("switch_account", json!({"uid":"2"}));
    assert_eq!(star_uid(), Value::Null);
    assert_eq!(app.ok("get_status", json!({}))["genshin"]["cooldown_secs"], 0);
    assert_eq!(app.ok("get_gacha_summary", json!({"game":"genshin"}))["cooldown_secs"], 0);
    app.ok("remove_account", json!({"uid":"2"}));
    assert_eq!(star_uid(), UID);
    assert_eq!(app.ok("list_accounts", json!({}))["active_uid"], "1");
    assert!(app.ok("get_status", json!({}))["genshin"]["cooldown_secs"].as_u64().unwrap() > 0);
    assert!(app.ok("get_gacha_summary", json!({"game":"genshin"}))["cooldown_secs"].as_u64().unwrap() > 0);
    assert_eq!(app.invoke("switch_account", json!({"uid":"2"})).unwrap_err()["code"], "ACCOUNT_NOT_FOUND");
}

#[test]
fn update_preferences_are_optional_and_saved_independently() {
    let app = TestApp::new();
    let read = || app.ok("get_settings", json!({}));
    assert_eq!(read()["check_update_on_startup"], false);
    assert_eq!(read()["update_mirror"], "");
    app.ok("set_update_preferences", json!({"check_update_on_startup":true}));
    app.ok("set_update_preferences", json!({"update_mirror":" https://mirror.example "}));
    app.ok("set_close_behavior", json!({"behavior":"tray"}));
    assert_eq!(read()["check_update_on_startup"], true);
    let startup = app.ok("get_settings", json!({"includeStats":false}));
    assert_eq!(startup["check_update_on_startup"], true);
    assert!(startup["images"].is_null());
    assert_eq!(read()["update_mirror"], "https://mirror.example");
    assert_eq!(read()["close_behavior"], "tray");
    let invalid = app.invoke("set_update_preferences", json!({"update_mirror":"https://user@host"})).unwrap_err();
    assert_eq!(invalid["code"], "UPDATE_ERROR");
    assert!(!invalid.to_string().contains("user@host"));
    let saved = AppState::isolated(&app.root).unwrap();
    assert_eq!(saved.settings.update_mirror(), "https://mirror.example");
    let path = app.root.join("data/settings.json");
    let prefs: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(prefs["check_update_on_startup"], true);
    fs::write(path, r#"{"close_behavior":"tray"}"#).unwrap();
    let old = AppState::isolated(&app.root).unwrap();
    assert_eq!(old.settings.close_behavior(), crate::settings::CloseBehavior::Tray);
    assert_eq!(old.settings.update_mirror(), "");
}

#[test]
fn development_cannot_install() {
    let app = TestApp::new();
    let error = app.invoke("install_update", json!({"version":"1.0.0"})).unwrap_err();
    assert_eq!(error["code"], "UPDATE_ERROR");
    assert!(error["message"].as_str().unwrap().contains("开发态"));
}

#[test]
fn settings_round_trip_and_corruption_fallback() {
    let app = TestApp::new();
    let load = || AppState::isolated(&app.root).unwrap().settings.close_behavior();
    use crate::settings::CloseBehavior;
    assert_eq!(load(), CloseBehavior::Exit);
    app.ok("set_close_behavior", json!({"behavior":"tray"}));
    assert_eq!(load(), CloseBehavior::Tray);
    assert_eq!(app.ok("get_settings", json!({}))["close_behavior"], "tray");
    assert_eq!(TestApp::new().state().settings.close_behavior(), CloseBehavior::Exit);
    app.ok("set_close_behavior", json!({"behavior":"exit"}));
    assert_eq!(load(), CloseBehavior::Exit);
    for bad in ["{", r#"{"close_behavior":"unknown"}"#] {
        fs::write(app.root.join("data/settings.json"), bad).unwrap();
        assert_eq!(load(), CloseBehavior::Exit);
    }
}

#[test]
fn cache_cleanup_only_removes_known_image_files() {
    let app = TestApp::new().log_in();
    let data = app.root.join("data");
    let keep = ["tracker.db", "tracker.db-wal", "avatars/genshin/mine.png", "avatars/genshin/1.txt", "avatars/other/1.png", "1.png"];
    let images = ["avatars/genshin/1.png", "avatars/starrail/items/2.png"];
    for file in keep.into_iter().chain(images) {
        let path = data.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"test").unwrap();
    }
    let stats = app.ok("get_settings", json!({}));
    assert_eq!(stats["images"], json!({"files":2, "bytes":8}));
    assert_eq!(stats["database"], json!({"files":2, "bytes":8}));
    assert_eq!(app.ok("clear_image_cache", json!({"path":data})), 2);
    assert_eq!(app.ok("clear_image_cache", json!({})), 0);
    for file in keep {assert_eq!(fs::read(data.join(file)).unwrap(), b"test");}
    for file in images {assert!(!data.join(file).exists());}
    assert_eq!(app.ok("list_accounts", json!({}))["active_uid"], "1");
}

#[test]
fn image_ipc_rejects_bad_requests_before_dialog_or_clipboard() {
    let app = TestApp::new();
    for (cmd, game, expected) in [
        ("save_box_image", None, "INVALID_GAME"),
        ("save_box_image", Some("other"), "INVALID_GAME"),
        ("save_box_image", Some("genshin"), "INVALID_PNG"),
        ("copy_box_image", None, "INVALID_PNG"),
    ] {
        let Err(error) = app.invoke_body(cmd, InvokeBody::Raw(b"fake".to_vec()), game) else {
            panic!("无效图片应在调用系统服务之前被拒绝");
        };
        assert_eq!(error["code"], expected);
    }
    assert_eq!(app.error_code("copy_box_image", json!({})), "INVALID_PNG");
}
