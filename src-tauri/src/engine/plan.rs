use anyhow::Result;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use super::types::{Action, CheckResult, FileStatus};
use crate::config::Settings;
use crate::keep::KeepList;
use crate::manifest::{FileEntry, Manifest, OptionEntry, OptionKind, RemoveEntry};
use crate::state::InstalledState;
use crate::verify;

fn effective_selection(
    opt: &OptionEntry,
    selections: &BTreeMap<String, serde_json::Value>,
) -> serde_json::Value {
    let user = selections.get(&opt.id);
    match opt.kind {
        OptionKind::Choice => user
            .and_then(|v| v.as_str())
            .filter(|id| opt.variants.iter().any(|v| v.id == *id))
            .map(|id| serde_json::Value::String(id.to_string()))
            .unwrap_or_else(|| opt.default.clone()),
        OptionKind::Toggle => user
            .and_then(|v| v.as_bool())
            .map(serde_json::Value::Bool)
            .unwrap_or_else(|| opt.default.clone()),
    }
}

pub fn effective_selections(
    manifest: &Manifest,
    selections: &BTreeMap<String, serde_json::Value>,
) -> BTreeMap<String, serde_json::Value> {
    manifest
        .options
        .iter()
        .map(|o| (o.id.clone(), effective_selection(o, selections)))
        .collect()
}

pub fn resolve(
    manifest: &Manifest,
    selections: &BTreeMap<String, serde_json::Value>,
) -> Vec<FileEntry> {
    let mut out = manifest.files.clone();
    for opt in &manifest.options {
        let sel = effective_selection(opt, selections);
        match opt.kind {
            OptionKind::Choice => {
                let Some(dest) = &opt.dest else { continue };
                let Some(id) = sel.as_str() else { continue };
                if let Some(var) = opt.variants.iter().find(|v| v.id == id) {
                    out.push(FileEntry {
                        name: var.name.clone(),
                        dest: dest.clone(),
                        sha256: var.sha256.clone(),
                        size: var.size,
                    });
                }
            }
            OptionKind::Toggle => {
                if sel.as_bool().unwrap_or(false) {
                    out.extend(opt.files.iter().cloned());
                }
            }
        }
    }
    out
}

fn classify_mismatch(
    dest: &str,
    h: &str,
    theirs: &str,
    prev_sha: &HashMap<&str, &str>,
    keep: &KeepList,
) -> Action {
    if !prev_sha.contains_key(dest) || prev_sha.get(dest).copied() == Some(h) {
        Action::Update
    } else if keep.is_kept(dest, h, Some(theirs)) {
        Action::Kept
    } else {
        Action::Modified
    }
}

fn plan_resolved_entry(
    game_dir: &Path,
    f: &FileEntry,
    prev_sha: &HashMap<&str, &str>,
    keep: &KeepList,
) -> FileStatus {
    let local = game_dir.join(&f.dest);
    let mut local_hash = String::new();
    let placed = prev_sha.contains_key(f.dest.as_str());
    let action = match std::fs::metadata(&local) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Action::Install,
        Err(_) => Action::Update,
        Ok(md) if md.len() != f.size && !placed => Action::Update,
        Ok(md) => match verify::sha256_file_cached_meta(&local, md.len(), md.modified().ok(), 0, None) {
            Ok(h) if h == f.sha256 => Action::UpToDate,
            Ok(h) => {
                let a = classify_mismatch(&f.dest, &h, &f.sha256, prev_sha, keep);
                local_hash = h;
                a
            }
            Err(_) => Action::Update,
        },
    };
    let baseline = keep
        .files
        .get(&f.dest)
        .and_then(|p| p.theirs())
        .or_else(|| prev_sha.get(f.dest.as_str()).copied());
    FileStatus {
        superseded: action == Action::Modified
            && keep.superseded(&f.dest, &local_hash, Some(&f.sha256)),
        update_available: baseline.is_some_and(|b| b != f.sha256),
        dest: f.dest.clone(),
        action,
    }
}

fn removal_action(
    game_dir: &Path,
    dest: &str,
    prev_sha: &HashMap<&str, &str>,
) -> Option<Action> {
    let Some(&expected) = prev_sha.get(dest) else {
        return Some(Action::Remove);
    };
    match verify::sha256_file_cached(&game_dir.join(dest)) {
        Ok(h) if h != expected => None,
        _ => Some(Action::Remove),
    }
}

fn plan_removals(
    game_dir: &Path,
    resolved: &[FileEntry],
    prev: Option<&InstalledState>,
    prev_sha: &HashMap<&str, &str>,
    remove: &[RemoveEntry],
) -> Vec<FileStatus> {
    let managed: HashSet<&str> = resolved.iter().map(|f| f.dest.as_str()).collect();
    let restored: HashSet<&str> = prev
        .map(|p| p.restored.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let mut removed: HashSet<&str> = HashSet::new();
    let mut out = Vec::new();
    if let Some(prev) = prev {
        for f in &prev.files {
            if !managed.contains(f.dest.as_str())
                && removed.insert(f.dest.as_str())
                && game_dir.join(&f.dest).exists()
            {
                if let Some(action) = removal_action(game_dir, &f.dest, prev_sha) {
                    out.push(FileStatus {
                        dest: f.dest.clone(),
                        action,
                        superseded: false,
                        update_available: false,
                    });
                }
            }
        }
    }
    for r in remove {
        if !managed.contains(r.dest.as_str())
            && !restored.contains(r.dest.as_str())
            && removed.insert(r.dest.as_str())
            && game_dir.join(&r.dest).exists()
        {
            if let Some(action) = removal_action(game_dir, &r.dest, prev_sha) {
                out.push(FileStatus {
                    dest: r.dest.clone(),
                    action,
                    superseded: false,
                    update_available: false,
                });
            }
        }
    }
    out
}

pub fn claimed_dests(
    game_dir: &Path,
    resolved: &[FileEntry],
    prev: Option<&InstalledState>,
    remove: &[RemoveEntry],
) -> HashSet<String> {
    let prev_sha: HashMap<&str, &str> = prev
        .map(|p| p.files.iter().map(|f| (f.dest.as_str(), f.sha256.as_str())).collect())
        .unwrap_or_default();
    let mut out: HashSet<String> = resolved.iter().map(|f| f.dest.clone()).collect();
    out.extend(plan_removals(game_dir, resolved, prev, &prev_sha, remove).into_iter().map(|s| s.dest));
    out
}

pub fn plan(
    game_dir: &Path,
    resolved: &[FileEntry],
    prev: Option<&InstalledState>,
    remove: &[RemoveEntry],
) -> Vec<FileStatus> {
    let keep = KeepList::load(game_dir);
    plan_with_keep(game_dir, resolved, prev, remove, &keep)
}

fn plan_with_keep(
    game_dir: &Path,
    resolved: &[FileEntry],
    prev: Option<&InstalledState>,
    remove: &[RemoveEntry],
    keep: &KeepList,
) -> Vec<FileStatus> {
    let prev_sha: HashMap<&str, &str> = prev
        .map(|p| p.files.iter().map(|f| (f.dest.as_str(), f.sha256.as_str())).collect())
        .unwrap_or_default();
    let mut out: Vec<FileStatus> = resolved
        .iter()
        .map(|f| plan_resolved_entry(game_dir, f, &prev_sha, keep))
        .collect();
    out.extend(plan_removals(game_dir, resolved, prev, &prev_sha, remove));
    out
}

pub fn evaluate(settings: &Settings, tag_name: &str, manifest: &Manifest) -> Result<CheckResult> {
    let game_dir = settings.resolve_game_dir()?;
    let resolved = resolve(manifest, &settings.selections);
    let prev = InstalledState::load(&game_dir);
    let keep = KeepList::load(&game_dir);
    let files = plan_with_keep(&game_dir, &resolved, prev.as_ref(), &manifest.remove, &keep);
    let planned: HashSet<&str> = files.iter().map(|f| f.dest.as_str()).collect();
    let disowned: HashSet<String> = prev
        .as_ref()
        .map(|p| {
            p.files
                .iter()
                .filter(|f| !planned.contains(f.dest.as_str()))
                .map(|f| f.dest.clone())
                .collect()
        })
        .unwrap_or_default();

    Ok(CheckResult {
        tag: tag_name.to_string(),
        version: manifest.version.clone(),
        installed: prev.is_some(),
        game_dir,
        files,
        notes: manifest.notes.clone(),
        options: manifest.options.clone(),
        tree: manifest.tree.clone(),
        selections: effective_selections(manifest, &settings.selections),
        keep,
        disowned,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::InstalledFile;

    fn manifest() -> Manifest {
        serde_json::from_value(serde_json::json!({
            "version": "1.0.0", "tag": "v1.0.0",
            "requires_install": { "steam_inf": { "ClientVersion": "1805" } },
            "files": [
                { "name": "winmm.dll", "dest": "game/bin/win64/winmm.dll",
                  "sha256": "aa", "size": 1, "url": "u" }
            ],
            "options": [
                { "id": "hud", "kind": "choice",
                  "label": { "en": "HUD", "ru": "Худ" }, "default": "classic",
                  "dest": "game/dota/hud.vpk",
                  "variants": [
                    { "id": "classic", "label": "Classic", "name": "hud_classic.vpk",
                      "sha256": "bb", "size": 2, "url": "u" },
                    { "id": "modern", "label": "Modern", "name": "hud_modern.vpk",
                      "sha256": "cc", "size": 3, "url": "u" }
                  ] },
                { "id": "fx", "kind": "toggle", "label": "FX", "default": false,
                  "files": [
                    { "name": "fx.vpk", "dest": "game/dota/fx.vpk",
                      "sha256": "dd", "size": 4, "url": "u" }
                  ] }
            ]
        }))
        .unwrap()
    }

    #[test]
    fn resolve_defaults() {
        let m = manifest();
        let r = resolve(&m, &BTreeMap::new());
        let dests: Vec<&str> = r.iter().map(|f| f.dest.as_str()).collect();
        assert_eq!(dests, ["game/bin/win64/winmm.dll", "game/dota/hud.vpk"]);
        assert_eq!(r[1].sha256, "bb");
    }

    #[test]
    fn resolve_selections_and_invalid_fallback() {
        let m = manifest();
        let mut sel = BTreeMap::new();
        sel.insert("hud".into(), serde_json::json!("modern"));
        sel.insert("fx".into(), serde_json::json!(true));
        let r = resolve(&m, &sel);
        assert_eq!(r.iter().find(|f| f.dest == "game/dota/hud.vpk").unwrap().sha256, "cc");
        assert!(r.iter().any(|f| f.dest == "game/dota/fx.vpk"));
        sel.insert("hud".into(), serde_json::json!("nonsense"));
        let r = resolve(&m, &sel);
        assert_eq!(r.iter().find(|f| f.dest == "game/dota/hud.vpk").unwrap().sha256, "bb");
    }

    #[test]
    fn plan_scores_by_length_then_hash() {
        use sha2::Digest;
        let dir = std::env::temp_dir().join("phoenix-engine-test-size");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        let good = hex::encode(sha2::Sha256::digest(b"GOOD"));
        let entry = |dest: &str| {
            serde_json::json!({ "name": "a.vpk", "dest": dest, "sha256": good, "size": 4 })
        };
        let m: Manifest = serde_json::from_value(serde_json::json!({
            "version": "1.0.0",
            "files": [entry("game/dota/ok.vpk"), entry("game/dota/bad.vpk"), entry("game/dota/long.vpk")]
        }))
        .unwrap();

        std::fs::write(dir.join("game/dota/ok.vpk"), b"GOOD").unwrap();
        std::fs::write(dir.join("game/dota/bad.vpk"), b"BAD!").unwrap();
        std::fs::write(dir.join("game/dota/long.vpk"), b"MUCH LONGER").unwrap();

        let statuses = plan(&dir, &resolve(&m, &BTreeMap::new()), None, &[]);
        let action = |dest: &str| statuses.iter().find(|s| s.dest == dest).unwrap().action;
        assert_eq!(action("game/dota/ok.vpk"), Action::UpToDate);
        assert_eq!(action("game/dota/bad.vpk"), Action::Update, "only the hash can catch this");
        assert_eq!(action("game/dota/long.vpk"), Action::Update, "the length alone settles this");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pin_expires_when_the_release_changes_that_file() {
        let dir = std::env::temp_dir().join("phoenix-engine-test-pin-expiry");
        let _ = std::fs::remove_dir_all(&dir);
        let m = manifest();
        let resolved = resolve(&m, &BTreeMap::new());
        let dest = resolved[0].dest.clone();
        std::fs::create_dir_all(dir.join(&dest).parent().unwrap()).unwrap();
        std::fs::write(dir.join(&dest), b"my own version").unwrap();
        let prev = InstalledState {
            version: "0.9".into(),
            files: vec![InstalledFile { dest: dest.clone(), sha256: "dd".into() }],
            winmm_orig_created: false,
            restored: Vec::new(),
        };

        let mine = crate::verify::sha256_file_cached(&dir.join(&dest)).unwrap();
        let mut k = crate::keep::KeepList::default();
        k.pin(&dest, &mine, Some(resolved[0].sha256.clone()));
        k.save(&dir).unwrap();
        let st = plan(&dir, &resolved, Some(&prev), &[]);
        assert_eq!(st.iter().find(|s| s.dest == dest).unwrap().action, Action::Kept);

        let mut next = resolved.clone();
        next[0].sha256 = "ff".repeat(32);
        let st = plan(&dir, &next, Some(&prev), &[]);
        let row = st.iter().find(|s| s.dest == dest).unwrap();
        assert_eq!(row.action, Action::Modified, "the release moved on — re-ask");
        assert!(row.action.is_unattended(), "and the update menu can act on it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_expired_pin_is_reported_as_superseded_not_merely_modified() {
        let dir = std::env::temp_dir().join("phoenix-engine-test-superseded");
        let _ = std::fs::remove_dir_all(&dir);
        let m = manifest();
        let mut resolved = resolve(&m, &BTreeMap::new());
        let dest = resolved[0].dest.clone();
        std::fs::create_dir_all(dir.join(&dest).parent().unwrap()).unwrap();
        std::fs::write(dir.join(&dest), b"my own version").unwrap();
        let prev = InstalledState {
            version: "0.9".into(),
            files: vec![InstalledFile { dest: dest.clone(), sha256: "dd".into() }],
            winmm_orig_created: false,
            restored: Vec::new(),
        };
        let mine = crate::verify::sha256_file_cached(&dir.join(&dest)).unwrap();
        let mut k = crate::keep::KeepList::default();
        k.pin(&dest, &mine, Some(resolved[0].sha256.clone()));
        k.save(&dir).unwrap();

        let row = plan(&dir, &resolved, Some(&prev), &[]);
        let row = row.iter().find(|s| s.dest == dest).unwrap();
        assert_eq!(row.action, Action::Kept);
        assert!(!row.superseded);

        resolved[0].sha256 = "ff".repeat(32);
        let row = plan(&dir, &resolved, Some(&prev), &[]);
        let row = row.iter().find(|s| s.dest == dest).unwrap();
        assert_eq!(row.action, Action::Modified);
        assert!(row.superseded, "the user ruled on this once; only the other side moved");

        std::fs::remove_file(crate::keep::KeepList::path(&dir)).unwrap();
        let row = plan(&dir, &resolved, Some(&prev), &[]);
        let row = row.iter().find(|s| s.dest == dest).unwrap();
        assert_eq!(row.action, Action::Modified);
        assert!(!row.superseded);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_legacy_pin_without_a_comparison_still_holds() {
        let dir = std::env::temp_dir().join("phoenix-engine-test-pin-legacy");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            crate::keep::KeepList::path(&dir),
            br#"{ "files": { "game/dota/x.vpk": "aa" } }"#,
        )
        .unwrap();
        let k = crate::keep::KeepList::load(&dir);
        assert!(k.is_kept("game/dota/x.vpk", "aa", Some("anything")), "no comparison to expire");
        assert!(!k.is_kept("game/dota/x.vpk", "bb", None), "content still has to match");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_flags_orphans() {
        use sha2::Digest;
        let dir = std::env::temp_dir().join("phoenix-engine-test-orphan");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        std::fs::write(dir.join("game/dota/fx.vpk"), b"x").unwrap();

        let m = manifest();
        let resolved = resolve(&m, &BTreeMap::new());
        let prev = InstalledState {
            version: "0.9".into(),
            files: vec![InstalledFile {
                dest: "game/dota/fx.vpk".into(),
                sha256: hex::encode(sha2::Sha256::digest(b"x")),
            }],
            winmm_orig_created: false,
            restored: Vec::new(),
        };
        let statuses = plan(&dir, &resolved, Some(&prev), &[]);
        let orphan = statuses.iter().find(|s| s.dest == "game/dota/fx.vpk").unwrap();
        assert_eq!(orphan.action, Action::Remove);
        assert!(statuses.iter().filter(|s| s.dest != "game/dota/fx.vpk").all(|s| s.action == Action::Install));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_leaves_an_orphan_somebody_edited() {
        let dir = std::env::temp_dir().join("phoenix-engine-test-orphan-edited");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        std::fs::write(dir.join("game/dota/fx.vpk"), b"my own edit").unwrap();

        let m = manifest();
        let resolved = resolve(&m, &BTreeMap::new());
        let prev = InstalledState {
            version: "0.9".into(),
            files: vec![InstalledFile { dest: "game/dota/fx.vpk".into(), sha256: "dd".into() }],
            winmm_orig_created: false,
            restored: Vec::new(),
        };
        let statuses = plan(&dir, &resolved, Some(&prev), &[]);
        assert!(
            !statuses.iter().any(|s| s.dest == "game/dota/fx.vpk"),
            "an edited orphan is nobody's to delete, so it is not an action at all"
        );
        assert_eq!(std::fs::read(dir.join("game/dota/fx.vpk")).unwrap(), b"my own edit");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_marks_a_managed_file_somebody_edited() {
        let dir = std::env::temp_dir().join("phoenix-engine-test-modified");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("game/bin/win64")).unwrap();
        let m = manifest();
        let resolved = resolve(&m, &BTreeMap::new());
        let dest = &resolved[0].dest;
        std::fs::create_dir_all(dir.join(dest).parent().unwrap()).unwrap();
        std::fs::write(dir.join(dest), b"somebody else's bytes").unwrap();

        let prev = InstalledState {
            version: "0.9".into(),
            files: vec![InstalledFile { dest: dest.clone(), sha256: "dd".into() }],
            winmm_orig_created: false,
            restored: Vec::new(),
        };
        let statuses = plan(&dir, &resolved, Some(&prev), &[]);
        let st = statuses.iter().find(|s| &s.dest == dest).unwrap();
        assert_eq!(st.action, Action::Modified);
        assert!(st.action.is_unattended(), "apply still repairs it");
        assert!(st.action.is_users(), "and the shell is told whose bytes it would overwrite");

        let h = crate::verify::sha256_file_cached(&dir.join(dest)).unwrap();
        let mut k = crate::keep::KeepList::default();
        k.pin(dest, &h, Some(resolved[0].sha256.clone()));
        k.save(&dir).unwrap();
        let statuses = plan(&dir, &resolved, Some(&prev), &[]);
        let st = statuses.iter().find(|s| &s.dest == dest).unwrap();
        assert_eq!(st.action, Action::Kept);
        assert!(!st.action.is_unattended(), "a pin is an instruction that outlasts one dialog");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn claimed_dests_matches_plan_and_releases_edited_orphans() {
        use sha2::Digest;
        let dir = std::env::temp_dir().join("phoenix-engine-test-claimed");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("game/dota")).unwrap();
        std::fs::write(dir.join("game/dota/clean_orphan.vpk"), b"orig").unwrap();
        std::fs::write(dir.join("game/dota/edited_orphan.vpk"), b"my edit").unwrap();
        std::fs::write(dir.join("game/dota/remove_me.vpk"), b"legacy").unwrap();

        let m = manifest();
        let resolved = resolve(&m, &BTreeMap::new());
        let prev = InstalledState {
            version: "0.9".into(),
            files: vec![
                InstalledFile {
                    dest: "game/dota/clean_orphan.vpk".into(),
                    sha256: hex::encode(sha2::Sha256::digest(b"orig")),
                },
                InstalledFile {
                    dest: "game/dota/edited_orphan.vpk".into(),
                    sha256: hex::encode(sha2::Sha256::digest(b"shipped")),
                },
                InstalledFile {
                    dest: "game/dota/missing_orphan.vpk".into(),
                    sha256: "aa".into(),
                },
            ],
            winmm_orig_created: false,
            restored: Vec::new(),
        };
        let remove = vec![RemoveEntry { dest: "game/dota/remove_me.vpk".into() }];

        let planned: HashSet<String> =
            plan(&dir, &resolved, Some(&prev), &remove).into_iter().map(|s| s.dest).collect();
        let claimed = claimed_dests(&dir, &resolved, Some(&prev), &remove);
        assert_eq!(claimed, planned);
        assert!(claimed.contains("game/dota/clean_orphan.vpk"));
        assert!(claimed.contains("game/dota/remove_me.vpk"));
        assert!(!claimed.contains("game/dota/edited_orphan.vpk"));
        assert!(!claimed.contains("game/dota/missing_orphan.vpk"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
