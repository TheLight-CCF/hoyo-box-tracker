use hoyo_box_core::fetcher::{CheckinAward, CheckinHome, CheckinInfo, CheckinOutcome};
use sha2::{Digest, Sha256};

use super::*;
use crate::commands::checkin::{CheckinTasks, mock::Api, scheduled_tick};

const SECOND: &str = "500000002";
const THIRD: &str = "100000003";

fn setup() -> TestApp {
    let app = TestApp::new();
    let credentials = json!({
        "active_uid":"2",
        "mhy_accounts":[
            {"uid":"1","name":"甲","note":"主号","ltoken":"SECRET-1","game_roles":[
                {"game_biz":"hk4e_cn","region":"cn_gf01","game_uid":UID,"nickname":"荧","region_name":"天空岛"},
                {"game_biz":"hk4e_cn","region":"cn_qd01","game_uid":SECOND,"nickname":"空"},
                {"game_biz":"zzz_cn","game_uid":"ignored"}
            ]},
            {"uid":"2","name":"乙","ltoken":"SECRET-2","game_roles":[
                {"game_biz":"hkrpg_cn","region":"prod_gf_cn","game_uid":THIRD,"nickname":"星"}
            ]}
        ]
    });
    fs::write(app.credentials(), credentials.to_string()).unwrap();
    app
}

fn targets() -> [Value; 3] {
    [
        json!({"mhy_uid":"1","game":"genshin","game_uid":UID}),
        json!({"mhy_uid":"1","game":"genshin","game_uid":SECOND}),
        json!({"mhy_uid":"2","game":"starrail","game_uid":THIRD}),
    ]
}

fn api(app: &TestApp) -> &Api {
    &app.app.state::<CheckinTasks>().inner().api
}

fn overview(app: &TestApp) -> Value {
    app.ok("get_checkin_overview", json!({}))
}

fn tick(app: &TestApp, completed: &mut Option<time::Date>, hour: u8, minute: u8) -> Option<Value> {
    let date = api(app).today();
    let utc = date.with_hms(hour, minute, 0).unwrap().assume_utc() - time::Duration::hours(8);
    let tasks = app.app.state::<CheckinTasks>();
    let mut started = false;
    let result =
        tauri::async_runtime::block_on(scheduled_tick(app.state(), &tasks, utc, completed, || {
            started = true
        }));
    assert_eq!(started, result.is_some());
    result.map(|items| json!(items.unwrap()))
}

#[test]
fn schedule_defaults_off_validates_and_persists_beijing_time() {
    let app = setup();
    select(&app, &targets());
    let initial = overview(&app);
    assert_eq!(initial["scheduled_checkin"], false);
    assert_eq!(initial["checkin_time"], "08:00");
    assert!(tick(&app, &mut None, 23, 59).is_none());
    for bad in ["", "24:00", "09:60", "1:00", "08:00:00", "+1:00"] {
        assert_eq!(
            app.error_code(
                "set_checkin_preferences",
                json!({
                    "scheduled_checkin":true, "checkin_time":bad
                })
            ),
            "INVALID_CHECKIN_TIME"
        );
    }
    assert_eq!(overview(&app)["scheduled_checkin"], false);
    app.ok(
        "set_checkin_preferences",
        json!({"scheduled_checkin":true, "checkin_time":"23:59"}),
    );
    let saved = AppState::isolated(&app.root)
        .unwrap()
        .settings
        .checkin_schedule();
    assert!(saved.scheduled_checkin);
    assert_eq!(saved.checkin_time, "23:59");
    assert!(tick(&app, &mut None, 23, 58).is_none());
    app.ok(
        "set_checkin_preferences",
        json!({"scheduled_checkin":false}),
    );
    assert!(tick(&app, &mut None, 23, 59).is_none());
    assert_eq!(overview(&app)["checkin_time"], "23:59");
    assert!(api(&app).calls.lock().unwrap().is_empty());
}

#[test]
fn startup_before_schedule_only_leaves_newly_selected_roles_due() {
    let app = setup();
    let api = api(&app);
    let [one, two, _] = targets();
    select(&app, std::slice::from_ref(&one));
    app.ok(
        "set_checkin_preferences",
        json!({"scheduled_checkin": true}),
    );
    api.infos
        .lock()
        .unwrap()
        .push_back(Ok(info(&app, false, 0)));
    api.signs
        .lock()
        .unwrap()
        .push_back(Err(FetchError::VerificationRequired {
            retcode: 0,
            message: "risk".into(),
        }));
    let startup = app.ok("run_checkin", json!({"startup_only": true}));
    assert_eq!(startup[0]["code"], "VERIFICATION_REQUIRED");
    select(&app, &[one, two]);
    api.infos.lock().unwrap().push_back(Ok(info(&app, true, 1)));
    let scheduled = tick(&app, &mut None, 8, 0).unwrap();
    assert_eq!(scheduled.as_array().unwrap().len(), 1);
    assert_eq!(scheduled[0]["game_uid"], SECOND);
    assert_eq!(scheduled[0]["status"], "already_signed");
}

#[test]
fn scheduled_catchup_defers_when_busy_and_shares_startup_risk_guard() {
    let app = setup();
    let api = api(&app);
    let [one, _, three] = targets();
    let mut completed = None;
    app.ok(
        "set_checkin_preferences",
        json!({
            "checkin_targets":[one,three], "scheduled_checkin":true, "checkin_time":"07:15"
        }),
    );
    assert!(tick(&app, &mut completed, 7, 14).is_none());
    let tasks = app.app.state::<CheckinTasks>();
    let guard = tasks.gate.try_lock().unwrap();
    assert!(tick(&app, &mut completed, 7, 15).is_none());
    drop(guard);
    api.infos
        .lock()
        .unwrap()
        .extend([Ok(info(&app, false, 2)), Ok(info(&app, false, 1))]);
    api.signs.lock().unwrap().extend([
        Err(FetchError::VerificationRequired {
            retcode: 0,
            message: "risk".into(),
        }),
        Ok(CheckinOutcome::Signed),
    ]);
    let report = tick(&app, &mut completed, 18, 30).unwrap();
    assert_eq!(report.as_array().unwrap().len(), 2);
    assert_eq!(report[0]["code"], "VERIFICATION_REQUIRED");
    assert_eq!(report[1]["mhy_uid"], "2");
    assert_eq!(report[1]["status"], "signed");
    assert!(tick(&app, &mut completed, 18, 31).is_none());
    app.state().close_db();
    app.ok(
        "set_checkin_preferences",
        json!({"auto_checkin_on_startup":true}),
    );
    assert_eq!(
        app.ok("run_checkin", json!({"startup_only":true})),
        json!([])
    );
    assert_eq!(tick(&app, &mut None, 21, 0), Some(json!([])));

    let tomorrow = api.today().next_day().unwrap();
    *api.date.lock().unwrap() = Some(tomorrow);
    app.ok("set_checkin_preferences", json!({"checkin_time":"00:00"}));
    api.infos
        .lock()
        .unwrap()
        .extend([Ok(info(&app, true, 1)), Ok(info(&app, true, 1))]);
    assert_eq!(
        tick(&app, &mut completed, 0, 0)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(completed, Some(tomorrow));
    assert_eq!(
        api.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.starts_with("sign "))
            .count(),
        2
    );
}

fn info(app: &TestApp, signed: bool, total: u32) -> CheckinInfo {
    CheckinInfo {
        today: overview(app)["today"].as_str().unwrap().into(),
        is_sign: signed,
        total_sign_day: total,
        sign_cnt_missed: 1,
    }
}

fn select(app: &TestApp, targets: &[Value]) {
    app.ok(
        "set_checkin_preferences",
        json!({
            "auto_checkin_on_startup":true, "checkin_targets":targets
        }),
    );
}

#[test]
fn offline_overview_and_preferences_follow_all_bound_accounts() {
    let app = setup();
    let initial = overview(&app);
    assert_eq!(initial["auto_checkin_on_startup"], false);
    assert_eq!(initial["roles"].as_array().unwrap().len(), 3);
    assert_eq!(initial["awards"], json!({}));
    let [one, two, three] = targets();
    let unknown = json!({"mhy_uid":"2","game":"genshin","game_uid":UID});
    select(
        &app,
        &[one.clone(), one.clone(), three.clone(), unknown.clone()],
    );
    let view = overview(&app);
    assert!(!view.to_string().contains("SECRET"));
    assert_eq!(view["auto_checkin_on_startup"], true);
    for (i, target) in targets().iter().enumerate() {
        let row = &view["roles"][i];
        for key in ["game", "game_uid", "mhy_uid"] {
            assert_eq!(row[key], target[key]);
        }
        assert_eq!(row["selected"], *target != two);
        assert!(row["status"].is_null());
    }
    let first = &view["roles"][0];
    assert_eq!(first["account_name"], "甲");
    assert_eq!(first["account_note"], "主号");
    assert_eq!(first["nickname"], "荧");
    assert_eq!(first["region_name"], "天空岛");
    assert_eq!(view["roles"][1]["region"], "cn_qd01");
    assert_eq!(view["roles"][2]["nickname"], "星");
    assert_eq!(
        app.error_code("run_checkin", json!({"target":unknown})),
        "INVALID_CHECKIN_TARGET"
    );
    assert!(api(&app).calls.lock().unwrap().is_empty());

    app.ok(
        "set_checkin_preferences",
        json!({"auto_checkin_on_startup":false}),
    );
    let saved = || {
        AppState::isolated(&app.root)
            .unwrap()
            .settings
            .checkin_preferences()
    };
    let (enabled, checked) = saved();
    assert!(!enabled);
    assert_eq!(json!(checked), json!([one, three]));
    app.ok("remove_account", json!({"uid":"1"}));
    assert_eq!(json!(saved().1), json!([three]));
    app.ok("logout", json!({}));
    assert!(saved().1.is_empty());
    assert_eq!(overview(&app)["roles"], json!([]));

    fs::write(
        app.root.join("data/settings.json"),
        r#"{"close_behavior":"tray","check_update_on_startup":true}"#,
    )
    .unwrap();
    let old = AppState::isolated(&app.root).unwrap();
    assert_eq!(
        old.settings.close_behavior(),
        crate::settings::CloseBehavior::Tray
    );
    assert_eq!(old.settings.checkin_preferences(), (false, vec![]));
}

#[test]
fn refresh_and_sign_share_one_nonblocking_lock() {
    let app = setup();
    let tasks = app.app.state::<CheckinTasks>();
    let _guard = tasks.gate.try_lock().unwrap();
    for cmd in ["run_checkin", "refresh_checkin_status"] {
        assert_eq!(app.error_code(cmd, json!({})), "CHECKIN_BUSY");
    }
    assert_eq!(overview(&app)["roles"].as_array().unwrap().len(), 3);
    assert!(api(&app).calls.lock().unwrap().is_empty());
}

#[test]
fn refresh_reuses_monthly_awards_and_only_queries_info() {
    let app = setup();
    let api = api(&app);
    let month = overview(&app)["year_month"].as_str().unwrap()[5..]
        .parse()
        .unwrap();
    for name in ["原石", "星琼"] {
        let awards = (1..=3)
            .map(|cnt| CheckinAward {
                name: name.into(),
                cnt,
                icon: String::new(),
            })
            .collect();
        api.homes
            .lock()
            .unwrap()
            .push_back(Ok(CheckinHome { month, awards }));
    }
    for _ in 0..2 {
        api.infos.lock().unwrap().extend([
            Ok(info(&app, true, 2)),
            Ok(info(&app, false, 2)),
            Ok(info(&app, false, 0)),
        ]);
        let report = app.ok("refresh_checkin_status", json!({}));
        assert_eq!(report["award_errors"], json!({}));
        assert_eq!(report["results"].as_array().unwrap().len(), 3);
        let view = overview(&app);
        assert_eq!(view["awards"]["genshin"].as_array().unwrap().len(), 3);
        assert_eq!(view["roles"][0]["today_award"]["cnt"], 2);
        assert_eq!(view["roles"][1]["today_award"]["cnt"], 3);
        assert_eq!(view["roles"][2]["today_award"]["name"], "星琼");
        assert_eq!(view["roles"][2]["status"]["sign_cnt_missed"], 1);
    }
    let calls = api.calls.lock().unwrap();
    assert_eq!(*api.icons.lock().unwrap(), Game::ALL.repeat(2));
    assert_eq!(&calls[..2], ["home genshin", "home starrail"]);
    let round = [
        "info cn_gf01 100000001",
        "间隔",
        "info cn_qd01 500000002",
        "间隔",
        "info prod_gf_cn 100000003",
    ];
    assert_eq!(&calls[2..], round.repeat(2));
}

#[test]
fn same_game_uid_never_shares_status_or_startup_attempts_across_accounts() {
    let app = TestApp::new();
    let accounts = ["1", "2"].map(|uid| {
        json!({
            "uid": uid, "ltoken": format!("test-{uid}"),
            "game_roles":[{"game_biz":"hk4e_cn","region":"cn_gf01","game_uid":UID}]
        })
    });
    fs::write(
        app.credentials(),
        json!({"active_uid":"2","mhy_accounts":accounts}).to_string(),
    )
    .unwrap();
    let [one, two] =
        ["1", "2"].map(|mhy_uid| json!({"mhy_uid":mhy_uid,"game":"genshin","game_uid":UID}));
    select(&app, std::slice::from_ref(&one));
    let settings = app.ok("get_settings", json!({"includeStats":false}));
    assert_eq!(settings["checkin_targets"], json!([one]));
    assert_eq!(settings["auto_checkin_on_startup"], true);
    let api = api(&app);
    let startup = || app.ok("run_checkin", json!({"target":null,"startup_only":true}));
    api.infos.lock().unwrap().push_back(Ok(info(&app, true, 8)));
    assert_eq!(startup()[0]["mhy_uid"], "1");
    assert!(overview(&app)["roles"][1]["status"].is_null());
    select(&app, &[one, two]);
    api.infos
        .lock()
        .unwrap()
        .push_back(Ok(info(&app, false, 0)));
    api.signs
        .lock()
        .unwrap()
        .push_back(Ok(CheckinOutcome::Signed));
    assert_eq!(startup()[0]["mhy_uid"], "2");
    let view = overview(&app);
    assert_eq!(view["roles"][0]["status"]["total_sign_day"], 8);
    assert_eq!(view["roles"][1]["status"]["total_sign_day"], 1);
    assert_eq!(startup(), json!([]));
    assert_eq!(
        *api.calls.lock().unwrap(),
        [
            "设备 1",
            "info cn_gf01 100000001",
            "设备 2",
            "info cn_gf01 100000001",
            "sign 100000001"
        ]
    );
}

#[test]
fn new_year_uses_new_calendar_and_never_signs_against_stale_info() {
    let app = TestApp::new().log_in();
    let api = api(&app);
    let calendar = |month, name: &str| {
        Ok(CheckinHome {
            month,
            awards: vec![CheckinAward {
                name: name.into(),
                cnt: 1,
                icon: "mock://icon".into(),
            }],
        })
    };
    api.homes
        .lock()
        .unwrap()
        .extend([calendar(12, "旧"), calendar(1, "新")]);
    let stale = info(&app, false, 0);
    api.infos.lock().unwrap().push_back(Ok(info(&app, true, 1)));
    app.ok("refresh_checkin_status", json!({}));
    assert_eq!(overview(&app)["roles"][0]["today_award"]["name"], "旧");
    app.state().close_db();
    *api.date.lock().unwrap() =
        Some(time::Date::from_calendar_date(2027, time::Month::January, 1).unwrap());
    let view = overview(&app);
    assert_eq!(view["year_month"], "2027-01");
    assert_eq!(view["awards"], json!({}));
    assert!(view["roles"][0]["today_award"].is_null());
    api.infos.lock().unwrap().push_back(Ok(stale));
    let result = app.ok(
        "run_checkin",
        json!({"target":targets()[0], "startup_only":false}),
    );
    assert_eq!(result[0]["code"], "INVALID_RESPONSE");
    assert_eq!(overview(&app)["roles"][0]["status"]["is_sign"], true);
    for _ in 0..2 {
        api.infos
            .lock()
            .unwrap()
            .push_back(Ok(info(&app, false, 0)));
        app.ok("refresh_checkin_status", json!({}));
        assert_eq!(overview(&app)["roles"][0]["today_award"]["name"], "新");
    }
    assert_eq!(
        api.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.starts_with("home"))
            .count(),
        2
    );
}

#[test]
fn failed_calendar_is_not_retried_even_after_reopening_the_database() {
    let app = TestApp::new().log_in();
    let api = api(&app);
    api.homes
        .lock()
        .unwrap()
        .push_back(Err(FetchError::Network("SECRET".into())));
    for _ in 0..2 {
        api.infos
            .lock()
            .unwrap()
            .push_back(Ok(info(&app, false, 1)));
        let report = app.ok("refresh_checkin_status", json!({}));
        assert!(report["award_errors"]["genshin"].is_string());
        assert!(!report.to_string().contains("SECRET"));
        assert_eq!(report["results"][0]["status"], "refreshed");
        assert_eq!(overview(&app)["awards"], json!({}));
        assert_eq!(overview(&app)["award_errors"], report["award_errors"]);
        app.state().close_db();
    }
    assert_eq!(
        *api.calls.lock().unwrap(),
        [
            "home genshin",
            "info cn_gf01 100000001",
            "info cn_gf01 100000001"
        ]
    );
}

#[test]
fn verification_during_info_blocks_startup_until_tomorrow_and_refresh_can_confirm_completion() {
    let app = TestApp::new().log_in();
    select(&app, &targets()[..1]);
    let api = api(&app);
    api.homes.lock().unwrap().push_back(Ok(CheckinHome {
        month: 11,
        awards: vec![CheckinAward {
            name: "上月".into(),
            cnt: 1,
            icon: String::new(),
        }],
    }));
    api.infos.lock().unwrap().extend([
        Err(FetchError::VerificationRequired {
            retcode: 1034,
            message: "SECRET".into(),
        }),
        Ok(info(&app, false, 0)),
        Ok(info(&app, true, 1)),
    ]);
    let refresh = || app.ok("refresh_checkin_status", json!({}));
    let report = refresh();
    assert_eq!(report["results"][0]["code"], "VERIFICATION_REQUIRED");
    assert!(report["award_errors"]["genshin"].is_string());
    assert_eq!(overview(&app)["awards"], json!({}));
    app.state().close_db();
    assert_eq!(
        app.ok("run_checkin", json!({"startup_only":true, "target":null})),
        json!([])
    );
    refresh();
    let view = overview(&app);
    assert_eq!(view["roles"][0]["status"]["error_day"], view["today"]);
    assert!(
        view["roles"][0]["status"]["last_result"]
            .as_str()
            .unwrap()
            .contains("人机验证")
    );
    refresh();
    let view = overview(&app);
    assert!(view["roles"][0]["status"]["error_day"].is_null());
    assert_eq!(view["roles"][0]["status"]["is_sign"], true);
    assert_eq!(
        *api.calls.lock().unwrap(),
        [
            "home genshin",
            "info cn_gf01 100000001",
            "info cn_gf01 100000001",
            "info cn_gf01 100000001"
        ]
    );
}

#[test]
fn skips_signed_and_continues_after_verification_without_retry() {
    let app = setup();
    let api = api(&app);
    select(&app, &targets());
    api.infos.lock().unwrap().extend([
        Ok(info(&app, true, 4)),
        Ok(info(&app, false, 2)),
        Ok(info(&app, false, 0)),
    ]);
    api.signs.lock().unwrap().extend([
        Err(FetchError::VerificationRequired {
            retcode: 0,
            message: "SECRET".into(),
        }),
        Ok(CheckinOutcome::Signed),
    ]);
    let results = app.ok("run_checkin", json!({}));
    assert_eq!(results[0]["status"], "already_signed");
    assert_eq!(results[1]["code"], "VERIFICATION_REQUIRED");
    assert_eq!(results[2]["status"], "signed");
    assert!(!results.to_string().contains("SECRET"));
    let view = overview(&app);
    assert!(!view.to_string().contains("SECRET"));
    assert_eq!(view["roles"][0]["status"]["total_sign_day"], 4);
    let rejected = &view["roles"][1]["status"];
    assert_eq!(rejected["is_sign"], false);
    assert_eq!(rejected["total_sign_day"], 2);
    assert!(
        rejected["last_result"]
            .as_str()
            .unwrap()
            .contains("人机验证")
    );
    assert_eq!(view["roles"][2]["status"]["total_sign_day"], 1);
    assert_eq!(view["roles"][2]["status"]["is_sign"], true);
    app.state().close_db();
    assert_eq!(
        app.ok("run_checkin", json!({"startup_only":true,"target":null})),
        json!([])
    );
    assert_eq!(
        *api.calls.lock().unwrap(),
        [
            "设备 1",
            "info cn_gf01 100000001",
            "间隔",
            "设备 1",
            "info cn_qd01 500000002",
            "sign 500000002",
            "间隔",
            "设备 2",
            "info prod_gf_cn 100000003",
            "sign 100000003"
        ]
    );
}

#[test]
fn startup_respects_switch_selection_and_server_day_while_manual_accepts_one() {
    let app = setup();
    let api = api(&app);
    let [one, two, three] = targets();
    let startup = || app.ok("run_checkin", json!({"startup_only":true}));
    app.ok(
        "set_checkin_preferences",
        json!({"checkin_targets":[one,three]}),
    );
    assert_eq!(startup(), json!([]));
    app.ok(
        "set_checkin_preferences",
        json!({"auto_checkin_on_startup":true}),
    );
    assert_eq!(
        app.ok("run_checkin", json!({"startup_only":true,"target":two})),
        json!([])
    );
    assert!(api.calls.lock().unwrap().is_empty());
    api.infos
        .lock()
        .unwrap()
        .extend([Ok(info(&app, true, 1)), Ok(info(&app, false, 0))]);
    api.signs
        .lock()
        .unwrap()
        .push_back(Ok(CheckinOutcome::AlreadySigned));
    assert_eq!(startup().as_array().unwrap().len(), 2);
    let before = api.calls.lock().unwrap().len();
    assert_eq!(startup(), json!([]));
    assert_eq!(api.calls.lock().unwrap().len(), before);

    *api.date.lock().unwrap() =
        Some(time::Date::from_calendar_date(2027, time::Month::January, 1).unwrap());
    api.infos
        .lock()
        .unwrap()
        .extend([Ok(info(&app, true, 1)), Ok(info(&app, true, 1))]);
    assert_eq!(startup().as_array().unwrap().len(), 2);
    api.infos
        .lock()
        .unwrap()
        .push_back(Err(FetchError::LoginExpired {
            retcode: -100,
            message: "SECRET".into(),
        }));
    let manual = app.ok("run_checkin", json!({"target":two}));
    assert_eq!(manual.as_array().unwrap().len(), 1);
    assert_eq!(manual[0]["code"], "LOGIN_EXPIRED");
    assert!(
        overview(&app)["roles"][1]["status"]["last_result"]
            .as_str()
            .unwrap()
            .contains("扫码登录")
    );
}

#[test]
fn award_icon_ipc_is_local_and_cache_cleanup_recognizes_only_digest_names() {
    let app = TestApp::new();
    let icon = "offline://reward";
    let read = || {
        let args = json!({"game":"genshin", "icon":icon});
        let InvokeResponseBody::Raw(bytes) =
            app.invoke_raw("get_checkin_award_icon", args).unwrap()
        else {
            panic!("应当返回二进制数据")
        };
        bytes
    };
    assert!(read().is_empty());
    let dir = app.root.join("data/avatars/genshin/checkin");
    fs::create_dir_all(&dir).unwrap();
    let png = b"\x89PNG\r\n\x1a\nimage";
    fs::write(
        dir.join(format!("{}.png", hex::encode(Sha256::digest(icon)))),
        png,
    )
    .unwrap();
    fs::write(dir.join("1.png"), png).unwrap();
    assert_eq!(read(), png);
    assert_eq!(app.ok("clear_image_cache", json!({})), 1);
    assert!(read().is_empty());
    assert!(dir.join("1.png").is_file());
}
