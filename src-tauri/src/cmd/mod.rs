pub mod autofind;
pub mod game;
pub mod launch;
pub mod misc;
pub mod notes;
pub mod relocate;
pub mod selfupdate;
pub mod settings;
pub mod sources;
pub mod update;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use tauri::Emitter;

use crate::config::Settings;
use crate::engine;
use crate::install;
use crate::manifest::Manifest;
use crate::source::Wire;
use crate::trust::Payload;
use crate::views::{CmdError, OpProgressView};

pub struct CachedManifest {
    pub repo: String,
    pub tag_name: String,
    pub manifest: Manifest,
}

#[derive(Default)]
pub struct AppState {
    pub manifest_cache: Mutex<Option<CachedManifest>>,
    pub notes_cache: Mutex<Option<engine::NotesCache>>,
    pub launcher_notes_cache: Mutex<Option<engine::NotesCache>>,
    pub launcher_tag: Mutex<Option<String>>,
    pub autofind_cancel: Arc<AtomicBool>,
    pub autofind_running: AtomicBool,
    pub game_cancel: AtomicBool,
    op_running: AtomicBool,
}

pub struct OpGuard<'a>(&'a AtomicBool);

impl Drop for OpGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn emit_progress(app: &tauri::AppHandle) -> impl Fn(engine::OpProgress) + Send + Sync {
    let app = app.clone();
    move |p: engine::OpProgress| {
        let _ = app.emit("op-progress", OpProgressView::from(p));
    }
}

impl AppState {
    pub fn begin_op(&self, what: &str) -> Result<OpGuard<'_>, CmdError> {
        self.op_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| OpGuard(&self.op_running))
            .map_err(|_| {
                CmdError::from(format!("another operation is already running — {what} refused"))
            })
    }

    pub fn cache_and_warm_shim(&self, repo: &str, tag: String, manifest: Manifest) {
        *lock(&self.manifest_cache) = Some(CachedManifest {
            repo: repo.to_string(),
            tag_name: tag.clone(),
            manifest: manifest.clone(),
        });
        tauri::async_runtime::spawn_blocking(move || {
            let settings = Settings::load();
            let opened = Wire::open(&settings, &settings.source_repo, Payload::Mod, Some(&tag));
            if let Ok(wire) = opened {
                install::warm_cache(&settings, &wire, &manifest);
            }
        });
    }
}
