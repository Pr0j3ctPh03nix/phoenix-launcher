use anyhow::Result;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const STATE_FILE: &str = ".phoenix-state.json";

fn load_json_opt<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn load_json_opt_or_quarantine<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str(&text) {
        Ok(v) => Some(v),
        Err(_) => {
            let _ = std::fs::rename(path, path.with_extension("json.bak"));
            None
        }
    }
}

pub(crate) fn load_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    load_json_opt(path).unwrap_or_default()
}

pub(crate) fn load_json_or_quarantine<T: DeserializeOwned + Default>(path: &Path) -> T {
    load_json_opt_or_quarantine(path).unwrap_or_default()
}

pub(crate) fn save_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(value)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
pub struct InstalledState {
    pub version: String,
    pub files: Vec<InstalledFile>,
    #[serde(default)]
    pub winmm_orig_created: bool,
    #[serde(default)]
    pub restored: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct InstalledFile {
    pub dest: String,
    pub sha256: String,
}

impl InstalledState {
    pub fn path(game_dir: &Path) -> PathBuf {
        game_dir.join(STATE_FILE)
    }

    pub fn load(game_dir: &Path) -> Option<Self> {
        load_json_opt(&Self::path(game_dir))
    }

    pub fn load_or_quarantine(game_dir: &Path) -> Option<Self> {
        load_json_opt_or_quarantine(&Self::path(game_dir))
    }

    pub fn save(&self, game_dir: &Path) -> Result<()> {
        save_json_atomic(&Self::path(game_dir), self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let dir = std::env::temp_dir().join("phoenix-state-test-roundtrip");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let s = InstalledState {
            version: "1.0.0".into(),
            files: vec![InstalledFile { dest: "game/bin/win64/winmm.dll".into(), sha256: "aa".into() }],
            winmm_orig_created: true,
            restored: vec!["game/dota/old.vpk".into()],
        };
        s.save(&dir).unwrap();
        let loaded = InstalledState::load(&dir).unwrap();
        assert_eq!(loaded.version, "1.0.0");
        assert_eq!(loaded.files.len(), 1);
        assert!(loaded.winmm_orig_created);
        assert_eq!(loaded.restored, vec!["game/dota/old.vpk".to_string()]);

        let legacy = r#"{ "version": "0.9", "files": [], "winmm_orig_created": false }"#;
        std::fs::write(InstalledState::path(&dir), legacy).unwrap();
        assert!(InstalledState::load(&dir).unwrap().restored.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_state_is_quarantined() {
        let dir = std::env::temp_dir().join("phoenix-state-test-corrupt");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(InstalledState::path(&dir), b"{ not json").unwrap();
        assert!(InstalledState::load(&dir).is_none());
        assert!(InstalledState::path(&dir).exists());
        assert!(!dir.join(".phoenix-state.json.bak").exists());
        assert!(InstalledState::load_or_quarantine(&dir).is_none());
        assert!(!InstalledState::path(&dir).exists());
        assert!(dir.join(".phoenix-state.json.bak").exists());
        assert!(InstalledState::load_or_quarantine(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
