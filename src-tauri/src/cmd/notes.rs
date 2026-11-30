//! The "What's new" version-history commands — one per repo the user sees releases from.
//!
//! Two histories, because they are two products on two version lines: the Phoenix client (notes
//! carried inside each dist release's manifest.json) and the launcher itself (notes carried as
//! each GitHub release's description). They are fetched, cached and expired independently; the
//! frontend shows them as two pages.

use std::sync::{Arc, Mutex};

use crate::cmd::{lock, AppState};
use crate::config::Settings;
use crate::engine;
use crate::source;
use crate::trust::Payload;
use crate::views::{CmdError, NotesEntryView};

/// The full "What's new" history (every release's notes, newest first). Cached in memory AND on
/// disk, keyed by the last checked tag — reopens are instant across app restarts; a new release
/// triggers an incremental rebuild (only unseen tags download a manifest).
#[tauri::command]
pub async fn release_notes(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<Vec<NotesEntryView>, CmdError> {
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let settings = Settings::load();
        // freshness key: the tag the last check saw for this repo
        let current_tag: Option<String> = lock(&st.manifest_cache)
            .as_ref()
            .filter(|c| c.repo == settings.source_repo)
            .map(|c| c.tag_name.clone());
        history(
            &settings.source_repo,
            &st.notes_cache,
            engine::NOTES_FILE_SHIM,
            current_tag,
            |known| {
                // `with_active_dl`, not `with_active`: this reads the release LISTING and has no
                // use for the latest release, so opening one first would be a second GitHub API
                // call before every one of these — against the same 60/hour anonymous budget the
                // update check spends.
                source::with_active_dl(&settings, &settings.source_repo, Payload::Mod, |dl| {
                    engine::fetch_notes_history(&settings, dl, known)
                })
            },
        )
    })
    .await
    .map_err(CmdError::task)?
}

/// The LAUNCHER's own history — every launcher release's description, newest first.
///
/// Costs one API call when it is cold and none at all when it is warm: `launcher_check` runs on
/// every launch and records the tag it saw, so a cached history that names the same tag is
/// provably current.
///
/// Read through the ACTIVE SOURCE like everything else, but it is a GITHUB view: these notes are
/// the release DESCRIPTIONS, and only a release index carries those. A mirror publishes none, so on
/// one this history is empty and what a user there reads about the release being offered is the
/// update banner, whose text comes out of the manifest that release signed. An archive built from
/// prose a third-party host hands over is not one the launcher will render as its own changelog.
#[tauri::command]
pub async fn launcher_notes(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<Vec<NotesEntryView>, CmdError> {
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let settings = Settings::load();
        let repo = settings.launcher_repo().to_string();
        let current_tag = lock(&st.launcher_tag).clone();
        history(
            &repo,
            &st.launcher_notes_cache,
            engine::NOTES_FILE_LAUNCHER,
            current_tag,
            |_known| {
                // `known` is ignored on purpose: there is no per-release download to skip on
                // GitHub — one listing carries every body, so a rebuild is always whole and always
                // cheap.
                source::with_active_dl(&settings, &repo, Payload::Launcher, |dl| {
                    let releases = dl.fetch_releases(&repo)?;
                    Ok(engine::launcher_notes_history(&repo, &releases, dl.content_addressed()))
                })
            },
        )
    })
    .await
    .map_err(CmdError::task)?
}

/// The memory -> disk -> rebuild policy both histories share.
///
/// `current_tag` is the freshness key: the newest tag the corresponding check saw. `None` means
/// accept any cached history for this repo — the UI only opens these views after a check anyway,
/// and a history is worth more than a round trip proving it is still the same one. A cache for
/// the SAME repo that is merely stale is not thrown away either: it is handed to `rebuild` as the
/// known entries, so only what is genuinely new can cost anything.
fn history(
    repo: &str,
    slot: &Mutex<Option<engine::NotesCache>>,
    file: &str,
    current_tag: Option<String>,
    rebuild: impl FnOnce(&[engine::NotesEntry]) -> anyhow::Result<engine::NotesCache>,
) -> Result<Vec<NotesEntryView>, CmdError> {
    let to_views = |entries: &[engine::NotesEntry]| {
        entries
            .iter()
            .map(|e| NotesEntryView {
                tag: e.tag.clone(),
                version: e.version.clone(),
                notes: e.notes.clone(),
            })
            .collect::<Vec<_>>()
    };
    // The rule lives on the cache (`NotesCache::serves`), including the part this command must not
    // get wrong: a PARTIAL history — one release's notes, from a source with no release index —
    // never answers, whatever tag it names. Its entries are real, so it still seeds the rebuild
    // below as `known`.
    let fresh = |c: &engine::NotesCache| c.serves(repo, current_tag.as_deref());
    let mut known: Vec<engine::NotesEntry> = Vec::new();
    let mut mem_partial = false;
    {
        let guard = lock(slot);
        if let Some(c) = guard.as_ref() {
            if fresh(c) {
                return Ok(to_views(&c.entries));
            }
            if c.repo == repo {
                mem_partial = c.partial;
                known = c.entries.clone();
            }
        }
    }
    if known.is_empty() || mem_partial {
        if let Some(c) = engine::NotesCache::load(file) {
            if fresh(&c) {
                let views = to_views(&c.entries);
                *lock(slot) = Some(c);
                return Ok(views);
            }
            if c.repo == repo {
                if known.is_empty() {
                    known = c.entries;
                } else {
                    let seen: std::collections::HashSet<String> =
                        known.iter().map(|e| e.tag.clone()).collect();
                    for e in c.entries {
                        if !seen.contains(&e.tag) {
                            known.push(e);
                        }
                    }
                }
            }
        }
    }
    let mut cache = rebuild(&known).map_err(CmdError::from)?;
    // key the cache to the checked tag, not the release list's first item — those differ when the
    // newest release is a prerelease (both checks follow /releases/latest, the history follows
    // /releases), and a mismatch would refetch on every open
    if let Some(t) = current_tag {
        cache.latest_tag = t;
    }
    // `save` itself refuses a partial history — the other half of the rule, and the half that
    // stops one outliving the process that built it.
    cache.save(file);
    let views = to_views(&cache.entries);
    *lock(slot) = Some(cache);
    Ok(views)
}
