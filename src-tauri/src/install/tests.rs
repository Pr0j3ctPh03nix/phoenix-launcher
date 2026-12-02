use anyhow::{anyhow, bail, Result};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::base::install_base;
use super::extras::{delete_extras, scan_extras, ExtrasEnd};
use super::paths::{CACHE_DIR, WINMM_ORIG};
use super::shim::{install, InstallScope};
use super::testutil::{
    arc, base_fake, base_manifest, base_release, basic_release, bundled_json, file_json, game_wire,
    game_wire2, mod_wire, pack, settings, sha, tempdir, wire_over, Counting,
};
use super::warm::warm_cache;
use crate::config::Settings;
use crate::downloader::fake::Fake;
use crate::downloader::{Asset, ChunkProgress, Downloader, NetKind, Release};
use crate::engine;
use crate::manifest::Manifest;
use crate::state::InstalledState;
use crate::trust::Payload;

#[test]
fn warm_cache_prefetches_unselected_assets() {
    let dir = tempdir("warm");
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
    let s = settings(&dir);
    let r = install(&s, &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();

    assert!(!dir.join(CACHE_DIR).join(sha(b"fx")).exists());
    warm_cache(&s, &mod_wire(dl.clone()), &r.manifest);
    assert!(dir.join(CACHE_DIR).join(sha(b"fx")).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_warm_prunes_against_the_release_that_was_installed() {
    let dir = tempdir("warm-release");
    let (m, assets) = basic_release();
    let a = arc(Fake::new("v1.0.0", &m, assets));
    let r = install(&settings(&dir), &mod_wire(a.clone()), None, None, &InstallScope::full()).unwrap();
    let installed = dir.join(CACHE_DIR).join(sha(b"vpk"));
    assert!(installed.exists(), "an install seeds the cache with what it wrote");

    let newer = serde_json::json!({
        "version": "2.0.0",
        "files": [ file_json("later.vpk", "game/dota/later.vpk", b"later") ]
    })
    .to_string();
    let b = arc(Fake::new("v2.0.0", &newer, vec![("later.vpk", b"later")]));
    warm_cache(&settings(&dir), &mod_wire(b), &r.manifest);

    assert!(
        installed.exists(),
        "the installed release's cache entry must survive a warm running beside a newer one"
    );
    assert!(
        !dir.join(CACHE_DIR).join(sha(b"later")).exists(),
        "…and the other release's content is not what this warm is for either"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn extras_report_unclaimed_files_and_summarize_unknown_trees() {
    let dir = tempdir("base-extras");
    let (m, assets) = base_release();
    let dl = arc(base_fake("v1805", &m, assets));
    let manifest = base_manifest(&dl);
    install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();

    std::fs::write(dir.join("game/dota/cfg/mymod.cfg"), b"hello").unwrap();
    std::fs::create_dir_all(dir.join("game/dota/addons/big/sub")).unwrap();
    std::fs::write(dir.join("game/dota/addons/big/one.txt"), b"1").unwrap();
    std::fs::write(dir.join("game/dota/addons/big/sub/two.txt"), b"22").unwrap();
    std::fs::create_dir_all(dir.join(".phoenix-cache/base")).unwrap();
    std::fs::write(dir.join(".phoenix-cache/base/junk"), b"x").unwrap();

    let claimed: HashSet<String> = manifest.files.iter().map(|f| f.dest.clone()).collect();
    let (extras, end) = scan_extras(&dir, &manifest, &claimed, None);
    let truncated = end == ExtrasEnd::Capped;
    assert!(!truncated);
    let paths: Vec<&str> = extras.iter().map(|e| e.path.as_str()).collect();
    assert!(paths.contains(&"game/dota/cfg/mymod.cfg"));
    assert!(
        paths.contains(&"game/dota/addons"),
        "an unknown subtree is ONE row, not a listing: {paths:?}"
    );
    assert!(!paths.iter().any(|p| p.starts_with(".phoenix")), "ours: {paths:?}");
    let tree = extras.iter().find(|e| e.path == "game/dota/addons").unwrap();
    assert_eq!((tree.files, tree.size), (2, 3));

    let deleted = delete_extras(
        &dir,
        &manifest,
        &claimed,
        &["game/dota/cfg/mymod.cfg".into(), "game/dota/pak01_dir.vpk".into()],
    )
    .unwrap();
    assert_eq!(deleted, vec!["game/dota/cfg/mymod.cfg"], "only the extra was legal");
    assert!(!dir.join("game/dota/cfg/mymod.cfg").exists());
    assert!(dir.join("game/dota/pak01_dir.vpk").exists(), "a manifest file is unreachable");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_legacy_winmm_orig_is_an_extra_the_user_can_delete() {
    let dir = tempdir("winmm-extra");
    let (m, assets) = base_release();
    let dl = arc(base_fake("v1805", &m, assets));
    let manifest = base_manifest(&dl);
    install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();
    std::fs::write(dir.join(WINMM_ORIG), b"SYSTEM WINMM").unwrap();

    let claimed: HashSet<String> = manifest.files.iter().map(|f| f.dest.clone()).collect();
    let (extras, _) = scan_extras(&dir, &manifest, &claimed, None);
    let paths: Vec<&str> = extras.iter().map(|e| e.path.as_str()).collect();
    assert!(paths.contains(&WINMM_ORIG), "nothing claims it any more: {paths:?}");
    assert!(!paths.contains(&"game/bin/win64"), "not a summarized subtree: {paths:?}");
    assert!(!paths.contains(&"game/bin/win64/dota2.exe"));

    let deleted = delete_extras(&dir, &manifest, &claimed, &[WINMM_ORIG.into()]).unwrap();
    assert_eq!(deleted, vec![WINMM_ORIG]);
    assert!(!dir.join(WINMM_ORIG).exists());
    assert!(dir.join("game/bin/win64/dota2.exe").exists(), "the game is untouched");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_phoenix_only_directory_is_never_foreign() {
    let dir = tempdir("base-extras-shim");
    let (m, assets) = base_release();
    let dl = arc(base_fake("v1805", &m, assets));
    let manifest = base_manifest(&dl);
    install_base(&dir, &game_wire(dl.clone()), &manifest, None, None, None).unwrap();

    std::fs::create_dir_all(dir.join("game/dota_phoenix/pak01")).unwrap();
    std::fs::write(dir.join("game/dota_phoenix/pak01/textures.vpk"), b"phx").unwrap();
    std::fs::write(dir.join("game/dota_phoenix/hud.vpk"), b"hud").unwrap();
    std::fs::create_dir_all(dir.join("game/bin/win64")).unwrap();
    std::fs::write(dir.join("game/bin/win64/winmm.dll"), b"proxy").unwrap();
    std::fs::write(dir.join("game/dota_phoenix/leftover.txt"), b"mine").unwrap();

    let claimed: HashSet<String> = manifest
        .files
        .iter()
        .map(|f| f.dest.clone())
        .chain([
            "game/dota_phoenix/pak01/textures.vpk".to_string(),
            "game/dota_phoenix/hud.vpk".to_string(),
            "game/bin/win64/winmm.dll".to_string(),
        ])
        .collect();
    let (extras, _) = scan_extras(&dir, &manifest, &claimed, None);
    let paths: Vec<&str> = extras.iter().map(|e| e.path.as_str()).collect();

    assert!(
        !paths.contains(&"game/dota_phoenix"),
        "the shim's own directory summarized as one foreign subtree: {paths:?}"
    );
    for p in &paths {
        assert!(!claimed.contains(*p), "{p} is claimed and must not be reported");
    }
    assert!(paths.contains(&"game/dota_phoenix/leftover.txt"), "{paths:?}");

    let deleted = delete_extras(
        &dir,
        &manifest,
        &claimed,
        &["game/dota_phoenix".into(), "game/dota_phoenix/hud.vpk".into()],
    )
    .unwrap();
    assert!(deleted.is_empty(), "neither the shim's tree nor its files are legal targets");
    assert!(dir.join("game/dota_phoenix/hud.vpk").exists());
    assert!(dir.join("game/bin/win64/winmm.dll").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_full_length_part_is_discarded_instead_of_resumed_forever() {
    let dir = tempdir("poisoned-part");
    let (m, assets) = basic_release();
    let dl = arc(Fake::new("v1.0.0", &m, assets));
    let cache = dir.join(CACHE_DIR);
    std::fs::create_dir_all(&cache).unwrap();
    let part = cache.join(format!("{}.part", sha(b"dll")));
    std::fs::write(&part, b"XXX").unwrap();

    let r = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full());
    assert!(r.is_ok(), "install must recover from a full-length .part: {r:?}");
    assert_eq!(std::fs::read(dir.join("game/bin/win64/winmm.dll")).unwrap(), b"dll");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_download_fails_and_touches_nothing() {
    let dir = tempdir("corrupt");
    let m = serde_json::json!({
        "version": "1.0.0",
        "files": [ { "name": "a.vpk", "dest": "game/dota/a.vpk",
                     "sha256": "ff".repeat(32), "size": 3 } ]
    })
    .to_string();
    let dl = arc(Fake::new("v1.0.0", &m, vec![("a.vpk", b"vpk")]));

    assert!(install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).is_err());
    assert!(!dir.join("game/dota/a.vpk").exists());
    assert!(InstalledState::load(&dir).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn many_files_install_through_the_worker_pool() {
    let dir = tempdir("pool");
    let names = ["f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8"];
    let files: Vec<serde_json::Value> = names
        .iter()
        .map(|n| file_json(&format!("{n}.vpk"), &format!("game/dota/{n}.vpk"), n.as_bytes()))
        .collect();
    let m = serde_json::json!({ "version": "1.0.0", "files": files }).to_string();
    let owned: Vec<(String, Vec<u8>)> =
        names.iter().map(|n| (format!("{n}.vpk"), n.as_bytes().to_vec())).collect();
    let assets: Vec<(&str, &[u8])> =
        owned.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    let dl = arc(Fake::new("v1.0.0", &m, assets));

    let r = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();
    assert_eq!(r.written.len(), 8);
    for n in names {
        assert_eq!(std::fs::read(dir.join(format!("game/dota/{n}.vpk"))).unwrap(), n.as_bytes());
    }
    assert_eq!(InstalledState::load(&dir).unwrap().files.len(), 8);
    let _ = std::fs::remove_dir_all(&dir);
}

struct CutOnce {
    inner: Fake,
    cut: usize,
    failed: AtomicBool,
}

impl Downloader for CutOnce {
    fn fetch_release(&self, repo: &str, tag: Option<&str>) -> Result<Release> {
        self.inner.fetch_release(repo, tag)
    }
    fn fetch_releases(&self, repo: &str) -> Result<Vec<Release>> {
        self.inner.fetch_releases(repo)
    }
    fn download(&self, asset: &Asset) -> Result<Vec<u8>> {
        self.inner.download(asset)
    }
    fn download_to(
        &self,
        asset: &Asset,
        dest: &Path,
        resume_from: u64,
        _progress: ChunkProgress,
    ) -> Result<(u64, String)> {
        let bytes = self.download(asset)?;
        if !self.failed.swap(true, Ordering::SeqCst) {
            assert_eq!(resume_from, 0, "first attempt must start fresh");
            std::fs::write(dest, &bytes[..self.cut])?;
            bail!("simulated dropped connection");
        }
        assert_eq!(resume_from as usize, self.cut);
        let mut out = std::fs::read(dest)?;
        out.extend_from_slice(&bytes[out.len()..]);
        std::fs::write(dest, &out)?;
        Ok((out.len() as u64, sha(&out)))
    }
}

#[test]
fn an_interrupted_download_resumes_instead_of_restarting() {
    let dir = tempdir("resume");
    let big: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    let m = serde_json::json!({
        "version": "1.0.0",
        "files": [ file_json("big.vpk", "game/dota/big.vpk", &big) ]
    })
    .to_string();
    let dl = arc(CutOnce {
        inner: Fake::new("v1.0.0", &m, vec![("big.vpk", &big)]),
        cut: 40_000,
        failed: false.into(),
    });

    assert!(install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).is_err());
    assert!(!dir.join("game/dota/big.vpk").exists());
    assert!(dir.join(CACHE_DIR).join(format!("{}.part", sha(&big))).exists());

    let r = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();
    assert_eq!(r.written, vec!["game/dota/big.vpk".to_string()]);
    assert_eq!(std::fs::read(dir.join("game/dota/big.vpk")).unwrap(), big);
    let _ = std::fs::remove_dir_all(&dir);
}

struct Overflowing {
    inner: Fake,
    body: Vec<u8>,
    chunk: usize,
    calls: AtomicU32,
    last_written: AtomicU64,
}

impl Downloader for Overflowing {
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
        _asset: &Asset,
        dest: &Path,
        resume_from: u64,
        progress: ChunkProgress,
    ) -> Result<(u64, String)> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(resume_from, 0, "the cap must fire on the first attempt, never a retry");
        let mut file = std::fs::File::create(dest)?;
        let mut written = 0u64;
        for piece in self.body.chunks(self.chunk) {
            std::io::Write::write_all(&mut file, piece)?;
            written += piece.len() as u64;
            self.last_written.store(written, Ordering::SeqCst);
            if !progress(written, Some(self.body.len() as u64)) {
                bail!("download aborted");
            }
        }
        Ok((written, sha(&self.body)))
    }
}

#[test]
fn a_stream_longer_than_its_signed_size_is_aborted_mid_transfer() {
    let dir = tempdir("overcap");
    let declared: Vec<u8> = (0..40u8).collect();
    let hostile: Vec<u8> =
        declared.iter().copied().chain(std::iter::repeat_n(b'X', 100_000)).collect();
    let m = serde_json::json!({
        "version": "1.0.0",
        "files": [ { "name": "a.vpk", "dest": "game/dota/a.vpk",
                     "sha256": sha(&declared), "size": declared.len() } ]
    })
    .to_string();
    let dl = arc(Overflowing {
        inner: Fake::new("v1.0.0", &m, vec![("a.vpk", &declared)]),
        body: hostile,
        chunk: 16,
        calls: 0.into(),
        last_written: 0.into(),
    });

    let e = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap_err();
    let msg = format!("{e:#}");
    assert!(msg.contains("more than the signed"), "expected the size-cap refusal, got: {msg}");
    assert!(!msg.contains("aborted"), "must not read as an ordinary cancel: {msg}");
    assert_eq!(dl.calls.load(Ordering::SeqCst), 1, "a signed-size violation must not be retried");
    assert!(!dir.join("game/dota/a.vpk").exists());
    let last = dl.last_written.load(Ordering::SeqCst);
    assert!(
        (declared.len() as u64..declared.len() as u64 + dl.chunk as u64).contains(&last),
        "expected the abort within one chunk past the {}-byte signed size, got {last} bytes written",
        declared.len()
    );
    assert!(!dir.join(CACHE_DIR).join(format!("{}.part", sha(&declared))).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

struct ResumingToCap {
    inner: Fake,
    body: Vec<u8>,
    cut: usize,
    chunk: usize,
    calls: AtomicU32,
    failed: AtomicBool,
}

impl Downloader for ResumingToCap {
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
        _asset: &Asset,
        dest: &Path,
        resume_from: u64,
        progress: ChunkProgress,
    ) -> Result<(u64, String)> {
        use std::io::{Seek, SeekFrom, Write};
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.failed.swap(true, Ordering::SeqCst) {
            assert_eq!(resume_from, 0, "first attempt must start fresh");
            std::fs::write(dest, &self.body[..self.cut])?;
            bail!("simulated dropped connection");
        }
        assert_eq!(resume_from as usize, self.cut, "must resume from exactly what was written");
        let mut file = std::fs::OpenOptions::new().write(true).open(dest)?;
        file.seek(SeekFrom::Start(resume_from))?;
        let mut written = resume_from;
        for piece in self.body[self.cut..].chunks(self.chunk) {
            file.write_all(piece)?;
            written += piece.len() as u64;
            if !progress(written, Some(self.body.len() as u64)) {
                bail!("download aborted");
            }
        }
        Ok((written, sha(&self.body)))
    }
}

#[test]
fn a_resumed_transfer_that_completes_exactly_at_the_signed_size_is_not_capped() {
    let dir = tempdir("resume-exact-cap");
    let content: Vec<u8> = (0..500u32).map(|i| (i % 251) as u8).collect();
    let m = serde_json::json!({
        "version": "1.0.0",
        "files": [ { "name": "a.vpk", "dest": "game/dota/a.vpk",
                     "sha256": sha(&content), "size": content.len() } ]
    })
    .to_string();
    let dl = arc(ResumingToCap {
        inner: Fake::new("v1.0.0", &m, vec![("a.vpk", &content)]),
        body: content.clone(),
        cut: 200,
        chunk: 37,
        calls: 0.into(),
        failed: false.into(),
    });

    assert!(install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).is_err());
    assert!(!dir.join("game/dota/a.vpk").exists());
    let r = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();
    assert_eq!(r.written, vec!["game/dota/a.vpk".to_string()]);
    assert_eq!(std::fs::read(dir.join("game/dota/a.vpk")).unwrap(), content);
    assert_eq!(
        dl.calls.load(Ordering::SeqCst),
        2,
        "attempt one drops, attempt two resumes and finishes"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

struct Flaky {
    inner: Fake,
    fail: AtomicU32,
    kind: Option<NetKind>,
    calls: AtomicU32,
}

impl Downloader for Flaky {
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
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) > 0 {
            self.fail.fetch_sub(1, Ordering::SeqCst);
            return Err(match self.kind {
                Some(k) => anyhow::Error::new(k).context("simulated server flake"),
                None => anyhow!("download aborted"),
            });
        }
        self.inner.download_to(a, d, r, p)
    }
}

fn one_file_release() -> (String, Vec<(&'static str, &'static [u8])>) {
    let m = serde_json::json!({
        "version": "1.0.0",
        "files": [ file_json("a.vpk", "game/dota/a.vpk", b"vpk") ]
    })
    .to_string();
    (m, vec![("a.vpk", b"vpk")])
}

#[test]
fn a_transient_500_is_retried_until_it_passes() {
    let dir = tempdir("retry-500");
    let (m, assets) = one_file_release();
    let dl = arc(Flaky {
        inner: Fake::new("v1.0.0", &m, assets),
        fail: 2.into(),
        kind: Some(NetKind::Status(500)),
        calls: 0.into(),
    });
    install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();
    assert_eq!(dl.calls.load(Ordering::SeqCst), 3);
    assert_eq!(std::fs::read(dir.join("game/dota/a.vpk")).unwrap(), b"vpk");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn permanent_failures_and_aborts_are_not_retried() {
    let dir = tempdir("retry-404");
    let (m, assets) = one_file_release();
    let dl = arc(Flaky {
        inner: Fake::new("v1.0.0", &m, assets),
        fail: 99.into(),
        kind: Some(NetKind::Status(404)),
        calls: 0.into(),
    });
    assert!(install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).is_err());
    assert_eq!(dl.calls.load(Ordering::SeqCst), 1);
    let _ = std::fs::remove_dir_all(&dir);

    let dir = tempdir("retry-abort");
    let (m, assets) = one_file_release();
    let dl = arc(Flaky {
        inner: Fake::new("v1.0.0", &m, assets),
        fail: 99.into(),
        kind: None,
        calls: 0.into(),
    });
    assert!(install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).is_err());
    assert_eq!(dl.calls.load(Ordering::SeqCst), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_poisoned_part_is_discarded_and_the_download_restarts_clean() {
    let dir = tempdir("part-poison");
    let payload: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
    let m = serde_json::json!({
        "version": "1.0.0",
        "files": [ file_json("big.vpk", "game/dota/big.vpk", &payload) ]
    })
    .to_string();
    let dl = arc(Flaky {
        inner: Fake::new("v1.0.0", &m, vec![("big.vpk", &payload)]),
        fail: 0.into(),
        kind: None,
        calls: 0.into(),
    });
    let cache = dir.join(CACHE_DIR);
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join(format!("{}.part", sha(&payload))), vec![0u8; 400]).unwrap();

    install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();
    assert_eq!(dl.calls.load(Ordering::SeqCst), 2, "one resumed attempt, one clean restart");
    assert_eq!(std::fs::read(dir.join("game/dota/big.vpk")).unwrap(), payload);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_source_that_verifies_wrong_from_zero_is_not_retried() {
    let m = serde_json::json!({
        "version": "1.0.0",
        "files": [ file_json("a.vpk", "game/dota/a.vpk", b"GOOD") ]
    })
    .to_string();
    let bad = || Fake::new("v1.0.0", &m, vec![("a.vpk", b"BAD!")]);

    let dir = tempdir("bad-source");
    let dl = arc(Flaky { inner: bad(), fail: 0.into(), kind: None, calls: 0.into() });
    let err = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap_err();
    assert!(format!("{err:#}").contains("verification failed"), "got: {err:#}");
    assert_eq!(dl.calls.load(Ordering::SeqCst), 1, "nothing was resumed — one attempt settles it");
    let _ = std::fs::remove_dir_all(&dir);

    let dir = tempdir("bad-source-part");
    let cache = dir.join(CACHE_DIR);
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join(format!("{}.part", sha(b"GOOD"))), b"XX").unwrap();
    let dl = arc(Flaky { inner: bad(), fail: 0.into(), kind: None, calls: 0.into() });
    let err = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap_err();
    assert!(format!("{err:#}").contains("verification failed"), "got: {err:#}");
    assert_eq!(dl.calls.load(Ordering::SeqCst), 2, "the restart is spent once, not looped");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bundled_files_install_and_the_packed_asset_is_reclaimed() {
    let dir = tempdir("bundle-install");
    let (x, y, shared, variant) = (b"X1X1" as &[u8], b"Y2" as &[u8], b"SHARED", b"VARIANT");
    let (packed, psha, dsize) = pack(&[x, y, shared, variant]);
    let m = serde_json::json!({
        "schema": 3,
        "version": "1.0.0",
        "bundles": [{
            "name": "b0.phxb", "codec": "zstd",
            "psize": packed.len(), "psha256": psha, "size": dsize,
            "members": [sha(x), sha(y), sha(shared), sha(variant)],
        }],
        "files": [
            file_json("a.vpk", "game/dota/a.vpk", b"raw"),
            bundled_json("game/dota/x.txt", x),
            bundled_json("game/dota/y.txt", y),
            bundled_json("game/dota/s1.txt", shared),
            bundled_json("game/dota/s2.txt", shared),
            bundled_json("game/dota/empty.marker", b""),
        ],
        "options": [{
            "id": "look", "kind": "choice", "label": "Look", "default": "mod",
            "dest": "game/dota/look.vpk",
            "variants": [
                { "id": "mod", "label": "Mod",
                  "sha256": sha(variant), "size": variant.len() },
            ],
        }],
    })
    .to_string();
    let dl = arc(Fake::new("v1.0.0", &m, vec![("a.vpk", b"raw"), ("b0.phxb", &packed)]));

    let r = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();
    assert_eq!(r.written.len(), 7);
    assert_eq!(std::fs::read(dir.join("game/dota/a.vpk")).unwrap(), b"raw");
    assert_eq!(std::fs::read(dir.join("game/dota/x.txt")).unwrap(), x);
    assert_eq!(std::fs::read(dir.join("game/dota/y.txt")).unwrap(), y);
    assert_eq!(std::fs::read(dir.join("game/dota/s1.txt")).unwrap(), shared);
    assert_eq!(std::fs::read(dir.join("game/dota/s2.txt")).unwrap(), shared);
    assert_eq!(std::fs::read(dir.join("game/dota/empty.marker")).unwrap(), b"");
    assert_eq!(std::fs::read(dir.join("game/dota/look.vpk")).unwrap(), variant);
    assert!(!dir.join(CACHE_DIR).join(&psha).exists(), "packed bundle must be deleted");
    assert_eq!(std::fs::read(dir.join(CACHE_DIR).join(sha(x))).unwrap(), x);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_member_hash_mismatch_fails_loudly_and_is_never_retried() {
    let dir = tempdir("bundle-defect");
    let good = b"GOOD" as &[u8];
    let evil = b"EVIL" as &[u8];
    let (packed, psha, dsize) = pack(&[evil]);
    let m = serde_json::json!({
        "schema": 3, "version": "1.0.0",
        "bundles": [{ "name": "b0.phxb", "codec": "zstd",
                      "psize": packed.len(), "psha256": psha, "size": dsize,
                      "members": [sha(good)] }],
        "files": [ bundled_json("game/dota/g.txt", good) ],
    })
    .to_string();
    let dl = arc(Counting {
        inner: Fake::new("v1.0.0", &m, vec![("b0.phxb", &packed)]),
        calls: Mutex::new(Vec::new()),
    });

    let e = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap_err();
    assert!(format!("{e:#}").contains("broken release"), "got: {e:#}");
    assert_eq!(
        dl.calls.lock().unwrap().len(),
        1,
        "a producer defect must not be retried as a transfer problem"
    );
    assert!(!dir.join("game/dota/g.txt").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn trailing_bytes_after_the_last_member_are_refused() {
    let dir = tempdir("bundle-trailing");
    let a = b"AAAA" as &[u8];
    let (packed, psha, _) = pack(&[a, b"TRAILING GARBAGE"]);
    let m = serde_json::json!({
        "schema": 3, "version": "1.0.0",
        "bundles": [{ "name": "b0.phxb", "codec": "zstd",
                      "psize": packed.len(), "psha256": psha, "size": a.len(),
                      "members": [sha(a)] }],
        "files": [ bundled_json("game/dota/a.txt", a) ],
    })
    .to_string();
    let dl = arc(Fake::new("v1.0.0", &m, vec![("b0.phxb", &packed)]));
    let e = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap_err();
    assert!(format!("{e:#}").contains("past its declared members"), "got: {e:#}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bundle_whose_real_content_dwarfs_its_declared_size_is_refused_not_exhausted() {
    let dir = tempdir("bundle-bomb");
    let a = b"AAAA" as &[u8];
    let bomb: Vec<u8> = a.iter().copied().chain(std::iter::repeat_n(0u8, 50_000_000)).collect();
    let (packed, psha, _) = pack(&[&bomb]);
    assert!(packed.len() < 200_000, "the packed frame must stay tiny for this to be a bomb");
    let m = serde_json::json!({
        "schema": 3, "version": "1.0.0",
        "bundles": [{ "name": "b0.phxb", "codec": "zstd",
                      "psize": packed.len(), "psha256": psha, "size": a.len() as u64,
                      "members": [sha(a)] }],
        "files": [ bundled_json("game/dota/a.txt", a) ],
    })
    .to_string();
    let dl = arc(Fake::new("v1.0.0", &m, vec![("b0.phxb", &packed)]));
    let e = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap_err();
    assert!(format!("{e:#}").contains("past its declared members"), "got: {e:#}");
    assert!(!dir.join("game/dota/a.txt").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_interrupted_bundle_download_resumes_instead_of_restarting() {
    let dir = tempdir("bundle-resume");
    let big: Vec<u8> = (0..200_000u32).map(|i| (i.wrapping_mul(2654435761) % 251) as u8).collect();
    let (packed, psha, dsize) = pack(&[&big]);
    assert!(packed.len() > 2, "the member must not compress to nothing");
    let m = serde_json::json!({
        "schema": 3, "version": "1.0.0",
        "bundles": [{ "name": "b0.phxb", "codec": "zstd",
                      "psize": packed.len(), "psha256": psha, "size": dsize,
                      "members": [sha(&big)] }],
        "files": [ bundled_json("game/dota/big.vpk", &big) ],
    })
    .to_string();
    let dl = arc(CutOnce {
        inner: Fake::new("v1.0.0", &m, vec![("b0.phxb", &packed)]),
        cut: packed.len() / 2,
        failed: false.into(),
    });

    assert!(install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).is_err());
    assert!(!dir.join("game/dota/big.vpk").exists());
    assert!(dir.join(CACHE_DIR).join(format!("{psha}.part")).exists());

    let r = install(&settings(&dir), &mod_wire(dl.clone()), None, None, &InstallScope::full()).unwrap();
    assert_eq!(r.written, vec!["game/dota/big.vpk".to_string()]);
    assert_eq!(std::fs::read(dir.join("game/dota/big.vpk")).unwrap(), big);
    assert!(!dir.join(CACHE_DIR).join(&psha).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

const SOLO: &[u8] = b"one base-game asset, long enough to have a middle to break in";

fn solo_release() -> String {
    serde_json::json!({
        "schema": 2,
        "version": "1805",
        "files": [ file_json("solo.vpk", "game/dota/solo.vpk", SOLO) ]
    })
    .to_string()
}

enum Answer {
    Serves,
    Unreachable,
    Truncates(usize),
    Corrupt,
    Cancels(Arc<AtomicBool>),
}

struct Peer {
    inner: Fake,
    answer: Answer,
    opens: AtomicU64,
    calls: AtomicU64,
    resumed: AtomicU64,
}

impl Peer {
    fn new(answer: Answer) -> Arc<Self> {
        Self::at_tag("v1805", answer)
    }

    fn at_tag(tag: &str, answer: Answer) -> Arc<Self> {
        Arc::new(Self {
            inner: base_fake(tag, &solo_release(), vec![("solo.vpk", SOLO)]),
            answer,
            opens: AtomicU64::new(0),
            calls: AtomicU64::new(0),
            resumed: AtomicU64::new(u64::MAX),
        })
    }

    fn opens(&self) -> u64 {
        self.opens.load(Ordering::SeqCst)
    }

    fn calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }

    fn resumed(&self) -> u64 {
        self.resumed.load(Ordering::SeqCst)
    }
}

impl Downloader for Peer {
    fn fetch_release(&self, r: &str, t: Option<&str>) -> Result<Release> {
        self.opens.fetch_add(1, Ordering::SeqCst);
        let release = self.inner.fetch_release(r, t)?;
        if t.is_some_and(|want| want != release.tag_name) {
            return Err(anyhow::Error::new(NetKind::Status(404))
                .context("this source serves another release"));
        }
        Ok(release)
    }
    fn fetch_releases(&self, r: &str) -> Result<Vec<Release>> {
        self.inner.fetch_releases(r)
    }
    fn download(&self, a: &Asset) -> Result<Vec<u8>> {
        self.inner.download(a)
    }
    fn download_to(
        &self,
        asset: &Asset,
        dest: &Path,
        resume_from: u64,
        progress: ChunkProgress,
    ) -> Result<(u64, String)> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.resumed.store(resume_from, Ordering::SeqCst);
        let dead = || {
            Err(anyhow::Error::new(NetKind::Transport).context("simulated unreachable source"))
        };
        match &self.answer {
            Answer::Serves => self.inner.download_to(asset, dest, resume_from, progress),
            Answer::Unreachable => dead(),
            Answer::Truncates(n) => {
                std::fs::write(dest, &SOLO[..*n])?;
                progress(*n as u64, Some(SOLO.len() as u64));
                dead()
            }
            Answer::Corrupt => {
                let wrong = vec![b'X'; SOLO.len()];
                std::fs::write(dest, &wrong)?;
                progress(wrong.len() as u64, Some(wrong.len() as u64));
                Ok((wrong.len() as u64, sha(&wrong)))
            }
            Answer::Cancels(flag) => {
                std::fs::write(dest, &SOLO[..4])?;
                flag.store(true, Ordering::SeqCst);
                if !progress(4, Some(SOLO.len() as u64)) {
                    bail!("download aborted");
                }
                unreachable!("the chunk callback must refuse once the cancel flag is set")
            }
        }
    }
}

fn solo_manifest(a: &Arc<Peer>) -> Manifest {
    engine::manifest_of(
        &Settings::default(),
        &a.inner,
        &a.inner.fetch_release("r", None).unwrap(),
        Payload::Game,
    )
    .unwrap()
}

#[test]
fn an_asset_the_first_source_cannot_serve_comes_from_the_next() {
    let dir = tempdir("failover-next");
    let (a, b) = (Peer::new(Answer::Unreachable), Peer::new(Answer::Serves));
    let manifest = solo_manifest(&a);
    install_base(&dir, &game_wire2(a.clone(), b.clone()), &manifest, None, None, None)
        .expect("the second source must finish the run");
    assert_eq!(std::fs::read(dir.join("game/dota/solo.vpk")).unwrap(), SOLO);
    assert!(a.calls() > 1, "the first source is retried before it is given up on");
    assert_eq!(b.calls(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_pool_switches_source_mid_run_and_resumes_from_the_prefix() {
    let dir = tempdir("failover-resume");
    let (a, b) = (Peer::new(Answer::Truncates(20)), Peer::new(Answer::Serves));
    let manifest = solo_manifest(&a);
    let wire = game_wire2(a.clone(), b.clone());
    install_base(&dir, &wire, &manifest, None, None, None)
        .expect("the second source must finish what the first started");

    assert_eq!(b.resumed(), 20, "the .part the first source left is the second's prefix");
    assert_eq!(std::fs::read(dir.join("game/dota/solo.vpk")).unwrap(), SOLO);
    assert_eq!(a.opens(), 1, "the first source is opened once and never returned to");
    assert_eq!(b.opens(), 1, "and the failover opened the second exactly once");
    assert!(
        !wire.fail(0).expect("the wire still has somewhere to be"),
        "a report against a generation already moved past must not swap again"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_mid_run_switch_opens_the_same_release() {
    let dir = tempdir("failover-tag");
    let a = Peer::new(Answer::Unreachable);
    let other = Peer::at_tag("v9.9.9", Answer::Serves);
    let b = Peer::new(Answer::Serves);
    let manifest = solo_manifest(&a);
    let wire = wire_over(vec![a.clone(), other.clone(), b.clone()], Payload::Game);
    install_base(&dir, &wire, &manifest, None, None, None)
        .expect("the source serving the pinned release must finish the run");

    assert_eq!(other.opens(), 1, "the wrong release is asked once…");
    assert_eq!(other.calls(), 0, "…and never downloaded from");
    assert_eq!(b.calls(), 1);
    assert_eq!(std::fs::read(dir.join("game/dota/solo.vpk")).unwrap(), SOLO);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wrong_bytes_do_not_poison_the_next_source_after_a_switch() {
    let dir = tempdir("failover-corrupt");
    let (a, b) = (Peer::new(Answer::Corrupt), Peer::new(Answer::Serves));
    let manifest = solo_manifest(&a);
    install_base(&dir, &game_wire2(a.clone(), b.clone()), &manifest, None, None, None)
        .expect("the second source must be able to serve it cleanly");
    assert_eq!(a.calls(), 1, "wrong bytes are a settled answer — never retried at the source");
    assert_eq!(b.resumed(), 0, "the poisoned .part must be gone before the next source starts");
    assert_eq!(std::fs::read(dir.join("game/dota/solo.vpk")).unwrap(), SOLO);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn every_source_exhausted_fails_the_run_cleanly() {
    let dir = tempdir("failover-exhausted");
    let (a, b) = (Peer::new(Answer::Unreachable), Peer::new(Answer::Corrupt));
    let manifest = solo_manifest(&a);
    let err = install_base(&dir, &game_wire2(a.clone(), b.clone()), &manifest, None, None, None)
        .unwrap_err();
    assert!(a.calls() > 0 && b.calls() > 0, "every source must actually be tried");
    assert!(
        format!("{err:#}").contains("every download source failed"),
        "the failure should say the ranking was spent, got: {err:#}"
    );
    assert!(!dir.join("game/dota/solo.vpk").exists(), "nothing may be placed");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_cancel_mid_transfer_is_never_a_failover() {
    let dir = tempdir("failover-cancel");
    let cancel = Arc::new(AtomicBool::new(false));
    let (a, b) = (Peer::new(Answer::Cancels(cancel.clone())), Peer::new(Answer::Serves));
    let manifest = solo_manifest(&a);
    let err = install_base(
        &dir,
        &game_wire2(a.clone(), b.clone()),
        &manifest,
        None,
        Some(&cancel),
        None,
    )
    .unwrap_err();
    assert!(
        err.chain().any(|c| c.downcast_ref::<engine::Cancelled>().is_some()),
        "a Stop must still report as Cancelled, got: {err:#}"
    );
    assert_eq!(b.opens(), 0, "a cancel must never advance to the next source");
    assert_eq!(b.calls(), 0);
    assert_eq!(a.calls(), 1, "and must not be retried against the source it stopped, either");
    assert!(!dir.join("game/dota/solo.vpk").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
