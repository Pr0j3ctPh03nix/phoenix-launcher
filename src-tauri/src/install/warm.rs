use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use super::acquire::{build_acqs, obtain_acq};
use super::paths::CACHE_DIR;
use crate::config::Settings;
use crate::engine;
use crate::manifest::{FileEntry, Manifest};
use crate::source::Wire;

static WARM_EPOCH: AtomicU64 = AtomicU64::new(0);

pub fn cancel_warm() {
    WARM_EPOCH.fetch_add(1, Ordering::Relaxed);
}

pub fn warm_cache(settings: &Settings, wire: &Wire, manifest: &Manifest) {
    let epoch = WARM_EPOCH.load(Ordering::Relaxed);
    let cancelled = || WARM_EPOCH.load(Ordering::Relaxed) != epoch;
    let Ok(game_dir) = settings.resolve_game_dir() else { return };
    if cancelled() {
        return;
    }
    let cache = game_dir.join(CACHE_DIR);
    if std::fs::create_dir_all(&cache).is_err() {
        return;
    }
    prefetch_all(&cache, wire, manifest, &cancelled);
    if !cancelled() {
        prune_cache(&cache, manifest);
    }
}

fn prefetch_all(
    cache: &Path,
    wire: &Wire,
    manifest: &Manifest,
    cancelled: &dyn Fn() -> bool,
) {
    let sizes: HashMap<&str, u64> = manifest.payload_entries().map(|(_, s, z)| (s, z)).collect();
    let Ok(acqs) = build_acqs(&manifest.bundles, manifest.payload_entries()) else { return };
    for acq in acqs {
        if cancelled() {
            return;
        }
        let _ = obtain_acq(
            cache,
            wire,
            &acq,
            &sizes,
            &mut |_, _| !cancelled(),
            &mut || !cancelled(),
        );
    }
}

fn prune_cache(cache: &Path, manifest: &Manifest) {
    let keep: HashSet<&str> = manifest
        .payload_entries()
        .map(|(_, sha, _)| sha)
        .chain(manifest.bundles.iter().map(|b| b.psha256.as_str()))
        .collect();
    if let Ok(rd) = std::fs::read_dir(cache) {
        for e in rd.flatten() {
            if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            let base = name.strip_suffix(".part").unwrap_or(&name);
            if !keep.contains(base) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

pub(super) fn seed_cache(
    cache: &Path,
    game_dir: &Path,
    resolved: &[FileEntry],
    statuses: &[engine::FileStatus],
) {
    for s in statuses.iter().filter(|s| s.action == engine::Action::UpToDate) {
        if let Some(fe) = resolved.iter().find(|f| f.dest == s.dest) {
            let cpath = cache.join(&fe.sha256);
            if !cpath.exists() {
                let _ = std::fs::copy(game_dir.join(&fe.dest), cpath);
            }
        }
    }
}
