use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use super::acquire::{build_acqs, obtain_acq};
use super::paths::{CACHE_DIR, CACHE_LOCK};
use crate::config::Settings;
use crate::engine;
use crate::manifest::{FileEntry, Manifest};
use crate::source::Wire;

static WARM_EPOCH: AtomicU64 = AtomicU64::new(0);

pub fn warm_epoch() -> u64 {
    WARM_EPOCH.load(Ordering::Acquire)
}

pub fn cancel_warm() {
    WARM_EPOCH.fetch_add(1, Ordering::AcqRel);
}

#[cfg(test)]
pub(super) fn warm_cache(settings: &Settings, wire: &Wire, manifest: &Manifest) {
    warm_cache_at(warm_epoch(), settings, wire, manifest);
}

pub fn warm_cache_at(epoch: u64, settings: &Settings, wire: &Wire, manifest: &Manifest) {
    let cancelled = || WARM_EPOCH.load(Ordering::Acquire) != epoch;
    if cancelled() {
        return;
    }
    let Ok(game_dir) = settings.resolve_game_dir() else { return };
    let cache = game_dir.join(CACHE_DIR);
    {
        let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if cancelled() {
            return;
        }
        if std::fs::create_dir_all(&cache).is_err() {
            return;
        }
    }
    prefetch_all(&cache, wire, manifest, &cancelled);
    let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
            if name.ends_with(".tmp") {
                let _ = std::fs::remove_file(e.path());
                continue;
            }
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
    let by_dest: HashMap<&str, &FileEntry> =
        resolved.iter().map(|f| (f.dest.as_str(), f)).collect();
    for s in statuses.iter().filter(|s| s.action == engine::Action::UpToDate) {
        if let Some(fe) = by_dest.get(s.dest.as_str()) {
            let cpath = cache.join(&fe.sha256);
            if !cpath.exists() {
                let tmp = cache.join(format!("{}.seed.tmp", fe.sha256));
                if std::fs::copy(game_dir.join(&fe.dest), &tmp)
                    .and_then(|_| std::fs::rename(&tmp, &cpath))
                    .is_err()
                {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{file_json, sha, tempdir};
    use super::*;

    #[test]
    fn prune_cache_removes_orphaned_tmp_and_stale_entries_while_keeping_live_ones() {
        let dir = tempdir("warm-prune-tmp");
        let cache = dir.join(CACHE_DIR);
        std::fs::create_dir_all(&cache).unwrap();

        let keep_sha = sha(b"keep");
        let stale_sha = sha(b"stale");
        let m_json = serde_json::json!({
            "schema": 2,
            "version": "1.0.0",
            "files": [ file_json("a.vpk", "game/dota/a.vpk", b"keep") ]
        })
        .to_string();
        let manifest = Manifest::parse(m_json.as_bytes()).unwrap();

        std::fs::write(cache.join(&keep_sha), b"keep").unwrap();
        std::fs::write(cache.join(format!("{keep_sha}.part")), b"ke").unwrap();
        std::fs::write(cache.join(format!("{keep_sha}.tmp")), b"orphan").unwrap();
        std::fs::write(cache.join(format!("{keep_sha}.seed.tmp")), b"orphan").unwrap();
        std::fs::write(cache.join(&stale_sha), b"stale").unwrap();
        std::fs::write(cache.join(format!("{stale_sha}.part")), b"st").unwrap();
        std::fs::write(cache.join(format!("{stale_sha}.tmp")), b"st").unwrap();

        prune_cache(&cache, &manifest);

        assert!(cache.join(&keep_sha).exists());
        assert!(cache.join(format!("{keep_sha}.part")).exists());
        assert!(!cache.join(format!("{keep_sha}.tmp")).exists());
        assert!(!cache.join(format!("{keep_sha}.seed.tmp")).exists());
        assert!(!cache.join(&stale_sha).exists());
        assert!(!cache.join(format!("{stale_sha}.part")).exists());
        assert!(!cache.join(format!("{stale_sha}.tmp")).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn seed_cache_populates_atomically_without_leaving_temp_files() {
        let dir = tempdir("warm-seed-atomic");
        let cache = dir.join(CACHE_DIR);
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        std::fs::write(dir.join("game/dota/a.vpk"), b"payload").unwrap();

        let fe = FileEntry {
            name: Some("a.vpk".into()),
            dest: "game/dota/a.vpk".into(),
            sha256: sha(b"payload"),
            size: 7,
        };
        let statuses = vec![engine::FileStatus {
            dest: fe.dest.clone(),
            action: engine::Action::UpToDate,
            superseded: false,
            update_available: false,
        }];
        seed_cache(&cache, &dir, std::slice::from_ref(&fe), &statuses);

        assert_eq!(std::fs::read(cache.join(&fe.sha256)).unwrap(), b"payload");
        assert!(!cache.join(format!("{}.seed.tmp", fe.sha256)).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn warm_cache_at_does_not_create_cache_after_cancel() {
        use super::super::testutil::{arc, basic_release, mod_wire, settings};
        use crate::downloader::fake::Fake;

        let dir = tempdir("warm-epoch-cancelled");
        let (m, assets) = basic_release();
        let dl = arc(Fake::new("v1.0.0", &m, assets));
        let wire = mod_wire(dl);
        let manifest = wire.manifest().unwrap();

        let stale_epoch = warm_epoch().wrapping_sub(1);
        warm_cache_at(stale_epoch, &settings(&dir), &wire, &manifest);

        assert!(!dir.join(CACHE_DIR).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
