use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use super::types::MANIFEST_ASSET;
use crate::config::Settings;
use crate::downloader::{Downloader, Release};
use crate::manifest::{Manifest, UnsupportedSchema};
use crate::trust;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotesEntry {
    pub tag: String,
    pub version: String,
    pub notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotesCache {
    pub repo: String,
    pub latest_tag: String,
    pub entries: Vec<NotesEntry>,
    #[serde(default)]
    pub partial: bool,
}

pub const NOTES_FILE_SHIM: &str = "notes_cache.json";
pub const NOTES_FILE_LAUNCHER: &str = "launcher_notes.json";

const NOTES_WORKERS: usize = 4;

fn notes_cache_path(file: &str) -> Option<PathBuf> {
    Settings::config_path().map(|p| p.with_file_name(file))
}

impl NotesCache {
    pub fn load(file: &str) -> Option<Self> {
        let text = std::fs::read_to_string(notes_cache_path(file)?).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn serves(&self, repo: &str, current_tag: Option<&str>) -> bool {
        !self.partial && self.repo == repo && current_tag.is_none_or(|t| t == self.latest_tag)
    }

    pub fn save(&self, file: &str) {
        if self.partial {
            return;
        }
        let Some(p) = notes_cache_path(file) else { return };
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string(self) {
            let _ = std::fs::write(p, json);
        }
    }
}

fn read_release_notes(dl: &dyn Downloader, rel: &Release) -> Option<NotesEntry> {
    let asset = rel.asset(MANIFEST_ASSET)?;
    let bytes = dl.download_limited(asset, trust::MAX_DOC_BYTES).ok()?;
    let (version, notes) = match Manifest::parse(&bytes) {
        Ok(m) => (m.version, m.notes),
        Err(e) if e.chain().any(|c| c.downcast_ref::<UnsupportedSchema>().is_some()) => {
            let doc = serde_json::from_slice::<serde_json::Value>(&bytes).ok()?;
            (
                doc.get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or(rel.tag_name.trim_start_matches('v'))
                    .to_string(),
                doc.get("notes").and_then(|v| v.as_str()).map(str::to_string),
            )
        }
        Err(_) => return None,
    };
    let notes = notes.filter(|n| !n.trim().is_empty())?;
    Some(NotesEntry { tag: rel.tag_name.clone(), version, notes })
}

pub fn fetch_notes_history(
    settings: &Settings,
    dl: &dyn Downloader,
    known: &[NotesEntry],
) -> Result<NotesCache> {
    let all = dl.fetch_releases(&settings.source_repo).context("listing releases")?;
    let releases: Vec<&Release> = all.iter().filter(|r| r.is_published()).collect();
    let by_tag: BTreeMap<&str, &NotesEntry> =
        known.iter().map(|e| (e.tag.as_str(), e)).collect();
    let mut slots: Vec<Option<NotesEntry>> = releases
        .iter()
        .map(|r| by_tag.get(r.tag_name.as_str()).map(|e| (*e).clone()))
        .collect();
    let jobs: Vec<usize> =
        slots.iter().enumerate().filter_map(|(i, s)| s.is_none().then_some(i)).collect();
    let next = AtomicUsize::new(0);
    let fetched: Mutex<Vec<(usize, NotesEntry)>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..NOTES_WORKERS.min(jobs.len()) {
            s.spawn(|| loop {
                let j = next.fetch_add(1, Ordering::Relaxed);
                if j >= jobs.len() {
                    return;
                }
                let i = jobs[j];
                if let Some(entry) = read_release_notes(dl, releases[i]) {
                    fetched.lock().unwrap_or_else(|e| e.into_inner()).push((i, entry));
                }
            });
        }
    });
    for (i, e) in fetched.into_inner().unwrap_or_else(|e| e.into_inner()) {
        slots[i] = Some(e);
    }
    let entries: Vec<NotesEntry> = slots.into_iter().flatten().collect();
    Ok(NotesCache {
        repo: settings.source_repo.clone(),
        latest_tag: releases.first().map(|r| r.tag_name.clone()).unwrap_or_default(),
        entries,
        partial: dl.content_addressed(),
    })
}

pub fn launcher_notes_history(repo: &str, releases: &[Release], partial: bool) -> NotesCache {
    let published = || releases.iter().filter(|r| r.is_published());
    let entries = published()
        .filter_map(|r| {
            let notes = r.body.as_deref()?.trim();
            if notes.is_empty() {
                return None;
            }
            Some(NotesEntry {
                tag: r.tag_name.clone(),
                version: r.tag_name.trim_start_matches('v').to_string(),
                notes: notes.to_string(),
            })
        })
        .collect();
    NotesCache {
        repo: repo.to_string(),
        latest_tag: published().next().map(|r| r.tag_name.clone()).unwrap_or_default(),
        entries,
        partial,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::downloader::fake::Fake;

    #[test]
    fn notes_history_keeps_a_future_schema_release() {
        use crate::manifest::MAX_SCHEMA;
        let settings = Settings::default();
        let future = Fake::new(
            "v9.9.9",
            &serde_json::json!({
                "schema": MAX_SCHEMA + 1,
                "version": "9.9.9",
                "notes": "### Requires a newer launcher",
                "files": []
            })
            .to_string(),
            vec![],
        );
        let cache = fetch_notes_history(&settings, &future, &[]).unwrap();
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.entries[0].version, "9.9.9");
        assert!(cache.entries[0].notes.contains("newer launcher"));

        let garbage = Fake::new("v1.0.0", r#"{ "version": 42 }"#, vec![]);
        assert!(fetch_notes_history(&settings, &garbage, &[]).unwrap().entries.is_empty());
    }

    #[test]
    fn a_prerelease_is_not_history() {
        let settings = Settings::default();
        let json = serde_json::json!({ "version": "9.9.9", "notes": "### Nope", "files": [] })
            .to_string();
        assert_eq!(
            fetch_notes_history(&settings, &Fake::new("v9.9.9", &json, vec![]), &[])
                .unwrap()
                .entries
                .len(),
            1
        );
        let cache =
            fetch_notes_history(&settings, &Fake::new("v9.9.9", &json, vec![]).prerelease(), &[])
                .unwrap();
        assert!(cache.entries.is_empty(), "a prerelease has no place in the history");
        assert_eq!(cache.latest_tag, "", "nor may it date the cache");
    }

    fn launcher_rel(tag: &str, body: Option<&str>) -> Release {
        Release {
            tag_name: tag.into(),
            body: body.map(str::to_string),
            draft: false,
            prerelease: false,
            assets: vec![],
        }
    }

    #[test]
    fn launcher_history_reads_release_bodies() {
        let rels = vec![
            launcher_rel("v1.3.0", Some("#### Added\n- two pages")),
            launcher_rel("v1.2.9", Some("   \n  ")),
            launcher_rel("v1.2.8", None),
            launcher_rel("1.2.7", Some("plain")),
        ];
        let c = launcher_notes_history("o/r", &rels, false);

        assert_eq!(c.repo, "o/r");
        let got: Vec<(&str, &str)> =
            c.entries.iter().map(|e| (e.tag.as_str(), e.version.as_str())).collect();
        assert_eq!(got, [("v1.3.0", "1.3.0"), ("1.2.7", "1.2.7")]);
        assert_eq!(c.entries[0].notes, "#### Added\n- two pages");
        assert_eq!(c.latest_tag, "v1.3.0");

        assert_eq!(launcher_notes_history("o/r", &[], false).latest_tag, "");
    }

    #[test]
    fn launcher_history_skips_drafts_and_prereleases() {
        let mut draft = launcher_rel("v2.0.0", Some("unpublished"));
        draft.draft = true;
        let mut pre = launcher_rel("v1.9.0-rc1", Some("not for everyone"));
        pre.prerelease = true;
        let rels = vec![draft, pre, launcher_rel("v1.8.0", Some("shipped"))];

        let c = launcher_notes_history("o/r", &rels, false);
        assert_eq!(c.entries.len(), 1);
        assert_eq!(c.entries[0].tag, "v1.8.0");
        assert_eq!(c.latest_tag, "v1.8.0");
    }

    #[test]
    fn a_history_from_a_source_with_no_release_index_is_never_the_archive() {
        struct NoIndex(Fake);
        impl Downloader for NoIndex {
            fn content_addressed(&self) -> bool {
                true
            }
            fn fetch_release(&self, r: &str, t: Option<&str>) -> Result<Release> {
                self.0.fetch_release(r, t)
            }
            fn fetch_releases(&self, r: &str) -> Result<Vec<Release>> {
                self.0.fetch_releases(r)
            }
            fn download(&self, a: &crate::downloader::Asset) -> Result<Vec<u8>> {
                self.0.download(a)
            }
            fn download_to(
                &self,
                a: &crate::downloader::Asset,
                d: &std::path::Path,
                r: u64,
                p: crate::downloader::ChunkProgress,
            ) -> Result<(u64, String)> {
                self.0.download_to(a, d, r, p)
            }
        }

        let settings = Settings::default();
        let json =
            serde_json::json!({ "version": "9.9.9", "notes": "### One", "files": [] }).to_string();
        let indexed = Fake::new("v9.9.9", &json, vec![]);
        let complete = fetch_notes_history(&settings, &indexed, &[]).unwrap();
        assert!(!complete.partial, "a release index yields the archive it lists");
        assert!(complete.serves(&settings.source_repo, Some("v9.9.9")));

        let partial = fetch_notes_history(&settings, &NoIndex(indexed), &[]).unwrap();
        assert_eq!(partial.entries.len(), 1, "one release is all there is to have");
        assert!(partial.partial);
        assert!(
            !partial.serves(&settings.source_repo, Some("v9.9.9")),
            "…and it must not answer for the archive, however current its tag is"
        );
        assert!(!partial.serves(&settings.source_repo, None), "not even unkeyed");

        assert!(launcher_notes_history("o/r", &[], true).partial);
        assert!(!launcher_notes_history("o/r", &[], false).partial);
    }

    #[test]
    fn the_two_histories_cache_to_different_files() {
        assert_ne!(NOTES_FILE_SHIM, NOTES_FILE_LAUNCHER);
        let (shim, launcher) =
            (notes_cache_path(NOTES_FILE_SHIM), notes_cache_path(NOTES_FILE_LAUNCHER));
        assert_ne!(shim, launcher);
        assert_eq!(shim.is_some(), launcher.is_some());
        if let (Some(s), Some(l)) = (shim, launcher) {
            assert_eq!(s.parent(), l.parent());
            assert_eq!(s.file_name().unwrap(), NOTES_FILE_SHIM);
            assert_eq!(l.file_name().unwrap(), NOTES_FILE_LAUNCHER);
        }
    }

    #[test]
    fn the_notes_history_still_reads_unsigned_releases() {
        let doc = concat!(
            "{\"schema\":2,\"version\":\"1.2.0\",",
            "\"notes\":\"### Fixed\\n- an old bug\",\"files\":[]}"
        );
        let dl = Fake::new("v1.2.0", doc, vec![]).unsigned();
        let settings = Settings::default();

        let hist =
            fetch_notes_history(&settings, &dl, &[]).expect("history must not require signatures");
        assert_eq!(hist.entries.len(), 1, "an unsigned release must still appear in the history");
        assert_eq!(hist.entries[0].version, "1.2.0");
        assert!(hist.entries[0].notes.contains("an old bug"));

        let rel = dl.fetch_release("r", None).unwrap();
        assert!(
            super::super::fetch::manifest_of(&settings, &dl, &rel, trust::Payload::Mod).is_err(),
            "an unsigned release must not be installable"
        );
    }
}
