use anyhow::{anyhow, bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

use super::acquire::{build_acqs, costs_of, obtain_all_tagged, Acq, CacheIndex, DL_WORKERS};
use super::paths::{
    clear_dir_files, ensure_disk_space, free_space, probe_writable, BASE_CACHE_SUBDIR, CACHE_DIR,
    VANILLA_DIR,
};
use crate::keep::KeepList;
use crate::manifest::{FileEntry, Manifest};
use crate::source::Wire;
use crate::state::InstalledState;
use crate::{engine, verify};

const PLAN_GRAIN: u64 = 16;
const BIG_FILE_BYTES: u64 = 32 * 1024 * 1024;
const BIG_FILE_TICK_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseAction {
    UpToDate,
    Missing,
    Differs,
    Unreadable,
    Kept,
    Skipped,
}

impl BaseAction {
    pub fn writes(self) -> bool {
        matches!(self, BaseAction::Missing | BaseAction::Differs | BaseAction::Unreadable)
    }

    pub fn word(self) -> &'static str {
        match self {
            BaseAction::UpToDate => "intact",
            BaseAction::Missing => "missing",
            BaseAction::Differs => "modified",
            BaseAction::Unreadable => "unreadable",
            BaseAction::Kept => "kept",
            BaseAction::Skipped => "skipped",
        }
    }
}

#[derive(Debug)]
pub struct BaseStatus {
    pub action: BaseAction,
    pub entry: FileEntry,
    pub local_size: Option<u64>,
    pub mtime: Option<u64>,
    pub superseded: bool,
    target: PathBuf,
}

impl BaseStatus {
    pub fn dest(&self) -> &str {
        &self.entry.dest
    }
}

#[derive(Debug)]
pub struct BaseReport {
    pub version: String,
    pub written: usize,
    pub up_to_date: usize,
    #[cfg_attr(not(test), allow(dead_code))]
    pub skipped: usize,
    pub bytes: u64,
}

pub fn base_costs(manifest: &Manifest, statuses: &[BaseStatus]) -> Result<(u64, u64, u64)> {
    base_costs_for(manifest, statuses.iter().filter(|s| s.action.writes()))
}

pub fn base_costs_for<'a>(
    manifest: &Manifest,
    statuses: impl Iterator<Item = &'a BaseStatus>,
) -> Result<(u64, u64, u64)> {
    let acqs = build_acqs(
        &manifest.bundles,
        statuses.map(|s| (s.entry.name.as_deref(), s.entry.sha256.as_str(), s.entry.size)),
    )?;
    Ok(costs_of(&acqs))
}

pub fn base_plan(
    game_dir: &Path,
    manifest: &Manifest,
    progress: engine::Progress,
    op: &'static str,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<BaseStatus>> {
    base_plan_of(game_dir, manifest, progress, op, cancel, None)
}

pub fn base_plan_of(
    game_dir: &Path,
    manifest: &Manifest,
    progress: engine::Progress,
    op: &'static str,
    cancel: Option<&AtomicBool>,
    only: Option<&HashSet<String>>,
) -> Result<Vec<BaseStatus>> {
    let cancelled = || cancel.is_some_and(|c| c.load(Ordering::Relaxed));
    if cancelled() {
        return Err(anyhow!(engine::Cancelled));
    }
    if only.is_some_and(HashSet::is_empty) {
        return Ok(Vec::new());
    }
    let resolved_storage;
    let entries: Vec<&FileEntry> = if manifest.options.is_empty() {
        match only {
            Some(want) => manifest.files.iter().filter(|f| want.contains(&f.dest)).collect(),
            None => manifest.files.iter().collect(),
        }
    } else {
        resolved_storage = engine::resolve(manifest, &Default::default());
        match only {
            Some(want) => resolved_storage.iter().filter(|f| want.contains(&f.dest)).collect(),
            None => resolved_storage.iter().collect(),
        }
    };
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let shim_managed: HashSet<String> = InstalledState::load(game_dir)
        .map(|s| s.files.into_iter().map(|f| f.dest).collect())
        .unwrap_or_default();
    let keep = KeepList::load(game_dir);
    let vanilla_root = game_dir.join(VANILLA_DIR);
    let has_vanilla = vanilla_root.exists();
    let total = entries.len() as u64;

    let slots: Mutex<Vec<Option<BaseStatus>>> =
        Mutex::new((0..entries.len()).map(|_| None).collect());
    let next = AtomicUsize::new(0);
    let done = AtomicU64::new(0);
    std::thread::scope(|s| {
        for _ in 0..hash_workers().min(entries.len().max(1)) {
            s.spawn(|| loop {
                if cancelled() {
                    return;
                }
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= entries.len() {
                    return;
                }
                let fe = entries[i];
                let tick = |read: u64| {
                    if let Some(p) = progress {
                        p(engine::OpProgress {
                            op,
                            phase: "plan",
                            current: done.load(Ordering::Relaxed),
                            total,
                            item: Some(fe.dest.clone()),
                            bytes_done: Some(read),
                            bytes_total: Some(fe.size),
                            done: false,
                        });
                    }
                };
                let on_read: Option<&dyn Fn(u64)> = progress.map(|_| &tick as &dyn Fn(u64));
                let st =
                    plan_one(game_dir, &vanilla_root, has_vanilla, &shim_managed, &keep, fe, on_read);
                let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                if let Some(p) = progress {
                    if d.is_multiple_of(PLAN_GRAIN) || d == total {
                        p(engine::OpProgress {
                            op,
                            phase: "plan",
                            current: d,
                            total,
                            item: Some(fe.dest.clone()),
                            bytes_done: None,
                            bytes_total: None,
                            done: !st.action.writes(),
                        });
                    }
                }
                slots.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(st);
            });
        }
    });
    if cancelled() {
        return Err(anyhow!(engine::Cancelled));
    }
    Ok(slots
        .into_inner()
        .unwrap_or_else(|e| e.into_inner())
        .into_iter()
        .flatten()
        .collect())
}

fn base_target_path(
    game_dir: &Path,
    vanilla_root: &Path,
    has_vanilla: bool,
    shim_managed: &HashSet<String>,
    dest: &str,
) -> PathBuf {
    if shim_managed.contains(dest) {
        return vanilla_root.join(dest);
    }
    let live = game_dir.join(dest);
    if has_vanilla && !live.exists() {
        let vanilla = vanilla_root.join(dest);
        if vanilla.exists() {
            return vanilla;
        }
    }
    live
}

fn resolve_target_meta(
    game_dir: &Path,
    vanilla_root: &Path,
    has_vanilla: bool,
    shim_managed: &HashSet<String>,
    dest: &str,
) -> (PathBuf, Option<std::io::Result<std::fs::Metadata>>) {
    if shim_managed.contains(dest) {
        let vanilla = vanilla_root.join(dest);
        if !has_vanilla {
            return (vanilla, None);
        }
        return match std::fs::metadata(&vanilla) {
            Ok(md) => (vanilla, Some(Ok(md))),
            Err(_) => (vanilla, None),
        };
    }
    let live = game_dir.join(dest);
    match std::fs::metadata(&live) {
        Ok(md) => (live, Some(Ok(md))),
        Err(e) => {
            if has_vanilla {
                let vanilla = vanilla_root.join(dest);
                if let Ok(md) = std::fs::metadata(&vanilla) {
                    return (vanilla, Some(Ok(md)));
                }
            }
            (live, Some(Err(e)))
        }
    }
}

pub fn base_paths(game_dir: &Path) -> impl Fn(&str) -> PathBuf + '_ {
    let shim_managed: HashSet<String> = InstalledState::load(game_dir)
        .map(|s| s.files.into_iter().map(|f| f.dest).collect())
        .unwrap_or_default();
    let vanilla_root = game_dir.join(VANILLA_DIR);
    let has_vanilla = vanilla_root.exists();
    move |dest| base_target_path(game_dir, &vanilla_root, has_vanilla, &shim_managed, dest)
}

fn plan_one(
    game_dir: &Path,
    vanilla_root: &Path,
    has_vanilla: bool,
    shim_managed: &HashSet<String>,
    keep: &KeepList,
    fe: &FileEntry,
    on_read: Option<&dyn Fn(u64)>,
) -> BaseStatus {
    let (target, meta) =
        resolve_target_meta(game_dir, vanilla_root, has_vanilla, shim_managed, &fe.dest);
    let pinned = keep.files.contains_key(&fe.dest);
    let mut local_size = None;
    let mut mtime = None;
    let mut superseded = false;

    let action = match meta {
        None => BaseAction::Skipped,
        Some(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => BaseAction::Missing,
        Some(Err(_)) => BaseAction::Unreadable,
        Some(Ok(md)) => {
            let size = md.len();
            let modified = md.modified().ok();
            local_size = Some(size);
            mtime = modified
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs());
            if size != fe.size && !pinned {
                BaseAction::Differs
            } else {
                let (every, cb) = if fe.size >= BIG_FILE_BYTES {
                    (BIG_FILE_TICK_BYTES, on_read)
                } else {
                    (0, None)
                };
                match verify::sha256_file_cached_meta(&target, size, modified, every, cb) {
                    Ok(h) if h == fe.sha256 => BaseAction::UpToDate,
                    Ok(h) if keep.is_kept(&fe.dest, &h, Some(&fe.sha256)) => BaseAction::Kept,
                    Ok(h) if keep.superseded(&fe.dest, &h, Some(&fe.sha256)) => {
                        superseded = true;
                        BaseAction::Differs
                    }
                    Ok(_) => BaseAction::Differs,
                    Err(_) => BaseAction::Unreadable,
                }
            }
        }
    };
    BaseStatus { action, entry: fe.clone(), local_size, mtime, superseded, target }
}

#[cfg(test)]
pub fn base_cached(game_dir: &Path, manifest: &Manifest, statuses: &[BaseStatus]) -> u64 {
    let cache = game_dir.join(CACHE_DIR).join(BASE_CACHE_SUBDIR);
    let index = CacheIndex::scan(&cache);
    if index.is_empty() {
        return 0;
    }
    let writes: Vec<&FileEntry> = statuses
        .iter()
        .filter(|s| s.action.writes())
        .map(|s| &s.entry)
        .collect();
    let Ok(acqs) = build_acqs(
        &manifest.bundles,
        writes.iter().map(|fe| (fe.name.as_deref(), fe.sha256.as_str(), fe.size)),
    ) else {
        return 0;
    };
    acqs.iter().map(|acq| index.acq_cached(acq)).sum()
}

pub fn base_plan_costs(
    game_dir: &Path,
    manifest: &Manifest,
    statuses: &[BaseStatus],
) -> Result<(u64, u64, u64, u64)> {
    let acqs = build_acqs(
        &manifest.bundles,
        statuses
            .iter()
            .filter(|s| s.action.writes())
            .map(|s| (s.entry.name.as_deref(), s.entry.sha256.as_str(), s.entry.size)),
    )?;
    let (wire, disk, _) = costs_of(&acqs);
    let cache = game_dir.join(CACHE_DIR).join(BASE_CACHE_SUBDIR);
    let index = CacheIndex::scan(&cache);
    let cached: u64 = acqs.iter().map(|acq| index.acq_cached(acq)).sum();
    let overwritten: u64 = statuses
        .iter()
        .filter(|s| s.action.writes())
        .filter_map(|s| s.local_size)
        .fold(0u64, u64::saturating_add);
    let need = net_disk_need(&index, &acqs, overwritten);
    Ok((wire, disk, need, cached))
}

fn hash_workers() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get().saturating_sub(1)).clamp(1, 4)
}

fn preflight_base_assets(acqs: &[Acq], wire: &Wire) -> Result<()> {
    let addressable = wire.current().1;
    let missing: Vec<&str> = {
        let mut seen = HashSet::new();
        acqs.iter()
            .filter_map(Acq::asset_name)
            .filter(|name| seen.insert(*name))
            .filter(|name| !addressable.carries(name))
            .collect()
    };
    if !missing.is_empty() {
        bail!(
            "the game release is incomplete: {} asset(s) are missing (first: {})",
            missing.len(),
            missing[0]
        );
    }
    Ok(())
}

fn place_base_files(cache: &Path, to_write: &[(&FileEntry, &Path)]) -> Result<(usize, u64)> {
    let mut takers: HashMap<&str, Vec<&Path>> = HashMap::new();
    for &(fe, target) in to_write {
        takers.entry(fe.sha256.as_str()).or_default().push(target);
    }
    let mut created_dirs: HashSet<&Path> = HashSet::new();
    let mut written = 0usize;
    let mut bytes = 0u64;
    for &(fe, _) in to_write {
        let Some(targets) = takers.remove(fe.sha256.as_str()) else { continue };
        let cpath = cache.join(&fe.sha256);
        for (i, target) in targets.iter().enumerate() {
            if let Some(parent) = target.parent() {
                if created_dirs.insert(parent) {
                    std::fs::create_dir_all(parent)?;
                }
            }
            let last = i + 1 == targets.len();
            if last {
                std::fs::rename(&cpath, target)
                    .with_context(|| format!("placing {}", target.display()))?;
            } else {
                std::fs::copy(&cpath, target)
                    .with_context(|| format!("placing {}", target.display()))?;
            }
            written += 1;
            bytes += fe.size;
        }
    }
    Ok((written, bytes))
}

fn net_disk_need(cache: &CacheIndex, acqs: &[Acq], overwritten: u64) -> u64 {
    let mut remaining_disk = 0u64;
    let mut transient_psizes = Vec::new();
    for acq in acqs {
        match acq {
            Acq::Empty { .. } => {}
            Acq::Raw { sha256, size, .. } => {
                let have = if cache.len_of(sha256) == Some(*size) {
                    *size
                } else {
                    cache.len_of(&format!("{sha256}.part")).map_or(0, |l| l.min(*size))
                };
                remaining_disk = remaining_disk.saturating_add(size.saturating_sub(have));
            }
            Acq::Bundle { bundle, wanted } => {
                let mut all_extracted = true;
                let mut missing_member_bytes = 0u64;
                for &(sha, size) in wanted {
                    if cache.len_of(sha) != Some(size) {
                        all_extracted = false;
                        missing_member_bytes = missing_member_bytes.saturating_add(size);
                    }
                }
                if !all_extracted {
                    remaining_disk = remaining_disk.saturating_add(missing_member_bytes);
                    let have_packed = if cache.len_of(&bundle.psha256) == Some(bundle.psize) {
                        bundle.psize
                    } else {
                        cache
                            .len_of(&format!("{}.part", bundle.psha256))
                            .map_or(0, |l| l.min(bundle.psize))
                    };
                    transient_psizes.push(bundle.psize.saturating_sub(have_packed));
                }
            }
        }
    }
    transient_psizes.sort_unstable_by_key(|p| std::cmp::Reverse(*p));
    let transient: u64 = transient_psizes
        .iter()
        .take(DL_WORKERS)
        .copied()
        .fold(0u64, u64::saturating_add);
    remaining_disk.saturating_add(transient).saturating_sub(overwritten)
}

pub fn install_base(
    game_dir: &Path,
    wire: &Wire,
    manifest: &Manifest,
    progress: engine::Progress,
    cancel: Option<&AtomicBool>,
    only: Option<&HashSet<String>>,
) -> Result<BaseReport> {
    let statuses = base_plan_of(game_dir, manifest, progress, "game", cancel, only)?;
    let wanted = |s: &BaseStatus| match only {
        Some(sel) => sel.contains(s.dest()) && (s.action.writes() || s.action == BaseAction::Kept),
        None => s.action.writes(),
    };
    let to_write: Vec<(&FileEntry, &Path)> = statuses
        .iter()
        .filter(|s| wanted(s))
        .map(|s| (&s.entry, s.target.as_path()))
        .collect();
    let up_to_date = statuses.iter().filter(|s| s.action == BaseAction::UpToDate).count();
    let skipped = statuses.iter().filter(|s| s.action == BaseAction::Skipped).count();

    let report = |written: usize, bytes: u64| BaseReport {
        version: manifest.version.clone(),
        written,
        up_to_date,
        skipped,
        bytes,
    };
    if to_write.is_empty() {
        if only.is_none() {
            clear_dir_files(&game_dir.join(CACHE_DIR).join(BASE_CACHE_SUBDIR));
        }
        return Ok(report(0, 0));
    }

    let acqs = build_acqs(
        &manifest.bundles,
        to_write.iter().map(|(fe, _)| (fe.name.as_deref(), fe.sha256.as_str(), fe.size)),
    )?;
    preflight_base_assets(&acqs, wire)?;

    let cache = game_dir.join(CACHE_DIR).join(BASE_CACHE_SUBDIR);
    let cache_index = CacheIndex::scan(&cache);
    let overwritten: u64 = statuses
        .iter()
        .filter(|s| wanted(s))
        .filter_map(|s| s.local_size)
        .fold(0u64, u64::saturating_add);
    let need = net_disk_need(&cache_index, &acqs, overwritten);
    ensure_disk_space(need, free_space(game_dir))?;

    let rels: Vec<String> = to_write
        .iter()
        .map(|(_, t)| t.strip_prefix(game_dir).unwrap_or(t).to_string_lossy().into_owned())
        .collect();
    probe_writable(game_dir, rels.iter())?;

    std::fs::create_dir_all(game_dir)
        .with_context(|| format!("creating {}", game_dir.display()))?;

    std::fs::create_dir_all(&cache).context("creating the asset cache")?;
    let fe_only: Vec<&FileEntry> = to_write.iter().map(|(fe, _)| *fe).collect();
    obtain_all_tagged(&cache, wire, &fe_only, manifest, progress, "game", cancel)?;

    probe_writable(game_dir, rels.iter())?;

    let (written, bytes) = place_base_files(&cache, &to_write)?;
    if only.is_none() {
        clear_dir_files(&cache);
    }
    Ok(report(written, bytes))
}

#[cfg(test)]
mod tests {
    use super::super::paths::{foreign_entry_count, game_present, target_of, GAME_SUBDIR};
    use super::super::testutil::{
        arc, base_fake, base_manifest, base_release, bundled_json, file_json, game_wire, pack, sha,
        tempdir, Counting,
    };
    use super::*;
    use crate::state::InstalledFile;

    fn fe_sha(m: &Manifest, dest: &str) -> String {
        m.files.iter().find(|f| f.dest == dest).unwrap().sha256.clone()
    }

    #[test]
    fn base_repair_writes_only_the_selection() {
        let dir = tempdir("base-partial");
        let (m, assets) = base_release();
        let dl = arc(base_fake("v1805", &m, assets));
        let manifest = base_manifest(&dl);
        install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();

        std::fs::write(dir.join("game/dota/cfg/a.cfg"), b"MOD").unwrap();
        std::fs::write(dir.join("game/core/cfg/b.cfg"), b"BAD").unwrap();

        let only: HashSet<String> = ["game/core/cfg/b.cfg".to_string()].into_iter().collect();
        let r = install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, Some(&only))
            .unwrap();
        assert_eq!(r.written, 1);
        assert_eq!(std::fs::read(dir.join("game/core/cfg/b.cfg")).unwrap(), b"CFG", "restored");
        assert_eq!(
            std::fs::read(dir.join("game/dota/cfg/a.cfg")).unwrap(),
            b"MOD",
            "the spared file is untouched — this is the whole point of the selection"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pinned_file_survives_an_unrestricted_repair() {
        let dir = tempdir("base-pinned");
        let (m, assets) = base_release();
        let dl = arc(base_fake("v1805", &m, assets));
        let manifest = base_manifest(&dl);
        install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();

        let dest = "game/dota/cfg/a.cfg";
        std::fs::write(dir.join(dest), b"MY MOD").unwrap();
        let h = verify::sha256_file_cached(&dir.join(dest)).unwrap();
        let mut k = KeepList::default();
        k.pin(dest, &h, Some(fe_sha(&manifest, dest)));
        k.save(&dir).unwrap();

        let statuses = base_plan(&dir, &manifest, None, "verify", None).unwrap();
        let st = statuses.iter().find(|s| s.dest() == dest).unwrap();
        assert_eq!(st.action, BaseAction::Kept);
        assert!(!st.action.writes(), "a pin is not a difference to be fixed");

        install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();
        assert_eq!(std::fs::read(dir.join(dest)).unwrap(), b"MY MOD");

        let only: HashSet<String> = [dest.to_string()].into_iter().collect();
        install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, Some(&only)).unwrap();
        assert_eq!(std::fs::read(dir.join(dest)).unwrap(), b"CFG");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_partial_repair_plans_only_the_selection() {
        let dir = tempdir("base-partial-plan");
        let (m, assets) = base_release();
        let dl = arc(base_fake("v1805", &m, assets));
        let manifest = base_manifest(&dl);
        install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();

        let dest = "game/dota/cfg/a.cfg";
        std::fs::write(dir.join(dest), b"MY MOD").unwrap();

        let planned_total = Mutex::new(None);
        let emit = |p: engine::OpProgress| {
            if p.op == "game" && p.phase == "plan" {
                *planned_total.lock().unwrap() = Some(p.total);
            }
        };
        let only: HashSet<String> = [dest.to_string()].into_iter().collect();
        let r =
            install_base(&dir, &game_wire(dl.clone()), &manifest, Some(&emit), None, Some(&only))
                .unwrap();

        assert_eq!(r.written, 1, "the one file the user picked is restored");
        assert_eq!(std::fs::read(dir.join(dest)).unwrap(), b"CFG");
        assert_eq!(
            planned_total.into_inner().unwrap(),
            Some(1),
            "a one-file repair planned more than the one file — that is a full verification the \
             user never asked for, racing the download for the same progress line"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_subset_plan_reads_only_what_it_was_asked_about() {
        let dir = tempdir("base-plan-subset");
        let (m, assets) = base_release();
        let dl = arc(base_fake("v1805", &m, assets));
        let manifest = base_manifest(&dl);
        install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();

        let dest = "game/dota/cfg/a.cfg";
        std::fs::write(dir.join(dest), b"MY MOD").unwrap();

        let whole = base_plan(&dir, &manifest, None, "verify", None).unwrap();
        assert!(whole.len() > 1, "the fixture has more than the one dest under test");

        let only: HashSet<String> = [dest.to_string()].into_iter().collect();
        let subset = base_plan_of(&dir, &manifest, None, "yours", None, Some(&only)).unwrap();
        assert_eq!(subset.len(), 1, "nothing outside the selection is planned — or read");
        assert_eq!(subset[0].dest(), dest);
        assert_eq!(
            subset[0].action,
            whole.iter().find(|s| s.dest() == dest).unwrap().action,
            "the cheap answer must be the same answer"
        );

        let stranger: HashSet<String> = ["game/dota/nobody.txt".to_string()].into_iter().collect();
        assert!(base_plan_of(&dir, &manifest, None, "yours", None, Some(&stranger))
            .unwrap()
            .is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pin_expires_when_the_content_changes_again() {
        let dir = tempdir("base-pin-expiry");
        let (m, assets) = base_release();
        let dl = arc(base_fake("v1805", &m, assets));
        let manifest = base_manifest(&dl);
        install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();

        let dest = "game/dota/cfg/a.cfg";
        std::fs::write(dir.join(dest), b"MOD v1").unwrap();
        let mut k = KeepList::default();
        k.pin(
            dest,
            &verify::sha256_file_cached(&dir.join(dest)).unwrap(),
            Some(fe_sha(&manifest, dest)),
        );
        k.save(&dir).unwrap();

        std::fs::write(dir.join(dest), b"MOD v2 - a different length entirely").unwrap();
        let statuses = base_plan(&dir, &manifest, None, "verify", None).unwrap();
        let st = statuses.iter().find(|s| s.dest() == dest).unwrap();
        assert_eq!(
            st.action,
            BaseAction::Differs,
            "a size mismatch must not short-circuit past a pinned dest, or a pin could never \
             expire and could never have matched in the first place"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_plan_carries_the_evidence_for_each_difference() {
        let dir = tempdir("base-evidence");
        let (m, assets) = base_release();
        let dl = arc(base_fake("v1805", &m, assets));
        let manifest = base_manifest(&dl);
        install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();
        std::fs::write(dir.join("game/dota/cfg/a.cfg"), b"much longer than three").unwrap();
        std::fs::remove_file(dir.join("game/core/cfg/b.cfg")).unwrap();

        let statuses = base_plan(&dir, &manifest, None, "verify", None).unwrap();
        let st = |d: &str| statuses.iter().find(|s| s.dest() == d).unwrap();
        let a = st("game/dota/cfg/a.cfg");
        assert_eq!(a.entry.size, 3);
        assert_eq!(a.local_size, Some(22));
        assert!(a.mtime.is_some());
        let b = st("game/core/cfg/b.cfg");
        assert_eq!(b.action, BaseAction::Missing);
        assert_eq!(b.local_size, None, "nothing there to measure");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base_install_into_empty_dir_writes_everything_and_no_state() {
        let dir = tempdir("base-fresh");
        let (m, assets) = base_release();
        let dl = arc(base_fake("v1805", &m, assets));
        let manifest = base_manifest(&dl);

        let r = install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();
        assert_eq!(r.written, 4);
        assert_eq!((r.up_to_date, r.skipped), (0, 0));
        assert_eq!(r.bytes, 12);
        assert_eq!(std::fs::read(dir.join("game/bin/win64/dota2.exe")).unwrap(), b"EXE");
        assert_eq!(std::fs::read(dir.join("game/dota/cfg/a.cfg")).unwrap(), b"CFG");
        assert_eq!(std::fs::read(dir.join("game/core/cfg/b.cfg")).unwrap(), b"CFG");
        assert!(InstalledState::load(&dir).is_none());
        let leftovers: Vec<_> = std::fs::read_dir(dir.join(CACHE_DIR).join(BASE_CACHE_SUBDIR))
            .map(|rd| rd.flatten().collect())
            .unwrap_or_default();
        assert!(leftovers.is_empty(), "cache entries left behind: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_file_installs_without_an_asset_to_download() {
        let dir = tempdir("base-empty");
        let m = serde_json::json!({
            "schema": 2,
            "version": "1805",
            "files": [
                file_json("real", "game/dota/real.vpk", b"DATA"),
                file_json("empty", "game/core/scripts/vscripts/game/gameinit.lua", b""),
            ]
        })
        .to_string();
        let dl = arc(base_fake("v1805", &m, vec![("real", b"DATA")]));
        let manifest = base_manifest(&dl);

        let r = install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();
        assert_eq!(r.written, 2);
        let empty = dir.join("game/core/scripts/vscripts/game/gameinit.lua");
        assert!(empty.exists(), "the empty file must exist");
        assert_eq!(std::fs::metadata(&empty).unwrap().len(), 0);

        let statuses = base_plan(&dir, &manifest, None, "verify", None).unwrap();
        assert!(statuses.iter().all(|s| s.action == BaseAction::UpToDate), "{statuses:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_zero_size_entry_with_a_wrong_hash_is_refused() {
        let dir = tempdir("base-empty-badhash");
        let m = serde_json::json!({
            "schema": 2, "version": "1805",
            "files": [{ "name": "e", "dest": "game/x.bin", "sha256": sha(b"not empty"), "size": 0 }]
        })
        .to_string();
        let dl = arc(base_fake("v1805", &m, vec![]));
        let manifest = base_manifest(&dl);
        let err =
            install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap_err();
        assert!(format!("{err:#}").contains("not the empty hash"), "got: {err:#}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base_install_creates_a_destination_that_does_not_exist_yet() {
        let base = tempdir("base-nested");
        let (prefix, target) = target_of(&base.to_string_lossy(), Some(GAME_SUBDIR));
        assert_eq!(format!("{prefix}{GAME_SUBDIR}"), target);
        let dir = PathBuf::from(&target);
        assert!(!dir.exists(), "the point of the test");

        let (m, assets) = base_release();
        let dl = arc(base_fake("v1805", &m, assets));
        let manifest = base_manifest(&dl);
        let r = install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();
        assert_eq!(r.written, 4);
        assert_eq!(std::fs::read(dir.join("game/dota/pak01_dir.vpk")).unwrap(), b"PAK");
        assert!(game_present(&dir), "and it is a game folder afterwards");
        assert_eq!(foreign_entry_count(&base), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn base_repair_touches_only_damaged_files() {
        let dir = tempdir("base-repair");
        let (m, assets) = base_release();
        let dl = arc(base_fake("v1805", &m, assets));
        let manifest = base_manifest(&dl);
        install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();

        std::fs::write(dir.join("game/dota/pak01_dir.vpk"), b"CORRUPT").unwrap();
        std::fs::remove_file(dir.join("game/dota/cfg/a.cfg")).unwrap();

        let r = install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();
        assert_eq!(r.written, 2, "only the corrupt + missing files");
        assert_eq!(r.up_to_date, 2);
        assert_eq!(std::fs::read(dir.join("game/dota/pak01_dir.vpk")).unwrap(), b"PAK");
        assert_eq!(std::fs::read(dir.join("game/dota/cfg/a.cfg")).unwrap(), b"CFG");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_reported_apart_from_a_damaged_one() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempdir("base-unreadable");
        let (m, assets) = base_release();
        let dl = arc(base_fake("v1805", &m, assets));
        let manifest = base_manifest(&dl);
        install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();

        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(dir.join("game/dota/pak01_dir.vpk"))
            .unwrap();
        std::fs::write(dir.join("game/core/cfg/b.cfg"), b"XXX").unwrap();

        let statuses = base_plan(&dir, &manifest, None, "verify", None).unwrap();
        let st = |dest: &str| statuses.iter().find(|s| s.dest() == dest).unwrap();
        assert_eq!(st("game/dota/pak01_dir.vpk").action, BaseAction::Unreadable);
        assert_eq!(st("game/core/cfg/b.cfg").action, BaseAction::Differs);
        assert!(st("game/dota/pak01_dir.vpk").action.writes(), "a repair still covers it");

        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_wrong_size_file_is_damaged_without_being_read() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempdir("base-size-gate");
        let (m, assets) = base_release();
        let dl = arc(base_fake("v1805", &m, assets));
        let manifest = base_manifest(&dl);
        install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();

        let victim = dir.join("game/dota/pak01_dir.vpk");
        std::fs::write(&victim, b"PAK plus a great deal more").unwrap();
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&victim).unwrap();

        let statuses = base_plan(&dir, &manifest, None, "verify", None).unwrap();
        let st = statuses.iter().find(|s| s.dest() == "game/dota/pak01_dir.vpk").unwrap();
        assert_eq!(st.action, BaseAction::Differs, "the size settled it — nothing opened the file");

        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base_plan_redirects_to_vanilla_store_and_skips_shim_dests() {
        let dir = tempdir("base-coexist");
        let (m, _) = base_release();
        let manifest = Manifest::parse(m.as_bytes()).unwrap();

        std::fs::create_dir_all(dir.join(".phoenix-vanilla/game/dota/cfg")).unwrap();
        std::fs::write(dir.join(".phoenix-vanilla/game/dota/cfg/a.cfg"), b"CFG").unwrap();
        let st = InstalledState {
            version: "1.0.0".into(),
            files: vec![InstalledFile {
                dest: "game/bin/win64/dota2.exe".into(),
                sha256: sha(b"SHIM"),
            }],
            winmm_orig_created: false,
            restored: Vec::new(),
        };
        st.save(&dir).unwrap();
        std::fs::create_dir_all(dir.join("game/bin/win64")).unwrap();
        std::fs::write(dir.join("game/bin/win64/dota2.exe"), b"SHIM").unwrap();
        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        std::fs::write(dir.join("game/dota/pak01_dir.vpk"), b"PAK").unwrap();
        std::fs::create_dir_all(dir.join("game/core/cfg")).unwrap();
        std::fs::write(dir.join("game/core/cfg/b.cfg"), b"CFG").unwrap();

        let statuses = base_plan(&dir, &manifest, None, "verify", None).unwrap();
        let action_of = |dest: &str| {
            statuses.iter().find(|s| s.dest() == dest).map(|s| s.action).unwrap()
        };
        assert_eq!(action_of("game/dota/cfg/a.cfg"), BaseAction::UpToDate);
        assert_eq!(action_of("game/bin/win64/dota2.exe"), BaseAction::Skipped);
        assert_eq!(action_of("game/dota/pak01_dir.vpk"), BaseAction::UpToDate);

        std::fs::write(dir.join(".phoenix-vanilla/game/dota/cfg/a.cfg"), b"ROTTEN").unwrap();
        let (mm, assets) = base_release();
        let dl = arc(base_fake("v1805", &mm, assets));
        let manifest = base_manifest(&dl);
        let r = install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();
        assert_eq!(r.written, 1);
        assert_eq!(r.skipped, 1);
        assert_eq!(
            std::fs::read(dir.join(".phoenix-vanilla/game/dota/cfg/a.cfg")).unwrap(),
            b"CFG"
        );
        assert!(!dir.join("game/dota/cfg/a.cfg").exists(), "the removal must stick");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base_cached_counts_wire_bytes_once_per_asset() {
        let dir = tempdir("cached-bytes");
        let (m, _) = base_release();
        let manifest = Manifest::parse(m.as_bytes()).unwrap();
        let statuses = base_plan(&dir, &manifest, None, "plan", None).unwrap();

        let cache = dir.join(CACHE_DIR).join(BASE_CACHE_SUBDIR);
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join(sha(b"EXE")), b"EXE").unwrap();
        std::fs::write(cache.join(format!("{}.part", sha(b"PAK"))), b"PA").unwrap();
        assert_eq!(base_cached(&dir, &manifest, &statuses), 5, "3 full + 2 of a .part");

        std::fs::write(cache.join(sha(b"CFG")), b"CFG").unwrap();
        assert_eq!(base_cached(&dir, &manifest, &statuses), 8);

        std::fs::write(cache.join(sha(b"EXE")), b"EXE-OVERLONG").unwrap();
        assert_eq!(base_cached(&dir, &manifest, &statuses), 8);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repair_fetches_only_the_bundle_holding_the_damage_and_only_once() {
        let dir = tempdir("bundle-repair");
        let (a1, a2) = (b"ALPHA-1" as &[u8], b"ALPHA-2" as &[u8]);
        let b1 = b"BETA-1" as &[u8];
        let (packed_a, psha_a, dsize_a) = pack(&[a1, a2]);
        let (packed_b, psha_b, dsize_b) = pack(&[b1]);
        let m = serde_json::json!({
            "schema": 3, "version": "1805",
            "bundles": [
                { "name": "a.phxb", "codec": "zstd",
                  "psize": packed_a.len(), "psha256": psha_a, "size": dsize_a,
                  "members": [sha(a1), sha(a2)] },
                { "name": "b.phxb", "codec": "zstd",
                  "psize": packed_b.len(), "psha256": psha_b, "size": dsize_b,
                  "members": [sha(b1)] },
            ],
            "files": [
                bundled_json("game/dota/a1.txt", a1),
                bundled_json("game/dota/a2.txt", a2),
                bundled_json("game/dota/b1.txt", b1),
            ],
        })
        .to_string();
        let manifest = Manifest::parse(m.as_bytes()).unwrap();
        let dl = arc(Counting {
            inner: base_fake("v1805", &m, vec![("a.phxb", &packed_a), ("b.phxb", &packed_b)]),
            calls: Mutex::new(Vec::new()),
        });

        install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();
        std::fs::write(dir.join("game/dota/a1.txt"), b"corrupt").unwrap();
        std::fs::write(dir.join("game/dota/a2.txt"), b"corrupt").unwrap();
        dl.calls.lock().unwrap().clear();

        let r = install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();
        assert_eq!(r.written, 2);
        assert_eq!(std::fs::read(dir.join("game/dota/a1.txt")).unwrap(), a1);
        assert_eq!(std::fs::read(dir.join("game/dota/a2.txt")).unwrap(), a2);
        assert_eq!(
            *dl.calls.lock().unwrap(),
            vec!["a.phxb".to_string()],
            "one fetch of the damaged bundle; the intact bundle costs nothing"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base_cached_accounts_bundles_per_asset() {
        let dir = tempdir("bundle-cached");
        let (x, y) = (b"XX-CONTENT" as &[u8], b"YY" as &[u8]);
        let (packed, psha, dsize) = pack(&[x, y]);
        let m = serde_json::json!({
            "schema": 3, "version": "1805",
            "bundles": [{ "name": "b0.phxb", "codec": "zstd",
                          "psize": packed.len(), "psha256": psha, "size": dsize,
                          "members": [sha(x), sha(y)] }],
            "files": [ bundled_json("game/dota/x.txt", x), bundled_json("game/dota/y.txt", y) ],
        })
        .to_string();
        let manifest = Manifest::parse(m.as_bytes()).unwrap();
        let statuses = base_plan(&dir, &manifest, None, "plan", None).unwrap();
        let cache = dir.join(CACHE_DIR).join(BASE_CACHE_SUBDIR);
        std::fs::create_dir_all(&cache).unwrap();

        assert_eq!(base_cached(&dir, &manifest, &statuses), 0);
        std::fs::write(cache.join(sha(x)), x).unwrap();
        assert_eq!(base_cached(&dir, &manifest, &statuses), 0);
        std::fs::write(cache.join(format!("{psha}.part")), &packed[..2]).unwrap();
        assert_eq!(base_cached(&dir, &manifest, &statuses), 2);
        std::fs::remove_file(cache.join(format!("{psha}.part"))).unwrap();
        std::fs::write(cache.join(&psha), &packed).unwrap();
        assert_eq!(base_cached(&dir, &manifest, &statuses), packed.len() as u64);
        std::fs::remove_file(cache.join(&psha)).unwrap();
        std::fs::write(cache.join(sha(y)), y).unwrap();
        assert_eq!(base_cached(&dir, &manifest, &statuses), packed.len() as u64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_resumed_run_credits_its_warm_cache_before_the_first_byte() {
        let dir = tempdir("resume-credit");
        let (x, y, z) = (b"XXXXXXXXXX" as &[u8], b"YYYYYYYY" as &[u8], b"ZZZZ" as &[u8]);
        let raw = b"RAWRAWRAW" as &[u8];
        let (packed_a, psha_a, dsize_a) = pack(&[x, y]);
        let (packed_b, psha_b, dsize_b) = pack(&[z]);
        let m = serde_json::json!({
            "schema": 3, "version": "1805",
            "bundles": [
                { "name": "a.phxb", "codec": "zstd", "psize": packed_a.len(),
                  "psha256": psha_a, "size": dsize_a, "members": [sha(x), sha(y)] },
                { "name": "b.phxb", "codec": "zstd", "psize": packed_b.len(),
                  "psha256": psha_b, "size": dsize_b, "members": [sha(z)] },
            ],
            "files": [
                bundled_json("game/dota/x.txt", x),
                bundled_json("game/dota/y.txt", y),
                bundled_json("game/dota/z.txt", z),
                file_json("raw.bin", "game/dota/raw.bin", raw),
            ],
        })
        .to_string();
        let manifest = Manifest::parse(m.as_bytes()).unwrap();
        let dl = arc(base_fake(
            "v1805",
            &m,
            vec![("a.phxb", &packed_a), ("b.phxb", &packed_b), ("raw.bin", raw)],
        ));

        let cache = dir.join(CACHE_DIR).join(BASE_CACHE_SUBDIR);
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join(sha(x)), x).unwrap();
        std::fs::write(cache.join(sha(y)), y).unwrap();

        let statuses = base_plan(&dir, &manifest, None, "plan", None).unwrap();
        let (wire_bytes, _, _) = base_costs(&manifest, &statuses).unwrap();
        let cached = base_cached(&dir, &manifest, &statuses);
        assert_eq!(cached, packed_a.len() as u64, "the confirm's number: bundle A costs nothing");

        let ticks: Mutex<Vec<engine::OpProgress>> = Mutex::new(Vec::new());
        let record = |p: engine::OpProgress| ticks.lock().unwrap().push(p);
        let sink: &(dyn Fn(engine::OpProgress) + Send + Sync) = &record;
        install_base(&dir, &game_wire(dl.clone()), &manifest, Some(sink), None, None).unwrap();
        let ticks = ticks.into_inner().unwrap();

        let credits: Vec<_> = ticks.iter().filter(|p| p.phase == "have").collect();
        assert_eq!(credits.len(), 1, "one cached job, one credit");
        let first = credits[0];
        let opens = ticks.iter().find(|p| p.phase != "plan").expect("the fetch half reported");
        assert!(std::ptr::eq(opens, first), "credited before the pool opens a connection");
        assert_eq!(first.item.as_deref(), Some("a.phxb"), "named as the job reports, not per dest");
        assert_eq!(first.bytes_done, Some(cached), "the line opens where the confirm left it");
        assert!(!first.done, "a length is not a verification — only the worker settles a file");

        let mut per: HashMap<&str, i64> = HashMap::new();
        let mut sum = 0i64;
        for p in ticks.iter().filter(|p| p.phase != "plan") {
            let item = p.item.as_deref().unwrap_or("");
            let bytes = p.bytes_done.unwrap_or(0) as i64;
            sum += bytes - per.insert(item, bytes).unwrap_or(0);
        }
        assert_eq!(sum, wire_bytes as i64, "the bar lands on its own total: no double count");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base_install_success_clears_stale_cache_leftovers() {
        let dir = tempdir("base-cache-stale");
        let cache = dir.join(CACHE_DIR).join(BASE_CACHE_SUBDIR);
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join(sha(b"old-release-bytes")), b"old-release-bytes").unwrap();
        std::fs::write(cache.join(format!("{}.part", sha(b"other"))), b"par").unwrap();

        let (m, assets) = base_release();
        let dl = arc(base_fake("v1805", &m, assets));
        let manifest = base_manifest(&dl);
        install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();
        let leftover = std::fs::read_dir(&cache).map(|rd| rd.count()).unwrap_or(0);
        assert_eq!(leftover, 0, "stale cache entries must be reclaimed on success");

        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join(sha(b"junk2")), b"junk2").unwrap();
        install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();
        let leftover = std::fs::read_dir(&cache).map(|rd| rd.count()).unwrap_or(0);
        assert_eq!(leftover, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base_plan_cancel_is_typed_and_returns_no_partial_verdicts() {
        let dir = tempdir("base-plan-cancel");
        let (m, _) = base_release();
        let manifest = Manifest::parse(m.as_bytes()).unwrap();
        let cancel = AtomicBool::new(true);
        let err = base_plan(&dir, &manifest, None, "verify", Some(&cancel)).unwrap_err();
        assert!(
            err.chain().any(|c| c.downcast_ref::<engine::Cancelled>().is_some()),
            "expected the Cancelled marker, got: {err:#}"
        );
        let statuses = base_plan(&dir, &manifest, None, "verify", None).unwrap();
        assert!(!statuses.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base_install_cancel_stops_before_placing_and_is_typed() {
        let dir = tempdir("base-cancel");
        let (m, assets) = base_release();
        let dl = arc(base_fake("v1805", &m, assets));
        let manifest = base_manifest(&dl);

        let cancel = AtomicBool::new(true);
        let err =
            install_base(&dir, &game_wire(dl.clone()), &manifest, None, Some(&cancel), None)
                .unwrap_err();
        assert!(
            err.chain().any(|c| c.downcast_ref::<engine::Cancelled>().is_some()),
            "expected the Cancelled marker, got: {err:#}"
        );
        assert!(!dir.join("game/bin/win64/dota2.exe").exists(), "nothing may be placed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resume_disk_preflight_subtracts_cached_and_overwritten_bytes() {
        let dir = tempdir("base-resume-space");
        let a: &[u8] = b"AAAAAAAAAA";
        let b: &[u8] = b"BBBBBBBBBB";
        let (packed, psha, dsize) = pack(&[b]);
        let m = serde_json::json!({
            "schema": 3,
            "version": "1805",
            "bundles": [{
                "name": "b0.phxb",
                "codec": "zstd",
                "psize": packed.len(),
                "psha256": psha,
                "size": dsize,
                "members": [sha(b)],
            }],
            "files": [
                file_json("a.bin", "game/dota/a.bin", a),
                bundled_json("game/dota/b.bin", b),
            ],
        })
        .to_string();
        let manifest = Manifest::parse(m.as_bytes()).unwrap();
        let acqs = build_acqs(
            &manifest.bundles,
            manifest.files.iter().map(|fe| (fe.name.as_deref(), fe.sha256.as_str(), fe.size)),
        )
        .unwrap();
        let cache = dir.join(CACHE_DIR).join(BASE_CACHE_SUBDIR);

        let full_need = costs_of(&acqs).2;
        assert_eq!(net_disk_need(&CacheIndex::scan(&cache), &acqs, 0), full_need);

        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join(format!("{}.part", sha(a))), &a[..6]).unwrap();
        std::fs::write(cache.join(sha(b)), b).unwrap();
        assert_eq!(net_disk_need(&CacheIndex::scan(&cache), &acqs, 0), 4);
        assert_eq!(net_disk_need(&CacheIndex::scan(&cache), &acqs, 3), 1);
        assert_eq!(net_disk_need(&CacheIndex::scan(&cache), &acqs, 100), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
