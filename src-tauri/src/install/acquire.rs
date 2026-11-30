use anyhow::{anyhow, bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};

use crate::downloader::{Asset, ChunkProgress, Downloader, NetKind};
use crate::manifest::{Bundle, FileEntry, Manifest};
use crate::source::{Resolved, Wire};
use crate::{engine, verify};

const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
pub(super) const DL_WORKERS: usize = 8;
const PROGRESS_GRAIN: u64 = 256 * 1024;
const DL_RETRIES: u32 = 3;
#[cfg(not(test))]
const RETRY_BACKOFF_MS: u64 = 1000;
#[cfg(test)]
const RETRY_BACKOFF_MS: u64 = 1;
const RETRY_SLICE_MS: u64 = 100;

static INFLIGHT: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

enum SourceEnd {
    Done,
    Rejected(anyhow::Error),
    Unreachable(anyhow::Error),
    Aborted(anyhow::Error),
}

pub(super) enum Acq<'a> {
    Raw { name: &'a str, sha256: &'a str, size: u64 },
    Empty { sha256: &'a str },
    Bundle { bundle: &'a Bundle, wanted: Vec<(&'a str, u64)> },
}

impl Acq<'_> {
    fn wire_cost(&self) -> u64 {
        match self {
            Acq::Raw { size, .. } => *size,
            Acq::Empty { .. } => 0,
            Acq::Bundle { bundle, .. } => bundle.psize,
        }
    }

    pub(super) fn asset_name(&self) -> Option<&str> {
        match self {
            Acq::Raw { name, .. } => Some(name),
            Acq::Empty { .. } => None,
            Acq::Bundle { bundle, .. } => Some(&bundle.name),
        }
    }
}

struct Inflight(String);

impl Inflight {
    fn acquire(sha256: &str, keep_going: &mut dyn FnMut() -> bool) -> Result<Self> {
        loop {
            if !keep_going() {
                return Err(anyhow::Error::new(engine::Cancelled));
            }
            if INFLIGHT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(sha256.to_string())
            {
                return Ok(Self(sha256.to_string()));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

struct TempCleanup {
    path: PathBuf,
    armed: bool,
}

impl TempCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempCleanup {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Drop for Inflight {
    fn drop(&mut self) {
        INFLIGHT.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

pub struct WireIndex<'a> {
    member_of: HashMap<&'a str, &'a Bundle>,
}

impl<'a> WireIndex<'a> {
    pub fn new(manifest: &'a Manifest) -> Self {
        Self {
            member_of: manifest
                .bundles
                .iter()
                .flat_map(|b| b.members.iter().map(move |m| (m.as_str(), b)))
                .collect(),
        }
    }

    pub fn of(&self, fe: &FileEntry) -> (Option<String>, u64) {
        if fe.size == 0 {
            (None, 0)
        } else if fe.name.is_some() {
            (Some(fe.sha256.clone()), fe.size)
        } else if let Some(b) = self.member_of.get(fe.sha256.as_str()) {
            (Some(format!("bundle:{}", b.name)), b.psize)
        } else {
            (None, 0)
        }
    }
}

fn transient_net_failure(e: &anyhow::Error) -> bool {
    e.chain().any(|c| match c.downcast_ref::<NetKind>() {
        Some(NetKind::Transport) => true,
        Some(NetKind::Status(s)) => *s >= 500 || *s == 429 || *s == 408,
        None => false,
    })
}

pub(super) fn build_acqs<'a>(
    bundles: &'a [Bundle],
    wants: impl Iterator<Item = (Option<&'a str>, &'a str, u64)>,
) -> Result<Vec<Acq<'a>>> {
    let member_of: HashMap<&str, usize> = bundles
        .iter()
        .enumerate()
        .flat_map(|(i, b)| b.members.iter().map(move |m| (m.as_str(), i)))
        .collect();
    let mut seen = HashSet::new();
    let mut acqs = Vec::new();
    let mut wanted_of: HashMap<usize, Vec<(&str, u64)>> = HashMap::new();
    for (name, sha256, size) in wants {
        if !seen.insert(sha256) {
            continue;
        }
        if size == 0 {
            acqs.push(Acq::Empty { sha256 });
        } else if let Some(name) = name {
            acqs.push(Acq::Raw { name, sha256, size });
        } else if let Some(&i) = member_of.get(sha256) {
            wanted_of.entry(i).or_default().push((sha256, size));
        } else {
            bail!("entry {sha256} has no asset name and is in no bundle");
        }
    }
    acqs.extend(
        wanted_of.into_iter().map(|(i, wanted)| Acq::Bundle { bundle: &bundles[i], wanted }),
    );
    Ok(acqs)
}

pub(super) fn costs_of(acqs: &[Acq]) -> (u64, u64, u64) {
    let wire = acqs.iter().map(Acq::wire_cost).sum();
    let disk = acqs
        .iter()
        .map(|a| match a {
            Acq::Raw { size, .. } => *size,
            Acq::Empty { .. } => 0,
            Acq::Bundle { wanted, .. } => wanted.iter().map(|(_, s)| s).sum(),
        })
        .sum::<u64>();
    let mut psizes: Vec<u64> = acqs
        .iter()
        .filter_map(|a| match a {
            Acq::Bundle { bundle, .. } => Some(bundle.psize),
            _ => None,
        })
        .collect();
    psizes.sort_unstable_by_key(|p| std::cmp::Reverse(*p));
    let transient: u64 = psizes.iter().take(DL_WORKERS).sum();
    (wire, disk, disk + transient)
}

pub(super) struct CacheIndex {
    sizes: HashMap<OsString, u64>,
}

impl CacheIndex {
    pub(super) fn scan(cache: &Path) -> Self {
        let Ok(rd) = std::fs::read_dir(cache) else {
            return Self { sizes: HashMap::new() };
        };
        let mut sizes = HashMap::new();
        for e in rd.flatten() {
            if let Ok(md) = e.metadata() {
                if md.is_file() {
                    sizes.insert(e.file_name(), md.len());
                }
            }
        }
        Self { sizes }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.sizes.is_empty()
    }

    pub(super) fn len_of(&self, name: &str) -> Option<u64> {
        self.sizes.get(OsStr::new(name)).copied()
    }

    fn complete(&self, sha: &str, size: u64) -> bool {
        self.len_of(sha).is_some_and(|l| l >= size)
    }

    pub(super) fn acq_cached(&self, acq: &Acq) -> u64 {
        if self.is_empty() {
            return 0;
        }
        match acq {
            Acq::Empty { .. } => 0,
            Acq::Raw { sha256, size, .. } => self
                .len_of(sha256)
                .or_else(|| self.len_of(&format!("{sha256}.part")))
                .map_or(0, |len| len.min(*size)),
            Acq::Bundle { bundle, wanted } => {
                if self.complete(&bundle.psha256, bundle.psize)
                    || wanted.iter().all(|(sha, size)| self.complete(sha, *size))
                {
                    bundle.psize
                } else {
                    self.len_of(&format!("{}.part", bundle.psha256))
                        .map_or(0, |len| len.min(bundle.psize))
                }
            }
        }
    }
}

struct PoolRun<'a, 'p> {
    cache: &'a Path,
    wire: &'a Wire,
    op: &'static str,
    total: u64,
    sizes: HashMap<&'a str, u64>,
    dests_of: HashMap<&'a str, Vec<&'a str>>,
    items_of: Vec<(Vec<&'a str>, u64)>,
    cached_of: Vec<u64>,
    done: AtomicU64,
    abort: AtomicBool,
    cancel: Option<&'a AtomicBool>,
    sink: Option<Mutex<&'p (dyn Fn(engine::OpProgress) + Send + Sync)>>,
}

impl PoolRun<'_, '_> {
    fn cancelled(&self) -> bool {
        self.cancel.is_some_and(|c| c.load(Ordering::Relaxed))
    }

    fn stopped(&self) -> bool {
        self.abort.load(Ordering::Relaxed) || self.cancelled()
    }

    fn report(&self, p: engine::OpProgress) {
        if let Some(m) = &self.sink {
            let cb = m.lock().unwrap_or_else(|e| e.into_inner());
            cb(p);
        }
    }

    fn emit_cached_credits(&self) {
        for (i, have) in self.cached_of.iter().copied().enumerate() {
            if have == 0 {
                continue;
            }
            let (items, wire_cost) = &self.items_of[i];
            for item in items {
                self.report(engine::OpProgress {
                    op: self.op,
                    phase: "have",
                    current: 0,
                    total: self.total,
                    item: Some((*item).to_string()),
                    bytes_done: Some(have),
                    bytes_total: Some(*wire_cost),
                    done: false,
                });
            }
        }
    }

    fn tick_items(
        &self,
        items: &[&str],
        current: u64,
        bytes_done: u64,
        bytes_total: u64,
        is_done: bool,
    ) {
        for item in items {
            self.report(engine::OpProgress {
                op: self.op,
                phase: "fetch",
                current,
                total: self.total,
                item: Some((*item).to_string()),
                bytes_done: Some(bytes_done),
                bytes_total: Some(bytes_total),
                done: is_done,
            });
        }
    }

    fn emit_zero_byte_dests(&self, sha: &str, d: u64) {
        for dest in &self.dests_of[sha] {
            self.report(engine::OpProgress {
                op: self.op,
                phase: "fetch",
                current: d,
                total: self.total,
                item: Some((*dest).to_string()),
                bytes_done: Some(0),
                bytes_total: Some(0),
                done: true,
            });
        }
    }

    fn emit_job_done(&self, job: &Acq<'_>, items: &[&str], d: u64) {
        match job {
            Acq::Raw { size, .. } => self.tick_items(items, d, *size, *size, true),
            Acq::Empty { sha256 } => self.emit_zero_byte_dests(sha256, d),
            Acq::Bundle { bundle, wanted } => {
                if self.op == "install" {
                    self.tick_items(items, d, bundle.psize, bundle.psize, false);
                    for (sha, _) in wanted {
                        self.emit_zero_byte_dests(sha, d);
                    }
                } else {
                    self.tick_items(items, d, bundle.psize, bundle.psize, true);
                }
            }
        }
    }

    fn run_job(&self, i: usize, job: &Acq<'_>) -> Result<()> {
        let (items, wire_cost) = (&self.items_of[i].0, self.items_of[i].1);
        let mut last = self.cached_of[i];
        if !items.is_empty() {
            self.tick_items(items, self.done.load(Ordering::Relaxed), last, wire_cost, false);
        }
        let mut chunk = |d: u64, t: Option<u64>| {
            if self.stopped() {
                return false;
            }
            if d.abs_diff(last) >= PROGRESS_GRAIN || t == Some(d) {
                last = d;
                self.tick_items(
                    items,
                    self.done.load(Ordering::Relaxed),
                    d,
                    t.unwrap_or(wire_cost),
                    false,
                );
            }
            true
        };
        let mut keep_going = || !self.stopped();
        obtain_acq(self.cache, self.wire, job, &self.sizes, &mut chunk, &mut keep_going)?;
        let d = self.done.fetch_add(1, Ordering::Relaxed) + 1;
        self.emit_job_done(job, items, d);
        Ok(())
    }
}

pub(super) fn obtain_all(
    cache: &Path,
    wire: &Wire,
    to_write: &[&FileEntry],
    manifest: &Manifest,
    progress: engine::Progress,
    cancel: Option<&AtomicBool>,
) -> Result<()> {
    obtain_all_tagged(cache, wire, to_write, manifest, progress, "install", cancel)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn obtain_all_tagged(
    cache: &Path,
    wire: &Wire,
    to_write: &[&FileEntry],
    manifest: &Manifest,
    progress: engine::Progress,
    op: &'static str,
    cancel: Option<&AtomicBool>,
) -> Result<()> {
    let mut jobs = build_acqs(
        &manifest.bundles,
        to_write.iter().map(|fe| (fe.name.as_deref(), fe.sha256.as_str(), fe.size)),
    )?;
    jobs.sort_unstable_by_key(|a| std::cmp::Reverse(a.wire_cost()));
    let mut dests_of: HashMap<&str, Vec<&str>> = HashMap::new();
    for fe in to_write {
        dests_of.entry(fe.sha256.as_str()).or_default().push(fe.dest.as_str());
    }
    let sizes: HashMap<&str, u64> = manifest.payload_entries().map(|(_, s, z)| (s, z)).collect();
    let items_of: Vec<(Vec<&str>, u64)> = jobs
        .iter()
        .map(|job| match job {
            Acq::Raw { sha256, size, .. } => (dests_of[sha256].clone(), *size),
            Acq::Bundle { bundle, .. } => (vec![bundle.name.as_str()], bundle.psize),
            Acq::Empty { .. } => (Vec::new(), 0),
        })
        .collect();
    let cache_index = CacheIndex::scan(cache);
    let cached_of: Vec<u64> = jobs.iter().map(|job| cache_index.acq_cached(job)).collect();

    let run = PoolRun {
        cache,
        wire,
        op,
        total: jobs.len() as u64,
        sizes,
        dests_of,
        items_of,
        cached_of,
        done: AtomicU64::new(0),
        abort: AtomicBool::new(false),
        cancel,
        sink: progress.map(Mutex::new),
    };
    run.emit_cached_credits();

    let next = AtomicUsize::new(0);
    let first_err: Mutex<Option<anyhow::Error>> = Mutex::new(None);
    std::thread::scope(|s| {
        for _ in 0..DL_WORKERS.min(jobs.len()) {
            s.spawn(|| loop {
                if run.stopped() {
                    return;
                }
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= jobs.len() {
                    return;
                }
                if let Err(e) = run.run_job(i, &jobs[i]) {
                    let mut g = first_err.lock().unwrap_or_else(|e| e.into_inner());
                    if g.is_none() {
                        *g = Some(e);
                    }
                    run.abort.store(true, Ordering::Relaxed);
                    return;
                }
            });
        }
    });
    if run.cancelled() {
        return Err(anyhow!(engine::Cancelled));
    }
    if let Some(e) = first_err.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Err(e);
    }
    Ok(())
}

pub(super) fn obtain_acq(
    cache: &Path,
    wire: &Wire,
    acq: &Acq,
    sizes: &HashMap<&str, u64>,
    chunk: ChunkProgress,
    keep_going: &mut dyn FnMut() -> bool,
) -> Result<()> {
    match acq {
        Acq::Empty { sha256 } => materialize_empty(cache, sha256).map(drop),
        Acq::Raw { name, sha256, size } => {
            obtain_to_cache(cache, wire, name, sha256, *size, chunk, keep_going).map(drop)
        }
        Acq::Bundle { bundle, wanted } => {
            let _guard =
                Inflight::acquire(&format!("bundle:{}", bundle.psha256), &mut *keep_going)?;
            let missing: HashSet<&str> = wanted
                .iter()
                .filter(|(sha, size)| !cache_ok(&cache.join(sha), sha, *size))
                .map(|(sha, _)| *sha)
                .collect();
            if missing.is_empty() {
                return Ok(());
            }
            let packed = obtain_to_cache(
                cache,
                wire,
                &bundle.name,
                &bundle.psha256,
                bundle.psize,
                chunk,
                keep_going,
            )?;
            extract_members(cache, &packed, bundle, &missing, sizes, keep_going)?;
            let _ = std::fs::remove_file(&packed);
            Ok(())
        }
    }
}

fn extract_members(
    cache: &Path,
    packed: &Path,
    bundle: &Bundle,
    wanted: &HashSet<&str>,
    sizes: &HashMap<&str, u64>,
    keep_going: &mut dyn FnMut() -> bool,
) -> Result<()> {
    use sha2::Digest;
    use std::io::{Read, Write};
    let file = std::fs::File::open(packed)
        .with_context(|| format!("opening the downloaded bundle {}", bundle.name))?;
    let mut dec = zstd::stream::read::Decoder::new(file)
        .with_context(|| format!("starting to decode bundle {}", bundle.name))?;
    let mut buf = vec![0u8; 256 * 1024];
    for m in &bundle.members {
        let size = *sizes
            .get(m.as_str())
            .with_context(|| format!("bundle {} member {m} matches no entry", bundle.name))?;
        let keep = wanted.contains(m.as_str());
        let mut out = if keep {
            let tmp = cache.join(format!("{m}.tmp"));
            let f = std::fs::File::create(&tmp)
                .with_context(|| format!("creating a cache entry for {m}"))?;
            Some((f, TempCleanup::new(tmp), sha2::Sha256::new()))
        } else {
            None
        };
        let mut left = size;
        while left > 0 {
            if !keep_going() {
                bail!("bundle decode aborted");
            }
            let want = buf.len().min(left as usize);
            let n = dec
                .read(&mut buf[..want])
                .with_context(|| format!("decoding bundle {}", bundle.name))?;
            if n == 0 {
                bail!(
                    "bundle {} ran out mid-member: the decoded stream is shorter than the \
                     manifest declares — a broken release, refetching cannot fix it",
                    bundle.name
                );
            }
            if let Some((f, _, hasher)) = &mut out {
                f.write_all(&buf[..n])
                    .with_context(|| format!("writing a cache entry for {m}"))?;
                hasher.update(&buf[..n]);
            }
            left -= n as u64;
        }
        if let Some((f, mut tmp, hasher)) = out {
            drop(f);
            let got = hex::encode(hasher.finalize());
            if got != *m {
                bail!(
                    "bundle {} member decoded with hash {got}, manifest says {m} — the packed \
                     asset verified clean, so this is a broken release; not retrying",
                    bundle.name
                );
            }
            std::fs::rename(tmp.path(), cache.join(m.as_str()))
                .with_context(|| format!("caching bundle member {m}"))?;
            tmp.disarm();
        }
    }
    if dec
        .read(&mut buf[..1])
        .with_context(|| format!("finishing bundle {}", bundle.name))?
        != 0
    {
        bail!(
            "bundle {} decodes past its declared members — a broken release, refetching cannot \
             fix it",
            bundle.name
        );
    }
    Ok(())
}

fn materialize_empty(cache: &Path, sha256: &str) -> Result<PathBuf> {
    let cpath = cache.join(sha256);
    if sha256 != EMPTY_SHA256 {
        bail!("manifest lists a 0-byte entry with sha256 {sha256}, not the empty hash");
    }
    if !std::fs::metadata(&cpath).is_ok_and(|m| m.is_file() && m.len() == 0) {
        std::fs::write(&cpath, b"").context("creating an empty cache entry")?;
    }
    Ok(cpath)
}

fn cache_ok(cpath: &Path, sha256: &str, size: u64) -> bool {
    let md = match std::fs::metadata(cpath) {
        Ok(md) if md.len() == size => md,
        Ok(_) => {
            let _ = std::fs::remove_file(cpath);
            return false;
        }
        Err(_) => return false,
    };
    match verify::sha256_file_cached_meta(cpath, md.len(), md.modified().ok(), 0, None) {
        Ok(h) if h == sha256 => true,
        _ => {
            let _ = std::fs::remove_file(cpath);
            false
        }
    }
}

fn obtain_to_cache(
    cache: &Path,
    wire: &Wire,
    name: &str,
    sha256: &str,
    size: u64,
    chunk: ChunkProgress,
    keep_going: &mut dyn FnMut() -> bool,
) -> Result<PathBuf> {
    let cpath = cache.join(sha256);
    if cache_ok(&cpath, sha256, size) {
        return Ok(cpath);
    }
    if size == 0 {
        return materialize_empty(cache, sha256);
    }
    let _guard = Inflight::acquire(sha256, &mut *keep_going)?;
    if cache_ok(&cpath, sha256, size) {
        return Ok(cpath);
    }
    let tmp = cache.join(format!("{sha256}.part"));

    let mut last;
    loop {
        if !keep_going() {
            return Err(anyhow!("download aborted"));
        }
        let (gen, source, _release) = wire.current();
        match attempt_source(&source, &tmp, name, sha256, size, &mut *chunk, &mut *keep_going) {
            SourceEnd::Done => {
                return std::fs::rename(&tmp, &cpath)
                    .map(|()| cpath)
                    .with_context(|| format!("caching {name}"));
            }
            SourceEnd::Aborted(e) => return Err(e),
            SourceEnd::Rejected(e) => {
                let _ = std::fs::remove_file(&tmp);
                last = Some(e);
            }
            SourceEnd::Unreachable(e) => {
                last = Some(e);
            }
        }
        if wire.fail(gen).is_err() {
            return Err(match last {
                Some(e) => e.context(format!("downloading {name}: every download source failed")),
                None => anyhow!("no download source is configured"),
            });
        }
    }
}

fn resume_offset(tmp: &Path, size: u64) -> u64 {
    let len = std::fs::metadata(tmp).map(|m| m.len()).unwrap_or(0);
    if len >= size {
        let _ = std::fs::remove_file(tmp);
        0
    } else {
        len
    }
}

fn download_capped(
    dl: &dyn Downloader,
    asset: &Asset,
    tmp: &Path,
    resume_from: u64,
    size: u64,
    chunk: ChunkProgress,
) -> (Result<(u64, String)>, bool) {
    let mut capped = false;
    let result = {
        let mut guarded = |written: u64, total: Option<u64>| -> bool {
            if written > size {
                capped = true;
                return false;
            }
            chunk(written, total)
        };
        dl.download_to(asset, tmp, resume_from, &mut guarded)
    };
    (result, capped)
}

fn sleep_retry_backoff(attempt: u32, tmp: &Path, chunk: ChunkProgress) -> bool {
    let written = std::fs::metadata(tmp).map(|m| m.len()).unwrap_or(0);
    let delay = RETRY_BACKOFF_MS << (attempt - 1);
    for _ in 0..delay.div_ceil(RETRY_SLICE_MS) {
        if !chunk(written, None) {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(RETRY_SLICE_MS.min(delay)));
    }
    true
}

fn attempt_source(
    source: &Resolved,
    tmp: &Path,
    name: &str,
    sha256: &str,
    size: u64,
    chunk: ChunkProgress,
    keep_going: &mut dyn FnMut() -> bool,
) -> SourceEnd {
    let dl = source.dl();
    let Some(asset) = source.asset_for(name, sha256, size) else {
        return SourceEnd::Unreachable(anyhow!("the release has no asset named {name}"));
    };
    let mut attempt = 0u32;
    let mut may_restart_clean = true;
    loop {
        let resume_from = resume_offset(tmp, size);
        let (result, capped) = download_capped(dl, &asset, tmp, resume_from, size, &mut *chunk);
        match result {
            Ok((got_size, got_sha)) => {
                if got_size == size && got_sha == sha256 {
                    return SourceEnd::Done;
                }
                let _ = std::fs::remove_file(tmp);
                if resume_from > 0 && may_restart_clean {
                    may_restart_clean = false;
                    continue;
                }
                return SourceEnd::Rejected(anyhow!(
                    "verification failed for {name}: manifest {size}b/{sha256} got {got_size}b/{got_sha}"
                ));
            }
            Err(e) => {
                if !capped && !keep_going() {
                    return SourceEnd::Aborted(e);
                }
                if std::fs::metadata(tmp).map(|m| m.len() >= size).unwrap_or(false) {
                    let _ = std::fs::remove_file(tmp);
                }
                if capped {
                    return SourceEnd::Rejected(anyhow!(
                        "{name}: the source sent more than the signed {size} bytes — refusing \
                         (the host is misbehaving or hostile)"
                    ));
                }
                attempt += 1;
                if attempt > DL_RETRIES || !transient_net_failure(&e) {
                    let n = attempt;
                    return SourceEnd::Unreachable(e.context(if n > 1 {
                        format!("downloading {name} (after {n} attempts)")
                    } else {
                        format!("downloading {name}")
                    }));
                }
                if !sleep_retry_backoff(attempt, tmp, &mut *chunk) {
                    return SourceEnd::Aborted(anyhow!("download aborted"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{pack, sha, tempdir};
    use super::*;

    #[test]
    fn materialize_empty_overwrites_non_empty_corrupt_cache_file() {
        let dir = tempdir("acq-empty-corrupt");
        let cpath = dir.join(EMPTY_SHA256);
        std::fs::write(&cpath, b"corrupt non-empty").unwrap();

        materialize_empty(&dir, EMPTY_SHA256).unwrap();
        assert_eq!(std::fs::metadata(&cpath).unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inflight_acquire_respects_cancellation() {
        let key = "test-inflight-cancel-key";
        let _held = Inflight::acquire(key, &mut || true).unwrap();
        let err = match Inflight::acquire(key, &mut || false) {
            Ok(_) => panic!("expected cancellation"),
            Err(e) => e,
        };
        assert!(err.chain().any(|c| c.downcast_ref::<engine::Cancelled>().is_some()));
    }

    #[test]
    fn extract_members_cleans_up_tmp_file_on_decode_error() {
        let dir = tempdir("acq-extract-cleanup");
        let big: Vec<u8> =
            (0..500_000u32).map(|i| (i.wrapping_mul(2654435761) % 251) as u8).collect();
        let (packed, psha, dsize) = pack(&[&big]);
        let member_sha = sha(&big);
        let packed_path = dir.join(&psha);
        std::fs::write(&packed_path, &packed[..packed.len() / 2]).unwrap();

        let bundle = Bundle {
            name: "b0.phxb".into(),
            codec: "zstd".into(),
            psize: packed.len() as u64,
            psha256: psha,
            size: dsize,
            members: vec![member_sha.clone()],
        };
        let wanted: HashSet<&str> = [member_sha.as_str()].into_iter().collect();
        let sizes: HashMap<&str, u64> = [(member_sha.as_str(), big.len() as u64)].into_iter().collect();

        assert!(extract_members(&dir, &packed_path, &bundle, &wanted, &sizes, &mut || true).is_err());
        assert!(!dir.join(format!("{member_sha}.tmp")).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
