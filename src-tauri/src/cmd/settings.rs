//! Settings commands: read, save, and the single-field setters (setup flow, language toggle,
//! customization selections). All writes go through `Settings::update`, which serializes them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config::{self, Settings};
use crate::install;
use crate::launch;
use crate::steaminf;
use crate::views::{CmdError, GameDirStatus, LaunchFlagView, SettingsView};

fn settings_view(s: Settings) -> SettingsView {
    let has_token = s.token().is_some();
    SettingsView {
        source_repo: s.source_repo,
        game_dir: s.game_dir.map(|p| p.display().to_string()).unwrap_or_default(),
        has_token,
        language: s.language,
        launch_extra: s.launch_extra,
        renderer: s.renderer,
        animations: s.animations,
        launch_flags: launch::LAUNCH_FLAGS
            .iter()
            .map(|f| LaunchFlagView {
                id: f.id.to_string(),
                args: f.args.join(" "),
                enabled: launch::flag_enabled(&s.launch_flags, f.id),
            })
            .collect(),
        selections: serde_json::to_value(&s.selections).unwrap_or_default(),
    }
}

#[tauri::command]
pub async fn get_settings() -> SettingsView {
    tauri::async_runtime::spawn_blocking(|| settings_view(Settings::load()))
        .await
        .unwrap_or_else(|_| settings_view(Settings::default()))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn save_settings(
    source_repo: String,
    game_dir: String,
    token: String,
    clear_token: bool,
    language: Option<String>,
    launch_extra: String,
    renderer: String,
    launch_flags: BTreeMap<String, bool>,
) -> Result<(), CmdError> {
    tauri::async_runtime::spawn_blocking(move || -> Result<(), CmdError> {
        if !game_dir.trim().is_empty() {
            install::require_usable(Path::new(&game_dir))?;
        }
        Settings::update(move |s| {
            s.source_repo = if source_repo.trim().is_empty() {
                config::DEFAULT_REPO.to_string()
            } else {
                source_repo
            };
            s.game_dir =
                if game_dir.trim().is_empty() { None } else { Some(PathBuf::from(game_dir)) };
            let _ = (&token, clear_token);
            s.language = language;
            s.launch_extra = launch_extra;
            s.renderer = if renderer == "dx9" { renderer } else { "dx11".to_string() };
            for f in launch::LAUNCH_FLAGS {
                if let Some(&on) = launch_flags.get(f.id) {
                    s.launch_flags.insert(f.id.to_string(), on);
                }
            }
        })
        .map_err(CmdError::from)
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub async fn set_game_dir(path: String) -> Result<(), CmdError> {
    tauri::async_runtime::spawn_blocking(move || -> Result<(), CmdError> {
        if !path.trim().is_empty() {
            install::require_usable(Path::new(&path))?;
        }
        Settings::update(move |s| {
            s.game_dir = if path.trim().is_empty() { None } else { Some(PathBuf::from(path)) };
        })
        .map_err(CmdError::from)
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub async fn set_language(language: Option<String>) -> Result<(), CmdError> {
    tauri::async_runtime::spawn_blocking(move || {
        Settings::update(move |s| s.language = language).map_err(CmdError::from)
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub async fn set_animations(on: bool) -> Result<(), CmdError> {
    tauri::async_runtime::spawn_blocking(move || {
        Settings::update(move |s| s.animations = on).map_err(CmdError::from)
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub async fn set_selection(id: String, value: serde_json::Value) -> Result<(), CmdError> {
    tauri::async_runtime::spawn_blocking(move || {
        Settings::update(move |s| {
            s.selections.insert(id, value);
        })
        .map_err(CmdError::from)
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub async fn game_dir_status() -> Result<GameDirStatus, CmdError> {
    tauri::async_runtime::spawn_blocking(|| {
        #[cfg(debug_assertions)]
        if std::env::var_os("PHOENIX_FORCE_SETUP").is_some_and(|v| v != "0") {
            return Ok(GameDirStatus {
                dir: String::new(),
                configured: false,
                client_version: None,
                usable: true,
                missing: false,
            });
        }
        let mut s = Settings::load();
        if s.configured_game_missing() {
            if let Ok(beside) = config::exe_dir() {
                if install::game_present(&beside) && install::path_usable(&beside) {
                    Settings::update(|s| s.game_dir = Some(beside.clone()))
                        .map_err(CmdError::from)?;
                    s.game_dir = Some(beside);
                }
            }
        }
        let missing = s.configured_game_missing();
        let configured = s.game_dir.is_some();
        let dir = s.resolve_game_dir().map_err(CmdError::from)?;
        Ok(GameDirStatus {
            configured,
            usable: install::path_usable(&dir),
            missing,
            client_version: steaminf::client_version(&dir),
            dir: dir.display().to_string(),
        })
    })
    .await
    .map_err(CmdError::task)?
}
