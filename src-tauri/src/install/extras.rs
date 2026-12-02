use anyhow::{bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::manifest::Manifest;

const EXTRA_SCAN_CAP: usize = 200_000;

#[derive(Debug, Clone)]
pub struct ExtraEntry {
    pub path: String,
    pub size: u64,
    pub mtime: Option<u64>,
    pub files: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtrasEnd {
    Complete,
    Capped,
    Cancelled,
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::Relaxed))
}

fn is_phoenix_name(name: &str) -> bool {
    name.len() >= 8 && name.as_bytes()[..8].eq_ignore_ascii_case(b".phoenix")
}

fn md_mtime(md: &std::fs::Metadata) -> Option<u64> {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

fn is_reparse_or_symlink(md: &std::fs::Metadata) -> bool {
    if md.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if md.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

struct IgnoreRules {
    exact: HashSet<String>,
    prefixes: Vec<String>,
    suffixes: Vec<String>,
}

impl IgnoreRules {
    fn new(ignore: &[String]) -> Self {
        let mut exact = HashSet::new();
        let mut prefixes = Vec::new();
        let mut suffixes = Vec::new();
        for p in ignore {
            if let Some(ext) = p.strip_prefix("*.") {
                suffixes.push(format!(".{}", ext.to_ascii_lowercase()));
            } else if p.ends_with('/') {
                prefixes.push(p.to_ascii_lowercase());
            } else {
                exact.insert(p.to_ascii_lowercase());
            }
        }
        Self { exact, prefixes, suffixes }
    }

    fn is_empty(&self) -> bool {
        self.exact.is_empty() && self.prefixes.is_empty() && self.suffixes.is_empty()
    }

    fn matches_dir(&self, lower: &str) -> bool {
        self.prefixes
            .iter()
            .any(|p| lower.starts_with(p.as_str()) || p.strip_suffix('/') == Some(lower))
    }

    fn matches_file(&self, lower: &str) -> bool {
        self.exact.contains(lower)
            || self.prefixes.iter().any(|p| lower.starts_with(p.as_str()))
            || self.suffixes.iter().any(|s| lower.ends_with(s.as_str()))
    }
}

pub fn scan_extras(
    game_dir: &Path,
    manifest: &Manifest,
    claimed: &HashSet<String>,
    cancel: Option<&AtomicBool>,
) -> (Vec<ExtraEntry>, ExtrasEnd) {
    let mut known: HashSet<String> = HashSet::with_capacity(manifest.files.len() + claimed.len());
    known.extend(manifest.files.iter().map(|f| f.dest.to_ascii_lowercase()));
    known.extend(claimed.iter().map(|s| s.to_ascii_lowercase()));
    let mut dirs: HashSet<String> = HashSet::from([String::new()]);
    for dest in &known {
        let mut d = dest.as_str();
        while let Some((parent, _)) = d.rsplit_once('/') {
            if !dirs.insert(parent.to_string()) {
                break;
            }
            d = parent;
        }
    }

    let ignore = IgnoreRules::new(&manifest.ignore);
    let mut out = Vec::new();
    let mut budget = EXTRA_SCAN_CAP;
    let mut truncated = false;
    let mut stack = vec![String::new()];
    while let Some(rel) = stack.pop() {
        if is_cancelled(cancel) {
            return (out, ExtrasEnd::Cancelled);
        }
        if budget == 0 {
            truncated = true;
            break;
        }
        let abs = if rel.is_empty() { game_dir.to_path_buf() } else { game_dir.join(&rel) };
        let Ok(rd) = std::fs::read_dir(&abs) else { continue };
        for e in rd.flatten() {
            if is_cancelled(cancel) {
                return (out, ExtrasEnd::Cancelled);
            }
            if budget == 0 {
                truncated = true;
                break;
            }
            budget -= 1;
            let name = e.file_name();
            let Some(name) = name.to_str() else { continue };
            if is_phoenix_name(name) {
                continue;
            }
            let Ok(md) = e.metadata() else { continue };
            if is_reparse_or_symlink(&md) {
                continue;
            }
            let child = if rel.is_empty() { name.to_string() } else { format!("{rel}/{name}") };
            let child_lower = child.to_ascii_lowercase();
            if md.is_dir() {
                if dirs.contains(&child_lower) {
                    stack.push(child);
                } else if !ignore.matches_dir(&child_lower) {
                    let (files, size, end) =
                        summarize_dir(&e.path(), &child_lower, &ignore, &mut budget, cancel);
                    match end {
                        ExtrasEnd::Cancelled => return (out, ExtrasEnd::Cancelled),
                        ExtrasEnd::Capped => truncated = true,
                        ExtrasEnd::Complete => {}
                    }
                    if files > 0 {
                        out.push(ExtraEntry { path: child, size, mtime: md_mtime(&md), files });
                    }
                }
            } else if !known.contains(&child_lower) && !ignore.matches_file(&child_lower) {
                out.push(ExtraEntry {
                    path: child,
                    size: md.len(),
                    mtime: md_mtime(&md),
                    files: 0,
                });
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    (out, if truncated { ExtrasEnd::Capped } else { ExtrasEnd::Complete })
}

fn summarize_dir(
    dir: &Path,
    rel_lower: &str,
    ignore: &IgnoreRules,
    budget: &mut usize,
    cancel: Option<&AtomicBool>,
) -> (u32, u64, ExtrasEnd) {
    let (mut files, mut size) = (0u32, 0u64);
    let check_ignore = !ignore.is_empty();
    let mut stack = vec![(dir.to_path_buf(), rel_lower.to_string())];
    while let Some((d, cur_lower)) = stack.pop() {
        if is_cancelled(cancel) {
            return (files, size, ExtrasEnd::Cancelled);
        }
        if *budget == 0 {
            return (files, size, ExtrasEnd::Capped);
        }
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            if is_cancelled(cancel) {
                return (files, size, ExtrasEnd::Cancelled);
            }
            if *budget == 0 {
                return (files, size, ExtrasEnd::Capped);
            }
            *budget -= 1;
            let raw_name = e.file_name();
            let name = raw_name.to_str();
            if name.is_some_and(is_phoenix_name) {
                continue;
            }
            let Ok(md) = e.metadata() else { continue };
            if is_reparse_or_symlink(&md) {
                continue;
            }
            let sub_lower = if check_ignore {
                match name {
                    Some(n) if cur_lower.is_empty() => Some(n.to_ascii_lowercase()),
                    Some(n) => Some(format!("{cur_lower}/{}", n.to_ascii_lowercase())),
                    None => None,
                }
            } else {
                None
            };
            if md.is_dir() {
                if sub_lower.as_deref().is_some_and(|p| ignore.matches_dir(p)) {
                    continue;
                }
                stack.push((e.path(), sub_lower.unwrap_or_default()));
            } else {
                if sub_lower.as_deref().is_some_and(|p| ignore.matches_file(p)) {
                    continue;
                }
                files += 1;
                size += md.len();
            }
        }
    }
    (files, size, ExtrasEnd::Complete)
}

fn remove_file_clearing_readonly(target: &Path, md: &std::fs::Metadata) -> Result<()> {
    match std::fs::remove_file(target) {
        Ok(()) => Ok(()),
        Err(err)
            if err.kind() == std::io::ErrorKind::PermissionDenied
                && !md.is_dir()
                && md.permissions().readonly() =>
        {
            let mut perm = md.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            std::fs::set_permissions(target, perm)
                .with_context(|| format!("clearing read-only on {}", target.display()))?;
            std::fs::remove_file(target).with_context(|| format!("removing {}", target.display()))
        }
        Err(err) => Err(err).with_context(|| format!("removing {}", target.display())),
    }
}

fn remove_dir_clearing_readonly(target: &Path) -> Result<()> {
    match std::fs::remove_dir_all(target) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            let mut stack = vec![target.to_path_buf()];
            while let Some(dir) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                for e in rd.flatten() {
                    let p = e.path();
                    let Ok(md) = std::fs::symlink_metadata(&p) else { continue };
                    if is_reparse_or_symlink(&md) {
                        continue;
                    }
                    if md.permissions().readonly() {
                        let mut perm = md.permissions();
                        #[allow(clippy::permissions_set_readonly_false)]
                        perm.set_readonly(false);
                        let _ = std::fs::set_permissions(&p, perm);
                    }
                    if md.is_dir() {
                        stack.push(p);
                    }
                }
            }
            if let Ok(md) = std::fs::symlink_metadata(target) {
                if md.permissions().readonly() {
                    let mut perm = md.permissions();
                    #[allow(clippy::permissions_set_readonly_false)]
                    perm.set_readonly(false);
                    let _ = std::fs::set_permissions(target, perm);
                }
            }
            std::fs::remove_dir_all(target)
                .with_context(|| format!("removing {}", target.display()))
        }
        Err(err) => Err(err).with_context(|| format!("removing {}", target.display())),
    }
}

pub fn delete_extras(
    game_dir: &Path,
    manifest: &Manifest,
    claimed: &HashSet<String>,
    paths: &[String],
) -> Result<Vec<String>> {
    let (extras, _) = scan_extras(game_dir, manifest, claimed, None);
    let mut legal: HashMap<String, &ExtraEntry> =
        extras.iter().map(|e| (e.path.to_ascii_lowercase(), e)).collect();
    let mut removed = Vec::new();
    for p in paths {
        let Some(e) = legal.remove(&p.to_ascii_lowercase()) else { continue };
        let target = game_dir.join(&e.path);
        let md = std::fs::symlink_metadata(&target)
            .with_context(|| format!("reading {}", target.display()))?;
        if is_reparse_or_symlink(&md) {
            bail!("{p} is a link, not a file — refusing to follow it");
        }
        if e.files > 0 {
            remove_dir_clearing_readonly(&target)?;
        } else {
            remove_file_clearing_readonly(&target, &md)?;
        }
        removed.push(e.path.clone());
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ignores_extra(ignore: &[String], path: &str) -> bool {
        let rules = IgnoreRules::new(ignore);
        let lower = path.to_ascii_lowercase();
        if let Some(dir) = lower.strip_suffix('/') {
            rules.matches_dir(dir)
        } else {
            rules.matches_file(&lower)
        }
    }

    #[test]
    fn the_ignore_list_quiets_exactly_three_shapes() {
        let ig = vec![
            "game/dota/cfg/config.cfg".to_string(),
            "replays/".to_string(),
            "*.log".to_string(),
        ];
        assert!(ignores_extra(&ig, "game/dota/cfg/config.cfg"));
        assert!(!ignores_extra(&ig, "game/dota/cfg/config.cfg.bak"));
        assert!(ignores_extra(&ig, "replays/1.dem"));
        assert!(!ignores_extra(&ig, "myreplays/1.dem"));
        assert!(ignores_extra(&ig, "game/dota/console.LOG"), "extensions are case-insensitive");
        assert!(!ignores_extra(&ig, "game/dota/log"));
        assert!(ignores_extra(&ig, "Game/Dota/Cfg/CONFIG.CFG"));
        assert!(ignores_extra(&ig, "Replays/1.dem"));
    }

    #[test]
    fn scan_and_delete_extras_are_case_insensitive_and_preserve_disk_casing() {
        let dir = super::super::testutil::tempdir("extras-case");
        let m_json = serde_json::json!({
            "schema": 2,
            "version": "1.0.0",
            "files": [
                super::super::testutil::file_json("a.vpk", "game/dota/a.vpk", b"a"),
            ],
            "ignore": ["game/dota/config.cfg", "replays/"]
        })
        .to_string();
        let manifest = Manifest::parse(m_json.as_bytes()).unwrap();

        std::fs::create_dir_all(dir.join("Game/Dota")).unwrap();
        std::fs::write(dir.join("Game/Dota/A.VPK"), b"a").unwrap();
        std::fs::write(dir.join("Game/Dota/Config.CFG"), b"cfg").unwrap();
        std::fs::write(dir.join("Game/Dota/MyExtra.TXT"), b"hi").unwrap();
        std::fs::create_dir_all(dir.join("Replays")).unwrap();
        std::fs::write(dir.join("Replays/match.dem"), b"dem").unwrap();
        std::fs::create_dir_all(dir.join(".PHOENIX-CACHE")).unwrap();
        std::fs::write(dir.join(".PHOENIX-CACHE/blob"), b"x").unwrap();

        let claimed: HashSet<String> = HashSet::new();
        let (extras, end) = scan_extras(&dir, &manifest, &claimed, None);
        assert_eq!(end, ExtrasEnd::Complete);
        assert_eq!(extras.len(), 1, "got: {extras:?}");
        assert_eq!(extras[0].path, "Game/Dota/MyExtra.TXT");

        let deleted =
            delete_extras(&dir, &manifest, &claimed, &["game/dota/myextra.txt".into()]).unwrap();
        assert_eq!(deleted, vec!["Game/Dota/MyExtra.TXT"]);
        assert!(!dir.join("Game/Dota/MyExtra.TXT").exists());
        assert!(dir.join("Game/Dota/A.VPK").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_extras_handles_duplicates_case_aliases_and_readonly_files() {
        let dir = super::super::testutil::tempdir("extras-dup-ro");
        let m_json = serde_json::json!({
            "schema": 2,
            "version": "1.0.0",
            "files": [
                super::super::testutil::file_json("a.vpk", "game/dota/a.vpk", b"a"),
            ],
            "ignore": ["*.log", "custom/ignored/"]
        })
        .to_string();
        let manifest = Manifest::parse(m_json.as_bytes()).unwrap();

        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        std::fs::write(dir.join("game/dota/a.vpk"), b"a").unwrap();
        let ro = dir.join("game/dota/ReadOnly.txt");
        std::fs::write(&ro, b"ro").unwrap();
        let mut perm = std::fs::metadata(&ro).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&ro, perm).unwrap();

        std::fs::create_dir_all(dir.join("custom/ignored")).unwrap();
        std::fs::write(dir.join("custom/ignored/x.txt"), b"x").unwrap();
        std::fs::write(dir.join("custom/debug.LOG"), b"log").unwrap();

        let claimed: HashSet<String> = HashSet::new();
        let (extras, end) = scan_extras(&dir, &manifest, &claimed, None);
        assert_eq!(end, ExtrasEnd::Complete);
        assert_eq!(extras.len(), 1, "custom/ only had ignored files: {extras:?}");
        assert_eq!(extras[0].path, "game/dota/ReadOnly.txt");

        let deleted = delete_extras(
            &dir,
            &manifest,
            &claimed,
            &["game/dota/readonly.txt".into(), "game/dota/ReadOnly.txt".into()],
        )
        .unwrap();
        assert_eq!(deleted, vec!["game/dota/ReadOnly.txt"]);
        assert!(!ro.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn summarize_dir_stops_on_budget_and_cancel() {
        let dir = super::super::testutil::tempdir("extras-summarize-budget");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("a/1.txt"), b"1").unwrap();
        std::fs::write(dir.join("b/2.txt"), b"22").unwrap();

        let empty_ignore = IgnoreRules::new(&[]);
        let mut budget = 1usize;
        let (_, _, end) = summarize_dir(&dir, "", &empty_ignore, &mut budget, None);
        assert_eq!(end, ExtrasEnd::Capped);
        assert_eq!(budget, 0);

        let cancel = AtomicBool::new(true);
        let mut budget = 100usize;
        let (_, _, end) = summarize_dir(&dir, "", &empty_ignore, &mut budget, Some(&cancel));
        assert_eq!(end, ExtrasEnd::Cancelled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edited_orphan_in_state_is_deletable_and_readonly_extra_dir_clears() {
        let dir = super::super::testutil::tempdir("extras-orphan-and-ro-dir");
        let base_json = serde_json::json!({
            "schema": 2,
            "version": "1805",
            "files": [
                super::super::testutil::file_json("a.vpk", "game/dota/a.vpk", b"a"),
            ]
        })
        .to_string();
        let base_manifest = Manifest::parse(base_json.as_bytes()).unwrap();
        let shim_json = serde_json::json!({
            "version": "2.0.0",
            "files": [
                super::super::testutil::file_json("winmm.dll", "game/bin/win64/winmm.dll", b"dll"),
            ]
        })
        .to_string();
        let shim_manifest = Manifest::parse(shim_json.as_bytes()).unwrap();

        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        std::fs::create_dir_all(dir.join("game/bin/win64")).unwrap();
        std::fs::create_dir_all(dir.join("game/dota_phoenix/ro_dir")).unwrap();
        std::fs::write(dir.join("game/dota/a.vpk"), b"a").unwrap();
        std::fs::write(dir.join("game/bin/win64/winmm.dll"), b"dll").unwrap();
        std::fs::write(dir.join("game/dota/retired.cfg"), b"my edit").unwrap();
        let ro_child = dir.join("game/dota_phoenix/ro_dir/locked.txt");
        std::fs::write(&ro_child, b"ro").unwrap();
        let mut perm = std::fs::metadata(&ro_child).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&ro_child, perm).unwrap();

        let prev = crate::state::InstalledState {
            version: "1.0.0".into(),
            files: vec![
                crate::state::InstalledFile {
                    dest: "game/bin/win64/winmm.dll".into(),
                    sha256: super::super::testutil::sha(b"dll"),
                },
                crate::state::InstalledFile {
                    dest: "game/dota/retired.cfg".into(),
                    sha256: super::super::testutil::sha(b"old release"),
                },
            ],
            winmm_orig_created: false,
            restored: Vec::new(),
        };

        let resolved = crate::engine::resolve(&shim_manifest, &Default::default());
        let claimed =
            crate::engine::claimed_dests(&dir, &resolved, Some(&prev), &shim_manifest.remove);
        let (extras, _) = scan_extras(&dir, &base_manifest, &claimed, None);
        let paths: Vec<String> = extras.iter().map(|e| e.path.clone()).collect();
        assert!(paths.contains(&"game/dota/retired.cfg".to_string()), "{paths:?}");
        assert!(paths.contains(&"game/dota_phoenix".to_string()), "{paths:?}");

        let deleted = delete_extras(
            &dir,
            &base_manifest,
            &claimed,
            &[
                "game/dota/retired.cfg".into(),
                "game/dota_phoenix".into(),
                "game/bin/win64/winmm.dll".into(),
            ],
        )
        .unwrap();
        assert_eq!(deleted, vec!["game/dota/retired.cfg", "game/dota_phoenix"]);
        assert!(!dir.join("game/dota/retired.cfg").exists());
        assert!(!dir.join("game/dota_phoenix").exists());
        assert!(dir.join("game/bin/win64/winmm.dll").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
