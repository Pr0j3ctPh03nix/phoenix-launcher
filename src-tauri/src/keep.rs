use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const KEEP_FILE: &str = ".phoenix-keep.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Pin {
    Mine(String),
    Full { mine: String, theirs: Option<String> },
}

impl Pin {
    pub fn mine(&self) -> &str {
        match self {
            Pin::Mine(m) => m,
            Pin::Full { mine, .. } => mine,
        }
    }
    pub fn theirs(&self) -> Option<&str> {
        match self {
            Pin::Mine(_) => None,
            Pin::Full { theirs, .. } => theirs.as_deref(),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct KeepList {
    #[serde(default)]
    pub files: BTreeMap<String, Pin>,
}

impl KeepList {
    pub fn path(game_dir: &Path) -> PathBuf {
        game_dir.join(KEEP_FILE)
    }

    pub fn load(game_dir: &Path) -> Self {
        crate::state::load_json(&Self::path(game_dir))
    }

    pub fn load_or_quarantine(game_dir: &Path) -> Self {
        crate::state::load_json_or_quarantine(&Self::path(game_dir))
    }

    pub fn save(&self, game_dir: &Path) -> Result<()> {
        let p = Self::path(game_dir);
        if self.files.is_empty() {
            match std::fs::remove_file(&p) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e.into()),
            }
        }
        crate::state::save_json_atomic(&p, self)
    }

    pub fn is_kept(&self, dest: &str, mine: &str, theirs_now: Option<&str>) -> bool {
        let Some(p) = self.files.get(dest) else { return false };
        if p.mine() != mine {
            return false;
        }
        match (p, theirs_now) {
            (Pin::Mine(_), _) | (_, None) => true,
            (Pin::Full { theirs: Some(was), .. }, Some(now)) => was.as_str() == now,
            (Pin::Full { theirs: None, .. }, Some(_)) => false,
        }
    }

    pub fn superseded(&self, dest: &str, mine: &str, theirs_now: Option<&str>) -> bool {
        let Some(p) = self.files.get(dest) else { return false };
        if p.mine() != mine {
            return false;
        }
        match (p, theirs_now) {
            (Pin::Full { theirs: Some(was), .. }, Some(now)) => was.as_str() != now,
            (Pin::Full { theirs: None, .. }, Some(_)) => true,
            _ => false,
        }
    }

    pub fn pin(&mut self, dest: &str, mine: &str, theirs: Option<String>) {
        self.files
            .insert(dest.to_string(), Pin::Full { mine: mine.to_string(), theirs });
    }

    pub fn unpin(&mut self, dest: &str) {
        self.files.remove(dest);
    }
}

pub fn unpin_all(game_dir: &Path, dests: &std::collections::HashSet<String>) -> Result<()> {
    if dests.is_empty() {
        return Ok(());
    }
    let mut k = KeepList::load_or_quarantine(game_dir);
    let before = k.files.len();
    k.files.retain(|d, _| !dests.contains(d));
    if k.files.len() != before {
        k.save(game_dir)?;
    }
    Ok(())
}

pub fn unpin_paths(game_dir: &Path, paths: &[String]) -> Result<bool> {
    if paths.is_empty() {
        return Ok(false);
    }
    let mut k = KeepList::load_or_quarantine(game_dir);
    let before = k.files.len();
    if before == 0 {
        return Ok(false);
    }
    let targets: Vec<(String, String)> = paths
        .iter()
        .map(|p| {
            let lower = p.to_ascii_lowercase();
            let prefix = format!("{lower}/");
            (lower, prefix)
        })
        .collect();
    k.files.retain(|d, _| {
        let dl = d.to_ascii_lowercase();
        !targets.iter().any(|(exact, prefix)| dl == *exact || dl.starts_with(prefix.as_str()))
    });
    if k.files.len() != before {
        k.save(game_dir)?;
        return Ok(true);
    }
    Ok(false)
}

pub fn prune_unowned(
    game_dir: &Path,
    owned_lower: &std::collections::HashSet<String>,
) -> Result<bool> {
    let mut k = KeepList::load_or_quarantine(game_dir);
    let before = k.files.len();
    if before == 0 {
        return Ok(false);
    }
    k.files.retain(|d, _| owned_lower.contains(&d.to_ascii_lowercase()));
    if k.files.len() != before {
        k.save(game_dir)?;
        return Ok(true);
    }
    Ok(false)
}

pub fn pin_all(
    game_dir: &Path,
    dests: &[String],
    path_of: impl Fn(&str) -> PathBuf,
    expected: impl Fn(&str) -> Option<String>,
) -> Result<u32> {
    let mut k = KeepList::load_or_quarantine(game_dir);
    let mut n = 0;
    for dest in dests {
        let Ok(mine) = crate::verify::sha256_file_cached(&path_of(dest)) else { continue };
        let theirs = expected(dest);
        if theirs.as_deref() == Some(mine.as_str()) {
            k.unpin(dest);
            continue;
        }
        let theirs = theirs.or_else(|| k.files.get(dest).and_then(|p| p.theirs().map(str::to_string)));
        k.pin(dest, &mine, theirs);
        n += 1;
    }
    k.save(game_dir)?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("phoenix-keep-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn roundtrip_and_content_pinning() {
        let dir = tempdir("roundtrip");
        let mut k = KeepList::default();
        k.pin("game/dota/pak01_dir.vpk", "aa", Some("theirs-v1".into()));
        k.save(&dir).unwrap();

        let k = KeepList::load(&dir);
        assert!(k.is_kept("game/dota/pak01_dir.vpk", "aa", Some("theirs-v1")));
        assert!(!k.is_kept("game/dota/pak01_dir.vpk", "bb", Some("theirs-v1")));
        assert!(!k.is_kept("game/dota/other.vpk", "aa", Some("theirs-v1")));
        assert!(!k.is_kept("game/dota/pak01_dir.vpk", "aa", Some("theirs-v2")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_list_removes_the_file() {
        let dir = tempdir("empty");
        let mut k = KeepList::default();
        k.pin("a", "aa", None);
        k.save(&dir).unwrap();
        assert!(KeepList::path(&dir).exists());

        k.unpin("a");
        k.save(&dir).unwrap();
        assert!(!KeepList::path(&dir).exists(), "no pins left = no file");
        assert!(KeepList::load(&dir).files.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_is_quarantined_not_half_read() {
        let dir = tempdir("corrupt");
        std::fs::write(KeepList::path(&dir), b"{ not json").unwrap();
        assert!(KeepList::load(&dir).files.is_empty());
        assert!(KeepList::path(&dir).exists());
        assert!(!dir.join(".phoenix-keep.json.bak").exists());
        assert!(KeepList::load_or_quarantine(&dir).files.is_empty());
        assert!(!KeepList::path(&dir).exists());
        assert!(dir.join(".phoenix-keep.json.bak").exists(), "the evidence is kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn offline_pin_without_theirs_expires_online_while_legacy_pin_holds() {
        let mut k = KeepList::default();
        k.pin("offline.vpk", "aa", None);
        k.files.insert("legacy.vpk".into(), Pin::Mine("bb".into()));

        assert!(k.is_kept("offline.vpk", "aa", None));
        assert!(!k.superseded("offline.vpk", "aa", None));
        assert!(!k.is_kept("offline.vpk", "aa", Some("theirs-v1")));
        assert!(k.superseded("offline.vpk", "aa", Some("theirs-v1")));
        assert!(!k.superseded("offline.vpk", "other", Some("theirs-v1")));

        assert!(k.is_kept("legacy.vpk", "bb", None));
        assert!(k.is_kept("legacy.vpk", "bb", Some("theirs-v1")));
        assert!(!k.superseded("legacy.vpk", "bb", Some("theirs-v1")));
    }

    #[test]
    fn unpin_paths_and_prune_unowned_clean_exact_dirs_and_stale_pins() {
        let dir = tempdir("unpin-prune");
        let mut k = KeepList::default();
        k.pin("game/dota/retired.cfg", "aa", Some("t1".into()));
        k.pin("game/dota_phoenix/old/sub.vpk", "bb", Some("t2".into()));
        k.pin("game/dota_phoenix/old2/keep.vpk", "cc", Some("t3".into()));
        k.pin("game/dota/vanilla.txt", "dd", Some("t4".into()));
        k.save(&dir).unwrap();

        let changed = unpin_paths(
            &dir,
            &["Game/Dota/Retired.CFG".into(), "game/dota_phoenix/old".into()],
        )
        .unwrap();
        assert!(changed);
        let after = KeepList::load(&dir);
        assert!(!after.files.contains_key("game/dota/retired.cfg"));
        assert!(!after.files.contains_key("game/dota_phoenix/old/sub.vpk"));
        assert!(after.files.contains_key("game/dota_phoenix/old2/keep.vpk"));
        assert!(after.files.contains_key("game/dota/vanilla.txt"));

        let owned: std::collections::HashSet<String> =
            ["game/dota/vanilla.txt".to_string()].into_iter().collect();
        assert!(prune_unowned(&dir, &owned).unwrap());
        let after = KeepList::load(&dir);
        assert_eq!(after.files.len(), 1);
        assert!(after.files.contains_key("game/dota/vanilla.txt"));

        assert!(prune_unowned(&dir, &std::collections::HashSet::new()).unwrap());
        assert!(!KeepList::path(&dir).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
