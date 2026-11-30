use anyhow::{bail, Context, Result};

use crate::config::Settings;
use crate::downloader::{Asset, Downloader, Release};
use crate::engine::{self, version_lt};
use crate::manifest::{FileEntry, Manifest};
use crate::source;
use crate::trust::Payload;

pub(super) const EXE_ASSET: &str = "phoenix-launcher.exe";
pub(super) const SHA_ASSET: &str = "phoenix-launcher.exe.sha256";

pub struct Available {
    pub tag: String,
    pub version: String,
    pub current: String,
    pub notes: Option<String>,
    pub manifest: Option<Manifest>,
}

pub fn is_untrustworthy(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<crate::trust::TrustError>().is_some()
            || c.downcast_ref::<crate::minisig::SigError>().is_some()
    })
}

pub fn available(
    settings: &Settings,
    dl: &dyn Downloader,
    release: &Release,
) -> Result<Option<Available>> {
    let current = env!("CARGO_PKG_VERSION");
    let signed = signed_manifest(settings, dl, release)?;
    let version = match &signed {
        Some(m) => m.version.clone(),
        None => release.tag_name.trim_start_matches('v').to_string(),
    };
    if !version_lt(current, &version) {
        return Ok(None);
    }
    Ok(Some(Available {
        tag: release.tag_name.clone(),
        version,
        current: current.to_string(),
        notes: signed
            .as_ref()
            .and_then(|m| m.notes.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        manifest: signed,
    }))
}

pub(super) fn signed_manifest(
    settings: &Settings,
    dl: &dyn Downloader,
    release: &Release,
) -> Result<Option<Manifest>> {
    match release.asset(engine::MANIFEST_ASSET) {
        Some(_) => Ok(Some(engine::manifest_of(settings, dl, release, Payload::Launcher)?)),
        None => Ok(None),
    }
}

pub(super) struct Target {
    pub(super) asset: Asset,
    pub(super) sha256: String,
    pub(super) size: Option<u64>,
}

pub(super) fn resolve(
    dl: &dyn Downloader,
    release: &Release,
    manifest: Option<&Manifest>,
) -> Result<Target> {
    let Some(manifest) = manifest else {
        let asset = exe_asset(release)?.clone();
        let sha256 = legacy_sha(dl, release, &asset.name)?;
        return Ok(Target { asset, sha256, size: None });
    };
    let (entry, name) = exe_entry(manifest, &release.tag_name)?;
    let asset = source::asset_for(dl, release, name, &entry.sha256, entry.size)
        .with_context(|| format!("release {} publishes no asset named {name}", release.tag_name))?;
    Ok(Target { asset, sha256: entry.sha256.clone(), size: Some(entry.size) })
}

enum PickError {
    None,
    Ambiguous,
}

fn pick_exe<'a, T>(
    items: &'a [T],
    name_of: impl Fn(&'a T) -> Option<&'a str>,
) -> std::result::Result<(&'a T, &'a str), PickError> {
    let named = || items.iter().filter_map(|item| name_of(item).map(|n| (item, n)));
    if let Some(found) = named().find(|(_, n)| *n == EXE_ASSET) {
        return Ok(found);
    }
    let mut exes = named().filter(|(_, n)| n.to_ascii_lowercase().ends_with(".exe"));
    let first = exes.next().ok_or(PickError::None)?;
    if exes.next().is_some() {
        return Err(PickError::Ambiguous);
    }
    Ok(first)
}

fn exe_entry<'m>(manifest: &'m Manifest, tag: &str) -> Result<(&'m FileEntry, &'m str)> {
    pick_exe(&manifest.files, |f| f.name.as_deref()).map_err(|e| match e {
        PickError::None => {
            anyhow::anyhow!("the signed manifest of {tag} does not name a launcher executable")
        }
        PickError::Ambiguous => anyhow::anyhow!(
            "the signed manifest of {tag} names several .exe entries and none is {EXE_ASSET}"
        ),
    })
}

fn exe_asset(release: &Release) -> Result<&Asset> {
    pick_exe(&release.assets, |a| Some(a.name.as_str()))
        .map(|(a, _)| a)
        .map_err(|e| match e {
            PickError::None => anyhow::anyhow!("the launcher release has no .exe asset"),
            PickError::Ambiguous => anyhow::anyhow!(
                "the launcher release has several .exe assets and none named {EXE_ASSET}"
            ),
        })
}

fn legacy_sha(dl: &dyn Downloader, release: &Release, exe_name: &str) -> Result<String> {
    let sidecar = format!("{exe_name}.sha256");
    let asset = release.asset(&sidecar).or_else(|| release.asset(SHA_ASSET)).with_context(|| {
        format!(
            "release {} publishes no {sidecar} — refusing to install an unverified launcher",
            release.tag_name
        )
    })?;
    let bytes = dl
        .download_limited(asset, crate::trust::MAX_SIG_BYTES)
        .context("downloading the launcher checksum")?;
    let text = String::from_utf8(bytes).context("the launcher checksum file is not valid UTF-8")?;
    let hex = text.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("malformed checksum in {SHA_ASSET}");
    }
    Ok(hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, assets: &[&str], body: Option<&str>) -> Release {
        Release {
            tag_name: tag.to_string(),
            body: body.map(str::to_string),
            draft: false,
            prerelease: false,
            assets: assets
                .iter()
                .map(|n| Asset {
                    name: n.to_string(),
                    url: String::new(),
                    browser_download_url: String::new(),
                    size: 0,
                })
                .collect(),
        }
    }

    fn offered(tag: &str, body: Option<&str>) -> Option<Available> {
        let dl = crate::downloader::fake::Fake::new(tag, r#"{"schema":2,"files":[]}"#, vec![]);
        available(&Settings::default(), &dl, &release(tag, &[], body)).unwrap()
    }

    #[test]
    fn only_newer_tags_are_offered() {
        let cur = env!("CARGO_PKG_VERSION");
        assert!(offered("v999.0.0", None).is_some());
        assert!(offered("v0.0.1", None).is_none());
        assert!(offered(cur, None).is_none());
        assert!(offered(&format!("v{cur}"), None).is_none());
    }

    #[test]
    fn a_new_tag_over_an_old_signed_release_is_not_an_upgrade() {
        let old = format!(
            r#"{{"schema":2,"payload_id":"launcher","version":"0.0.1",
                 "files":[{{"dest":"x","name":"x","sha256":"{}","size":1}}]}}"#,
            "aa".repeat(32)
        );
        let dl = crate::downloader::fake::Fake::new("v999.0.0", &old, vec![]);
        let rel = dl.fetch_release("r", None).unwrap();
        assert!(
            rel.asset(engine::MANIFEST_ASSET).is_some(),
            "the fake must publish a manifest or this proves nothing"
        );
        assert!(
            available(&Settings::default(), &dl, &rel).unwrap().is_none(),
            "the signed document says 0.0.1, not 999.0.0"
        );
    }

    #[test]
    fn version_strips_the_tag_prefix() {
        let a = offered("v999.1.2", None).unwrap();
        assert_eq!(a.version, "999.1.2");
        assert_eq!(a.tag, "v999.1.2");
        assert_eq!(a.current, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn the_offered_notes_come_from_the_signed_manifest() {
        let offered_with = |notes: serde_json::Value, body: Option<&str>| {
            let doc = serde_json::json!({
                "schema": 2, "payload_id": "launcher", "serial": 3, "version": "999.0.0",
                "notes": notes, "files": []
            })
            .to_string();
            let dl = crate::downloader::fake::Fake::new("v999.0.0", &doc, vec![]);
            let mut rel = dl.fetch_release("r", None).unwrap();
            rel.body = body.map(str::to_string);
            available(&Settings::default(), &dl, &rel).unwrap().expect("999.0.0 is an upgrade")
        };

        assert_eq!(
            offered_with(serde_json::json!("### Fixed\n- a thing"), None).notes.as_deref(),
            Some("### Fixed\n- a thing")
        );
        assert!(offered_with(serde_json::json!("  \n "), None).notes.is_none(), "blank is none");
        assert!(
            offered_with(serde_json::Value::Null, Some("### Click here for free hats")).notes.is_none(),
            "the release body is not where the banner's text comes from"
        );
        assert!(offered("v999.0.0", Some(" fixed stuff ")).unwrap().notes.is_none());
    }

    #[test]
    fn exe_asset_prefers_the_canonical_name() {
        let r = release("v9", &["other.exe", EXE_ASSET], None);
        assert_eq!(exe_asset(&r).unwrap().name, EXE_ASSET);
        let r = release("v9", &["renamed.exe", "notes.txt"], None);
        assert_eq!(exe_asset(&r).unwrap().name, "renamed.exe");
        assert!(exe_asset(&release("v9", &["a.exe", "b.exe"], None)).is_err());
        assert!(exe_asset(&release("v9", &["notes.txt"], None)).is_err());
    }
}
