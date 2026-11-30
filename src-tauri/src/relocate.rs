use std::io::{Read, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{bail, Context, Result};

use crate::engine::{Cancelled, OpProgress, Progress};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const ERROR_NOT_SAME_DEVICE: i32 = 17;
const TICK_EVERY: u64 = 4 * 1024 * 1024;
const BUF: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetIssue {
    Here,
    Inside,
    NotEmpty,
}

#[derive(Debug)]
pub struct Plan {
    pub files: u64,
    pub bytes: u64,
    pub same_volume: bool,
}

#[derive(Debug)]
pub struct Outcome {
    pub copied: bool,
    pub leftover: bool,
}

struct Tree {
    dirs: Vec<PathBuf>,
    files: Vec<(PathBuf, u64)>,
    bytes: u64,
}

pub fn exe_inside(src: &Path) -> bool {
    let exe = std::env::current_exe().and_then(std::fs::canonicalize);
    match (exe, std::fs::canonicalize(src)) {
        (Ok(exe), Ok(src)) => exe.starts_with(src),
        _ => false,
    }
}

pub fn is_empty_dir(p: &Path) -> bool {
    std::fs::read_dir(p).is_ok_and(|mut r| r.next().is_none())
}

fn empty_or_absent(p: &Path) -> bool {
    match std::fs::symlink_metadata(p) {
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        Ok(m) => m.is_dir() && is_empty_dir(p),
    }
}

fn canonical(p: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut cur = p;
    loop {
        if let Ok(c) = std::fs::canonicalize(cur) {
            return tail.iter().rev().fold(c, |acc, seg| acc.join(seg));
        }
        match (cur.parent(), cur.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                cur = parent;
            }
            _ => return p.to_path_buf(),
        }
    }
}

pub fn target_issue(src: &Path, dst: &Path) -> Option<TargetIssue> {
    let (s, d) = (canonical(src), canonical(dst));
    if s == d {
        Some(TargetIssue::Here)
    } else if d.starts_with(&s) {
        Some(TargetIssue::Inside)
    } else if !empty_or_absent(dst) {
        Some(TargetIssue::NotEmpty)
    } else {
        None
    }
}

fn volume(p: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
    let mut probe = p;
    while !probe.exists() {
        probe = probe.parent()?;
    }
    let wide: Vec<u16> = probe.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut buf = [0u16; 1024];
    let ok = unsafe { GetVolumePathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if ok == 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0)?;
    Some(String::from_utf16_lossy(&buf[..n]).to_lowercase())
}

pub fn same_volume(a: &Path, b: &Path) -> bool {
    matches!((volume(a), volume(b)), (Some(x), Some(y)) if x == y)
}

fn walk(root: &Path) -> Result<Tree> {
    let mut tree = Tree { dirs: Vec::new(), files: Vec::new(), bytes: 0 };
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let dir = root.join(&rel);
        for entry in std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
            let entry = entry?;
            let m = entry.metadata()?;
            let child = rel.join(entry.file_name());
            if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                bail!(
                    "{} is a link to somewhere else — move the game folder yourself",
                    root.join(&child).display()
                );
            }
            if m.is_dir() {
                tree.dirs.push(child.clone());
                stack.push(child);
            } else {
                tree.bytes += m.len();
                tree.files.push((child, m.len()));
            }
        }
    }
    Ok(tree)
}

pub fn plan(src: &Path, dst: &Path) -> Result<Plan> {
    let tree = walk(src)?;
    Ok(Plan { files: tree.files.len() as u64, bytes: tree.bytes, same_volume: same_volume(src, dst) })
}

pub fn relocate(
    src: &Path,
    dst: &Path,
    progress: Progress,
    cancel: &AtomicBool,
    commit: impl FnOnce() -> Result<()>,
) -> Result<Outcome> {
    match target_issue(src, dst) {
        Some(TargetIssue::Here) => bail!("the game is already in {}", dst.display()),
        Some(TargetIssue::Inside) => bail!("{} is inside the game folder", dst.display()),
        Some(TargetIssue::NotEmpty) => bail!("{} is not empty", dst.display()),
        None => {}
    }
    let pre_existing = dst.exists();
    if pre_existing {
        std::fs::remove_dir(dst).with_context(|| format!("preparing {}", dst.display()))?;
    }
    let restore_dst = || {
        if pre_existing {
            let _ = std::fs::create_dir(dst);
        }
    };
    match std::fs::rename(src, dst) {
        Ok(()) => {
            if let Err(e) = commit() {
                if let Err(back) = std::fs::rename(dst, src) {
                    return Err(e.context(format!(
                        "and moving it back failed too ({back}) — the game is now in {}",
                        dst.display()
                    )));
                }
                restore_dst();
                return Err(e);
            }
            return Ok(Outcome { copied: false, leftover: false });
        }
        Err(e) if e.raw_os_error() == Some(ERROR_NOT_SAME_DEVICE) => {}
        Err(e) => {
            restore_dst();
            return Err(anyhow::Error::new(e).context(format!(
                "moving {} failed — close Dota 2 and anything else using files in it",
                src.display()
            )));
        }
    }

    let copied = copy_tree(src, dst, progress, cancel).and_then(|()| commit());
    if let Err(e) = copied {
        let _ = std::fs::remove_dir_all(dst);
        restore_dst();
        return Err(e);
    }
    let leftover = std::fs::remove_dir_all(src).is_err();
    Ok(Outcome { copied: true, leftover })
}

fn copy_tree(src: &Path, dst: &Path, progress: Progress, cancel: &AtomicBool) -> Result<()> {
    let tree = walk(src)?;
    if let Some(free) = crate::install::free_space(dst) {
        let required = tree.bytes.saturating_add(crate::install::DISK_MARGIN);
        if free < required {
            bail!(
                "not enough free space: needs ~{} MB, the volume has {} MB",
                required / (1024 * 1024),
                free / (1024 * 1024)
            );
        }
    }
    std::fs::create_dir(dst).with_context(|| format!("creating {}", dst.display()))?;
    for d in &tree.dirs {
        std::fs::create_dir(dst.join(d))?;
    }
    let mut buf = vec![0u8; BUF];
    let mut done = 0u64;
    let mut next_tick = 0u64;
    let total = tree.files.len() as u64;
    for (i, (rel, len)) in tree.files.iter().enumerate() {
        let item = rel.to_string_lossy().replace('\\', "/");
        let mut tick = |file_done: u64, force: bool| {
            let at = done + file_done;
            if let Some(p) = progress.filter(|_| force || at >= next_tick) {
                next_tick = at + TICK_EVERY;
                p(OpProgress {
                    op: "move",
                    phase: "fetch",
                    current: i as u64 + 1,
                    total,
                    item: Some(item.clone()),
                    bytes_done: Some(at),
                    bytes_total: Some(tree.bytes),
                    done: force,
                });
            }
        };
        let to = dst.join(rel);
        let (copied, landed) =
            copy_file(&src.join(rel), &to, &mut buf, cancel, &mut |n| tick(n, false))?;
        if copied != *len || landed != *len {
            bail!("{} was not copied whole ({landed} of {len} bytes)", to.display());
        }
        tick(*len, true);
        done += len;
    }
    Ok(())
}

fn copy_file(
    from: &Path,
    to: &Path,
    buf: &mut [u8],
    cancel: &AtomicBool,
    tick: &mut dyn FnMut(u64),
) -> Result<(u64, u64)> {
    let mut r = std::fs::File::open(from).with_context(|| format!("reading {}", from.display()))?;
    let mtime = r.metadata()?.modified().ok();
    let mut w = std::fs::File::create_new(to).with_context(|| format!("writing {}", to.display()))?;
    let mut n_total = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Cancelled.into());
        }
        let n = r.read(buf)?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n]).with_context(|| format!("writing {}", to.display()))?;
        n_total += n as u64;
        tick(n_total);
    }
    if let Some(t) = mtime {
        w.set_modified(t)?;
    }
    let landed = w.metadata()?.len();
    Ok((n_total, landed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("phoenix-relocate-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn game(root: &Path) -> PathBuf {
        let g = root.join("game-src");
        std::fs::create_dir_all(g.join("game/dota/cfg")).unwrap();
        std::fs::create_dir_all(g.join("empty")).unwrap();
        std::fs::write(g.join("game/dota/cfg/a.cfg"), b"CFG").unwrap();
        std::fs::write(g.join(".phoenix-state.json"), b"{}").unwrap();
        std::fs::write(g.join("big.bin"), vec![7u8; 3 * BUF + 17]).unwrap();
        g
    }

    #[test]
    fn target_issues() {
        let root = scratch("issues");
        let src = game(&root);
        assert_eq!(target_issue(&src, &src), Some(TargetIssue::Here));
        assert_eq!(target_issue(&src, &src.join("game")), Some(TargetIssue::Inside));
        assert_eq!(target_issue(&src, &src.join("nope/deeper")), Some(TargetIssue::Inside));
        assert_eq!(target_issue(&src, &root), Some(TargetIssue::NotEmpty));
        std::fs::create_dir(root.join("empty-dst")).unwrap();
        assert_eq!(target_issue(&src, &root.join("empty-dst")), None);
        assert_eq!(target_issue(&src, &root.join("new-dst")), None);
        assert!(same_volume(&src, &root.join("new-dst/x")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_same_volume_move_renames_and_commits() {
        let root = scratch("rename");
        let src = game(&root);
        let dst = root.join("moved");
        std::fs::create_dir(&dst).unwrap();
        let mut committed = false;
        let out = relocate(&src, &dst, None, &AtomicBool::new(false), || {
            committed = true;
            Ok(())
        })
        .unwrap();
        assert!(committed && !out.copied && !out.leftover);
        assert!(!src.exists());
        assert_eq!(std::fs::read(dst.join("game/dota/cfg/a.cfg")).unwrap(), b"CFG");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_commit_puts_the_game_back() {
        let root = scratch("rollback");
        let src = game(&root);
        let dst = root.join("moved");
        let err = relocate(&src, &dst, None, &AtomicBool::new(false), || bail!("settings unwritable"));
        assert!(err.is_err());
        assert!(src.join("big.bin").exists() && !dst.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_copy_reproduces_the_tree_with_sizes_and_times() {
        let root = scratch("copy");
        let src = game(&root);
        let dst = root.join("copied");
        let ticks = std::sync::Mutex::new(Vec::new());
        let sink = |p: OpProgress| ticks.lock().unwrap().push(p.bytes_done.unwrap());
        copy_tree(&src, &dst, Some(&sink), &AtomicBool::new(false)).unwrap();
        assert!(dst.join("empty").is_dir());
        assert_eq!(std::fs::read(dst.join(".phoenix-state.json")).unwrap(), b"{}");
        let (a, b) = (std::fs::metadata(src.join("big.bin")).unwrap(), std::fs::metadata(dst.join("big.bin")).unwrap());
        assert_eq!(a.len(), b.len());
        assert_eq!(a.modified().unwrap(), b.modified().unwrap());
        let ticks = ticks.into_inner().unwrap();
        assert!(ticks.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(*ticks.last().unwrap(), 3 + 2 + 3 * BUF as u64 + 17);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_cancelled_copy_is_reported_as_cancelled() {
        let root = scratch("cancel");
        let src = game(&root);
        let err = copy_tree(&src, &root.join("copied"), None, &AtomicBool::new(true)).unwrap_err();
        assert!(err.is::<Cancelled>());
        let _ = std::fs::remove_dir_all(&root);
    }
}
