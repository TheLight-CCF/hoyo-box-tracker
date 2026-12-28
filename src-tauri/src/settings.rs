//! 仅操作启动时确定的目录。统计和清理共用缓存文件筛选规则。

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};

use hoyo_box_core::{
    avatars::DEFAULT_AVATAR_DIR, db::DEFAULT_DB_PATH, fetcher::game_biz, models::Game, paths::RunMode,
};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::{
    error::{CommandError, CommandResult},
    state::{AppState, lock},
    updater,
};

const CONFIG: &str = "data/settings.json";

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum CloseBehavior {
    #[default]
    Exit,
    Tray,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Preferences {
    close_behavior: CloseBehavior,
    check_update_on_startup: bool,
    update_mirror: String,
    auto_checkin_on_startup: bool,
    #[serde(flatten)]
    schedule: CheckinSchedule,
    checkin_targets: Vec<CheckinTarget>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct CheckinSchedule {
    pub scheduled_checkin: bool,
    pub checkin_time: String,
}

impl Default for CheckinSchedule {
    fn default() -> Self {
        Self {
            scheduled_checkin: false,
            checkin_time: "08:00".into(),
        }
    }
}

fn parse_checkin_time(value: &str) -> Option<time::Time> {
    let (hour, minute) = value.split_once(':')?;
    if hour.len() != 2
        || minute.len() != 2
        || !hour.bytes().chain(minute.bytes()).all(|b| b.is_ascii_digit())
    {
        return None;
    }
    time::Time::from_hms(hour.parse().ok()?, minute.parse().ok()?, 0).ok()
}

/// 角色归属也参与匹配，不依赖当前选中的米游社账号。
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CheckinTarget {
    pub mhy_uid: String,
    pub game: Game,
    pub game_uid: String,
}

pub struct Settings {
    root: PathBuf,
    mode: RunMode,
    preferences: Mutex<Preferences>,
}

impl Settings {
    pub fn new(root: &Path, mode: RunMode) -> Self {
        let mut preferences: Preferences = fs::read(root.join(CONFIG)).ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        // 手工编辑的无效地址（可能包含凭证）也不能返回给前端。
        if updater::validate_mirror(&preferences.update_mirror).is_err() {
            preferences.update_mirror.clear();
        }
        if parse_checkin_time(&preferences.schedule.checkin_time).is_none() {
            preferences.schedule = CheckinSchedule::default();
        }
        Self {
            root: root.to_owned(),
            mode,
            preferences: Mutex::new(preferences),
        }
    }

    pub fn close_behavior(&self) -> CloseBehavior {
        lock(&self.preferences).close_behavior
    }

    pub fn mode(&self) -> RunMode {
        self.mode
    }

    pub fn update_mirror(&self) -> String {
        lock(&self.preferences).update_mirror.clone()
    }

    pub fn checkin_preferences(&self) -> (bool, Vec<CheckinTarget>) {
        let prefs = lock(&self.preferences);
        (prefs.auto_checkin_on_startup, prefs.checkin_targets.clone())
    }

    pub fn checkin_schedule(&self) -> CheckinSchedule {
        lock(&self.preferences).schedule.clone()
    }

    pub fn due_checkin_targets(&self, now: time::Time) -> Option<Vec<CheckinTarget>> {
        let prefs = lock(&self.preferences);
        if !prefs.schedule.scheduled_checkin
            || prefs.checkin_targets.is_empty()
            || now < parse_checkin_time(&prefs.schedule.checkin_time)?
        {
            return None;
        }
        Some(prefs.checkin_targets.clone())
    }

    pub fn forget_checkin_targets(&self, uid: Option<&str>) -> io::Result<()> {
        let remove = |target: &CheckinTarget| uid.is_none_or(|id| id == target.mhy_uid);
        if !lock(&self.preferences).checkin_targets.iter().any(remove) {
            return Ok(());
        }
        self.save(|prefs| prefs.checkin_targets.retain(|target| !remove(target)))
    }

    fn save(&self, edit: impl FnOnce(&mut Preferences)) -> io::Result<()> {
        let mut current = lock(&self.preferences);
        let mut next = current.clone();
        edit(&mut next);
        fs::create_dir_all(self.root.join("data"))?;
        let path = self.root.join(CONFIG);
        let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let mut file = fs::File::create_new(&temp)?;
        let result = (|| {
            serde_json::to_writer_pretty(&mut file, &next)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result?;
        *current = next;
        Ok(())
    }
}

#[derive(Default, Serialize)]
struct Stats {
    files: u64,
    bytes: u64,
}

#[derive(Serialize)]
pub struct SettingsView {
    root: PathBuf,
    mode: RunMode,
    version: &'static str,
    #[serde(flatten)]
    preferences: Preferences,
    default_update_mirror: &'static str,
    database: Option<Stats>,
    images: Option<Stats>,
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                // 包含目录联接在内的所有重解析点。
                if meta.file_attributes() & 0x400 != 0 {
                    return Ok(None);
                }
            }
            Ok(Some(meta))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn database_stats(root: &Path) -> io::Result<Stats> {
    let mut stats = Stats::default();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let path = root.join(format!("{DEFAULT_DB_PATH}{suffix}"));
        if let Some(meta) = metadata(&path)?.filter(|m| m.is_file()) {
            stats.files += 1;
            stats.bytes += meta.len();
        }
    }
    Ok(stats)
}

fn images(root: &Path, clear: bool) -> io::Result<Stats> {
    let mut stats = Stats::default();
    let directory = |p: &Path| metadata(p).map(|m| m.is_some_and(|m| m.is_dir()));
    let base = root.join(DEFAULT_AVATAR_DIR);
    if !directory(&root.join("data"))? || !directory(&base)? {
        return Ok(stats);
    }
    for game in Game::ALL {
        let folder = base.join(game.as_str());
        if !directory(&folder)? {
            continue;
        }
        scan_images(&folder, clear, &mut stats, false)?;
        for subdir in ["items", "checkin"] {
            let path = folder.join(subdir);
            if directory(&path)? {
                scan_images(&path, clear, &mut stats, subdir == "checkin")?;
            }
        }
    }
    Ok(stats)
}

fn scan_images(dir: &Path, clear: bool, stats: &mut Stats, checkin: bool) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(key) = name.strip_suffix(".png") else {
            continue;
        };
        let known = if checkin {
            key.len() == 64 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        } else {
            key.parse::<u32>().is_ok_and(|id| key == id.to_string())
        };
        if !known {
            continue;
        }
        if let Some(meta) = metadata(&path)?.filter(|m| m.is_file()) {
            if clear {
                fs::remove_file(path)?;
            }
            stats.files += 1;
            stats.bytes += meta.len();
        }
    }
    Ok(())
}

#[tauri::command(async)]
pub fn get_settings(
    state: State<'_, AppState>,
    include_stats: Option<bool>,
) -> CommandResult<SettingsView> {
    let settings = &state.settings;
    // 启动时只读取内存中的偏好，避免遍历整个图片缓存。
    let (database, images) = if include_stats.unwrap_or(true) {
        (
            Some(database_stats(&settings.root).map_err(CommandError::DataDirectory)?),
            Some(images(&settings.root, false).map_err(CommandError::DataDirectory)?),
        )
    } else {
        (None, None)
    };
    Ok(SettingsView {
        root: settings.root.clone(),
        mode: settings.mode,
        version: env!("CARGO_PKG_VERSION"),
        preferences: lock(&settings.preferences).clone(),
        default_update_mirror: updater::DEFAULT_UPDATE_MIRROR,
        database,
        images,
    })
}

#[tauri::command(async)]
pub fn set_close_behavior(state: State<'_, AppState>, behavior: CloseBehavior) -> CommandResult<()> {
    Ok(state.settings.save(|p| p.close_behavior = behavior)?)
}

#[tauri::command(async, rename_all = "snake_case")]
pub fn set_checkin_preferences(
    state: State<'_, AppState>,
    auto_checkin_on_startup: Option<bool>,
    scheduled_checkin: Option<bool>,
    checkin_time: Option<String>,
    checkin_targets: Option<Vec<CheckinTarget>>,
) -> CommandResult<()> {
    if checkin_time.as_deref().is_some_and(|value| parse_checkin_time(value).is_none()) {
        return Err(CommandError::InvalidCheckinTime);
    }
    let _selection = state.selection.try_read().map_err(|_| CommandError::AccountBusy)?;
    let mut valid = Vec::new();
    if let Some(targets) = &checkin_targets {
        let accounts = state.auth.store().list_accounts()?.accounts;
        for target in targets {
            if !valid.contains(target) && accounts.iter().any(|account| {
                account.uid == target.mhy_uid && account.game_roles.iter().any(|role| {
                    role.game_biz == game_biz(target.game) && role.game_uid == target.game_uid
                })
            }) {
                valid.push(target.clone());
            }
        }
    }
    Ok(state.settings.save(|prefs| {
        if let Some(enabled) = auto_checkin_on_startup {
            prefs.auto_checkin_on_startup = enabled;
        }
        if let Some(enabled) = scheduled_checkin {
            prefs.schedule.scheduled_checkin = enabled;
        }
        if let Some(value) = checkin_time {
            prefs.schedule.checkin_time = value;
        }
        if checkin_targets.is_some() {
            prefs.checkin_targets = valid;
        }
    })?)
}

#[tauri::command(async, rename_all = "snake_case")]
pub fn set_update_preferences(
    state: State<'_, AppState>,
    check_update_on_startup: Option<bool>,
    update_mirror: Option<String>,
) -> CommandResult<()> {
    let mirror = update_mirror.as_deref().map(str::trim);
    if let Some(value) = mirror {
        updater::validate_mirror(value)?;
    }
    Ok(state.settings.save(|p| {
        if let Some(enabled) = check_update_on_startup {
            p.check_update_on_startup = enabled;
        }
        if let Some(value) = mirror {
            p.update_mirror = value.to_owned();
        }
    })?)
}

#[tauri::command(async)]
pub fn clear_image_cache(state: State<'_, AppState>) -> CommandResult<u64> {
    Ok(images(&state.settings.root, true).map_err(CommandError::DataDirectory)?.files)
}

#[tauri::command(async)]
pub fn open_data_directory(state: State<'_, AppState>) -> CommandResult<()> {
    let root = &state.settings.root;
    fs::create_dir_all(root).map_err(CommandError::DataDirectory)?;
    let opener = if cfg!(windows) {
        "explorer.exe"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    Command::new(opener).arg(root).spawn().map_err(CommandError::DataDirectory)?;
    Ok(())
}
