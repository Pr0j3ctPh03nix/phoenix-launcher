use anyhow::{anyhow, Result};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::manifest::Manifest;
use crate::state::InstalledState;
use crate::{engine, fslock, verify};

pub(super) const STAGING_DIR: &str = ".phoenix-staging";
pub(super) const BACKUP_DIR: &str = ".phoenix-backup";
pub(super) const VANILLA_DIR: &str = ".phoenix-vanilla";
pub(super) const USER_DIR: &str = ".phoenix-yours";
pub(super) const CACHE_DIR: &str = ".phoenix-cache";
pub(super) const BASE_CACHE_SUBDIR: &str = "base";
pub(super) const PLACED_MARKER: &str = ".phoenix-placed";
pub(super) const WINMM_ORIG: &str = "game/bin/win64/winmm_orig.dll";
pub const GAME_SUBDIR: &str = "dota2_688f";
const GAME_SUBDIR_MAX: usize = 64;
pub const DISK_MARGIN: u64 = 512 * 1024 * 1024;

pub(crate) static CACHE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubdirIssue {
    Empty,
    Separator,
    Chars,
    Edge,
    Reserved,
    TooLong,
    NonAscii,
}

#[derive(Debug)]
pub struct UnusablePath(pub PathBuf);

impl std::fmt::Display for UnusablePath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} has non-English letters in it — Dota 2 6.88 cannot run from it",
            self.0.display()
        )
    }
}

impl std::error::Error for UnusablePath {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildIdentity {
    Same,
    Foreign,
    Unknown,
}

pub fn path_usable(p: &Path) -> bool {
    p.to_str().is_some_and(|s| s.is_ascii())
}

pub fn require_usable(p: &Path) -> Result<()> {
    if path_usable(p) {
        Ok(())
    } else {
        Err(UnusablePath(p.to_path_buf()).into())
    }
}

pub fn subdir_issue(name: &str) -> Option<SubdirIssue> {
    if name.is_empty() {
        return Some(SubdirIssue::Empty);
    }
    if name.chars().count() > GAME_SUBDIR_MAX {
        return Some(SubdirIssue::TooLong);
    }
    if name.contains(['/', '\\']) {
        return Some(SubdirIssue::Separator);
    }
    if name.contains([':', '*', '?', '"', '<', '>', '|']) || name.chars().any(|c| c.is_control()) {
        return Some(SubdirIssue::Chars);
    }
    if !name.is_ascii() {
        return Some(SubdirIssue::NonAscii);
    }
    if name != name.trim() || name.ends_with('.') {
        return Some(SubdirIssue::Edge);
    }
    if crate::manifest::is_reserved_device(name) {
        return Some(SubdirIssue::Reserved);
    }
    None
}

pub fn target_of(base: &str, sub: Option<&str>) -> (String, String) {
    let Some(sub) = sub else { return (base.to_string(), base.to_string()) };
    let mut prefix = base.to_string();
    if !prefix.ends_with(['/', '\\']) {
        prefix.push(std::path::MAIN_SEPARATOR);
    }
    let target = format!("{prefix}{sub}");
    (prefix, target)
}

pub fn game_present_with_state(game_dir: &Path, installed: bool) -> bool {
    installed || game_dir.join("game").join("dota").exists()
}

pub fn game_present(game_dir: &Path) -> bool {
    game_present_with_state(game_dir, false) || InstalledState::load(game_dir).is_some()
}

pub fn pending_base_bytes(game_dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(game_dir.join(CACHE_DIR).join(BASE_CACHE_SUBDIR)) else {
        return 0;
    };
    rd.flatten()
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

pub fn game_started(dir: &Path) -> bool {
    game_present(dir) || pending_base_bytes(dir) > 0
}

pub fn foreign_entry_count(dir: &Path) -> u32 {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with(".phoenix"))
        .count()
        .min(u32::MAX as usize) as u32
}

pub fn build_identity(game_dir: &Path, manifest: &Manifest) -> BuildIdentity {
    const STEAM_INF: &str = "game/dota/steam.inf";
    let Some(fe) = manifest.files.iter().find(|f| f.dest == STEAM_INF) else {
        return BuildIdentity::Same;
    };
    let local = game_dir.join(STEAM_INF);
    match std::fs::metadata(&local) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BuildIdentity::Same,
        Err(_) => BuildIdentity::Unknown,
        Ok(md) => match verify::sha256_file_cached_meta(&local, md.len(), md.modified().ok(), 0, None) {
            Ok(h) if h == fe.sha256 => BuildIdentity::Same,
            Ok(_) => BuildIdentity::Foreign,
            Err(_) => BuildIdentity::Unknown,
        },
    }
}

pub(super) fn probe_writable<'a>(
    game_dir: &Path,
    dests: impl Iterator<Item = &'a String>,
) -> Result<()> {
    for dest in dests {
        let target = game_dir.join(dest);
        match fslock::probe(&target) {
            fslock::Probe::Writable => {}
            fslock::Probe::Held => return Err(anyhow!(engine::GameRunning(target))),
            fslock::Probe::Denied(e) => {
                return Err(anyhow::Error::new(e).context(format!(
                    "no write access to {} — clear its read-only attribute or run the launcher \
                     with sufficient permissions",
                    target.display()
                )));
            }
        }
    }
    Ok(())
}

pub fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut probe = dir;
    while !probe.exists() {
        probe = probe.parent()?;
    }
    let wide: Vec<u16> = probe.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut avail: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut())
    };
    (ok != 0).then_some(avail)
}

pub(super) fn ensure_disk_space(need: u64, free: Option<u64>) -> Result<()> {
    let Some(free) = free else { return Ok(()) };
    if free < need.saturating_add(DISK_MARGIN) {
        const ERROR_DISK_FULL: i32 = 112;
        return Err(anyhow::Error::new(std::io::Error::from_raw_os_error(ERROR_DISK_FULL))
            .context(format!(
                "not enough free space: this needs ~{} MB plus headroom, the volume has {} MB",
                need / (1024 * 1024),
                free / (1024 * 1024)
            )));
    }
    Ok(())
}

pub(super) fn clear_dir_files(dir: &Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let _ = std::fs::remove_dir(dir);
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{file_json, sha, tempdir};
    use super::*;

    #[test]
    fn an_unreadable_steam_inf_is_neither_ours_nor_foreign() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempdir("build-identity");
        let m = serde_json::json!({
            "schema": 2, "version": "1805",
            "files": [ file_json("steam.inf", "game/dota/steam.inf", b"ClientVersion=1805") ]
        })
        .to_string();
        let manifest = Manifest::parse(m.as_bytes()).unwrap();
        let inf = dir.join("game/dota/steam.inf");

        assert_eq!(build_identity(&dir, &manifest), BuildIdentity::Same);

        std::fs::create_dir_all(inf.parent().unwrap()).unwrap();
        std::fs::write(&inf, b"ClientVersion=1805").unwrap();
        assert_eq!(build_identity(&dir, &manifest), BuildIdentity::Same);

        std::fs::write(&inf, b"ClientVersion=99999").unwrap();
        assert_eq!(build_identity(&dir, &manifest), BuildIdentity::Foreign);

        std::fs::write(&inf, b"ClientVersion=1805").unwrap();
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&inf).unwrap();
        assert_eq!(build_identity(&dir, &manifest), BuildIdentity::Unknown);

        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn game_presence_and_pending_download_bytes() {
        let dir = tempdir("presence");
        assert!(!game_present(&dir));
        assert_eq!(pending_base_bytes(&dir), 0);

        let cache = dir.join(CACHE_DIR).join(BASE_CACHE_SUBDIR);
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join(sha(b"a")), b"12345").unwrap();
        std::fs::write(cache.join(format!("{}.part", sha(b"b"))), b"123").unwrap();
        assert!(!game_present(&dir));
        assert_eq!(pending_base_bytes(&dir), 8);

        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        assert!(game_present(&dir));
        let _ = std::fs::remove_dir_all(&dir);

        let dir2 = tempdir("presence-state");
        InstalledState {
            version: "1.0.0".into(),
            files: vec![],
            winmm_orig_created: false,
            restored: vec![],
        }
        .save(&dir2)
        .unwrap();
        assert!(game_present(&dir2));
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn a_destination_reports_what_is_already_in_it() {
        let dir = tempdir("dest-probe");
        assert!(!game_started(&dir));
        assert_eq!(foreign_entry_count(&dir), 0);

        let cache = dir.join(CACHE_DIR).join(BASE_CACHE_SUBDIR);
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join(sha(b"a")), b"12345").unwrap();
        assert!(game_started(&dir));
        assert_eq!(foreign_entry_count(&dir), 0);

        std::fs::write(dir.join("taxes.xlsx"), b"x").unwrap();
        std::fs::create_dir_all(dir.join("photos")).unwrap();
        assert_eq!(foreign_entry_count(&dir), 2, "top-level entries, files and folders alike");
        assert_eq!(foreign_entry_count(&dir.join("nope")), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_destination_name_that_would_not_be_that_folder_is_refused() {
        assert_eq!(subdir_issue(GAME_SUBDIR), None);
        assert_eq!(subdir_issue("Dota 2 6.88f"), None, "spaces and dots inside are fine");
        assert_eq!(subdir_issue("Дота"), Some(SubdirIssue::NonAscii));
        assert_eq!(subdir_issue("café"), Some(SubdirIssue::NonAscii));

        assert_eq!(subdir_issue(""), Some(SubdirIssue::Empty));
        assert_eq!(subdir_issue("a/b"), Some(SubdirIssue::Separator));
        assert_eq!(subdir_issue("a\\b"), Some(SubdirIssue::Separator));
        assert_eq!(subdir_issue("D:"), Some(SubdirIssue::Chars), "a drive means another place");
        assert_eq!(subdir_issue("what?"), Some(SubdirIssue::Chars));
        assert_eq!(subdir_issue("a\tb"), Some(SubdirIssue::Chars));
        assert_eq!(subdir_issue("dota "), Some(SubdirIssue::Edge));
        assert_eq!(subdir_issue(" dota"), Some(SubdirIssue::Edge));
        assert_eq!(subdir_issue("dota."), Some(SubdirIssue::Edge));
        assert_eq!(subdir_issue(".."), Some(SubdirIssue::Edge));
        assert_eq!(subdir_issue("."), Some(SubdirIssue::Edge));
        assert_eq!(subdir_issue(".hidden"), None, "a LEADING dot is a legal name");
        assert_eq!(subdir_issue("nul"), Some(SubdirIssue::Reserved));
        assert_eq!(subdir_issue("COM1.txt"), Some(SubdirIssue::Reserved));
        assert_eq!(subdir_issue(&"x".repeat(GAME_SUBDIR_MAX + 1)), Some(SubdirIssue::TooLong));
    }

    #[test]
    fn a_game_path_with_non_english_letters_is_unusable() {
        assert!(path_usable(Path::new(r"C:\Games\Dota 2 6.88f (old)")));
        assert!(path_usable(Path::new(r"D:\")));
        assert!(!path_usable(Path::new(r"C:\Игры\dota2_688f")));
        assert!(!path_usable(Path::new(r"C:\Users\José\dota")));
        assert!(require_usable(Path::new(r"C:\Игры")).unwrap_err().is::<UnusablePath>());
    }

    #[test]
    fn a_composed_destination_shows_the_path_it_sends() {
        let (prefix, target) = target_of("D:\\Games", Some("dota2_688f"));
        assert_eq!(prefix, "D:\\Games\\");
        assert_eq!(target, "D:\\Games\\dota2_688f");
        assert_eq!(format!("{prefix}dota2_688f"), target, "prefix + name IS the target");

        let (prefix, target) = target_of("D:\\", Some("dota2_688f"));
        assert_eq!(prefix, "D:\\");
        assert_eq!(target, "D:\\dota2_688f");

        let (prefix, target) = target_of("D:\\Games", None);
        assert_eq!(prefix, "D:\\Games");
        assert_eq!(target, "D:\\Games");
    }

    #[test]
    fn disk_preflight_math() {
        assert!(ensure_disk_space(1_000, Some(10 * 1024 * 1024 * 1024)).is_ok());
        assert!(ensure_disk_space(u64::MAX / 2, None).is_ok());
        assert!(ensure_disk_space(u64::MAX, Some(0)).is_err());
        let err = ensure_disk_space(2 * 1024 * 1024 * 1024, Some(1024 * 1024 * 1024)).unwrap_err();
        assert!(err.chain().any(|c| c.downcast_ref::<std::io::Error>().is_some()));
        assert!(format!("{err:#}").contains("not enough free space"));
    }

    #[test]
    fn free_space_reports_something_sane() {
        let missing = std::env::temp_dir().join("phoenix-nonexistent").join("deeper");
        let free = free_space(&missing);
        assert!(free.is_some_and(|b| b > 0), "temp volume free space unknowable: {free:?}");
    }
}
