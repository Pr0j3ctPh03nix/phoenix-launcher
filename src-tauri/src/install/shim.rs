use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use super::acquire::obtain_all;
use super::paths::{
    clear_dir_files, probe_writable, BACKUP_DIR, CACHE_DIR, CACHE_LOCK, PLACED_MARKER,
    STAGING_DIR, USER_DIR, VANILLA_DIR, WINMM_ORIG,
};
use super::warm::seed_cache;
use crate::config::Settings;
use crate::manifest::{FileEntry, Manifest};
use crate::source::Wire;
use crate::state::{InstalledFile, InstalledState};
use crate::{engine, verify};

#[derive(Debug)]
pub struct InstallReport {
    pub version: String,
    pub tag: String,
    pub written: Vec<String>,
    pub removed: Vec<String>,
    pub up_to_date: usize,
    pub manifest: Manifest,
}

#[derive(Debug)]
pub struct UninstallReport {
    pub version: String,
    pub restored: Vec<String>,
    pub deleted: Vec<String>,
    pub kept: Vec<String>,
    pub vanilla_kept: bool,
    pub winmm_orig_removed: bool,
}

enum Committed {
    Marker(PathBuf),
    Placed { target: PathBuf, backup: Option<PathBuf> },
    Removed { target: PathBuf, backup: PathBuf },
    VanillaRestored { target: PathBuf, vanilla: PathBuf },
}

struct Ctx {
    game_dir: PathBuf,
    backup_root: PathBuf,
    vanilla_root: PathBuf,
    user_root: PathBuf,
    prev_dests: HashSet<String>,
    trust_prev: bool,
    prev_winmm_created: bool,
    user_changed: HashSet<String>,
}

struct CommitJob<'a> {
    staged: &'a [(&'a FileEntry, PathBuf)],
    removals: &'a [String],
    resolved: &'a [FileEntry],
    statuses: &'a [engine::FileStatus],
    prev: Option<&'a InstalledState>,
    partial: bool,
    manifest: &'a Manifest,
}

struct StateUpdate<'a> {
    manifest: &'a Manifest,
    resolved: &'a [FileEntry],
    statuses: &'a [engine::FileStatus],
    prev: Option<&'a InstalledState>,
    partial: bool,
    written: &'a [String],
    removed: &'a [String],
    newly_restored: &'a [String],
}

#[derive(Debug, Clone)]
pub enum InstallScope {
    Full { overwrite_kept: HashSet<String> },
    Only(HashSet<String>),
}

impl InstallScope {
    pub fn full() -> Self {
        Self::Full { overwrite_kept: HashSet::new() }
    }

    fn is_partial(&self) -> bool {
        matches!(self, Self::Only(_))
    }
}

fn select_shim_work<'a>(
    resolved: &'a [FileEntry],
    statuses: &[engine::FileStatus],
    scope: &InstallScope,
) -> (Vec<&'a FileEntry>, Vec<String>) {
    let acts_on = |s: &engine::FileStatus| match scope {
        InstallScope::Only(sel) => sel.contains(&s.dest) && s.action != engine::Action::UpToDate,
        InstallScope::Full { overwrite_kept } => {
            s.action.is_unattended()
                || (s.action == engine::Action::Kept && overwrite_kept.contains(&s.dest))
        }
    };
    let write_dests: HashSet<&str> = statuses
        .iter()
        .filter(|s| s.action != engine::Action::Remove && acts_on(s))
        .map(|s| s.dest.as_str())
        .collect();
    let to_write: Vec<&FileEntry> =
        resolved.iter().filter(|fe| write_dests.contains(fe.dest.as_str())).collect();
    let removals: Vec<String> = statuses
        .iter()
        .filter(|s| s.action == engine::Action::Remove && acts_on(s))
        .map(|s| s.dest.clone())
        .collect();
    (to_write, removals)
}

fn stage_files<'a>(
    staging: &Path,
    cache: &Path,
    to_write: &[&'a FileEntry],
) -> Result<Vec<(&'a FileEntry, PathBuf)>> {
    let mut staged = Vec::with_capacity(to_write.len());
    for (i, &fe) in to_write.iter().enumerate() {
        let sp = staging.join(format!("s{i}"));
        std::fs::copy(cache.join(&fe.sha256), &sp)
            .with_context(|| format!("staging {}", fe.dest))?;
        staged.push((fe, sp));
    }
    Ok(staged)
}

fn build_ctx(
    game_dir: &Path,
    prev: Option<&InstalledState>,
    statuses: &[engine::FileStatus],
) -> Ctx {
    let prev_dests: HashSet<String> = prev
        .map(|s| s.files.iter().map(|f| f.dest.clone()).collect())
        .unwrap_or_default();
    let prev_winmm_created = prev.map(|s| s.winmm_orig_created).unwrap_or(false);
    let trust_prev = prev.is_some()
        || (!game_dir.join(PLACED_MARKER).exists()
            && !game_dir.join(WINMM_ORIG).exists()
            && !game_dir.join(VANILLA_DIR).exists());
    Ctx {
        game_dir: game_dir.to_path_buf(),
        backup_root: game_dir.join(BACKUP_DIR).join("active"),
        vanilla_root: game_dir.join(VANILLA_DIR),
        user_root: game_dir.join(USER_DIR),
        user_changed: statuses
            .iter()
            .filter(|s| s.action.is_users())
            .map(|s| s.dest.clone())
            .collect(),
        prev_dests,
        trust_prev,
        prev_winmm_created,
    }
}

fn unpin_after_install(
    game_dir: &Path,
    scope: &InstallScope,
    resolved: &[FileEntry],
    prev: Option<&InstalledState>,
    written: &[String],
    removed: &[String],
) {
    let mut to_unpin: HashSet<String> = written.iter().chain(removed.iter()).cloned().collect();
    match scope {
        InstallScope::Only(sel) => {
            to_unpin.extend(sel.iter().cloned());
        }
        InstallScope::Full { overwrite_kept } => {
            to_unpin.extend(overwrite_kept.iter().cloned());
            if let Some(prev) = prev {
                let managed: HashSet<&str> = resolved.iter().map(|f| f.dest.as_str()).collect();
                for f in &prev.files {
                    if !managed.contains(f.dest.as_str()) {
                        to_unpin.insert(f.dest.clone());
                    }
                }
            }
        }
    }
    if !to_unpin.is_empty() {
        let _ = crate::keep::unpin_all(game_dir, &to_unpin);
    }
}

pub fn install(
    settings: &Settings,
    wire: &Wire,
    progress: engine::Progress,
    cancel: Option<&AtomicBool>,
    scope: &InstallScope,
) -> Result<InstallReport> {
    let game_dir = settings.resolve_game_dir()?;
    let manifest = wire.manifest()?;
    let release = wire.release();
    let prev = InstalledState::load_or_quarantine(&game_dir);

    let resolved = engine::resolve(&manifest, &settings.selections);
    let statuses = engine::plan(&game_dir, &resolved, prev.as_ref(), &manifest.remove);
    let up_to_date = statuses.iter().filter(|s| s.action == engine::Action::UpToDate).count();
    let (to_write, removals) = select_shim_work(&resolved, &statuses, scope);
    let ctx = build_ctx(&game_dir, prev.as_ref(), &statuses);
    let partial = scope.is_partial();

    let cache = game_dir.join(CACHE_DIR);
    let staging = game_dir.join(STAGING_DIR);
    let staged = {
        let _cache_guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::create_dir_all(&cache).context("creating the asset cache")?;
        seed_cache(&cache, &game_dir, &resolved, &statuses);

        if to_write.is_empty() && removals.is_empty() {
            drop(_cache_guard);
            write_state(
                &game_dir,
                StateUpdate {
                    manifest: &manifest,
                    resolved: &resolved,
                    statuses: &statuses,
                    prev: prev.as_ref(),
                    partial,
                    written: &[],
                    removed: &[],
                    newly_restored: &[],
                },
            )
            .map_err(|e| e.context("could not record the install state"))?;
            unpin_after_install(&game_dir, scope, &resolved, prev.as_ref(), &[], &[]);
            if !partial && (prev.is_some() || !resolved.is_empty()) {
                let marker = game_dir.join(PLACED_MARKER);
                if !marker.exists() {
                    let _ = std::fs::write(&marker, b"");
                }
            }
            if !partial {
                engine::ratchet_installed(settings, crate::trust::Payload::Mod, &manifest);
            }
            return Ok(InstallReport {
                version: manifest.version.clone(),
                tag: release.tag_name.clone(),
                written: Vec::new(),
                removed: Vec::new(),
                up_to_date,
                manifest,
            });
        }

        probe_writable(&game_dir, to_write.iter().map(|fe| &fe.dest).chain(removals.iter()))?;

        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).context("creating the staging directory")?;
        obtain_all(&cache, wire, &to_write, &manifest, progress, cancel)?;
        stage_files(&staging, &cache, &to_write)?
    };

    if let Err(e) =
        probe_writable(&game_dir, to_write.iter().map(|fe| &fe.dest).chain(removals.iter()))
    {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }

    let job = CommitJob {
        staged: &staged,
        removals: &removals,
        resolved: &resolved,
        statuses: &statuses,
        prev: prev.as_ref(),
        partial,
        manifest: &manifest,
    };
    let mut committed: Vec<Committed> = Vec::new();

    match commit(&ctx, &job, &mut committed) {
        Ok((written, removed)) => {
            unpin_after_install(&game_dir, scope, &resolved, prev.as_ref(), &written, &removed);
            let _ = std::fs::remove_dir_all(&staging);
            let _ = std::fs::remove_dir_all(game_dir.join(BACKUP_DIR));
            if !partial {
                engine::ratchet_installed(settings, crate::trust::Payload::Mod, &manifest);
            }
            Ok(InstallReport {
                version: manifest.version.clone(),
                tag: release.tag_name.clone(),
                written,
                removed,
                up_to_date,
                manifest,
            })
        }
        Err(e) => {
            rollback(&committed);
            let _ = std::fs::remove_dir_all(&staging);
            Err(e.context("install failed and was rolled back"))
        }
    }
}

fn commit(
    ctx: &Ctx,
    job: &CommitJob,
    committed: &mut Vec<Committed>,
) -> Result<(Vec<String>, Vec<String>)> {
    let marker = ctx.game_dir.join(PLACED_MARKER);
    if !marker.exists() {
        std::fs::write(&marker, b"").context("marking install placement")?;
        committed.push(Committed::Marker(marker));
    }

    let mut written = Vec::new();

    for (fe, sp) in job.staged {
        let target = ctx.game_dir.join(&fe.dest);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let backup = if target.exists() {
            Some(back_up(ctx, &fe.dest, &target)?)
        } else {
            None
        };
        committed.push(Committed::Placed { target: target.clone(), backup });
        std::fs::rename(sp, &target).with_context(|| format!("installing {}", fe.dest))?;
        written.push(fe.dest.clone());
    }

    let mut removed = Vec::new();
    let mut newly_restored = Vec::new();
    for dest in job.removals {
        let target = ctx.game_dir.join(dest);
        let vanilla = ctx.vanilla_root.join(dest);
        let restore_vanilla = vanilla.exists();
        let displaced_ours = if target.exists() {
            let ours = ctx.prev_dests.contains(dest);
            let backup = back_up(ctx, dest, &target)?;
            committed.push(Committed::Removed { target: target.clone(), backup });
            removed.push(dest.clone());
            ours
        } else {
            true
        };
        if restore_vanilla && displaced_ours {
            if let Some(p) = target.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::rename(&vanilla, &target)
                .with_context(|| format!("restoring vanilla {dest}"))?;
            committed.push(Committed::VanillaRestored { target, vanilla });
            newly_restored.push(dest.clone());
        }
    }

    write_state(
        &ctx.game_dir,
        StateUpdate {
            manifest: job.manifest,
            resolved: job.resolved,
            statuses: job.statuses,
            prev: job.prev,
            partial: job.partial,
            written: &written,
            removed: &removed,
            newly_restored: &newly_restored,
        },
    )?;

    Ok((written, removed))
}

fn write_state(game_dir: &Path, u: StateUpdate<'_>) -> Result<()> {
    let winmm_orig_created = u.prev.map(|s| s.winmm_orig_created).unwrap_or(false);
    let removed_set: HashSet<&str> = u.removed.iter().map(String::as_str).collect();
    let (version, files, restored) = if u.partial {
        let written_set: HashSet<&str> = u.written.iter().map(String::as_str).collect();
        let up_to_date_set: HashSet<&str> = u
            .statuses
            .iter()
            .filter(|s| s.action == engine::Action::UpToDate)
            .map(|s| s.dest.as_str())
            .collect();
        let mut files: Vec<InstalledFile> = u
            .prev
            .map(|p| {
                p.files
                    .iter()
                    .filter(|f| !removed_set.contains(f.dest.as_str()))
                    .map(|f| InstalledFile { dest: f.dest.clone(), sha256: f.sha256.clone() })
                    .collect()
            })
            .unwrap_or_default();
        let mut idx: HashMap<String, usize> =
            files.iter().enumerate().map(|(i, f)| (f.dest.clone(), i)).collect();
        for fe in u.resolved {
            if written_set.contains(fe.dest.as_str()) || up_to_date_set.contains(fe.dest.as_str()) {
                if let Some(&i) = idx.get(&fe.dest) {
                    files[i].sha256 = fe.sha256.clone();
                } else {
                    idx.insert(fe.dest.clone(), files.len());
                    files.push(InstalledFile {
                        dest: fe.dest.clone(),
                        sha256: fe.sha256.clone(),
                    });
                }
            }
        }
        if u.prev.is_none() && files.is_empty() {
            return Ok(());
        }
        let version = match u.prev {
            Some(p) => p.version.clone(),
            None => u.manifest.version.clone(),
        };
        let mut restored: Vec<String> = u
            .prev
            .map(|s| {
                s.restored
                    .iter()
                    .filter(|d| {
                        let ds = d.as_str();
                        !written_set.contains(ds)
                            && !up_to_date_set.contains(ds)
                            && !removed_set.contains(ds)
                            && !u.newly_restored.contains(d)
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        restored.extend(u.newly_restored.iter().cloned());
        (version, files, restored)
    } else {
        let managed: HashSet<&str> = u.resolved.iter().map(|f| f.dest.as_str()).collect();
        let files = u
            .resolved
            .iter()
            .map(|f| InstalledFile { dest: f.dest.clone(), sha256: f.sha256.clone() })
            .collect();
        let mut restored: Vec<String> = u
            .prev
            .map(|s| {
                s.restored
                    .iter()
                    .filter(|d| {
                        !managed.contains(d.as_str())
                            && !removed_set.contains(d.as_str())
                            && !u.newly_restored.contains(d)
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        restored.extend(u.newly_restored.iter().cloned());
        (u.manifest.version.clone(), files, restored)
    };
    let state = InstalledState { version, files, winmm_orig_created, restored };
    state.save(game_dir).context("writing install state")
}

fn unique_backup_path(root: &Path, dest: &str) -> PathBuf {
    let mut candidate = root.join(dest);
    let mut n = 1u64;
    while std::fs::symlink_metadata(&candidate).is_ok() {
        candidate = root.join(format!("{dest}.{n}"));
        n += 1;
    }
    candidate
}

fn back_up(ctx: &Ctx, dest: &str, target: &Path) -> Result<PathBuf> {
    let ours = (ctx.prev_dests.contains(dest) && !ctx.user_changed.contains(dest))
        || (ctx.prev_winmm_created && dest == WINMM_ORIG);
    let vanilla = ctx.vanilla_root.join(dest);
    let to = if !ctx.trust_prev || ours {
        ctx.backup_root.join(dest)
    } else if !ctx.prev_dests.contains(dest)
        && !ctx.user_changed.contains(dest)
        && !vanilla.exists()
    {
        vanilla
    } else {
        unique_backup_path(&ctx.user_root, dest)
    };
    if let Some(p) = to.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::rename(target, &to).with_context(|| format!("backing up {dest}"))?;
    Ok(to)
}

fn remove_file_if_exists(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn rollback(committed: &[Committed]) {
    for op in committed.iter().rev() {
        match op {
            Committed::Marker(marker) => {
                let _ = std::fs::remove_file(marker);
            }
            Committed::Placed { target, backup } => {
                let _ = std::fs::remove_file(target);
                if let Some(b) = backup {
                    let _ = std::fs::rename(b, target);
                }
            }
            Committed::Removed { target, backup } => {
                let _ = std::fs::rename(backup, target);
            }
            Committed::VanillaRestored { target, vanilla } => {
                let _ = std::fs::rename(target, vanilla);
            }
        }
    }
}

pub fn uninstall(settings: &Settings) -> Result<UninstallReport> {
    let game_dir = settings.resolve_game_dir()?;
    let state = InstalledState::load(&game_dir)
        .context("nothing to uninstall (no .phoenix-state.json in the game folder)")?;

    let winmm: Vec<String> =
        if state.winmm_orig_created { vec![WINMM_ORIG.to_string()] } else { Vec::new() };
    probe_writable(&game_dir, state.files.iter().map(|f| &f.dest).chain(winmm.iter()))?;

    let vanilla_root = game_dir.join(VANILLA_DIR);
    let mut restored = Vec::new();
    let mut deleted = Vec::new();
    let mut kept = Vec::new();

    for f in &state.files {
        let target = game_dir.join(&f.dest);
        let vanilla = vanilla_root.join(&f.dest);
        let changed = verify::sha256_file_cached(&target).is_ok_and(|h| h != f.sha256);
        if changed && !vanilla.exists() {
            kept.push(f.dest.clone());
            continue;
        }
        if vanilla.exists() {
            if changed {
                kept.push(f.dest.clone());
                continue;
            }
            if let Some(p) = target.parent() {
                std::fs::create_dir_all(p)?;
            }
            remove_file_if_exists(&target).with_context(|| format!("removing {}", f.dest))?;
            std::fs::rename(&vanilla, &target)
                .with_context(|| format!("restoring vanilla {}", f.dest))?;
            restored.push(f.dest.clone());
        } else if target.exists() {
            std::fs::remove_file(&target).with_context(|| format!("deleting {}", f.dest))?;
            deleted.push(f.dest.clone());
        }
    }

    let mut winmm_orig_removed = false;
    if state.winmm_orig_created {
        let orig = game_dir.join(WINMM_ORIG);
        if orig.exists() {
            std::fs::remove_file(&orig).context("deleting winmm_orig.dll")?;
            winmm_orig_removed = true;
        }
    }

    restore_vanilla_tree(&vanilla_root, &vanilla_root, &game_dir, &mut restored)?;

    let _ = std::fs::remove_dir_all(game_dir.join(BACKUP_DIR));
    let _ = std::fs::remove_dir_all(game_dir.join(STAGING_DIR));
    {
        let _cache_guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_dir_files(&game_dir.join(CACHE_DIR));
    }
    let vanilla_kept = tree_has_files(&vanilla_root);
    if !vanilla_kept {
        let _ = std::fs::remove_dir_all(&vanilla_root);
    }
    remove_file_if_exists(&InstalledState::path(&game_dir)).context("removing install state")?;
    if kept.is_empty() && !vanilla_kept {
        remove_file_if_exists(&game_dir.join(PLACED_MARKER))
            .context("removing placement marker")?;
    }

    Ok(UninstallReport {
        version: state.version,
        restored,
        deleted,
        kept,
        vanilla_kept,
        winmm_orig_removed,
    })
}

fn tree_has_files(dir: &Path) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else { return false };
    for e in rd.flatten() {
        match e.metadata() {
            Ok(md) if md.is_dir() => {
                if tree_has_files(&e.path()) {
                    return true;
                }
            }
            Ok(_) => return true,
            Err(_) => return true,
        }
    }
    false
}

fn restore_vanilla_tree(
    root: &Path,
    dir: &Path,
    game_dir: &Path,
    restored: &mut Vec<String>,
) -> Result<()> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Ok(()) };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            restore_vanilla_tree(root, &p, game_dir, restored)?;
            continue;
        }
        let Ok(rel) = p.strip_prefix(root) else { continue };
        let target = game_dir.join(rel);
        if !target.exists() {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::rename(&p, &target)
                .with_context(|| format!("restoring vanilla {}", rel.display()))?;
            restored.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{
        arc, basic_release, file_json, mod_wire, settings, sha, tempdir, wire_over_named, Counting,
    };
    use super::*;
    use crate::downloader::fake::Fake;
    use crate::downloader::Downloader;
    use std::sync::Mutex;

    #[test]
    fn a_refused_manifest_fails_the_source_over() {
        let dir = tempdir("failover-manifest");
        let (m, assets) = basic_release();
        let mut tampered = Fake::new("v6.6.6", &m, assets.clone());
        tampered
            .assets
            .insert("manifest.json".to_string(), m.replace("1.0.0", "6.6.6").into_bytes());
        let counting = |inner| arc(Counting { inner, calls: Mutex::new(Vec::new()) });
        let a = counting(tampered);
        let b = counting(Fake::new("v1.0.0", &m, assets));

        let wire = wire_over_named(
            "failover-manifest",
            vec![a.clone(), b.clone()],
            crate::trust::Payload::Mod,
        );
        let r = install(&settings(&dir), &wire, None, None, &InstallScope::full())
            .expect("the second source serves a manifest this launcher can believe");

        assert_eq!(r.version, "1.0.0", "the version installed is the one that verified");
        assert_eq!(r.tag, "v1.0.0", "the tag comes from the verified source after failover");
        assert!(
            a.calls.lock().unwrap().is_empty(),
            "nothing is installed from the source that was refused"
        );
        assert_eq!(
            a.calls.lock().unwrap().len() + b.calls.lock().unwrap().len(),
            2,
            "every file came from the source that answered, once each"
        );
        assert!(
            crate::source::snapshot()
                .failed
                .contains(&Some("https://failover-manifest-0.example".to_string())),
            "…and the refusal is reported as a source failure, like any other"
        );

        assert!(
            !wire.fail(0).expect("the wire is still on a source"),
            "a report against a generation the manifest walk moved past must not swap again"
        );
        assert!(wire.fail(1).is_err(), "both sources have been tried by now");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fresh_install_writes_only_the_manifests_files() {
        let dir = tempdir("fresh");
        let (m, assets) = basic_release();
        let dl = arc(Fake::new("v1.0.0", &m, assets));
        let r = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();

        assert_eq!(r.written.len(), 2);
        assert_eq!(std::fs::read(dir.join("game/bin/win64/winmm.dll")).unwrap(), b"dll");
        assert_eq!(std::fs::read(dir.join("game/dota/a.vpk")).unwrap(), b"vpk");
        assert!(!dir.join(WINMM_ORIG).exists(), "no system DLL is copied into the game folder");
        let st = InstalledState::load(&dir).unwrap();
        assert_eq!(st.version, "1.0.0");
        assert_eq!(st.files.len(), 2);
        assert!(!st.winmm_orig_created, "the legacy lineage flag is never newly set");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_legacy_winmm_orig_survives_an_update_and_is_collected_by_uninstall() {
        let dir = tempdir("legacy-winmm");
        let (m, assets) = basic_release();
        let dl = arc(Fake::new("v1.0.0", &m, assets));
        install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();

        std::fs::write(dir.join(WINMM_ORIG), b"SYSTEM WINMM").unwrap();
        let mut st = InstalledState::load(&dir).unwrap();
        st.winmm_orig_created = true;
        st.save(&dir).unwrap();

        let m2 = m.replace("\"version\": \"1.0.0\"", "\"version\": \"1.0.1\"");
        let dl2 = arc(Fake::new("v1.0.1", &m2, vec![("winmm.dll", b"dll"), ("a.vpk", b"vpk")]));
        install(&settings(&dir), &mod_wire(dl2.clone()), None, None, &InstallScope::full()).unwrap();
        assert!(
            InstalledState::load(&dir).unwrap().winmm_orig_created,
            "the lineage flag must survive an update"
        );
        assert!(dir.join(WINMM_ORIG).exists(), "an update does not delete it either");

        let r = uninstall(&settings(&dir)).unwrap();
        assert!(r.winmm_orig_removed, "uninstall still collects a legacy winmm_orig.dll");
        assert!(!dir.join(WINMM_ORIG).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_manifest_remove_retires_the_legacy_winmm_orig_for_good() {
        let dir = tempdir("winmm-remove");
        let (m, assets) = basic_release();
        let dl = arc(Fake::new("v1.0.0", &m, assets));
        install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();

        std::fs::write(dir.join(WINMM_ORIG), b"SYSTEM WINMM").unwrap();
        let mut st = InstalledState::load(&dir).unwrap();
        st.winmm_orig_created = true;
        st.save(&dir).unwrap();

        let m2 = serde_json::json!({
            "version": "1.0.1",
            "files": [
                file_json("winmm.dll", "game/bin/win64/winmm.dll", b"dll"),
                file_json("a.vpk", "game/dota/a.vpk", b"vpk"),
            ],
            "remove": [ { "dest": WINMM_ORIG } ]
        })
        .to_string();
        let dl2 = arc(Fake::new("v1.0.1", &m2, vec![("winmm.dll", b"dll"), ("a.vpk", b"vpk")]));
        let r = install(&settings(&dir), &mod_wire(dl2.clone()), None, None, &InstallScope::full()).unwrap();

        assert!(r.removed.contains(&WINMM_ORIG.to_string()), "the removal ran: {:?}", r.removed);
        assert!(!dir.join(WINMM_ORIG).exists(), "and the file is gone");
        assert!(
            !dir.join(VANILLA_DIR).join(WINMM_ORIG).exists(),
            "our own file must not be preserved as a vanilla original"
        );

        uninstall(&settings(&dir)).unwrap();
        assert!(!dir.join(WINMM_ORIG).exists(), "and it stays gone across an uninstall");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_placement_still_rolls_the_original_back() {
        let dir = tempdir("commit-rollback");
        let dest = "game/bin/win64/winmm.dll";
        std::fs::create_dir_all(dir.join("game/bin/win64")).unwrap();
        std::fs::write(dir.join(dest), b"VANILLA").unwrap();

        let manifest = Manifest::parse(basic_release().0.as_bytes()).unwrap();
        let fe = FileEntry {
            name: Some("winmm.dll".to_string()),
            dest: dest.to_string(),
            sha256: sha(b"new"),
            size: 3,
        };
        let ctx = Ctx {
            game_dir: dir.clone(),
            backup_root: dir.join(BACKUP_DIR).join("active"),
            vanilla_root: dir.join(VANILLA_DIR),
            user_root: dir.join(USER_DIR),
            prev_dests: HashSet::new(),
            trust_prev: true,
            user_changed: HashSet::new(),
            prev_winmm_created: false,
        };
        let staged = vec![(&fe, dir.join(STAGING_DIR).join("s0"))];
        let resolved = vec![fe.clone()];
        let job = CommitJob {
            staged: &staged,
            removals: &[],
            resolved: &resolved,
            statuses: &[],
            prev: None,
            partial: false,
            manifest: &manifest,
        };

        let mut committed = Vec::new();
        assert!(commit(&ctx, &job, &mut committed).is_err(), "placement should fail");
        rollback(&committed);
        assert_eq!(
            std::fs::read(dir.join(dest)).unwrap(),
            b"VANILLA",
            "the original must be back at its dest, not stranded in the backup store"
        );
        assert!(!dir.join(PLACED_MARKER).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_aborted_first_download_still_preserves_vanilla_originals_on_retry() {
        use crate::downloader::{Asset, ChunkProgress, Release};
        struct FailA {
            inner: Fake,
        }
        impl Downloader for FailA {
            fn fetch_release(&self, r: &str, t: Option<&str>) -> Result<Release> {
                self.inner.fetch_release(r, t)
            }
            fn fetch_releases(&self, r: &str) -> Result<Vec<Release>> {
                self.inner.fetch_releases(r)
            }
            fn download(&self, a: &Asset) -> Result<Vec<u8>> {
                self.inner.download(a)
            }
            fn download_to(
                &self,
                a: &Asset,
                d: &Path,
                r: u64,
                p: ChunkProgress,
            ) -> Result<(u64, String)> {
                if a.name == "a.vpk" {
                    std::fs::write(d, b"v")?;
                    anyhow::bail!("simulated abort");
                }
                self.inner.download_to(a, d, r, p)
            }
        }

        let dir = tempdir("aborted-first-vanilla");
        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        std::fs::write(dir.join("game/dota/a.vpk"), b"STOCK ORIGINAL").unwrap();

        let (m, assets) = basic_release();
        let failing = arc(FailA { inner: Fake::new("v1.0.0", &m, assets.clone()) });
        assert!(install(&settings(&dir), &mod_wire(failing), None, None, &InstallScope::full()).is_err());
        assert!(!dir.join(PLACED_MARKER).exists());
        assert!(dir.join(CACHE_DIR).join(format!("{}.part", sha(b"vpk"))).exists());
        assert_eq!(std::fs::read(dir.join("game/dota/a.vpk")).unwrap(), b"STOCK ORIGINAL");

        let ok = arc(Fake::new("v1.0.0", &m, assets));
        install(&settings(&dir), &mod_wire(ok), None, None, &InstallScope::full()).unwrap();
        assert_eq!(std::fs::read(dir.join("game/dota/a.vpk")).unwrap(), b"vpk");
        assert_eq!(
            std::fs::read(dir.join(VANILLA_DIR).join("game/dota/a.vpk")).unwrap(),
            b"STOCK ORIGINAL"
        );

        let u = uninstall(&settings(&dir)).unwrap();
        assert!(u.restored.iter().any(|d| d == "game/dota/a.vpk"));
        assert_eq!(std::fs::read(dir.join("game/dota/a.vpk")).unwrap(), b"STOCK ORIGINAL");
        assert!(!dir.join(PLACED_MARKER).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lost_state_file_does_not_turn_our_own_file_into_a_vanilla_original() {
        let dir = tempdir("lost-state");
        let (m1, assets1) = basic_release();
        install(&settings(&dir), &mod_wire(arc(Fake::new("v1.0.0", &m1, assets1))), None, None, &InstallScope::full())
        .unwrap();
        std::fs::remove_file(InstalledState::path(&dir)).unwrap();

        let m2 = serde_json::json!({
            "version": "2.0.0",
            "files": [
                file_json("winmm.dll", "game/bin/win64/winmm.dll", b"dll2"),
                file_json("a.vpk", "game/dota/a.vpk", b"vpk"),
            ]
        })
        .to_string();
        let dl2 = arc(Fake::new("v2.0.0", &m2, vec![("winmm.dll", b"dll2"), ("a.vpk", b"vpk")]));
        install(&settings(&dir), &mod_wire(dl2.clone()), None, None, &InstallScope::full()).unwrap();

        assert!(
            !dir.join(VANILLA_DIR).join("game/bin/win64/winmm.dll").exists(),
            "our own v1 shim must not be preserved as a vanilla original"
        );
        uninstall(&settings(&dir)).unwrap();
        assert!(
            !dir.join("game/bin/win64/winmm.dll").exists(),
            "uninstall must leave the dest empty, not restore the shim it mistook for stock"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn noop_install_heals_a_missing_state_file() {
        let dir = tempdir("heal");
        let (m, assets) = basic_release();
        let dl = arc(Fake::new("v1.0.0", &m, assets));
        install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();
        std::fs::remove_file(InstalledState::path(&dir)).unwrap();
        assert!(InstalledState::load(&dir).is_none());

        let r = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();
        assert!(r.written.is_empty() && r.removed.is_empty());
        assert_eq!(r.up_to_date, 2);
        let st = InstalledState::load(&dir).unwrap();
        assert_eq!(st.files.len(), 2);
        assert!(!st.winmm_orig_created);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deselected_toggle_file_is_removed_on_next_install() {
        let dir = tempdir("orphan");
        let m = serde_json::json!({
            "version": "1.0.0",
            "files": [ file_json("a.vpk", "game/dota/a.vpk", b"vpk") ],
            "options": [
                { "id": "fx", "kind": "toggle", "label": "FX", "default": false,
                  "files": [ file_json("fx.vpk", "game/dota/fx.vpk", b"fx") ] }
            ]
        })
        .to_string();
        let dl = arc(Fake::new("v1.0.0", &m, vec![("a.vpk", b"vpk"), ("fx.vpk", b"fx")]));

        let mut s = settings(&dir);
        s.selections.insert("fx".into(), serde_json::json!(true));
        install(&s, &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();
        assert!(dir.join("game/dota/fx.vpk").exists());

        s.selections.insert("fx".into(), serde_json::json!(false));
        let r = install(&s, &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();
        assert_eq!(r.removed, vec!["game/dota/fx.vpk".to_string()]);
        assert!(!dir.join("game/dota/fx.vpk").exists());
        let st = InstalledState::load(&dir).unwrap();
        assert!(!st.files.iter().any(|f| f.dest == "game/dota/fx.vpk"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uninstall_reverts_to_stock() {
        let dir = tempdir("uninstall");
        let (m, assets) = basic_release();
        let dl = arc(Fake::new("v1.0.0", &m, assets));
        install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();

        let r = uninstall(&settings(&dir)).unwrap();
        assert_eq!(r.deleted.len(), 2);
        assert!(!r.winmm_orig_removed);
        assert!(!dir.join("game/bin/win64/winmm.dll").exists());
        assert!(!dir.join("game/dota/a.vpk").exists());
        assert!(!dir.join(WINMM_ORIG).exists());
        assert!(InstalledState::load(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_preexisting_loose_original_survives_install_and_uninstall() {
        let dir = tempdir("preexisting");
        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        std::fs::write(dir.join("game/dota/a.vpk"), b"STOCK ORIGINAL").unwrap();

        let (m, assets) = basic_release();
        let dl = arc(Fake::new("v1.0.0", &m, assets));
        install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();

        assert_eq!(std::fs::read(dir.join("game/dota/a.vpk")).unwrap(), b"vpk");
        assert_eq!(
            std::fs::read(dir.join(VANILLA_DIR).join("game/dota/a.vpk")).unwrap(),
            b"STOCK ORIGINAL"
        );

        let r = uninstall(&settings(&dir)).unwrap();
        assert!(r.restored.iter().any(|d| d == "game/dota/a.vpk"));
        assert_eq!(std::fs::read(dir.join("game/dota/a.vpk")).unwrap(), b"STOCK ORIGINAL");
        assert!(!dir.join(VANILLA_DIR).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_adopted_hash_matching_install_deletes_the_dest_on_uninstall() {
        let dir = tempdir("adopted");
        std::fs::create_dir_all(dir.join("game/bin/win64")).unwrap();
        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        std::fs::write(dir.join("game/bin/win64/winmm.dll"), b"dll").unwrap();
        std::fs::write(dir.join("game/dota/a.vpk"), b"vpk").unwrap();

        let (m, assets) = basic_release();
        let dl = arc(Fake::new("v1.0.0", &m, assets));
        install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();

        let r = uninstall(&settings(&dir)).unwrap();
        assert!(r.deleted.iter().any(|d| d == "game/dota/a.vpk"));
        assert!(!dir.join("game/dota/a.vpk").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_foreign_file_at_a_remove_dest_is_removed_preserved_and_stays_removed() {
        let dir = tempdir("remove-foreign");
        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        std::fs::write(dir.join("game/dota/stale.vpk"), b"old").unwrap();
        let m = serde_json::json!({
            "version": "1.0.0",
            "files": [ file_json("a.vpk", "game/dota/a.vpk", b"vpk") ],
            "remove": [ { "dest": "game/dota/stale.vpk" } ]
        })
        .to_string();
        let dl = arc(Fake::new("v1.0.0", &m, vec![("a.vpk", b"vpk")]));

        let r = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();
        assert_eq!(r.removed, vec!["game/dota/stale.vpk".to_string()]);
        assert!(!dir.join("game/dota/stale.vpk").exists());
        assert_eq!(
            std::fs::read(dir.join(VANILLA_DIR).join("game/dota/stale.vpk")).unwrap(),
            b"old"
        );
        let rel = dl.fetch_release("r", None).unwrap();
        let chk = engine::check(&settings(&dir), dl.as_ref(), &rel).unwrap();
        assert_eq!(chk.changes(), 0, "plan must not re-flag the removed file");

        let u = uninstall(&settings(&dir)).unwrap();
        assert!(u.restored.contains(&"game/dota/stale.vpk".to_string()));
        assert_eq!(std::fs::read(dir.join("game/dota/stale.vpk")).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_restored_vanilla_original_at_a_remove_dest_stays_restored() {
        let dir = tempdir("remove-restore");
        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        std::fs::write(dir.join("game/dota/sound.vpk"), b"STOCK").unwrap();

        let m1 = serde_json::json!({
            "version": "1.0.0",
            "files": [
                file_json("a.vpk", "game/dota/a.vpk", b"vpk"),
                file_json("sound.vpk", "game/dota/sound.vpk", b"PHOENIX"),
            ]
        })
        .to_string();
        let dl1 =
            arc(Fake::new("v1.0.0", &m1, vec![("a.vpk", b"vpk"), ("sound.vpk", b"PHOENIX")]));
        install(&settings(&dir), &mod_wire(dl1.clone()), None, None, &InstallScope::full()).unwrap();
        assert_eq!(
            std::fs::read(dir.join(VANILLA_DIR).join("game/dota/sound.vpk")).unwrap(),
            b"STOCK"
        );

        let m2 = serde_json::json!({
            "version": "2.0.0",
            "files": [ file_json("a.vpk", "game/dota/a.vpk", b"vpk") ],
            "remove": [ { "dest": "game/dota/sound.vpk" } ]
        })
        .to_string();
        let dl2 = arc(Fake::new("v2.0.0", &m2, vec![("a.vpk", b"vpk")]));
        let r = install(&settings(&dir), &mod_wire(dl2.clone()), None, None, &InstallScope::full()).unwrap();
        assert_eq!(r.removed, vec!["game/dota/sound.vpk".to_string()]);
        assert_eq!(std::fs::read(dir.join("game/dota/sound.vpk")).unwrap(), b"STOCK");
        let st = InstalledState::load(&dir).unwrap();
        assert_eq!(st.restored, vec!["game/dota/sound.vpk".to_string()]);

        let rel = dl2.fetch_release("r", None).unwrap();
        let chk = engine::check(&settings(&dir), dl2.as_ref(), &rel).unwrap();
        assert_eq!(chk.changes(), 0, "restored original re-flagged: {:?}", chk.files);

        install(&settings(&dir), &mod_wire(dl2.clone()), None, None, &InstallScope::full()).unwrap();
        assert_eq!(
            InstalledState::load(&dir).unwrap().restored,
            vec!["game/dota/sound.vpk".to_string()]
        );
        let rel = dl2.fetch_release("r", None).unwrap();
        let chk = engine::check(&settings(&dir), dl2.as_ref(), &rel).unwrap();
        assert_eq!(chk.changes(), 0);

        uninstall(&settings(&dir)).unwrap();
        assert_eq!(std::fs::read(dir.join("game/dota/sound.vpk")).unwrap(), b"STOCK");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reshipped_dest_drops_the_restored_record_and_represerves_the_original() {
        let dir = tempdir("remove-restore-reship");
        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        std::fs::write(dir.join("game/dota/sound.vpk"), b"STOCK").unwrap();
        let ship = |ver: &str, with_sound: bool, removes: bool| {
            let mut files = vec![file_json("a.vpk", "game/dota/a.vpk", b"vpk")];
            if with_sound {
                files.push(file_json("sound.vpk", "game/dota/sound.vpk", b"PHOENIX"));
            }
            let mut m = serde_json::json!({ "version": ver, "files": files });
            if removes {
                m["remove"] = serde_json::json!([{ "dest": "game/dota/sound.vpk" }]);
            }
            m.to_string()
        };

        let dl1 = arc(Fake::new(
            "v1",
            &ship("1.0.0", true, false),
            vec![("a.vpk", b"vpk"), ("sound.vpk", b"PHOENIX")],
        ));
        install(&settings(&dir), &mod_wire(dl1.clone()), None, None, &InstallScope::full()).unwrap();
        let dl2 = arc(Fake::new("v2", &ship("2.0.0", false, true), vec![("a.vpk", b"vpk")]));
        install(&settings(&dir), &mod_wire(dl2.clone()), None, None, &InstallScope::full()).unwrap();
        let dl3 = arc(Fake::new(
            "v3",
            &ship("3.0.0", true, false),
            vec![("a.vpk", b"vpk"), ("sound.vpk", b"PHOENIX")],
        ));
        install(&settings(&dir), &mod_wire(dl3.clone()), None, None, &InstallScope::full()).unwrap();

        let st = InstalledState::load(&dir).unwrap();
        assert!(st.restored.is_empty(), "a shipped dest must not stay recorded: {:?}", st.restored);
        assert_eq!(std::fs::read(dir.join("game/dota/sound.vpk")).unwrap(), b"PHOENIX");
        uninstall(&settings(&dir)).unwrap();
        assert_eq!(std::fs::read(dir.join("game/dota/sound.vpk")).unwrap(), b"STOCK");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn a_read_only_target_fails_with_a_permission_error_not_game_running() {
        let dir = tempdir("denied");
        let (m, assets) = basic_release();
        let dl = arc(Fake::new("v1.0.0", &m, assets));
        install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();

        let target = dir.join("game/bin/win64/winmm.dll");
        let mut perm = std::fs::metadata(&target).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&target, perm.clone()).unwrap();

        let m2 = serde_json::json!({
            "version": "1.0.1",
            "files": [ file_json("winmm.dll", "game/bin/win64/winmm.dll", b"dll2") ]
        })
        .to_string();
        let dl2 = arc(Fake::new("v1.0.1", &m2, vec![("winmm.dll", b"dll2")]));
        let err = install(&settings(&dir), &mod_wire(dl2.clone()), None, None, &InstallScope::full()).unwrap_err();
        assert!(
            !err.chain().any(|c| c.downcast_ref::<engine::GameRunning>().is_some()),
            "a permissions problem must not be diagnosed as the game running: {err:#}"
        );
        assert!(format!("{err:#}").contains("write access"), "got: {err:#}");

        perm.set_readonly(false);
        std::fs::set_permissions(&target, perm).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_locked_target_fails_with_game_running_before_downloading() {
        let dir = tempdir("locked");
        let (m, assets) = basic_release();
        let dl = arc(Fake::new("v1.0.0", &m, assets));
        install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();

        use std::os::windows::fs::OpenOptionsExt;
        let mut lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(dir.join("game/bin/win64/winmm.dll"))
            .unwrap();

        let m2 = serde_json::json!({
            "version": "1.0.1",
            "files": [
                file_json("winmm.dll", "game/bin/win64/winmm.dll", b"dll2"),
                file_json("a.vpk", "game/dota/a.vpk", b"vpk"),
            ]
        })
        .to_string();
        let dl2 = arc(Fake::new("v1.0.1", &m2, vec![("winmm.dll", b"dll2"), ("a.vpk", b"vpk")]));
        let err = install(&settings(&dir), &mod_wire(dl2.clone()), None, None, &InstallScope::full()).unwrap_err();
        assert!(
            err.chain().any(|c| c.downcast_ref::<engine::GameRunning>().is_some()),
            "expected GameRunning in the error chain, got: {err:#}"
        );
        use std::io::Read as _;
        let mut buf = Vec::new();
        lock.read_to_end(&mut buf).unwrap();
        assert_eq!(buf, b"dll");

        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uninstall_keeps_a_file_somebody_changed() {
        let dir = tempdir("uninstall-modified");
        let (m, assets) = basic_release();
        let dl = arc(Fake::new("v1.0.0", &m, assets));
        install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();

        let state = InstalledState::load(&dir).unwrap();
        let victim = state.files[0].dest.clone();
        let untouched = state.files[1].dest.clone();
        std::fs::write(dir.join(&victim), b"I edited this").unwrap();

        let r = uninstall(&settings(&dir)).unwrap();
        assert_eq!(r.kept, vec![victim.clone()]);
        assert_eq!(
            std::fs::read(dir.join(&victim)).unwrap(),
            b"I edited this",
            "revert must not mean deleting work the launcher did not do"
        );
        assert!(r.deleted.contains(&untouched), "the untouched file still reverts");
        assert!(!dir.join(&untouched).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_edited_phoenix_file_goes_to_user_dir_without_poisoning_vanilla_or_clobbering() {
        let dir = tempdir("user-backup-no-poison");
        let (m, assets) = basic_release();
        let dl = arc(Fake::new("v1.0.0", &m, assets));
        install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();

        let dest = "game/dota/a.vpk";
        std::fs::write(dir.join(dest), b"USER EDIT 1").unwrap();
        install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();

        assert!(!dir.join(VANILLA_DIR).join(dest).exists());
        assert_eq!(std::fs::read(dir.join(USER_DIR).join(dest)).unwrap(), b"USER EDIT 1");

        std::fs::write(dir.join(dest), b"USER EDIT 2").unwrap();
        install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();

        assert!(!dir.join(VANILLA_DIR).join(dest).exists());
        assert_eq!(std::fs::read(dir.join(USER_DIR).join(dest)).unwrap(), b"USER EDIT 1");
        assert_eq!(
            std::fs::read(dir.join(USER_DIR).join(format!("{dest}.1"))).unwrap(),
            b"USER EDIT 2"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_apply_preserves_version_and_merges_only_touched_state_entries() {
        let dir = tempdir("partial-state-merge");
        let m1 = serde_json::json!({
            "version": "1.0.0",
            "files": [
                file_json("winmm.dll", "game/bin/win64/winmm.dll", b"dll1"),
                file_json("a.vpk", "game/dota/a.vpk", b"vpk1"),
                file_json("old.vpk", "game/dota/old.vpk", b"old1"),
            ]
        })
        .to_string();
        let dl1 = arc(Fake::new(
            "v1.0.0",
            &m1,
            vec![("winmm.dll", b"dll1"), ("a.vpk", b"vpk1"), ("old.vpk", b"old1")],
        ));
        install(&settings(&dir), &mod_wire(dl1), None, None, &InstallScope::full()).unwrap();

        std::fs::write(dir.join("game/dota/a.vpk"), b"user-edit").unwrap();

        let m2 = serde_json::json!({
            "version": "2.0.0",
            "files": [
                file_json("winmm.dll", "game/bin/win64/winmm.dll", b"dll2"),
                file_json("a.vpk", "game/dota/a.vpk", b"vpk2"),
                file_json("new.vpk", "game/dota/new.vpk", b"new2"),
            ]
        })
        .to_string();
        let dl2 = arc(Fake::new(
            "v2.0.0",
            &m2,
            vec![("winmm.dll", b"dll2"), ("a.vpk", b"vpk2"), ("new.vpk", b"new2")],
        ));
        let only = InstallScope::Only(["game/dota/a.vpk".to_string()].into_iter().collect());
        let r = install(&settings(&dir), &mod_wire(dl2.clone()), None, None, &only).unwrap();
        assert_eq!(r.written, vec!["game/dota/a.vpk".to_string()]);
        assert!(r.removed.is_empty());

        let st = InstalledState::load(&dir).unwrap();
        assert_eq!(st.version, "1.0.0");
        let by_dest: HashMap<&str, &str> =
            st.files.iter().map(|f| (f.dest.as_str(), f.sha256.as_str())).collect();
        assert_eq!(by_dest.get("game/dota/a.vpk").copied(), Some(sha(b"vpk2").as_str()));
        assert_eq!(by_dest.get("game/bin/win64/winmm.dll").copied(), Some(sha(b"dll1").as_str()));
        assert_eq!(by_dest.get("game/dota/old.vpk").copied(), Some(sha(b"old1").as_str()));
        assert!(!by_dest.contains_key("game/dota/new.vpk"));

        let r2 = install(&settings(&dir), &mod_wire(dl2), None, None, &only).unwrap();
        assert!(r2.written.is_empty() && r2.removed.is_empty());
        let st2 = InstalledState::load(&dir).unwrap();
        assert_eq!(st2.version, "1.0.0");
        let by_dest2: HashMap<&str, &str> =
            st2.files.iter().map(|f| (f.dest.as_str(), f.sha256.as_str())).collect();
        assert_eq!(by_dest2.get("game/bin/win64/winmm.dll").copied(), Some(sha(b"dll1").as_str()));
        assert_eq!(by_dest2.get("game/dota/old.vpk").copied(), Some(sha(b"old1").as_str()));
        assert!(!by_dest2.contains_key("game/dota/new.vpk"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn full_update_with_overwrite_kept_bumps_version_drops_orphans_and_prunes_retired_pins() {
        let dir = tempdir("full-update-overwrite-kept");
        let m1 = serde_json::json!({
            "version": "1.0.0",
            "files": [
                file_json("winmm.dll", "game/bin/win64/winmm.dll", b"dll1"),
                file_json("keep.vpk", "game/dota/keep.vpk", b"keep1"),
                file_json("take.vpk", "game/dota/take.vpk", b"take1"),
                file_json("retired.vpk", "game/dota/retired.vpk", b"ret1"),
            ]
        })
        .to_string();
        let dl1 = arc(Fake::new(
            "v1.0.0",
            &m1,
            vec![
                ("winmm.dll", b"dll1"),
                ("keep.vpk", b"keep1"),
                ("take.vpk", b"take1"),
                ("retired.vpk", b"ret1"),
            ],
        ));
        install(&settings(&dir), &mod_wire(dl1), None, None, &InstallScope::full()).unwrap();

        std::fs::write(dir.join("game/dota/keep.vpk"), b"my-keep").unwrap();
        std::fs::write(dir.join("game/dota/take.vpk"), b"my-take").unwrap();
        std::fs::write(dir.join("game/dota/retired.vpk"), b"my-retired").unwrap();
        let mut keep = crate::keep::KeepList::default();
        keep.pin("game/dota/keep.vpk", &sha(b"my-keep"), Some(sha(b"keep1")));
        keep.pin("game/dota/take.vpk", &sha(b"my-take"), Some(sha(b"take1")));
        keep.pin("game/dota/retired.vpk", &sha(b"my-retired"), Some(sha(b"ret1")));
        keep.save(&dir).unwrap();

        let m2 = serde_json::json!({
            "version": "2.0.0",
            "files": [
                file_json("winmm.dll", "game/bin/win64/winmm.dll", b"dll2"),
                file_json("keep.vpk", "game/dota/keep.vpk", b"keep1"),
                file_json("take.vpk", "game/dota/take.vpk", b"take1"),
            ]
        })
        .to_string();
        let dl2 = arc(Fake::new(
            "v2.0.0",
            &m2,
            vec![("winmm.dll", b"dll2"), ("keep.vpk", b"keep1"), ("take.vpk", b"take1")],
        ));
        let scope = InstallScope::Full {
            overwrite_kept: ["game/dota/take.vpk".to_string()].into_iter().collect(),
        };
        let r = install(&settings(&dir), &mod_wire(dl2), None, None, &scope).unwrap();
        assert!(r.written.contains(&"game/bin/win64/winmm.dll".to_string()));
        assert!(r.written.contains(&"game/dota/take.vpk".to_string()));
        assert!(!r.written.contains(&"game/dota/keep.vpk".to_string()));

        assert_eq!(std::fs::read(dir.join("game/dota/take.vpk")).unwrap(), b"take1");
        assert_eq!(std::fs::read(dir.join("game/dota/keep.vpk")).unwrap(), b"my-keep");
        assert_eq!(std::fs::read(dir.join("game/dota/retired.vpk")).unwrap(), b"my-retired");

        let st = InstalledState::load(&dir).unwrap();
        assert_eq!(st.version, "2.0.0");
        assert!(!st.files.iter().any(|f| f.dest == "game/dota/retired.vpk"));

        let pins = crate::keep::KeepList::load(&dir);
        assert!(pins.files.contains_key("game/dota/keep.vpk"));
        assert!(!pins.files.contains_key("game/dota/take.vpk"));
        assert!(!pins.files.contains_key("game/dota/retired.vpk"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
