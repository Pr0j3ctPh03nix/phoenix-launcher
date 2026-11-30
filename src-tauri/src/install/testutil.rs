use anyhow::Result;
use sha2::Digest;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::config::{Settings, Source};
use crate::downloader::fake::Fake;
use crate::downloader::{Asset, ChunkProgress, Downloader, Release};
use crate::engine;
use crate::manifest::Manifest;
use crate::source::Wire;
use crate::trust::Payload;

pub(super) fn sha(b: &[u8]) -> String {
    hex::encode(sha2::Sha256::digest(b))
}

pub(super) fn tempdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("phoenix-install-test-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub(super) fn settings(dir: &Path) -> Settings {
    Settings { game_dir: Some(dir.to_path_buf()), ..Default::default() }
}

pub(super) fn arc<D: Downloader + 'static>(dl: D) -> Arc<D> {
    Arc::new(dl)
}

static WIRE_SEQ: AtomicU64 = AtomicU64::new(0);

pub(super) fn wire_over_named<D: Downloader + 'static>(
    prefix: &str,
    peers: Vec<Arc<D>>,
    payload: Payload,
) -> Wire {
    let sources: Vec<Source> = (0..peers.len())
        .map(|i| Source::at(format!("https://{prefix}-{i}.example")))
        .collect();
    let by_key: HashMap<Option<String>, Arc<dyn Downloader>> = sources
        .iter()
        .map(|s| s.url.clone())
        .zip(peers.into_iter().map(|p| p as Arc<dyn Downloader>))
        .collect();
    Wire::with_dial(
        Box::new(move |s: &Source| by_key[&s.url].clone()),
        sources,
        &Settings::default(),
        "r",
        payload,
        None,
    )
    .expect("the first source opens")
}

pub(super) fn wire_over<D: Downloader + 'static>(peers: Vec<Arc<D>>, payload: Payload) -> Wire {
    let seq = WIRE_SEQ.fetch_add(1, Ordering::Relaxed);
    wire_over_named(&format!("wire-{seq}"), peers, payload)
}

pub(super) fn mod_wire<D: Downloader + 'static>(dl: Arc<D>) -> Wire {
    wire_over(vec![dl], Payload::Mod)
}

pub(super) fn game_wire<D: Downloader + 'static>(dl: Arc<D>) -> Wire {
    wire_over(vec![dl], Payload::Game)
}

pub(super) fn game_wire2<D: Downloader + 'static>(a: Arc<D>, b: Arc<D>) -> Wire {
    wire_over(vec![a, b], Payload::Game)
}

pub(super) fn file_json(name: &str, dest: &str, bytes: &[u8]) -> serde_json::Value {
    serde_json::json!({ "name": name, "dest": dest, "sha256": sha(bytes), "size": bytes.len() })
}

pub(super) fn bundled_json(dest: &str, bytes: &[u8]) -> serde_json::Value {
    serde_json::json!({ "dest": dest, "sha256": sha(bytes), "size": bytes.len() })
}

pub(super) fn pack(members: &[&[u8]]) -> (Vec<u8>, String, u64) {
    let mut stream = Vec::new();
    for m in members {
        stream.extend_from_slice(m);
    }
    let packed = zstd::stream::encode_all(&stream[..], 3).unwrap();
    let psha = sha(&packed);
    (packed, psha, stream.len() as u64)
}

pub(super) fn basic_release() -> (String, Vec<(&'static str, &'static [u8])>) {
    let m = serde_json::json!({
        "version": "1.0.0",
        "files": [
            file_json("winmm.dll", "game/bin/win64/winmm.dll", b"dll"),
            file_json("a.vpk", "game/dota/a.vpk", b"vpk"),
        ]
    })
    .to_string();
    (m, vec![("winmm.dll", b"dll"), ("a.vpk", b"vpk")])
}

pub(super) fn base_release() -> (String, Vec<(&'static str, &'static [u8])>) {
    let m = serde_json::json!({
        "schema": 2,
        "version": "1805",
        "files": [
            file_json("game__bin__dota2.exe", "game/bin/win64/dota2.exe", b"EXE"),
            file_json("game__dota__pak01.vpk", "game/dota/pak01_dir.vpk", b"PAK"),
            file_json("cfg_a", "game/dota/cfg/a.cfg", b"CFG"),
            file_json("cfg_b", "game/core/cfg/b.cfg", b"CFG"),
        ]
    })
    .to_string();
    (
        m,
        vec![
            ("game__bin__dota2.exe", b"EXE"),
            ("game__dota__pak01.vpk", b"PAK"),
            ("cfg_a", b"CFG"),
            ("cfg_b", b"CFG"),
        ],
    )
}

pub(super) fn base_fake(tag: &str, manifest_json: &str, assets: Vec<(&str, &[u8])>) -> Fake {
    Fake::new(tag, manifest_json, assets).payload("game")
}

pub(super) fn base_manifest(dl: &Fake) -> Manifest {
    let release = dl.fetch_release("r", None).unwrap();
    engine::manifest_of(&Settings::default(), dl, &release, Payload::Game).unwrap()
}

pub(super) struct Counting {
    pub(super) inner: Fake,
    pub(super) calls: Mutex<Vec<String>>,
}

impl Downloader for Counting {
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
        self.calls.lock().unwrap().push(a.name.clone());
        self.inner.download_to(a, d, r, p)
    }
}
