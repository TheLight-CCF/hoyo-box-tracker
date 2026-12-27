//! 仅操作启动时确定的目录。统计和清理共用缓存文件筛选规则。

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};

use hoyo_box_core::{avatars::DEFAULT_AVATAR_DIR, db::DEFAULT_DB_PATH, models::Game, paths::RunMode};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::{
    error::{CommandError, CommandResult},
    state::{AppState, lock},
};

const CONFIG: &str = "data/settings.json";

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum CloseBehavior {
    #[default]
    Exit,
    Tray,
}

#[derive(Default, Deserialize, Serialize)]
struct Preferences {
    close_behavior: CloseBehavior,
}

pub struct Settings {
    root: PathBuf,
    mode: RunMode,
    preferences: Mutex<Preferences>,
}

impl Settings {
    pub fn new(root: &Path, mode: RunMode) -> Self {
        let preferences = fs::read(root.join(CONFIG)).ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        Self {
            root: root.to_owned(),
            mode,
            preferences: Mutex::new(preferences),
        }
    }

    pub fn close_behavior(&self) -> CloseBehavior {
        lock(&self.preferences).close_behavior
    }

    fn save(&self, close_behavior: CloseBehavior) -> io::Result<()> {
        let mut current = lock(&self.preferences);
        let next = Preferences { close_behavior };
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
    close_behavior: CloseBehavior,
    database: Stats,
    images: Stats,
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
        scan_images(&folder, clear, &mut stats)?;
        let items = folder.join("items");
        if directory(&items)? {
            scan_images(&items, clear, &mut stats)?;
        }
    }
    Ok(stats)
}

fn scan_images(dir: &Path, clear: bool, stats: &mut Stats) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(id) = name.strip_suffix(".png").and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if name != format!("{id}.png") {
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
pub fn get_settings(state: State<'_, AppState>) -> CommandResult<SettingsView> {
    let settings = &state.settings;
    Ok(SettingsView {
        root: settings.root.clone(),
        mode: settings.mode,
        version: env!("CARGO_PKG_VERSION"),
        close_behavior: settings.close_behavior(),
        database: database_stats(&settings.root).map_err(CommandError::DataDirectory)?,
        images: images(&settings.root, false).map_err(CommandError::DataDirectory)?,
    })
}

#[tauri::command(async)]
pub fn set_close_behavior(state: State<'_, AppState>, behavior: CloseBehavior) -> CommandResult<()> {
    Ok(state.settings.save(behavior)?)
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
