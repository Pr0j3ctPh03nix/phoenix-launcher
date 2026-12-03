use serde::Serialize;
use ts_rs::TS;

use crate::downloader::NetKind;
use crate::engine::{Cancelled, GameRunning};
use crate::manifest::{UnsupportedCodec, UnsupportedSchema};
use crate::minisig::SigError;
use crate::trust::TrustError;

#[derive(Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CmdError {
    pub kind: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub schema: Option<SchemaMismatch>,
}

#[derive(Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SchemaMismatch {
    pub found: u32,
    pub supported: u32,
}

fn wire_kind(e: &anyhow::Error) -> &'static str {
    for c in e.chain() {
        if let Some(n) = c.downcast_ref::<NetKind>() {
            return match n {
                NetKind::Transport => "network",
                NetKind::Status(401 | 403) => "auth",
                NetKind::Status(404) => "notFound",
                NetKind::Status(_) => "network",
            };
        }
        if c.downcast_ref::<UnsupportedSchema>().is_some()
            || c.downcast_ref::<UnsupportedCodec>().is_some()
        {
            return "tooOld";
        }
        if c.downcast_ref::<TrustError>().is_some() || c.downcast_ref::<SigError>().is_some() {
            return "notFound";
        }
        if c.downcast_ref::<GameRunning>().is_some() {
            return "gameRunning";
        }
        if c.downcast_ref::<crate::install::UnusablePath>().is_some() {
            return "badPath";
        }
        if c.downcast_ref::<crate::launch::RestrictedProcess>().is_some() {
            return "restrictedEnv";
        }
        if c.downcast_ref::<Cancelled>().is_some() {
            return "cancelled";
        }
        if c.downcast_ref::<std::io::Error>().is_some() {
            return "io";
        }
    }
    "internal"
}

impl CmdError {
    pub fn restart_failed(message: String) -> Self {
        Self { kind: "restartFailed".to_string(), message, schema: None }
    }

    pub fn task(e: impl std::fmt::Display) -> Self {
        Self::from(format!("background task failed: {e}"))
    }
}

impl From<anyhow::Error> for CmdError {
    fn from(e: anyhow::Error) -> Self {
        let schema = e.chain().find_map(|c| {
            c.downcast_ref::<UnsupportedSchema>()
                .map(|u| SchemaMismatch { found: u.found, supported: u.supported })
        });
        Self { kind: wire_kind(&e).to_string(), message: format!("{e:#}"), schema }
    }
}

impl From<String> for CmdError {
    fn from(message: String) -> Self {
        Self { kind: "internal".to_string(), message, schema: None }
    }
}

impl From<&str> for CmdError {
    fn from(message: &str) -> Self {
        Self::from(message.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unreadable_release_reports_both_format_numbers_as_data() {
        let e: CmdError = anyhow::Error::new(UnsupportedSchema { found: 4, supported: 3 })
            .context("reading manifest.json")
            .into();
        assert_eq!(e.kind, "tooOld");
        let s = e.schema.expect("tooOld must carry the numbers the UI interpolates");
        assert_eq!((s.found, s.supported), (4, 3));

        let other: CmdError = anyhow::Error::msg("disk on fire").into();
        assert!(other.schema.is_none());

        let restricted: CmdError = anyhow::Error::new(crate::launch::RestrictedProcess).into();
        assert_eq!(restricted.kind, "restrictedEnv");
    }
}
