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
    for s in statuses.iter().filter(|s| s.action == engine::Action::UpToDate) {
        if let Some(fe) = resolved.iter().find(|f| f.dest == s.dest) {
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
}
