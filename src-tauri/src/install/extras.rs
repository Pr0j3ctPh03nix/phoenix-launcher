use anyhow::{bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::engine;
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

fn ignores_extra(ignore: &[String], path: &str) -> bool {
    ignore.iter().any(|p| {
        if let Some(ext) = p.strip_prefix("*.") {
            path.rsplit_once('.').is_some_and(|(_, e)| e.eq_ignore_ascii_case(ext))
        } else if p.ends_with('/') {
            path.starts_with(p.as_str())
        } else {
            path == p
        }
    })
}

pub fn scan_extras(
    game_dir: &Path,
    manifest: &Manifest,
    claimed: &HashSet<String>,
    cancel: Option<&AtomicBool>,
) -> (Vec<ExtraEntry>, ExtrasEnd) {
    let entries = engine::resolve(manifest, &Default::default());
    let mut known: HashSet<&str> = entries.iter().map(|f| f.dest.as_str()).collect();
    known.extend(claimed.iter().map(String::as_str));
    let mut dirs: HashSet<&str> = HashSet::from([""]);
    for dest in &known {
        let mut d = *dest;
        while let Some((parent, _)) = d.rsplit_once('/') {
            if !dirs.insert(parent) {
                break;
            }
            d = parent;
        }
    }

    let mut out = Vec::new();
    let mut budget = EXTRA_SCAN_CAP;
    let mut truncated = false;
    let mut stack = vec![String::new()];
    while let Some(rel) = stack.pop() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return (out, ExtrasEnd::Cancelled);
        }
        let abs = if rel.is_empty() { game_dir.to_path_buf() } else { game_dir.join(&rel) };
        let Ok(rd) = std::fs::read_dir(&abs) else { continue };
        for e in rd.flatten() {
            if budget == 0 {
                truncated = true;
                break;
            }
            budget -= 1;
            let name = e.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with(".phoenix") {
                continue;
            }
            let child = if rel.is_empty() { name.to_string() } else { format!("{rel}/{name}") };
            let Ok(md) = e.metadata() else { continue };
            let mtime = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs());
            if md.is_dir() {
                if dirs.contains(child.as_str()) {
                    stack.push(child);
                } else if !ignores_extra(&manifest.ignore, &format!("{child}/")) {
                    let (files, size, cut) = summarize_dir(&e.path(), &mut budget);
                    truncated |= cut;
                    if files > 0 {
                        out.push(ExtraEntry { path: child, size, mtime, files });
                    }
                }
            } else if !known.contains(child.as_str()) && !ignores_extra(&manifest.ignore, &child) {
                out.push(ExtraEntry { path: child, size: md.len(), mtime, files: 0 });
            }
        }
        if budget == 0 {
            break;
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    (out, if truncated { ExtrasEnd::Capped } else { ExtrasEnd::Complete })
}

fn summarize_dir(dir: &Path, budget: &mut usize) -> (u32, u64, bool) {
    let (mut files, mut size, mut truncated) = (0u32, 0u64, false);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            if *budget == 0 {
                truncated = true;
                break;
            }
            *budget -= 1;
            match e.metadata() {
                Ok(md) if md.is_dir() => stack.push(e.path()),
                Ok(md) => {
                    files += 1;
                    size += md.len();
                }
                Err(_) => {}
            }
        }
    }
    (files, size, truncated)
}

pub fn delete_extras(
    game_dir: &Path,
    manifest: &Manifest,
    claimed: &HashSet<String>,
    paths: &[String],
) -> Result<u32> {
    let (extras, _) = scan_extras(game_dir, manifest, claimed, None);
    let legal: HashMap<&str, &ExtraEntry> =
        extras.iter().map(|e| (e.path.as_str(), e)).collect();
    let mut removed = 0;
    for p in paths {
        let Some(e) = legal.get(p.as_str()) else { continue };
        let target = game_dir.join(p);
        let md = std::fs::symlink_metadata(&target)
            .with_context(|| format!("reading {}", target.display()))?;
        if md.file_type().is_symlink() {
            bail!("{p} is a link, not a file — refusing to follow it");
        }
        if e.files > 0 {
            std::fs::remove_dir_all(&target)
                .with_context(|| format!("removing {}", target.display()))?;
        } else {
            std::fs::remove_file(&target)
                .with_context(|| format!("removing {}", target.display()))?;
        }
        removed += 1;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}
