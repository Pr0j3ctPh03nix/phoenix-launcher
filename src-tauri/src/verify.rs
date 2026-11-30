use anyhow::Result;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};
use std::time::SystemTime;

type HashMemo = HashMap<PathBuf, (u64, SystemTime, String)>;

const HASH_BUF_SIZE: usize = 256 * 1024;
const FILE_HASH_CACHE_CAP: usize = 16_384;

static FILE_HASHES: LazyLock<RwLock<HashMemo>> = LazyLock::new(Default::default);

thread_local! {
    static HASH_BUF: RefCell<Vec<u8>> = RefCell::new(vec![0u8; HASH_BUF_SIZE]);
}

fn hash_open_file(
    f: &mut std::fs::File,
    report_every: u64,
    on_read: Option<&dyn Fn(u64)>,
) -> Result<String> {
    use std::io::Read;
    let mut run = |buf: &mut [u8]| -> Result<String> {
        let mut hasher = Sha256::new();
        let mut total = 0u64;
        let mut next = report_every;
        loop {
            let n = f.read(buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            total += n as u64;
            if let (Some(cb), true) = (on_read, report_every > 0 && total >= next) {
                next = total + report_every;
                cb(total);
            }
        }
        Ok(hex::encode(hasher.finalize()))
    };
    HASH_BUF.with(|cell| {
        if let Ok(mut buf) = cell.try_borrow_mut() {
            run(&mut buf)
        } else {
            let mut fallback = vec![0u8; HASH_BUF_SIZE];
            run(&mut fallback)
        }
    })
}

fn cache_get(path: &Path, size: u64, mtime: SystemTime) -> Option<String> {
    let guard = FILE_HASHES.read().unwrap_or_else(|e| e.into_inner());
    guard
        .get(path)
        .and_then(|(s, m, h)| (*s == size && *m == mtime).then(|| h.clone()))
}

fn cache_insert(path: &Path, size: u64, mtime: SystemTime, hash: String) {
    let mut guard = FILE_HASHES.write().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= FILE_HASH_CACHE_CAP && !guard.contains_key(path) {
        guard.clear();
    }
    guard.insert(path.to_path_buf(), (size, mtime, hash));
}

pub fn sha256_file(path: &Path) -> Result<String> {
    sha256_file_with(path, 0, None)
}

pub fn sha256_file_with(
    path: &Path,
    report_every: u64,
    on_read: Option<&dyn Fn(u64)>,
) -> Result<String> {
    let mut f = std::fs::File::open(path)?;
    hash_open_file(&mut f, report_every, on_read)
}

pub fn sha256_file_cached(path: &Path) -> Result<String> {
    sha256_file_cached_with(path, 0, None)
}

pub fn sha256_file_cached_meta(
    path: &Path,
    size: u64,
    mtime: Option<SystemTime>,
    report_every: u64,
    on_read: Option<&dyn Fn(u64)>,
) -> Result<String> {
    if let Some(m) = mtime {
        if let Some(h) = cache_get(path, size, m) {
            return Ok(h);
        }
    }
    let mut f = std::fs::File::open(path)?;
    let before = f.metadata().ok().and_then(|md| Some((md.len(), md.modified().ok()?)));
    let h = hash_open_file(&mut f, report_every, on_read)?;
    let after = f.metadata().ok().and_then(|md| Some((md.len(), md.modified().ok()?)));
    if let (Some((s1, m1)), Some((s2, m2))) = (before, after) {
        if s1 == s2 && m1 == m2 {
            cache_insert(path, s1, m1, h.clone());
        }
    }
    Ok(h)
}

pub fn sha256_file_cached_with(
    path: &Path,
    report_every: u64,
    on_read: Option<&dyn Fn(u64)>,
) -> Result<String> {
    let md = std::fs::metadata(path)?;
    sha256_file_cached_meta(path, md.len(), md.modified().ok(), report_every, on_read)
}
