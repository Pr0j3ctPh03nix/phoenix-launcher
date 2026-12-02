use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::cmd::{emit_progress, AppState};
use crate::config::Settings;
use crate::install;
use crate::source::Wire;
use crate::trust::Payload;
use crate::views::{
    subdir_issue_key, CmdError, GameInstallView, GamePlanView, GameTargetView,
};

use super::manifests::{game_manifest, open_game};

#[tauri::command]
pub async fn game_target(base: String, sub: Option<String>) -> Result<GameTargetView, CmdError> {
    tauri::async_runtime::spawn_blocking(move || {
        let issue = sub.as_deref().and_then(install::subdir_issue);
        let (prefix, target) = install::target_of(&base, sub.as_deref());
        let target_path = PathBuf::from(&target);
        let bad_base = !install::path_usable(Path::new(&base));
        GameTargetView {
            prefix,
            path: (issue.is_none() && !bad_base).then_some(target),
            name_error: issue.map(subdir_issue_key),
            bad_base,
            default_name: install::GAME_SUBDIR.to_string(),
            occupied: install::game_started(&target_path),
            base_occupied: install::game_started(Path::new(&base)),
            foreign_entries: install::foreign_entry_count(&target_path),
        }
    })
    .await
    .map_err(CmdError::task)
}

#[tauri::command]
pub async fn game_plan(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    target: String,
) -> Result<GamePlanView, CmdError> {
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _op = st.begin_op("game plan")?;
        st.game_cancel.store(false, Ordering::Relaxed);
        let settings = Settings::load();
        let dir = PathBuf::from(target);
        install::require_usable(&dir).map_err(CmdError::from)?;
        let manifest = game_manifest(&settings).map_err(CmdError::from)?;
        let emit = emit_progress(&app);
        let statuses =
            install::base_plan(&dir, &manifest, Some(&emit), "plan", Some(&st.game_cancel))
                .map_err(CmdError::from)?;
        let (wire, disk, need, cached_bytes) =
            install::base_plan_costs(&dir, &manifest, &statuses).map_err(CmdError::from)?;
        Ok(GamePlanView {
            version: manifest.version,
            files: statuses.iter().filter(|s| s.action.writes()).count() as u32,
            total_files: statuses.len() as u32,
            bytes: wire,
            disk_bytes: disk,
            need_bytes: need,
            cached_bytes,
            free_bytes: install::free_space(&dir),
        })
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub async fn game_install(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    target: String,
) -> Result<GameInstallView, CmdError> {
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _op = st.begin_op("game download")?;
        st.game_cancel.store(false, Ordering::Relaxed);
        install::cancel_warm();
        let settings = Settings::load();
        let dir = PathBuf::from(&target);
        install::require_usable(&dir).map_err(CmdError::from)?;
        let (wire, manifest) = open_game(&settings)?;

        let emit = emit_progress(&app);
        let report = install::install_base(
            &dir,
            &wire,
            &manifest,
            Some(&emit),
            Some(&st.game_cancel),
            None,
        )
        .map_err(CmdError::from)?;
        crate::engine::ratchet_installed(&settings, Payload::Game, &manifest);

        Settings::update(|s| s.game_dir = Some(dir.clone())).map_err(CmdError::from)?;

        let settings = Settings::load();
        let shim = Wire::open(&settings, &settings.source_repo, Payload::Mod, None).and_then(
            |wire| {
                install::install(
                    &settings,
                    &wire,
                    Some(&emit),
                    Some(&st.game_cancel),
                    &install::InstallScope::full(),
                )
                .map(|r| (wire, r))
            },
        );
        let shim_version = match shim {
            Ok((wire, r)) => {
                st.cache_and_warm_shim(
                    &settings.source_repo,
                    r.tag.clone(),
                    r.manifest.clone(),
                    wire,
                );
                Some(r.version)
            }
            Err(_) => None,
        };

        Ok(GameInstallView {
            game_version: report.version,
            written: report.written as u32,
            up_to_date: report.up_to_date as u32,
            bytes: report.bytes,
            shim_version,
        })
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub async fn game_repair(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    restore: Vec<String>,
    keep: Vec<String>,
) -> Result<GameInstallView, CmdError> {
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _op = st.begin_op("game repair")?;
        st.game_cancel.store(false, Ordering::Relaxed);
        install::cancel_warm();
        let settings = Settings::load();
        let dir = settings.resolve_game_dir().map_err(CmdError::from)?;
        install::require_usable(&dir).map_err(CmdError::from)?;
        let (wire, manifest) = open_game(&settings)?;

        let by_dest: HashMap<&str, &str> =
            manifest.files.iter().map(|f| (f.dest.as_str(), f.sha256.as_str())).collect();
        let keep: Vec<String> =
            keep.into_iter().filter(|d| by_dest.contains_key(d.as_str())).collect();
        crate::keep::pin_all(&dir, &keep, install::base_paths(&dir), |dest| {
            by_dest.get(dest).map(|h| h.to_string())
        })
        .map_err(CmdError::from)?;

        let only: HashSet<String> = restore.into_iter().collect();
        if only.is_empty() {
            return Ok(GameInstallView {
                game_version: manifest.version,
                written: 0,
                up_to_date: 0,
                bytes: 0,
                shim_version: None,
            });
        }

        let emit = emit_progress(&app);
        let report = install::install_base(
            &dir,
            &wire,
            &manifest,
            Some(&emit),
            Some(&st.game_cancel),
            Some(&only),
        )
        .map_err(CmdError::from)?;
        crate::engine::ratchet_installed(&settings, Payload::Game, &manifest);
        crate::keep::unpin_all(&dir, &only).map_err(CmdError::from)?;
        Ok(GameInstallView {
            game_version: report.version,
            written: report.written as u32,
            up_to_date: report.up_to_date as u32,
            bytes: report.bytes,
            shim_version: None,
        })
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub fn game_cancel(state: tauri::State<'_, Arc<AppState>>) {
    state.game_cancel.store(true, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(base: &str, sub: Option<&str>) -> GameTargetView {
        let sub = sub.map(str::to_string);
        tauri::async_runtime::block_on(game_target(base.to_string(), sub)).unwrap()
    }

    #[test]
    fn a_refused_name_keeps_its_prefix_and_loses_its_path() {
        let dir = std::env::temp_dir().join("phoenix-cmd-target");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.to_string_lossy().to_string();

        let ok = target(&base, Some("dota2_688f"));
        assert_eq!(ok.name_error, None);
        assert_eq!(ok.path.as_deref(), Some(format!("{}dota2_688f", ok.prefix).as_str()));
        assert_eq!(ok.default_name, crate::install::GAME_SUBDIR);
        assert!(!ok.occupied && !ok.base_occupied);
        assert_eq!(ok.foreign_entries, 0, "the destination does not exist yet");

        let bad = target(&base, Some("a:b"));
        assert_eq!(bad.name_error, Some("chars"));
        assert_eq!(bad.path, None);
        assert_eq!(bad.prefix, ok.prefix, "the field keeps the path in front of the cursor");
        assert!(!ok.bad_base);

        let cyr = target(r"C:\Игры-phoenix-test", Some("dota2_688f"));
        assert!(cyr.bad_base);
        assert_eq!(cyr.name_error, None);
        assert_eq!(cyr.path, None);

        std::fs::write(dir.join("taxes.xlsx"), b"x").unwrap();
        let flat = target(&base, None);
        assert_eq!(flat.prefix, base, "no separator to join with, so none is added");
        assert_eq!(flat.path.as_deref(), Some(base.as_str()));
        assert_eq!(flat.foreign_entries, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
