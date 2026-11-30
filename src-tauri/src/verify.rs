use anyhow::Result;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

type HashMemo = HashMap<PathBuf, (u64, SystemTime, String)>;

static FILE_HASHES: LazyLock<Mutex<HashMemo>> = LazyLock::new(Default::default);

pub fn sha256_file(path: &Path) -> Result<String> {
    sha256_file_with(path, 0, None)
}

pub fn sha256_file_with(
    path: &Path,
    report_every: u64,
    on_read: Option<&dyn Fn(u64)>,
) -> Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    let mut next = report_every;
    loop {
        let n = f.read(&mut buf)?;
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
}

pub fn sha256_file_cached(path: &Path) -> Result<String> {
    sha256_file_cached_with(path, 0, None)
}

pub fn sha256_file_cached_with(
    path: &Path,
    report_every: u64,
    on_read: Option<&dyn Fn(u64)>,
) -> Result<String> {
    let md = std::fs::metadata(path)?;
    let (size, mtime) = (md.len(), md.modified()?);
    if let Some((s, m, h)) = FILE_HASHES.lock().unwrap_or_else(|e| e.into_inner()).get(path) {
        if *s == size && *m == mtime {
            return Ok(h.clone());
        }
    }
    let h = sha256_file_with(path, report_every, on_read)?;
    FILE_HASHES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path.to_path_buf(), (size, mtime, h.clone()));
    Ok(h)
}
