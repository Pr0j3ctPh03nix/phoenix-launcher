use anyhow::{Context, Result};
use serde::Deserialize;

use crate::config::normalize_mirror_url;
use crate::trust::{self, Payload};

const FORMAT: u64 = 1;

#[derive(Deserialize)]
struct Document {
    format: u64,
    #[serde(default)]
    payload_id: Option<String>,
    #[serde(default)]
    serial: Option<u64>,
    mirrors: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    base_url: String,
    name: String,
    country: String,
    payloads: Vec<String>,
}

#[derive(Debug)]
pub(super) struct Host {
    pub(super) url: String,
    pub(super) name: String,
}

#[derive(Debug)]
pub(super) struct SignedList {
    hosts: Vec<Host>,
    serial: u64,
}

impl SignedList {
    pub(super) fn hosts(&self) -> &[Host] {
        &self.hosts
    }

    pub(super) fn serial(&self) -> u64 {
        self.serial
    }
}

pub(super) fn verify(doc: &[u8], sig: &str, floor: u64) -> Result<SignedList> {
    trust::verify(doc, sig).map_err(anyhow::Error::new).context("verifying the mirror list")?;
    let parsed: Document =
        serde_json::from_slice(doc).context("the mirror list is not readable")?;
    if parsed.format != FORMAT {
        anyhow::bail!(
            "the mirror list is format {}, and this launcher reads format {FORMAT}",
            parsed.format
        );
    }
    let serial =
        trust::accept_ident(Payload::Mirrors, parsed.payload_id.as_deref(), parsed.serial, floor)
            .map_err(anyhow::Error::new)?;
    if serial == 0 {
        anyhow::bail!(
            "the mirror list carries serial 0, which no client can order a later list against"
        );
    }

    let mut hosts = Vec::with_capacity(parsed.mirrors.len());
    for m in &parsed.mirrors {
        if m.name.is_empty()
            || m.country.is_empty()
            || m.payloads.is_empty()
            || m.payloads.iter().any(String::is_empty)
        {
            anyhow::bail!("the mirror list carries an entry with an empty field: {:?}", m.name);
        }
        if normalize_mirror_url(&m.base_url).as_deref() != Some(m.base_url.as_str()) {
            anyhow::bail!(
                "the mirror list carries a base_url that is not canonical: {:?}",
                m.base_url
            );
        }
        hosts.push(Host { url: m.base_url.clone(), name: m.name.clone() });
    }
    Ok(SignedList { hosts, serial })
}
