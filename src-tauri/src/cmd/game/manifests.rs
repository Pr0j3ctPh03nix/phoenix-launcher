use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::cmd::{lock, AppState, CachedManifest};
use crate::config::Settings;
use crate::engine;
use crate::install;
use crate::manifest::{FileEntry, Manifest};
use crate::source::{self, Wire};
use crate::trust::Payload;
use crate::views::{file_evidence, CmdError, FileStateView};

pub(super) fn shim_manifest(state: &AppState, settings: &Settings) -> anyhow::Result<Manifest> {
    {
        let guard = lock(&state.manifest_cache);
        if let Some(c) = guard.as_ref().filter(|c| c.repo == settings.source_repo) {
            return Ok(c.manifest.clone());
        }
    }
    let (tag, manifest) = source::with_active(
        settings,
        &settings.source_repo,
        Payload::Mod,
        None,
        |dl, release| {
            let m = engine::manifest_of(settings, dl, release, Payload::Mod)?;
            Ok((release.tag_name.clone(), m))
        },
    )?;
    *lock(&state.manifest_cache) = Some(CachedManifest {
        repo: settings.source_repo.clone(),
        tag_name: tag,
        manifest: manifest.clone(),
    });
    Ok(manifest)
}

pub(super) fn shim_claimed_dests(
    state: &AppState,
    settings: &Settings,
    game_dir: &Path,
) -> HashSet<String> {
    let mut dests = HashSet::new();
    if let Ok(manifest) = shim_manifest(state, settings) {
        dests.extend(engine::resolve(&manifest, &settings.selections).into_iter().map(|f| f.dest));
    }
    if let Some(s) = crate::state::InstalledState::load(game_dir) {
        dests.extend(s.files.into_iter().map(|f| f.dest));
    }
    dests
}

pub(super) fn game_manifest(settings: &Settings) -> anyhow::Result<Manifest> {
    source::with_active(settings, settings.game_repo(), Payload::Game, None, |dl, release| {
        engine::manifest_of(settings, dl, release, Payload::Game)
    })
}

pub(super) fn open_game(settings: &Settings) -> Result<(Wire, Manifest), CmdError> {
    let wire =
        Wire::open(settings, settings.game_repo(), Payload::Game, None).map_err(CmdError::from)?;
    let manifest = wire.manifest().map_err(CmdError::from)?;
    Ok((wire, manifest))
}

pub(super) fn shim_plan(
    state: &AppState,
    settings: &Settings,
    game_dir: &Path,
) -> Option<(Vec<FileStateView>, Vec<String>)> {
    let manifest = shim_manifest(state, settings).ok()?;
    let resolved = engine::resolve(&manifest, &settings.selections);
    let prev = crate::state::InstalledState::load(game_dir);
    let statuses = engine::plan(game_dir, &resolved, prev.as_ref(), &manifest.remove);
    let by_dest: HashMap<&str, &FileEntry> =
        resolved.iter().map(|f| (f.dest.as_str(), f)).collect();
    let wire = install::WireIndex::new(&manifest);

    let dests: Vec<String> = statuses.iter().map(|s| s.dest.clone()).collect();
    let rows = statuses
        .iter()
        .filter(|s| s.action.is_users())
        .map(|s| {
            let fe = by_dest.get(s.dest.as_str());
            let (wire_key, w) = fe.map(|fe| wire.of(fe)).unwrap_or((None, 0));
            let (local_size, mtime) = file_evidence(&game_dir.join(&s.dest));
            FileStateView {
                path: s.dest.clone(),
                owner: "phoenix",
                state: match s.action {
                    engine::Action::Kept => "kept",
                    _ if s.superseded => "kept",
                    _ => "modified",
                },
                size: fe.map(|f| f.size).unwrap_or(0),
                local_size,
                mtime,
                wire_key,
                wire: w,
                update_available: s.update_available,
                files: 0,
            }
        })
        .collect();
    Some((rows, dests))
}
