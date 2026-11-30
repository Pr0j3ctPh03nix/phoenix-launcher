use serde::Serialize;
use ts_rs::TS;

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub source_repo: String,
    pub game_dir: String,
    pub has_token: bool,
    pub language: Option<String>,
    pub launch_extra: String,
    pub renderer: String,
    pub animations: bool,
    pub launch_flags: Vec<LaunchFlagView>,
    #[ts(type = "Record<string, SelectionValue>")]
    pub selections: serde_json::Value,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct LaunchFlagView {
    pub id: String,
    pub args: String,
    pub enabled: bool,
}

#[derive(Serialize, Clone, TS)]
#[serde(rename_all = "camelCase")]
pub struct SourcesView {
    pub sources: Vec<SourceRowView>,
    pub measuring: bool,
    pub refresh_error: Option<String>,
}

#[derive(Serialize, Clone, TS)]
#[serde(rename_all = "camelCase")]
pub struct SourceRowView {
    pub builtin: bool,
    pub name: Option<String>,
    pub active: bool,
    pub failed: bool,
    pub measuring: bool,
    pub healthy: bool,
    #[ts(type = "number | null")]
    pub bytes_per_sec: Option<u64>,
    #[ts(type = "number | null")]
    pub latency_ms: Option<u64>,
    pub tag: Option<String>,
    pub range_ok: bool,
    #[ts(type = "number | null")]
    pub measured_at: Option<u64>,
    pub error: Option<String>,
}

impl SourcesView {
    pub fn of(snap: crate::source::Snapshot) -> Self {
        Self {
            measuring: !snap.measuring.is_empty(),
            refresh_error: snap.refresh_error,
            sources: snap
                .sources
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let m = s.measured.as_ref();
                    SourceRowView {
                        active: i == snap.active,
                        failed: snap.failed.contains(&s.url),
                        measuring: snap.measuring.contains(&s.url),
                        healthy: m.is_some_and(crate::config::Measured::healthy),
                        bytes_per_sec: m.and_then(|m| m.bytes_per_sec),
                        latency_ms: m.and_then(|m| m.latency_ms),
                        tag: m.and_then(|m| m.tag.clone()),
                        range_ok: m.is_some_and(|m| m.range_ok),
                        measured_at: m.map(|m| m.at),
                        error: m.and_then(|m| m.error.clone()),
                        builtin: s.is_github(),
                        name: s.name.clone(),
                    }
                })
                .collect(),
        }
    }
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct NotesEntryView {
    pub tag: String,
    pub version: String,
    pub notes: String,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct LauncherUpdateView {
    pub tag: String,
    pub version: String,
    pub current: String,
    pub notes: Option<String>,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct LauncherInfoView {
    pub version: String,
    pub just_updated: bool,
}

#[derive(Serialize, Clone, TS)]
#[serde(rename_all = "camelCase")]
pub struct LauncherProgress {
    #[ts(type = "number")]
    pub bytes_done: u64,
    #[ts(type = "number | null")]
    pub bytes_total: Option<u64>,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AutoexecView {
    pub content: String,
    pub lossy: bool,
    pub pinned: Vec<&'static str>,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CandidateView {
    pub path: String,
    pub client_version: Option<String>,
    pub usable: bool,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct GameDirStatus {
    pub dir: String,
    pub configured: bool,
    pub client_version: Option<String>,
    pub usable: bool,
    pub missing: bool,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct OpProgressView {
    pub op: &'static str,
    pub phase: &'static str,
    #[ts(type = "number")]
    pub current: u64,
    #[ts(type = "number")]
    pub total: u64,
    pub item: Option<String>,
    #[ts(type = "number | null")]
    pub bytes_done: Option<u64>,
    #[ts(type = "number | null")]
    pub bytes_total: Option<u64>,
    pub done: bool,
}

impl From<crate::engine::OpProgress> for OpProgressView {
    fn from(p: crate::engine::OpProgress) -> Self {
        Self {
            op: p.op,
            phase: p.phase,
            current: p.current,
            total: p.total,
            item: p.item,
            bytes_done: p.bytes_done,
            bytes_total: p.bytes_total,
            done: p.done,
        }
    }
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AutofindProgressView {
    #[ts(type = "number")]
    pub scanned: u64,
    pub current: String,
    #[ts(type = "number")]
    pub found: usize,
}

#[cfg(test)]
mod source_view_tests {
    use super::*;
    use crate::config::{Measured, Source};
    use crate::source::Snapshot;

    #[test]
    fn the_status_view_is_the_registry_and_nothing_else() {
        let healthy = Measured {
            bytes_per_sec: Some(5_000_000),
            latency_ms: Some(12),
            tag: Some("v1.4.2".into()),
            range_ok: true,
            ..Measured::blank(1_700_000_000)
        };
        let snap = Snapshot {
            sources: vec![
                Source {
                    url: Some("https://fast".into()),
                    name: Some("phx-fi-1".into()),
                    measured: Some(healthy),
                },
                Source::default(),
                Source {
                    url: Some("https://dead".into()),
                    name: None,
                    measured: Some(Measured::failed(9, "down")),
                },
            ],
            active: 1,
            failed: [Some("https://dead".to_string())].into_iter().collect(),
            measuring: [Some("https://fast".to_string())].into_iter().collect(),
            refresh_error: Some("the registry was unreachable".into()),
        };
        let v = SourcesView::of(snap);

        let names: Vec<(bool, Option<&str>)> =
            v.sources.iter().map(|r| (r.builtin, r.name.as_deref())).collect();
        assert_eq!(names, [(false, Some("phx-fi-1")), (true, None), (false, None)]);

        let wire = serde_json::to_string(&v.sources).expect("the rows serialize");
        assert!(!wire.contains("://"), "an address reached the webview: {wire}");

        assert!(v.sources[1].active, "`active` is an INDEX into that same list, not a re-resolution");
        assert!(!v.sources[0].active && !v.sources[2].active);
        assert!(v.sources[2].failed && !v.sources[0].failed);
        assert!(v.sources[0].measuring && !v.sources[2].measuring);
        assert!(v.measuring, "any source in flight makes the report say so");

        assert!(v.sources[0].healthy && !v.sources[2].healthy);
        assert_eq!(v.sources[0].bytes_per_sec, Some(5_000_000));
        assert_eq!(v.sources[0].latency_ms, Some(12));
        assert_eq!(v.sources[0].tag.as_deref(), Some("v1.4.2"));
        assert!(v.sources[0].range_ok);
        assert_eq!(v.sources[0].measured_at, Some(1_700_000_000));
        assert_eq!(v.sources[2].error.as_deref(), Some("down"));
        assert_eq!(v.sources[1].measured_at, None, "never measured is null, not zero");
        assert_eq!(v.refresh_error.as_deref(), Some("the registry was unreachable"));
    }
}
