use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;

const SETTINGS_VERSION: u32 = 2;

pub const DEFAULT_REPO: &str = "Pr0j3ctPh03nix/client-dist-staging";
pub const DEFAULT_LAUNCHER_REPO: &str = "Pr0j3ctPh03nix/phoenix-launcher";
pub const DEFAULT_GAME_REPO: &str = "Pr0j3ctPh03nix/game-dist";
pub const DEFAULT_MIRRORS_REPO: &str = "Pr0j3ctPh03nix/phoenix-mirror-registry";

const DIST_STAGING_REPO_ACCESS: &str = env!("PHOENIX_CLIENT_DIST_STAGING_REPO_ACCESS");

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Source {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(
        default,
        deserialize_with = "measured_compat",
        skip_serializing_if = "Option::is_none"
    )]
    pub measured: Option<Measured>,
}

impl Source {
    #[cfg(test)]
    pub fn at(url: impl Into<String>) -> Self {
        Self { url: Some(url.into()), name: None, measured: None }
    }

    pub fn named(url: impl Into<String>, name: impl Into<String>) -> Self {
        Self { url: Some(url.into()), name: Some(name.into()), measured: None }
    }

    pub fn is_github(&self) -> bool {
        self.url.is_none()
    }

    pub fn key(&self) -> Option<&str> {
        self.url.as_deref()
    }

    pub fn label(&self) -> &str {
        match (self.name.as_deref(), self.is_github()) {
            (Some(name), _) => name,
            (None, true) => "the main source",
            (None, false) => "a mirror",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measured {
    pub at: u64,
    #[serde(default)]
    pub bytes_per_sec: Option<u64>,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub range_ok: bool,
    #[serde(default)]
    pub error: Option<String>,
}

impl Measured {
    pub fn failed(at: u64, why: impl Into<String>) -> Self {
        Self { at, error: Some(why.into()), ..Self::blank(at) }
    }

    pub fn blank(at: u64) -> Self {
        Self {
            at,
            bytes_per_sec: None,
            latency_ms: None,
            tag: None,
            range_ok: false,
            error: None,
        }
    }

    pub fn healthy(&self) -> bool {
        self.error.is_none() && self.bytes_per_sec.is_some()
    }
}

pub fn rank(m: Option<&Measured>) -> (bool, std::cmp::Reverse<u64>, u64) {
    let healthy = m.is_some_and(Measured::healthy);
    (
        !healthy,
        std::cmp::Reverse(m.and_then(|m| m.bytes_per_sec).unwrap_or(0)),
        m.and_then(|m| m.latency_ms).unwrap_or(u64::MAX),
    )
}

#[derive(Deserialize)]
#[serde(untagged)]
enum MeasuredCompat {
    New(Measured),
    Legacy(#[allow(dead_code)] bool),
}

fn measured_compat<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Measured>, D::Error> {
    Ok(match Option::<MeasuredCompat>::deserialize(d)? {
        Some(MeasuredCompat::New(m)) => Some(m),
        _ => None,
    })
}

pub fn normalize_mirror_url(url: &str) -> Option<String> {
    let u = url.trim().trim_end_matches('/');
    let rest = u.strip_prefix("https://").or_else(|| u.strip_prefix("http://"))?;
    (!rest.is_empty()).then(|| u.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "default_repo")]
    pub source_repo: String,
    #[serde(default)]
    pub launcher_repo: Option<String>,
    #[serde(default)]
    pub game_repo: Option<String>,
    #[serde(default)]
    pub mirrors_repo: Option<String>,
    #[serde(default)]
    pub game_dir: Option<PathBuf>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub launch_extra: String,
    #[serde(default = "default_renderer")]
    pub renderer: String,
    #[serde(default = "default_true")]
    pub animations: bool,
    #[serde(default)]
    pub launch_flags: BTreeMap<String, bool>,
    #[serde(default)]
    pub selections: BTreeMap<String, serde_json::Value>,
    #[serde(default = "default_sources")]
    pub sources: Vec<Source>,
    #[serde(default)]
    pub max_serial_seen: BTreeMap<String, u64>,
}

fn default_sources() -> Vec<Source> {
    vec![Source::default()]
}

fn default_version() -> u32 {
    SETTINGS_VERSION
}

fn default_repo() -> String {
    DEFAULT_REPO.to_string()
}

fn default_renderer() -> String {
    "dx11".to_string()
}

fn default_true() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            source_repo: default_repo(),
            launcher_repo: None,
            game_repo: None,
            mirrors_repo: None,
            game_dir: None,
            language: None,
            launch_extra: String::new(),
            renderer: default_renderer(),
            animations: true,
            launch_flags: BTreeMap::new(),
            selections: BTreeMap::new(),
            sources: default_sources(),
            max_serial_seen: BTreeMap::new(),
        }
    }
}

impl Settings {
    pub fn config_path() -> Option<PathBuf> {
        directories::ProjectDirs::from("", "ProjectPhoenix", "PhoenixLauncher")
            .map(|d| d.config_dir().join("settings.json"))
    }

    pub fn load() -> Self {
        let Some(p) = Self::config_path() else { return Self::default() };
        let Ok(text) = std::fs::read_to_string(&p) else { return Self::default() };
        let mut s: Self = match serde_json::from_str(&text) {
            Ok(s) => s,
            Err(_) => {
                let _ = std::fs::copy(&p, p.with_extension("json.bak"));
                Self::default()
            }
        };
        s.migrate();
        s
    }

    fn migrate(&mut self) {
        self.version = SETTINGS_VERSION;
        if self.sources.iter().filter(|s| s.is_github()).count() != 1 {
            self.sources.retain(|s| !s.is_github());
            self.sources.insert(0, Source::default());
        }
        let mut seen = HashSet::new();
        self.sources.retain(|s| seen.insert(s.url.clone()));
    }

    pub fn load_cached() -> Self {
        static CACHE: Mutex<Option<(std::time::SystemTime, Settings)>> = Mutex::new(None);
        let Some(p) = Self::config_path() else { return Self::default() };
        let Ok(mtime) = std::fs::metadata(&p).and_then(|m| m.modified()) else {
            return Self::load();
        };
        let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((t, s)) = guard.as_ref() {
            if *t == mtime {
                return s.clone();
            }
        }
        let s = Self::load();
        *guard = Some((mtime, s.clone()));
        s
    }

    pub fn update(mutate: impl FnOnce(&mut Self)) -> Result<()> {
        static LOCK: Mutex<()> = Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = Self::load();
        mutate(&mut s);
        s.save()
    }

    pub fn token(&self) -> Option<&str> {
        Some(DIST_STAGING_REPO_ACCESS)
    }

    pub fn launcher_repo(&self) -> &str {
        self.launcher_repo.as_deref().unwrap_or(DEFAULT_LAUNCHER_REPO)
    }

    pub fn game_repo(&self) -> &str {
        self.game_repo.as_deref().unwrap_or(DEFAULT_GAME_REPO)
    }

    pub fn mirrors_repo(&self) -> &str {
        self.mirrors_repo.as_deref().unwrap_or(DEFAULT_MIRRORS_REPO)
    }

    pub fn serial_floor(&self, payload: crate::trust::Payload) -> u64 {
        self.max_serial_seen.get(payload.id()).copied().unwrap_or(0)
    }

    pub fn serial_is_newer(&self, payload: crate::trust::Payload, serial: u64) -> bool {
        serial > self.serial_floor(payload)
    }

    pub fn advance_serial(&mut self, payload: crate::trust::Payload, serial: u64) -> bool {
        if !self.serial_is_newer(payload, serial) {
            return false;
        }
        self.max_serial_seen.insert(payload.id().to_string(), serial);
        true
    }

    pub fn save(&self) -> Result<()> {
        let p = Self::config_path().context("no config directory available")?;
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &p)?;
        Ok(())
    }

    pub fn resolve_game_dir(&self) -> Result<PathBuf> {
        if let Some(g) = &self.game_dir {
            return Ok(g.clone());
        }
        exe_dir()
    }

    pub fn configured_game_missing(&self) -> bool {
        self.game_dir.as_ref().is_some_and(|g| matches!(g.try_exists(), Ok(false)))
    }
}

pub fn exe_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("locating the updater executable")?;
    Ok(exe.parent().context("updater executable has no parent dir")?.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::Payload;

    fn measured(url: &str, at: u64) -> Source {
        Source {
            url: Some(url.to_string()),
            name: None,
            measured: Some(Measured { bytes_per_sec: Some(1), ..Measured::blank(at) }),
        }
    }

    #[test]
    fn a_v1_settings_file_upgrades_without_losing_the_mirror_serial_floor() {
        let v1 = r#"{
          "version": 1,
          "sources": [
            {"kind": "primary", "measured": true},
            {"kind": "mirror", "url": "https://fi1.example", "enabled": false,
             "measured": true, "payloads": ["mod", "game"]}
          ],
          "selected": {"kind": "mirror", "url": "https://fi1.example"},
          "auto_pick_best": false,
          "max_serial_seen": {"mirrors": 7, "mod": 3}
        }"#;
        let mut s: Settings = serde_json::from_str(v1).expect("a v1 file must still parse");
        s.migrate();

        assert_eq!(s.serial_floor(Payload::Mirrors), 7, "the floor is the whole point");
        assert_eq!(s.serial_floor(Payload::Mod), 3);
        assert_eq!(s.version, SETTINGS_VERSION);
        assert_eq!(
            s.sources,
            vec![Source::default(), Source::at("https://fi1.example")],
            "both survive unmeasured"
        );

        let round: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(round.get("selected").is_none());
        assert!(round.get("auto_pick_best").is_none());
        assert!(round["sources"][0].get("kind").is_none());
        assert!(round["sources"][1].get("payloads").is_none());
        assert!(round["sources"][1].get("measured").is_none(), "None is absent, not null");
    }

    #[test]
    fn exactly_one_github_entry_survives_any_file() {
        let github_first = |s: &Settings| {
            assert_eq!(s.sources.iter().filter(|x| x.is_github()).count(), 1);
            assert!(s.sources[0].is_github(), "restored at the front: {:?}", s.sources);
        };

        let mut s = Settings { sources: vec![Source::at("https://a")], ..Settings::default() };
        s.migrate();
        github_first(&s);
        assert_eq!(s.sources.len(), 2);

        let mut s = Settings {
            sources: vec![Source::default(), measured("https://a", 100), Source::default()],
            ..Settings::default()
        };
        s.migrate();
        github_first(&s);
        assert_eq!(s.sources.len(), 2);

        let mut s = Settings {
            sources: vec![Source::default(), measured("https://a", 100), Source::at("https://a")],
            ..Settings::default()
        };
        s.migrate();
        github_first(&s);
        assert_eq!(s.sources, vec![Source::default(), measured("https://a", 100)]);
    }

    #[test]
    fn rank_puts_the_fastest_working_source_first() {
        let fast = Measured { bytes_per_sec: Some(5_000_000), ..Measured::blank(0) };
        let slow = Measured { bytes_per_sec: Some(1_000_000), ..Measured::blank(0) };
        let dead = Measured::failed(0, "down");
        assert!(rank(Some(&fast)) < rank(Some(&slow)));
        assert!(rank(Some(&slow)) < rank(None), "unmeasured is not an answer");
        assert!(rank(Some(&slow)) < rank(Some(&dead)));
        assert_eq!(rank(None), rank(Some(&dead)));

        let (mut a, mut b) = (fast.clone(), fast.clone());
        a.latency_ms = Some(10);
        b.latency_ms = Some(400);
        assert!(rank(Some(&a)) < rank(Some(&b)));
    }

    #[test]
    fn the_serial_ratchet_only_ever_moves_forward() {
        let mut s = Settings::default();
        assert_eq!(s.serial_floor(Payload::Mod), 0, "no history: nothing to roll back from");

        assert!(s.serial_is_newer(Payload::Mod, 5));
        assert!(s.advance_serial(Payload::Mod, 5));
        assert_eq!(s.serial_floor(Payload::Mod), 5);
        assert!(!s.serial_is_newer(Payload::Mod, 5), "so no settings write is needed for it");
        assert!(!s.advance_serial(Payload::Mod, 5), "the same release again is not news");
        assert!(!s.advance_serial(Payload::Mod, 4), "and it never walks back");
        assert_eq!(s.max_serial_seen["mod"], 5);
        assert_eq!(
            s.serial_floor(Payload::Game),
            0,
            "one payload's history says nothing about another's"
        );

        let saved: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(saved.max_serial_seen["mod"], 5);
        let old: Settings = serde_json::from_str(r#"{"version":1}"#).unwrap();
        assert!(old.max_serial_seen.is_empty());
    }

    #[test]
    fn a_token_left_in_settings_json_is_ignored() {
        let s: Settings =
            serde_json::from_str(r#"{"version":1,"token":"ghp_stale_and_revoked"}"#).unwrap();
        assert_eq!(
            s.token(),
            Some(DIST_STAGING_REPO_ACCESS),
            "a persisted token must never outvote the baked credential"
        );
        let round: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(round.get("token").is_none(), "no token may be written back to disk");
    }
}
