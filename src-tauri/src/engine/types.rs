use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use crate::manifest::{OptionEntry, TreeNode};

pub const MANIFEST_ASSET: &str = "manifest.json";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpProgress {
    pub op: &'static str,
    pub phase: &'static str,
    pub current: u64,
    pub total: u64,
    pub item: Option<String>,
    pub bytes_done: Option<u64>,
    pub bytes_total: Option<u64>,
    pub done: bool,
}

pub type Progress<'a> = Option<&'a (dyn Fn(OpProgress) + Send + Sync)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    UpToDate,
    Update,
    Install,
    Remove,
    Modified,
    Kept,
}

impl Action {
    pub fn is_release_change(self) -> bool {
        matches!(self, Action::Update | Action::Install | Action::Remove)
    }

    pub fn is_unattended(self) -> bool {
        matches!(self, Action::Update | Action::Install | Action::Remove | Action::Modified)
    }

    pub fn is_users(self) -> bool {
        matches!(self, Action::Modified | Action::Kept)
    }
}

#[derive(Debug)]
pub struct FileStatus {
    pub dest: String,
    pub action: Action,
    pub superseded: bool,
    pub update_available: bool,
}

#[derive(Debug)]
pub struct CheckResult {
    pub tag: String,
    pub version: String,
    pub installed: bool,
    pub game_dir: PathBuf,
    pub files: Vec<FileStatus>,
    pub notes: Option<String>,
    pub options: Vec<OptionEntry>,
    pub tree: Vec<TreeNode>,
    pub selections: BTreeMap<String, serde_json::Value>,
    pub keep: crate::keep::KeepList,
    pub disowned: HashSet<String>,
}

impl CheckResult {
    pub fn changes(&self) -> usize {
        self.files.iter().filter(|f| f.action.is_release_change()).count()
    }
}

#[derive(Debug, Clone)]
pub struct GameRunning(pub PathBuf);

impl std::fmt::Display for GameRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is in use — close Dota 2 and try again", self.0.display())
    }
}

impl std::error::Error for GameRunning {}

#[derive(Debug, Clone, Copy)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cancelled")
    }
}

impl std::error::Error for Cancelled {}

pub(crate) fn version_lt(a: &str, b: &str) -> bool {
    fn parts(v: &str) -> Vec<u64> {
        v.trim_start_matches('v').split('.').map(|s| s.parse().unwrap_or(0)).collect()
    }
    let (a, b) = (parts(a), parts(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x < y;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_lt_compares_numerically() {
        assert!(version_lt("1.0.1", "1.0.2"));
        assert!(version_lt("1.9.9", "1.10.0"));
        assert!(version_lt("0.9", "1.0"));
        assert!(!version_lt("1.0.2", "1.0.1"));
        assert!(!version_lt("1.0.1", "1.0.1"));
        assert!(!version_lt("v1.2", "1.2.0"));
    }
}
