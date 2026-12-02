use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::cmd::{emit_progress, AppState};
use crate::config::Settings;
use crate::engine;
use crate::install::{self, BaseAction, BaseStatus};
use crate::manifest::Manifest;
use crate::views::{CmdError, FileStateView, GameVerifyView};

use super::manifests::{game_manifest, shim_claimed_dests, shim_manifest, shim_plan};

struct GamePreflight {
    settings: Settings,
    dir: PathBuf,
    manifest: Manifest,
    foreign_build: bool,
}

fn game_preflight(mention_pending: bool) -> Result<GamePreflight, CmdError> {
    let settings = Settings::load();
    let dir = settings.resolve_game_dir().map_err(CmdError::from)?;
    if !install::game_present(&dir) {
        let pending = if mention_pending { install::pending_base_bytes(&dir) } else { 0 };
        return Err(CmdError::from(if pending > 0 {
            format!(
                "{} holds an interrupted game download (~{} MB fetched), not a game yet — \
                 resume the download instead of verifying",
                dir.display(),
                pending / (1024 * 1024)
            )
        } else {
            format!("{} does not look like a game folder (no game/dota inside)", dir.display())
        }));
    }
    let manifest = game_manifest(&settings).map_err(CmdError::from)?;
    let identity = install::build_identity(&dir, &manifest);
    if identity == install::BuildIdentity::Unknown {
        return Err(CmdError::from(format!(
            "could not read {} — this folder's Dota 2 build cannot be confirmed, and without \
             it no verdict about its files is safe to act on. Check the file for an antivirus \
             hold, a permissions problem or disk errors, then try again.",
            dir.join("game").join("dota").join("steam.inf").display()
        )));
    }
    Ok(GamePreflight {
        settings,
        dir,
        manifest,
        foreign_build: identity == install::BuildIdentity::Foreign,
    })
}

fn append_base_rows(manifest: &Manifest, statuses: &[BaseStatus], files: &mut Vec<FileStateView>) {
    let wire = install::WireIndex::new(manifest);
    files.extend(
        statuses
            .iter()
            .filter(|s| s.action != BaseAction::UpToDate && s.action != BaseAction::Skipped)
            .map(|s| {
                let (wire_key, w) = wire.of(&s.entry);
                FileStateView {
                    path: s.dest().to_string(),
                    owner: "game",
                    state: if s.superseded { "kept" } else { s.action.word() },
                    size: s.entry.size,
                    local_size: s.local_size,
                    mtime: s.mtime,
                    wire_key,
                    wire: w,
                    update_available: s.superseded,
                    files: 0,
                }
            }),
    );
}

fn append_extras(
    dir: &Path,
    manifest: &Manifest,
    claimed: &HashSet<String>,
    cancel: &AtomicBool,
    files: &mut Vec<FileStateView>,
) -> Result<bool, CmdError> {
    let (extras, extras_end) = install::scan_extras(dir, manifest, claimed, Some(cancel));
    if extras_end == install::ExtrasEnd::Cancelled {
        return Err(CmdError::from(anyhow::anyhow!(engine::Cancelled)));
    }
    files.extend(extras.into_iter().map(|e| FileStateView {
        path: e.path,
        owner: "extra",
        state: if e.files > 0 { "extraDir" } else { "extra" },
        size: 0,
        local_size: Some(e.size),
        mtime: e.mtime,
        wire_key: None,
        wire: 0,
        update_available: false,
        files: e.files,
    }));
    Ok(extras_end == install::ExtrasEnd::Capped)
}

fn prune_unowned_pins(dir: &Path, base_manifest: &Manifest, shim_dests: &HashSet<String>) {
    let mut owned: HashSet<String> = shim_dests.iter().map(|s| s.to_ascii_lowercase()).collect();
    if base_manifest.options.is_empty() {
        owned.extend(base_manifest.files.iter().map(|f| f.dest.to_ascii_lowercase()));
    } else {
        owned.extend(
            engine::resolve(base_manifest, &Default::default())
                .into_iter()
                .map(|f| f.dest.to_ascii_lowercase()),
        );
    }
    let _ = crate::keep::prune_unowned(dir, &owned);
}

#[tauri::command]
pub async fn game_delete_extras(
    state: tauri::State<'_, Arc<AppState>>,
    paths: Vec<String>,
) -> Result<Vec<String>, CmdError> {
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _op = st.begin_op("delete extras")?;
        let settings = Settings::load();
        let dir = settings.resolve_game_dir().map_err(CmdError::from)?;
        let manifest = game_manifest(&settings).map_err(CmdError::from)?;
        let claimed = shim_claimed_dests(&st, &settings, &dir).map_err(CmdError::from)?;
        let deleted =
            install::delete_extras(&dir, &manifest, &claimed, &paths).map_err(CmdError::from)?;
        let _ = crate::keep::unpin_paths(&dir, &deleted);
        Ok(deleted)
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub async fn phoenix_keep(
    state: tauri::State<'_, Arc<AppState>>,
    keep: Vec<String>,
) -> Result<u32, CmdError> {
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _op = st.begin_op("keep")?;
        let settings = Settings::load();
        let dir = settings.resolve_game_dir().map_err(CmdError::from)?;
        let allowed: HashMap<String, String> = shim_manifest(&st, &settings)
            .ok()
            .map(|m| {
                engine::resolve(&m, &settings.selections)
                    .into_iter()
                    .map(|f| (f.dest, f.sha256))
                    .collect()
            })
            .or_else(|| {
                crate::state::InstalledState::load(&dir)
                    .map(|s| s.files.into_iter().map(|f| (f.dest, f.sha256)).collect())
            })
            .unwrap_or_default();
        let keep: Vec<String> = keep.into_iter().filter(|d| allowed.contains_key(d)).collect();
        if keep.is_empty() {
            return Ok(0);
        }
        crate::keep::pin_all(&dir, &keep, |dest| dir.join(dest), |dest| allowed.get(dest).cloned())
            .map_err(CmdError::from)
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub async fn your_files(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<GameVerifyView, CmdError> {
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _op = st.begin_op("your files")?;
        st.game_cancel.store(false, Ordering::Relaxed);
        let pf = game_preflight(false)?;

        let shim = shim_plan(&st, &pf.settings, &pf.dir);
        let phoenix_unknown = shim.is_none();
        let mut files: Vec<FileStateView> = Vec::new();
        let shim_dests: HashSet<String> = match shim {
            Some((shim_files, dests)) => {
                files.extend(shim_files);
                dests.into_iter().collect()
            }
            None => match crate::state::InstalledState::load(&pf.dir) {
                Some(s) => s.files.into_iter().map(|f| f.dest).collect(),
                None => HashSet::new(),
            },
        };

        if !phoenix_unknown {
            prune_unowned_pins(&pf.dir, &pf.manifest, &shim_dests);
        }

        let pinned: HashSet<String> = crate::keep::KeepList::load(&pf.dir)
            .files
            .into_keys()
            .filter(|d| !shim_dests.contains(d))
            .collect();
        let statuses = install::base_plan_of(
            &pf.dir,
            &pf.manifest,
            None,
            "yours",
            Some(&st.game_cancel),
            Some(&pinned),
        )
        .map_err(CmdError::from)?;
        append_base_rows(&pf.manifest, &statuses, &mut files);

        let extras_truncated =
            append_extras(&pf.dir, &pf.manifest, &shim_dests, &st.game_cancel, &mut files)?;

        let kept = files.iter().filter(|f| f.state == "kept").count() as u32;
        Ok(GameVerifyView {
            version: pf.manifest.version,
            total: files.len() as u32,
            ok: 0,
            skipped: 0,
            kept,
            files,
            damaged_bytes: 0,
            extras_truncated,
            foreign_build: pf.foreign_build,
            phoenix_unknown,
        })
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub async fn game_verify(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<GameVerifyView, CmdError> {
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _op = st.begin_op("game verify")?;
        st.game_cancel.store(false, Ordering::Relaxed);
        let pf = game_preflight(true)?;

        let emit = emit_progress(&app);
        let statuses =
            install::base_plan(&pf.dir, &pf.manifest, Some(&emit), "verify", Some(&st.game_cancel))
                .map_err(CmdError::from)?;
        let count = |a: BaseAction| statuses.iter().filter(|s| s.action == a).count() as u32;
        let (damaged_bytes, _disk, _need) =
            install::base_costs(&pf.manifest, &statuses).map_err(CmdError::from)?;

        let mut files: Vec<FileStateView> = Vec::new();
        append_base_rows(&pf.manifest, &statuses, &mut files);

        if st.game_cancel.load(Ordering::Relaxed) {
            return Err(CmdError::from(anyhow::anyhow!(engine::Cancelled)));
        }
        let mut claimed: HashSet<String> = HashSet::new();
        let shim = shim_plan(&st, &pf.settings, &pf.dir);
        let phoenix_unknown = shim.is_none();
        if let Some((shim_files, shim_dests)) = shim {
            claimed.extend(shim_dests);
            files.extend(shim_files);
        } else if let Some(s) = crate::state::InstalledState::load(&pf.dir) {
            claimed.extend(s.files.into_iter().map(|f| f.dest));
        }

        if !phoenix_unknown {
            prune_unowned_pins(&pf.dir, &pf.manifest, &claimed);
        }

        let extras_truncated =
            append_extras(&pf.dir, &pf.manifest, &claimed, &st.game_cancel, &mut files)?;

        let kept = files.iter().filter(|f| f.state == "kept").count() as u32;

        Ok(GameVerifyView {
            version: pf.manifest.version,
            total: statuses.len() as u32,
            ok: count(BaseAction::UpToDate),
            skipped: count(BaseAction::Skipped),
            kept,
            files,
            damaged_bytes,
            extras_truncated,
            foreign_build: pf.foreign_build,
            phoenix_unknown,
        })
    })
    .await
    .map_err(CmdError::task)?
}
