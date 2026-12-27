//! 确定 `data/` 与 `.env` 存放在哪个目录。

use std::{
    env, io,
    path::{Path, PathBuf},
};

/// 便携版的标记文件。只要它与程序放在一起，数据就保存在程序旁边。
pub const PORTABLE_MARKER: &str = ".portable";

/// 安装版在 `%APPDATA%` 下使用的目录名。卸载程序也会用到，
/// 修改时须同步 `src-tauri/nsis/hooks.nsh`。
const APP_DATA_DIR: &str = "hoyo-box-tracker";

/// 当前程序的 `data/` 与 `.env` 所在的目录，规则见 [`app_location`]。
pub fn app_root() -> io::Result<PathBuf> {
    Ok(app_location()?.0)
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunMode {
    Portable,
    Development,
    Installed,
}

pub fn app_location() -> io::Result<(PathBuf, RunMode)> {
    let exe = env::current_exe()?;
    let app_data = env::var_os("APPDATA").map(PathBuf::from);
    resolve_location(exe.parent().unwrap_or(&exe), app_data.as_deref())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "找不到 %APPDATA% 目录"))
}

/// 按以下顺序确定目录，`exe_dir` 是程序所在的目录：
///
/// 1. 便携版（旁边有 [`PORTABLE_MARKER`]）：程序所在的目录，整个文件夹可以随意移动。
///    优先于源码目录，因此在项目中解压便携版试用时不会碰到开发数据。
/// 2. 从源码的 `target/` 中运行：项目根目录。既能与命令行示例共用数据，
///    也避免数据被 `cargo clean` 删除。
/// 3. 安装版：`%APPDATA%\hoyo-box-tracker`。安装目录可能没有写入权限，升级时也会被覆盖。
///
/// 只有安装版需要 `app_data`，此时它缺失或不是绝对路径则返回 `None`。
fn resolve_location(exe_dir: &Path, app_data: Option<&Path>) -> Option<(PathBuf, RunMode)> {
    if exe_dir.join(PORTABLE_MARKER).is_file() {
        return Some((exe_dir.to_owned(), RunMode::Portable));
    }
    if let Some(project) = project_root(exe_dir) {
        return Some((project.to_owned(), RunMode::Development));
    }
    app_data
        .filter(|dir| dir.is_absolute())
        .map(|dir| (dir.join(APP_DATA_DIR), RunMode::Installed))
}

fn project_root(exe_dir: &Path) -> Option<&Path> {
    exe_dir.ancestors().find_map(|dir| {
        if dir.file_name()? != "target" {
            return None;
        }
        let root = dir.parent()?;
        let file = std::fs::File::open(root.join("src-tauri/tauri.conf.json")).ok()?;
        #[derive(serde::Deserialize)]
        struct TauriConfig {
            identifier: String,
        }
        let config: TauriConfig = serde_json::from_reader(io::BufReader::new(file)).ok()?;
        (config.identifier == "local.hoyo-box-tracker").then_some(root)
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn resolve_root(exe_dir: &Path, app_data: Option<&Path>) -> Option<PathBuf> {
        resolve_location(exe_dir, app_data).map(|location| location.0)
    }

    /// 临时目录，测试结束后自动删除。
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let dir = env::temp_dir().join(format!("hoyo box paths {}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn dir(&self, name: &str) -> PathBuf {
            let dir = self.0.join(name);
            fs::create_dir_all(&dir).unwrap();
            dir
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn mark_portable(dir: &Path) {
        fs::write(dir.join(PORTABLE_MARKER), "").unwrap();
    }

    #[test]
    fn development_builds_use_the_project_root() {
        let project = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let temp = TempDir::new();
        for dir in ["target/debug", "target/release"] {
            let root = resolve_root(&project.join(dir), Some(&temp.0));
            assert_eq!(root.as_deref(), Some(project), "{dir}");
        }
    }

    #[test]
    fn portable_builds_keep_data_next_to_the_program() {
        let temp = TempDir::new();
        let exe_dir = temp.dir("portable");
        mark_portable(&exe_dir);
        for app_data in [Some(temp.0.as_path()), None] {
            assert_eq!(resolve_root(&exe_dir, app_data), Some(exe_dir.clone()));
        }
    }

    #[test]
    fn portable_marker_wins_over_an_enclosing_project() {
        let temp = TempDir::new();
        fs::write(
            temp.dir("src-tauri").join("tauri.conf.json"),
            r#"{"identifier":"local.hoyo-box-tracker"}"#,
        )
        .unwrap();
        let exe_dir = temp.dir("target/release/unpacked");
        assert_eq!(resolve_root(&exe_dir, None), Some(temp.0.clone()));

        mark_portable(&exe_dir);
        assert_eq!(resolve_root(&exe_dir, None), Some(exe_dir));
    }

    #[test]
    fn source_mode_requires_target_and_matching_identifier() {
        let temp = TempDir::new();
        let config = temp.dir("src-tauri").join("tauri.conf.json");
        let target = temp.dir("target/x86_64-pc-windows-msvc/debug");
        let fallback = Some(temp.0.join(APP_DATA_DIR));
        for invalid in ["{", "{}", r#"{"identifier":"local.other"}"#] {
            fs::write(&config, invalid).unwrap();
            assert_eq!(resolve_root(&target, Some(&temp.0)), fallback);
        }
        fs::write(config, r#"{"identifier":"local.hoyo-box-tracker"}"#).unwrap();
        assert_eq!(resolve_root(&target, None), Some(temp.0.clone()));
        for outside in [
            "dist-release/unpacked",
            "target-other/debug",
            "nested/target/debug",
        ] {
            assert_eq!(resolve_root(&temp.dir(outside), Some(&temp.0)), fallback);
        }
    }

    #[test]
    fn installed_builds_use_app_data() {
        let temp = TempDir::new();
        let exe_dir = temp.dir("Program Files/Hoyo Box Tracker");
        let app_data = temp.dir("Roaming");
        assert_eq!(
            resolve_root(&exe_dir, Some(&app_data)),
            Some(app_data.join("hoyo-box-tracker"))
        );
    }

    #[test]
    fn installed_builds_reject_an_unusable_app_data() {
        let temp = TempDir::new();
        for app_data in [None, Some(Path::new("")), Some(Path::new("Roaming"))] {
            assert_eq!(resolve_root(&temp.0, app_data), None, "{app_data:?}");
        }
    }
}
