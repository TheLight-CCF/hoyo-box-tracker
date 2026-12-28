//! 每日签到。只处理凭证库中真实绑定的角色，不使用当前账号选择或环境变量覆盖。

use std::collections::BTreeMap;

use hoyo_box_core::{
    auth::AuthError,
    config::AppConfig,
    db::{CheckinStatus, DbError},
    fetcher::{CheckinAward, CheckinHome, CheckinInfo, CheckinOutcome, FetchError, game_biz},
    models::Game,
};
use serde::Serialize;
use tauri::{Emitter, Manager, State, async_runtime::Mutex, ipc::Response};
use time::{Date, OffsetDateTime};

use crate::{
    error::{CommandError, CommandResult},
    settings::{CheckinSchedule, CheckinTarget},
    state::AppState,
};

#[cfg(test)]
pub(super) mod mock;
#[cfg(test)]
use mock::Api;

/// 手动操作、启动签到与定时任务共用一把锁。
#[derive(Default)]
pub(super) struct CheckinTasks {
    pub(super) gate: Mutex<()>,
    pub(super) api: Api,
}

#[derive(Serialize)]
struct Role {
    #[serde(flatten)]
    target: CheckinTarget,
    account_name: String,
    account_note: String,
    nickname: String,
    region: String,
    region_name: String,
    selected: bool,
    status: Option<CheckinStatus>,
    today_award: Option<CheckinAward>,
}

#[derive(Serialize)]
pub(super) struct Overview {
    #[serde(flatten)]
    schedule: CheckinSchedule,
    auto_checkin_on_startup: bool,
    today: String,
    year_month: String,
    roles: Vec<Role>,
    awards: BTreeMap<&'static str, Vec<CheckinAward>>,
    award_errors: BTreeMap<&'static str, &'static str>,
}

const AWARD_ERROR: &str = "本月签到奖励获取失败，本月内不再重复请求，角色状态仍可刷新";
const VERIFICATION: &str = "需要人机验证，请前往米游社 App 手动签到";

fn year_month(date: Date) -> String {
    format!("{:04}-{:02}", date.year(), u8::from(date.month()))
}

fn roles(state: &AppState, targets: &[CheckinTarget]) -> CommandResult<Vec<Role>> {
    let mut roles = Vec::new();
    for account in state.auth.store().list_accounts()?.accounts {
        for role in account.game_roles {
            let Some(game) = Game::ALL
                .into_iter()
                .find(|&g| game_biz(g) == role.game_biz)
            else {
                continue;
            };
            let target = CheckinTarget {
                mhy_uid: account.uid.clone(),
                game,
                game_uid: role.game_uid,
            };
            if target.mhy_uid.is_empty()
                || target.game_uid.is_empty()
                || role.region.is_empty()
                || roles.iter().any(|r: &Role| r.target == target)
            {
                continue;
            }
            roles.push(Role {
                selected: targets.contains(&target),
                target,
                account_name: account.name.clone(),
                account_note: account.note.clone(),
                nickname: role.nickname,
                region: role.region,
                region_name: role.region_name,
                status: None,
                today_award: None,
            });
        }
    }
    Ok(roles)
}

/// 已签到展示刚领到的奖励，未签到展示下一次可领的奖励。不能把上月累计天数带到本月。
fn reward<'a>(
    info: &CheckinInfo,
    day: &str,
    awards: &'a [CheckinAward],
) -> Option<&'a CheckinAward> {
    if info.today != day {
        return None;
    }
    let index = if info.is_sign {
        info.total_sign_day.checked_sub(1)?
    } else {
        info.total_sign_day
    };
    awards.get(index as usize)
}

#[tauri::command(async)]
pub(super) fn get_checkin_overview(
    state: State<'_, AppState>,
    tasks: State<'_, CheckinTasks>,
) -> CommandResult<Overview> {
    let (auto_checkin_on_startup, targets) = state.settings.checkin_preferences();
    let mut roles = roles(&state, &targets)?;
    let date = tasks.api.today();
    let today = date.to_string();
    let year_month = year_month(date);
    state.with_db(|db| {
        let mut awards = BTreeMap::new();
        let mut award_errors = BTreeMap::new();
        for game in Game::ALL {
            if let Some(list) = db.checkin_awards(game, &year_month)? {
                if list.is_empty() {
                    award_errors.insert(game.as_str(), AWARD_ERROR);
                } else {
                    awards.insert(game.as_str(), list);
                }
            }
        }
        for role in &mut roles {
            let game = role.target.game;
            role.status = db.checkin_status(game, &role.target.game_uid, &role.target.mhy_uid)?;
            if let (Some(status), Some(list)) = (&role.status, awards.get(game.as_str())) {
                role.today_award = reward(&status.info, &today, list).cloned();
            }
        }
        Ok(Overview {
            schedule: state.settings.checkin_schedule(),
            auto_checkin_on_startup,
            today,
            year_month,
            roles,
            awards,
            award_errors,
        })
    })
}

/// icon 只用于定位缓存文件，不能触发下载。
#[tauri::command(async)]
pub(super) fn get_checkin_award_icon(
    state: State<'_, AppState>,
    game: String,
    icon: String,
) -> CommandResult<Response> {
    let bytes = state
        .avatars
        .read_checkin_icon(super::parse_game(&game)?, &icon);
    Ok(Response::new(bytes.unwrap_or_default()))
}

#[derive(Clone, Serialize)]
pub(super) struct RoleResult {
    #[serde(flatten)]
    target: CheckinTarget,
    status: &'static str,
    message: &'static str,
    code: Option<&'static str>,
}

#[derive(Serialize)]
pub(super) struct RefreshResult {
    results: Vec<RoleResult>,
    award_errors: BTreeMap<&'static str, &'static str>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Refresh,
    Manual,
    Automatic(Date),
}

fn beijing(utc: OffsetDateTime) -> OffsetDateTime {
    utc + time::Duration::hours(8)
}

/// 用系统时间判断是否已到点。短暂休眠只控制检查频率，系统恢复后直接检查当天时间。
pub(crate) fn start_scheduler(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut completed = None;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            let result = scheduled_tick(
                &app.state::<AppState>(),
                &app.state::<CheckinTasks>(),
                OffsetDateTime::now_utc(),
                &mut completed,
                || {
                    let _ = app.emit_to("main", "checkin-started", ());
                },
            )
            .await;
            if let Some(result) = result {
                let payload = result.map_err(|err| {
                    tracing::warn!(code = err.code(), "定时签到失败");
                    "定时签到失败，请检查本地账号和签到状态"
                });
                let _ = app.emit_to("main", "checkin-finished", payload);
            }
        }
    });
}

pub(super) async fn scheduled_tick(
    state: &AppState,
    tasks: &CheckinTasks,
    utc: OffsetDateTime,
    completed: &mut Option<Date>,
    started: impl FnOnce(),
) -> Option<CommandResult<Vec<RoleResult>>> {
    let now = beijing(utc);
    if *completed == Some(now.date()) {
        return None;
    }
    // 占用时留待下一次检查，真正开始后由 SQLite 逐角色去重，跨进程重启仍有效。
    let _guard = tasks.gate.try_lock().ok()?;
    let _selection = state.selection.try_read().ok()?;
    let targets = state.settings.due_checkin_targets(now.time())?;
    *completed = Some(now.date());
    started();
    let mut selected = match roles(state, &targets) {
        Ok(roles) => roles,
        Err(err) => return Some(Err(err)),
    };
    selected.retain(|role| role.selected);
    Some(Ok(process(
        state,
        &tasks.api,
        selected,
        Action::Automatic(now.date()),
    )
    .await))
}

#[tauri::command]
pub(super) async fn refresh_checkin_status(
    state: State<'_, AppState>,
    tasks: State<'_, CheckinTasks>,
) -> CommandResult<RefreshResult> {
    let _guard = tasks
        .gate
        .try_lock()
        .map_err(|_| CommandError::CheckinBusy)?;
    let _selection = state.selection.read().await;
    let roles = roles(&state, &[])?;
    let mut award_errors = BTreeMap::new();
    for game in Game::ALL {
        if roles.iter().any(|r| r.target.game == game)
            && let Err(err) = refresh_awards(&state, &tasks.api, game).await
        {
            // 日历失败不影响查询各角色状态。
            tracing::warn!(game = game.as_str(), code = err.code(), "读取签到奖励失败");
            award_errors.insert(game.as_str(), AWARD_ERROR);
        }
    }
    let results = process(&state, &tasks.api, roles, Action::Refresh).await;
    Ok(RefreshResult {
        results,
        award_errors,
    })
}

async fn refresh_awards(state: &AppState, api: &Api, game: Game) -> CommandResult<()> {
    let date = api.today();
    let month = year_month(date);
    // 空数组表示当月已请求、尚无有效日历。先落盘，即使超时或中途退出也不会重复请求。
    let awards = if state.with_db(|db| db.begin_checkin_awards(game, &month))? {
        let home = api.home(game).await.map_err(AuthError::from)?;
        if home.month != u8::from(date.month()) || home.awards.is_empty() {
            return Err(AuthError::Api(FetchError::InvalidResponse(
                "签到奖励月份不符或为空".into(),
            ))
            .into());
        }
        state.with_db(|db| db.upsert_checkin_awards(game, &month, &home.awards))?;
        home.awards
    } else {
        state
            .with_db(|db| db.checkin_awards(game, &month))?
            .filter(|list| !list.is_empty())
            .ok_or_else(|| {
                AuthError::Api(FetchError::InvalidResponse("本月签到奖励获取失败".into()))
            })?
    };
    // 即使日历已缓存，也补齐被清理或上次未下载成功的图标。
    api.cache_icons(state, game, &awards).await;
    Ok(())
}

/// 手动指定一个角色时不要求勾选。启动任务始终受总开关和勾选范围限制。
#[tauri::command(rename_all = "snake_case")]
pub(super) async fn run_checkin(
    state: State<'_, AppState>,
    tasks: State<'_, CheckinTasks>,
    target: Option<CheckinTarget>,
    startup_only: Option<bool>,
) -> CommandResult<Vec<RoleResult>> {
    let _guard = tasks
        .gate
        .try_lock()
        .map_err(|_| CommandError::CheckinBusy)?;
    let _selection = state.selection.read().await;
    let startup = startup_only.unwrap_or(false);
    let (enabled, targets) = state.settings.checkin_preferences();
    if startup && !enabled {
        return Ok(Vec::new());
    }
    let mut roles = roles(&state, &targets)?;
    if let Some(target) = &target {
        roles.retain(|role| &role.target == target);
        if roles.is_empty() {
            return Err(CommandError::InvalidCheckinTarget);
        }
    }
    if startup || target.is_none() {
        roles.retain(|role| role.selected);
    }
    let action = if startup {
        Action::Automatic(tasks.api.today())
    } else {
        Action::Manual
    };
    Ok(process(&state, &tasks.api, roles, action).await)
}

async fn process(state: &AppState, api: &Api, roles: Vec<Role>, action: Action) -> Vec<RoleResult> {
    let mut results = Vec::new();
    let mut started = false;
    for role in roles {
        let target = &role.target;
        let date = api.today();
        if let Action::Automatic(expected) = action
            && date != expected
        {
            break;
        }
        let day = date.to_string();
        let previous = match state.with_db(|db| {
            let status = db.checkin_status(target.game, &target.game_uid, &target.mhy_uid)?;
            if matches!(action, Action::Automatic(_))
                && status
                    .as_ref()
                    .is_some_and(|s| s.info.is_sign && s.info.today == day)
            {
                return Ok::<_, DbError>(None);
            }
            if action != Action::Refresh {
                let first =
                    db.begin_checkin(target.game, &target.game_uid, &target.mhy_uid, &day)?;
                if matches!(action, Action::Automatic(_)) && !first {
                    return Ok(None);
                }
            }
            Ok(Some(status))
        }) {
            Ok(Some(status)) => status,
            Ok(None) => continue,
            Err(err) => {
                results.push(RoleResult {
                    target: role.target,
                    status: "failed",
                    message: "读写本地签到状态失败，已跳过此角色",
                    code: Some(err.code()),
                });
                continue;
            }
        };
        if started {
            api.interval().await;
        }
        started = true;
        let had_risk = previous.as_ref().is_some_and(|s| {
            s.error_day.as_ref() == Some(&day)
                && s.error_code.as_deref() == Some("VERIFICATION_REQUIRED")
        });
        let mut info = previous.map(|s| s.info);
        let outcome = process_role(state, api, &role, action, &day, &mut info).await;
        let (status, message, code) = match &outcome {
            Ok(Some(CheckinOutcome::Signed)) => ("signed", "签到成功", None),
            Ok(Some(CheckinOutcome::AlreadySigned)) => ("already_signed", "今日已签到", None),
            Ok(None) => ("refreshed", "签到状态已刷新", None),
            Err(err) => ("failed", failure_message(err), Some(err.code())),
        };
        // 刷新只能确认领取状态，仍未签到时保留当天的人机验证提示。
        let saved = match outcome {
            Err(CommandError::Db(err)) => Err(err),
            Ok(None) if had_risk && info.as_ref().is_some_and(|s| !s.is_sign) => save(
                state,
                target,
                info,
                VERIFICATION,
                Some((&day, "VERIFICATION_REQUIRED")),
            ),
            _ => save(
                state,
                target,
                info,
                message,
                code.map(|code| (day.as_str(), code)),
            ),
        };
        results.push(match saved {
            Ok(()) => RoleResult {
                target: role.target,
                status,
                message,
                code,
            },
            Err(err) => RoleResult {
                target: role.target,
                status: "failed",
                message: "签到状态未能保存，请先在米游社确认结果",
                code: Some(err.code()),
            },
        });
    }
    results
}

fn save(
    state: &AppState,
    target: &CheckinTarget,
    info: Option<CheckinInfo>,
    message: &str,
    error: Option<(&str, &str)>,
) -> Result<(), DbError> {
    let status = CheckinStatus {
        // 首次查询即失败时没有服务器日期，不能把未知状态当成当天的查询结果。
        info: info.unwrap_or_else(|| CheckinInfo {
            today: String::new(),
            is_sign: false,
            total_sign_day: 0,
            sign_cnt_missed: 0,
        }),
        last_checked_at: (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64,
        last_result: Some(message.into()),
        error_day: error.map(|(day, _)| day.to_owned()),
        error_code: error.map(|(_, code)| code.to_owned()),
    };
    state.with_db(|db| {
        // 即便仅查询 info 就触发验证，也不能在下次启动时自动重试。
        if let Some((day, "VERIFICATION_REQUIRED")) = error {
            db.begin_checkin(target.game, &target.game_uid, &target.mhy_uid, day)?;
        }
        db.upsert_checkin_status(target.game, &target.game_uid, &target.mhy_uid, &status)
    })
}

async fn process_role(
    state: &AppState,
    api: &Api,
    role: &Role,
    action: Action,
    day: &str,
    info: &mut Option<CheckinInfo>,
) -> CommandResult<Option<CheckinOutcome>> {
    let target = &role.target;
    let account = state
        .auth
        .store()
        .account(&target.mhy_uid)
        .map_err(AuthError::from)?
        .ok_or(AuthError::AccountNotFound)?;
    if !account.game_roles.iter().any(|bound| {
        bound.game_biz == game_biz(target.game)
            && bound.game_uid == target.game_uid
            && bound.region == role.region
    }) {
        return Err(CommandError::InvalidCheckinTarget);
    }
    let mut config = AppConfig {
        cookie: account.cookie(),
        device_account: Some(account.uid),
        device_id: None,
        device_fp: None,
        genshin_uid: None,
        starrail_uid: None,
        account: None,
    };
    if action != Action::Refresh {
        api.ensure_device(state, &mut config).await?;
    }
    let latest = api.info(&config, role).await.map_err(AuthError::from)?;
    if latest.today != day
        || api.today().to_string() != day
        || latest.total_sign_day > 31
        || (latest.is_sign && latest.total_sign_day == 0)
    {
        return Err(
            AuthError::Api(FetchError::InvalidResponse("签到日期或天数异常".into())).into(),
        );
    }
    let current = info.insert(latest);
    if action == Action::Refresh {
        return Ok(None);
    }
    if current.is_sign {
        return Ok(Some(CheckinOutcome::AlreadySigned));
    }
    // POST 之前先持久化查到的状态。即使签到失败，也保留本次查询的累计天数。
    save(state, target, Some(current.clone()), "今日尚未签到", None)?;
    let outcome = api.sign(&config, role).await.map_err(AuthError::from)?;
    // 包括 info 与 sign 之间在别处签到的 -5003。无需再发一次 info。
    current.is_sign = true;
    current.total_sign_day = current.total_sign_day.saturating_add(1);
    Ok(Some(outcome))
}

/// 只保存固定文案，不把服务端返回的正文或账号信息写到签到缓存。
fn failure_message(err: &CommandError) -> &'static str {
    match err.code() {
        "VERIFICATION_REQUIRED" => VERIFICATION,
        "LOGIN_EXPIRED" | "INVALID_COOKIE" => "登录已失效，请重新扫码登录",
        "DEVICE_FINGERPRINT" | "INVALID_DEVICE" => "设备指纹不可用，请重新扫码登录",
        "RATE_LIMITED" => "请求过于频繁，请稍后再试",
        "NETWORK_ERROR" | "HTTP_STATUS" => "无法连接米游社，请检查网络",
        "INVALID_RESPONSE" => "米游社返回的签到数据异常",
        "INVALID_UID" | "ACCOUNT_NOT_FOUND" | "INVALID_CHECKIN_TARGET" => {
            "角色或账号无效，请重新扫码登录"
        }
        "DATABASE_ERROR" | "DATABASE_CORRUPT" => "无法保存本地签到状态",
        _ => "米游社请求失败，请在 App 中查看签到状态",
    }
}

#[cfg(not(test))]
#[derive(Default)]
pub(super) struct Api;

#[cfg(not(test))]
impl Api {
    fn today(&self) -> Date {
        // 国服按北京时间换日，即使电脑设在其他时区也不受影响。
        beijing(OffsetDateTime::now_utc()).date()
    }

    async fn cache_icons(&self, state: &AppState, game: Game, awards: &[CheckinAward]) {
        state.avatars.cache_checkin_icons(game, awards).await;
    }

    async fn interval(&self) {
        let ms = rand::random_range(1500..=2500);
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }

    async fn ensure_device(
        &self,
        state: &AppState,
        config: &mut AppConfig,
    ) -> Result<(), AuthError> {
        state.auth.ensure_checkin_device(config).await
    }

    async fn home(&self, game: Game) -> Result<CheckinHome, FetchError> {
        hoyo_box_core::fetcher::CheckinClient::new(game)?
            .home()
            .await
    }

    async fn info(&self, config: &AppConfig, role: &Role) -> Result<CheckinInfo, FetchError> {
        hoyo_box_core::fetcher::CheckinClient::new(role.target.game)?
            .info(&config.cookie, &role.region, &role.target.game_uid)
            .await
    }

    async fn sign(&self, config: &AppConfig, role: &Role) -> Result<CheckinOutcome, FetchError> {
        let id = config
            .device_id
            .as_deref()
            .ok_or(FetchError::InvalidDevice("device_id"))?;
        let fp = config
            .device_fp
            .as_deref()
            .ok_or(FetchError::InvalidDevice("device_fp"))?;
        hoyo_box_core::fetcher::CheckinClient::new(role.target.game)?
            .sign(&config.cookie, &role.region, &role.target.game_uid, id, fp)
            .await
    }
}
