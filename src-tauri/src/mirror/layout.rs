use std::time::Duration;

use anyhow::Result;

use crate::transport::{make_agent, FetchError};

pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const IO_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn doc_url(base: &str, payload: &str, name: &str) -> String {
    format!("{}/{payload}/{name}", base.trim_end_matches('/'))
}

pub(super) fn root_url(base: &str, name: &str) -> String {
    format!("{}/{name}", base.trim_end_matches('/'))
}

pub(super) fn blob_url(base: &str, payload: &str, sha256: &str) -> String {
    format!("{}/{payload}/blobs/{sha256}", base.trim_end_matches('/'))
}

pub(super) fn is_content_hash(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn tag_of(version: &str) -> String {
    format!("v{version}")
}

pub(super) fn probe_agent() -> ureq::Agent {
    make_agent(CONNECT_TIMEOUT, IO_TIMEOUT, 1, false)
}

pub(super) fn short_fetch(e: FetchError) -> String {
    match e {
        FetchError::Http(inner) => short(*inner),
        other => other.to_string(),
    }
}

pub(super) fn short(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("HTTP {code}"),
        ureq::Error::Transport(t) => t.kind().to_string(),
    }
}

pub(super) fn sig_name(asset: &str) -> String {
    format!("{asset}{}", crate::trust::SIG_SUFFIX)
}

pub(super) fn sig_text(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes)
        .map_err(|_| anyhow::Error::new(crate::minisig::SigError::Malformed("not UTF-8")))
}
