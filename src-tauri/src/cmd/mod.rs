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
use std::time::{Duration, Instant};

use tauri::Emitter;

use crate::config::Settings;
use crate::engine;
use crate::install;
use crate::manifest::Manifest;
use crate::source::Wire;
use crate::views::{CmdError, OpProgressView};

const OP_PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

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
    let gate: Mutex<Option<(&'static str, &'static str, Instant)>> = Mutex::new(None);
    move |p: engine::OpProgress| {
        let must_emit = (p.done && p.op != "move" && p.phase != "plan")
            || p.phase == "have"
            || (p.bytes_done.is_some() && p.bytes_done == p.bytes_total)
            || (p.total > 0 && p.current >= p.total);
        let now = Instant::now();
        let should_emit = {
            let mut g = lock(&gate);
            let phase_changed = g.is_none_or(|(op, phase, _)| op != p.op || phase != p.phase);
            let elapsed_ok =
                g.is_none_or(|(_, _, at)| now.duration_since(at) >= OP_PROGRESS_INTERVAL);
            if must_emit || phase_changed || elapsed_ok {
                *g = Some((p.op, p.phase, now));
                true
            } else {
                false
            }
        };
        if should_emit {
            let _ = app.emit("op-progress", OpProgressView::from(p));
        }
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

    pub fn cache_and_warm_shim(&self, repo: &str, tag: String, manifest: Manifest, wire: Wire) {
        *lock(&self.manifest_cache) = Some(CachedManifest {
            repo: repo.to_string(),
            tag_name: tag,
            manifest: manifest.clone(),
        });
        let epoch = install::warm_epoch();
        tauri::async_runtime::spawn_blocking(move || {
            let settings = Settings::load();
            install::warm_cache_at(epoch, &settings, &wire, &manifest);
        });
    }
}
