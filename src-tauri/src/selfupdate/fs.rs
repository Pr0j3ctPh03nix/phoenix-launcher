use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const UPDATED_FLAG: &str = "--updated";

const CLEANUP_TRIES: u32 = 20;
const CLEANUP_DELAY: Duration = Duration::from_millis(250);

pub(super) fn exe_path() -> Result<PathBuf> {
    std::env::current_exe().context("locating the launcher executable")
}

pub(super) fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let stem = exe.file_stem().unwrap_or(exe.as_os_str());
    let mut name = stem.to_os_string();
    name.push(suffix);
    exe.with_file_name(name)
}

pub fn ensure_exe_dir_writable() -> Result<()> {
    let exe = exe_path()?;
    let dir = exe.parent().context("the launcher executable has no parent directory")?;
    ensure_dir_writable(dir)
}

fn ensure_dir_writable(dir: &Path) -> Result<()> {
    let probe = dir.join(".phoenix-update-probe");
    std::fs::write(&probe, b"")
        .with_context(|| format!("cannot write next to the launcher in {}", dir.display()))?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

pub(super) fn swap(exe: &Path, new: &Path) -> Result<()> {
    let old = free_old_name(exe)?;
    std::fs::rename(exe, &old).with_context(|| format!("moving {} aside", exe.display()))?;
    if let Err(e) = std::fs::rename(new, exe) {
        let err = anyhow::Error::new(e)
            .context(format!("moving the new launcher into {}", exe.display()));
        if std::fs::rename(&old, exe).is_err() && !exe.exists() {
            return Err(err.context(format!(
                "the launcher could not be put back — it is at {}, rename it to {} to restore it",
                old.display(),
                exe.file_name().unwrap_or_default().to_string_lossy()
            )));
        }
        return Err(err);
    }
    Ok(())
}

fn free_old_name(exe: &Path) -> Result<PathBuf> {
    for i in 0..10 {
        let suffix = if i == 0 { ".old.exe".to_string() } else { format!(".old{i}.exe") };
        let p = sibling(exe, &suffix);
        if !p.exists() || std::fs::remove_file(&p).is_ok() {
            return Ok(p);
        }
    }
    bail!("could not free a name to move the current launcher aside — is another copy running?")
}

fn old_files(exe: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(stem)) = (exe.parent(), exe.file_stem().and_then(|s| s.to_str())) else {
        return Vec::new();
    };
    let prefix = format!("{}.old", stem.to_ascii_lowercase());
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                let lower = n.to_ascii_lowercase();
                lower
                    .strip_prefix(&prefix)
                    .and_then(|s| s.strip_suffix(".exe"))
                    .is_some_and(|digits| digits.bytes().all(|b| b.is_ascii_digit()))
            })
        })
        .collect()
}

pub fn cleanup_old() {
    std::thread::spawn(|| {
        let Ok(exe) = exe_path() else { return };
        for _ in 0..CLEANUP_TRIES {
            if remove_leftovers(&exe) {
                return;
            }
            std::thread::sleep(CLEANUP_DELAY);
        }
    });
}

fn remove_leftovers(exe: &Path) -> bool {
    let mut all_gone = true;
    for p in old_files(exe) {
        if std::fs::remove_file(&p).is_err() {
            all_gone = false;
        }
    }
    all_gone
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locked_leftover_does_not_shield_the_others() {
        let dir = std::env::temp_dir().join("phoenix-selfupdate-locked-old");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("phoenix-launcher.exe");
        std::fs::write(dir.join("phoenix-launcher.old.exe"), b"locked").unwrap();
        std::fs::write(dir.join("phoenix-launcher.old1.exe"), b"free").unwrap();

        use std::os::windows::fs::OpenOptionsExt;
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(dir.join("phoenix-launcher.old.exe"))
            .unwrap();
        assert!(!remove_leftovers(&exe), "the locked file still remains");
        assert!(
            !dir.join("phoenix-launcher.old1.exe").exists(),
            "the unlocked leftover must be collected even when another one is stuck"
        );
        drop(lock);
        assert!(remove_leftovers(&exe));
        assert!(!dir.join("phoenix-launcher.old.exe").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_files_matches_only_our_leftovers() {
        let dir = std::env::temp_dir().join("phoenix-selfupdate-old");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("phoenix-launcher.exe");
        for n in [
            "phoenix-launcher.exe",
            "phoenix-launcher.old.exe",
            "PHOENIX-LAUNCHER.OLD2.EXE",
            "phoenix-launcher.old3.exe",
            "phoenix-launcher.old-custom.exe",
            "phoenix-launcher.older.exe",
            "phoenix-launcher.new.exe",
            "phoenix-launcher.old.txt",
            "other.old.exe",
        ] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let mut found: Vec<String> =
            old_files(&exe).iter().map(|p| p.file_name().unwrap().to_string_lossy().into()).collect();
        found.sort();
        assert_eq!(
            found,
            ["PHOENIX-LAUNCHER.OLD2.EXE", "phoenix-launcher.old.exe", "phoenix-launcher.old3.exe"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_puts_the_new_binary_at_the_original_path() {
        let dir = std::env::temp_dir().join("phoenix-selfupdate-swap");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("phoenix-launcher.exe");
        let new = sibling(&exe, ".new.exe");
        std::fs::write(&exe, b"OLD").unwrap();
        std::fs::write(&new, b"NEW").unwrap();

        swap(&exe, &new).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"NEW");
        assert!(!new.exists(), "the staged file is consumed by the swap");
        assert_eq!(std::fs::read(sibling(&exe, ".old.exe")).unwrap(), b"OLD");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
