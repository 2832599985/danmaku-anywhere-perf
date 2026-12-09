//! Files handed to the exe on its command line — Explorer's 「打开方式」 /
//! file association passes `"<exe>" "<path>"`.
//!
//! - First instance: the paths are parked in [`LaunchFiles`] and the page takes
//!   them once it is ready (`launch_files_take`); emitting at setup time would
//!   fire before the page has a listener.
//! - Already running: the single-instance plugin hands the second launch's
//!   argv to [`forward`], which emits `open-files` to the live window and
//!   brings it to the front instead of opening a second player.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tauri::{AppHandle, Emitter, Manager};

#[derive(Default)]
pub struct LaunchFiles(Mutex<Vec<String>>);

impl LaunchFiles {
    pub fn new(paths: Vec<String>) -> Self {
        Self(Mutex::new(paths))
    }
}

/// Existing files among `args` (argv without the exe), resolved against `cwd`.
/// Recognizes positional paths as well as `--video`/`--danmaku` (`=path` or
/// space-separated), ignoring other flags and anything that is not a file.
pub fn files_from_args<I: IntoIterator<Item = String>>(args: I, cwd: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let candidate = if arg == "--video" || arg == "--danmaku" {
            iter.next()
        } else if let Some(val) = arg
            .strip_prefix("--video=")
            .or_else(|| arg.strip_prefix("--danmaku="))
        {
            Some(val.to_string())
        } else if arg.starts_with('-') {
            None
        } else {
            Some(arg)
        };
        let Some(raw) = candidate else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path = PathBuf::from(trimmed);
        let resolved = if path.is_absolute() {
            path
        } else {
            cwd.join(path)
        };
        if resolved.is_file() {
            out.push(resolved.to_string_lossy().into_owned());
        }
    }
    out
}

/// The first instance's command-line files; empty on every later call.
#[tauri::command]
pub fn launch_files_take(state: tauri::State<'_, LaunchFiles>) -> Vec<String> {
    std::mem::take(&mut *state.0.lock().unwrap_or_else(|e| e.into_inner()))
}

/// A second launch while running: open its files here and surface the window.
pub fn forward(app: &AppHandle, argv: Vec<String>, cwd: String) {
    let cwd_path = Path::new(&cwd);
    let args: Vec<String> = argv.into_iter().skip(1).collect();
    let parsed = crate::types::parse_launch_args(args.iter().cloned(), cwd_path);
    if parsed.muted {
        if let Some(engine) = app.try_state::<crate::SharedEngine>() {
            let _ = engine.set_muted(true);
        }
    }
    let files = files_from_args(args, cwd_path);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    if !files.is_empty() {
        let _ = app.emit_to("main", "open-files", files);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_existing_files_and_drops_flags_and_missing() {
        let dir = std::env::temp_dir().join("danmaku-launch-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("ep1.mkv");
        let danmaku = dir.join("第01集 魔法使.xml");
        std::fs::write(&file, b"x").unwrap();
        std::fs::write(&danmaku, b"<i/>").unwrap();

        let got = files_from_args(
            [
                "--flag".to_string(),
                "--muted".to_string(),
                "--video=ep1.mkv".to_string(),
                "--danmaku".to_string(),
                "第01集 魔法使.xml".to_string(),
                file.to_string_lossy().into_owned(),
                "missing.mkv".to_string(),
                dir.to_string_lossy().into_owned(),
            ],
            &dir,
        );
        assert_eq!(got.len(), 3);
        assert!(got[0].ends_with("ep1.mkv"));
        assert!(got[1].ends_with("第01集 魔法使.xml"));
        assert!(got[2].ends_with("ep1.mkv"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
