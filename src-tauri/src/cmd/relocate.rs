use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use tauri::Emitter;

use crate::cmd::AppState;
use crate::config::Settings;
use crate::views::{self, CmdError, MovePlanView, MoveSourceView, MoveTargetView, MoveView};
use crate::{engine, install, launch, relocate};

fn source() -> Result<PathBuf, CmdError> {
    Settings::load().resolve_game_dir().map_err(CmdError::from)
}

#[tauri::command]
pub async fn move_source() -> Result<MoveSourceView, CmdError> {
    tauri::async_runtime::spawn_blocking(|| {
        let dir = source()?;
        Ok(MoveSourceView {
            present: install::game_present(&dir),
            exe_inside: relocate::exe_inside(&dir),
            dir: dir.display().to_string(),
        })
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub async fn move_target(base: String, sub: Option<String>) -> Result<MoveTargetView, CmdError> {
    tauri::async_runtime::spawn_blocking(move || {
        let src = source()?;
        let name_issue = sub.as_deref().and_then(install::subdir_issue);
        let (prefix, target) = install::target_of(&base, sub.as_deref());
        let bad_base = !install::path_usable(Path::new(&base));
        let dst = PathBuf::from(&target);
        let issue = (name_issue.is_none() && !bad_base)
            .then(|| relocate::target_issue(&src, &dst))
            .flatten();
        let default_name = src
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| install::subdir_issue(n).is_none())
            .unwrap_or(install::GAME_SUBDIR)
            .to_string();
        Ok(MoveTargetView {
            prefix,
            path: (name_issue.is_none() && !bad_base && issue.is_none()).then_some(target),
            name_error: name_issue.map(views::subdir_issue_key),
            bad_base,
            issue: issue.map(views::target_issue_key),
            default_name,
            base_empty: relocate::is_empty_dir(Path::new(&base)),
            same_volume: relocate::same_volume(&src, &dst),
        })
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub async fn move_plan(target: String) -> Result<MovePlanView, CmdError> {
    tauri::async_runtime::spawn_blocking(move || {
        let src = source()?;
        let dst = PathBuf::from(target);
        let plan = relocate::plan(&src, &dst).map_err(CmdError::from)?;
        Ok(MovePlanView {
            files: plan.files,
            bytes: plan.bytes,
            same_volume: plan.same_volume,
            free_bytes: install::free_space(&dst),
        })
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub async fn game_move(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    target: String,
) -> Result<MoveView, CmdError> {
    let st = state.inner().clone();
    st.game_cancel.store(false, Ordering::Relaxed);
    tauri::async_runtime::spawn_blocking(move || {
        let _op = st.begin_op("game move")?;
        install::cancel_warm();
        let src = source()?;
        let dst = PathBuf::from(&target);
        install::require_usable(&dst).map_err(CmdError::from)?;
        if relocate::exe_inside(&src) {
            return Err(CmdError::from(format!(
                "the launcher is inside {} — close it and move the folder yourself",
                src.display()
            )));
        }
        if launch::game_running(&src) {
            return Err(CmdError::from(
                anyhow::Error::new(engine::GameRunning(src.clone())).context("Dota 2 is running"),
            ));
        }
        let emit = |p: engine::OpProgress| {
            let _ = app.emit("op-progress", p);
        };
        let out = relocate::relocate(&src, &dst, Some(&emit), &st.game_cancel, || {
            Settings::update(|s| s.game_dir = Some(dst.clone()))
        })
        .map_err(CmdError::from)?;
        Ok(MoveView {
            dir: target,
            copied: out.copied,
            leftover: out.leftover.then(|| src.display().to_string()),
        })
    })
    .await
    .map_err(CmdError::task)?
}
