use anyhow::{anyhow, Context, Result};
use std::collections::HashSet;

#[cfg(test)]
use super::plan::evaluate;
#[cfg(test)]
use super::types::CheckResult;
use super::types::MANIFEST_ASSET;
use crate::config::Settings;
use crate::downloader::{Downloader, Release};
use crate::manifest::Manifest;
use crate::trust::{self, Payload};

pub fn manifest_of(
    settings: &Settings,
    dl: &dyn Downloader,
    release: &Release,
    payload: Payload,
) -> Result<Manifest> {
    let sig_name = format!("{MANIFEST_ASSET}{}", trust::SIG_SUFFIX);
    let manifest_asset = release
        .asset(MANIFEST_ASSET)
        .with_context(|| format!("the release has no {MANIFEST_ASSET} asset"))?;
    let sig_asset = release
        .asset(&sig_name)
        .ok_or_else(|| anyhow!(trust::TrustError::Unsigned(MANIFEST_ASSET.to_string())))?;

    let bytes = dl
        .download_limited(manifest_asset, trust::MAX_DOC_BYTES)
        .with_context(|| format!("downloading {MANIFEST_ASSET}"))?;
    let sig = dl
        .download_limited(sig_asset, trust::MAX_SIG_BYTES)
        .with_context(|| format!("downloading {sig_name}"))?;
    let sig = String::from_utf8(sig)
        .map_err(|_| anyhow!(crate::minisig::SigError::Malformed("not UTF-8")))?;
    let _key = trust::verify(&bytes, &sig)
        .map_err(anyhow::Error::new)
        .with_context(|| format!("verifying {MANIFEST_ASSET}"))?;

    let manifest = Manifest::parse(&bytes)?;
    trust::accept(payload, &manifest, settings.serial_floor(payload)).map_err(anyhow::Error::new)?;
    Ok(manifest)
}

pub fn ratchet_installed(settings: &Settings, payload: Payload, manifest: &Manifest) {
    if let Some(serial) = manifest.serial {
        ratchet(settings, payload, serial);
    }
}

fn ratchet(settings: &Settings, payload: Payload, serial: u64) {
    #[cfg(not(test))]
    if settings.serial_is_newer(payload, serial) {
        let _ = Settings::update(|s| {
            s.advance_serial(payload, serial);
        });
    }
    #[cfg(test)]
    let _ = (settings, payload, serial);
}

pub fn merged_game_release(dl: &dyn Downloader, repo: &str, mut main: Release) -> Result<Release> {
    let all = dl.fetch_releases(repo).context("listing the game repo's asset shards")?;
    let mut have: HashSet<String> = main.assets.iter().map(|a| a.name.clone()).collect();
    for r in all {
        if r.tag_name == main.tag_name {
            continue;
        }
        for a in r.assets {
            if have.insert(a.name.clone()) {
                main.assets.push(a);
            }
        }
    }
    Ok(main)
}

#[cfg(test)]
pub fn check(settings: &Settings, dl: &dyn Downloader, release: &Release) -> Result<CheckResult> {
    let manifest = manifest_of(settings, dl, release, Payload::Mod)?;
    evaluate(settings, &release.tag_name, &manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::downloader::fake::Fake;
    use std::path::Path;

    #[test]
    fn a_manifest_schema_this_build_cannot_read_is_refused_as_such() {
        use crate::manifest::{UnsupportedSchema, MAX_SCHEMA};
        let settings = Settings::default();
        let future = MAX_SCHEMA + 1;
        let too_new = Fake::new(
            "v9.9.9",
            &format!(r#"{{ "schema": {future}, "version": "9.9.9", "files": [] }}"#),
            vec![],
        );
        let rel = |d: &Fake| d.fetch_release("r", None).unwrap();
        let err = check(&settings, &too_new, &rel(&too_new)).unwrap_err();
        let refused = err
            .chain()
            .find_map(|c| c.downcast_ref::<UnsupportedSchema>())
            .expect("refused for the schema, not as a parse error");
        assert_eq!(refused.found, future);

        let ok = Fake::new("v1.0.0", r#"{ "schema": 2, "version": "1.0.0", "files": [] }"#, vec![]);
        assert!(check(&settings, &ok, &rel(&ok)).is_ok());
        let legacy = Fake::new("v1.0.0", r#"{ "version": "1.0.0", "files": [] }"#, vec![]);
        assert!(check(&settings, &legacy, &rel(&legacy)).is_ok());
    }

    #[test]
    fn an_unverifiable_manifest_is_refused_as_notfound() {
        use crate::minisig::SigError;
        use crate::trust::TrustError;
        let settings = Settings::default();
        let doc = r#"{"schema":2,"version":"1.0.0","files":[]}"#;
        let refusal = |dl: &dyn Downloader| -> String {
            let release = dl.fetch_release("r", None).unwrap();
            let e = manifest_of(&settings, dl, &release, Payload::Mod).unwrap_err();
            assert!(
                e.chain().any(|c| c.downcast_ref::<TrustError>().is_some()
                    || c.downcast_ref::<SigError>().is_some()),
                "must carry a typed trust failure so the shell can classify it: {e:#}"
            );
            assert_eq!(crate::views::CmdError::from(e).kind, "notFound");
            String::new()
        };

        refusal(&Fake::new("v1.0.0", doc, vec![]).unsigned());
        let mut edited = Fake::new("v1.0.0", doc, vec![]);
        let tampered = String::from_utf8(edited.assets["manifest.json"].clone())
            .unwrap()
            .replace("1.0.0", "9.9.9");
        edited.assets.insert("manifest.json".into(), tampered.into_bytes());
        refusal(&edited);
        let mut junk = Fake::new("v1.0.0", doc, vec![]);
        junk.assets.insert("manifest.json.minisig".into(), b"nonsense".to_vec());
        refusal(&junk);
    }

    #[test]
    fn a_manifest_for_another_payload_is_refused() {
        let settings = Settings::default();
        let dl = Fake::new("v1.0.0", r#"{"schema":2,"version":"1.0.0","files":[]}"#, vec![]);
        let release = dl.fetch_release("r", None).unwrap();
        assert!(manifest_of(&settings, &dl, &release, Payload::Mod).is_ok());
        let e = manifest_of(&settings, &dl, &release, Payload::Game).unwrap_err();
        assert!(format!("{e:#}").contains("\"game\" was asked for"), "got: {e:#}");
    }

    #[test]
    fn a_serial_below_the_floor_is_refused() {
        let doc = r#"{"schema":2,"version":"1.0.0","files":[]}"#;
        let base: u64 = 100;
        let dl = Fake::new("v1.0.0", doc, vec![]).serial(base + 5);
        let release = dl.fetch_release("r", None).unwrap();
        let at = |seen: u64| {
            let mut s = Settings::default();
            s.max_serial_seen.insert("mod".into(), seen);
            manifest_of(&s, &dl, &release, Payload::Mod)
        };
        assert!(at(base + 4).is_ok(), "newer than what we have seen");
        assert!(at(base + 5).is_ok(), "the same release, checked again — the common case");
        let e = at(base + 6).unwrap_err();
        assert!(format!("{e:#}").contains(&format!("older than {}", base + 6)), "got: {e:#}");

        let dl = Fake::new("v1.0.0", doc, vec![]).without("serial");
        let e = manifest_of(&Settings::default(), &dl, &dl.fetch_release("r", None).unwrap(), Payload::Mod)
            .unwrap_err();
        assert!(format!("{e:#}").contains("no serial"), "got: {e:#}");
    }

    #[test]
    fn the_floor_is_this_machines_history_and_nothing_else() {
        let mut s = Settings::default();
        assert_eq!(s.serial_floor(Payload::Mod), 0);
        s.max_serial_seen.insert("mod".into(), 12);
        assert_eq!(s.serial_floor(Payload::Mod), 12);
        assert_eq!(
            s.serial_floor(Payload::Game),
            0,
            "one payload's history says nothing about another's"
        );
    }

    #[test]
    fn a_document_over_the_cap_is_refused() {
        let big = vec![b'x'; 1024];
        let dl = Fake::new("v1.0.0", "{}", vec![("big", &big)]);
        let release = dl.fetch_release("r", None).unwrap();
        let asset = release.asset("big").unwrap();
        assert_eq!(dl.download_limited(asset, 1024).unwrap().len(), 1024, "exactly at the cap");
        assert!(dl.download_limited(asset, 1023).is_err(), "one byte over");
    }

    #[test]
    fn manifest_of_refuses_a_manifest_over_the_real_cap() {
        let padding = "x".repeat((trust::MAX_DOC_BYTES + 1) as usize);
        let doc = format!(r#"{{"version":"1.0.0","files":[],"padding":"{padding}"}}"#);
        let dl = Fake::new("v1.0.0", &doc, vec![]);
        let release = dl.fetch_release("r", None).unwrap();
        let e = manifest_of(&Settings::default(), &dl, &release, Payload::Mod).unwrap_err();
        assert!(format!("{e:#}").contains("larger than"), "expected the size-cap refusal, got: {e:#}");
    }

    #[test]
    fn merged_game_release_folds_shards_into_the_main_release() {
        use crate::downloader::{Asset, ChunkProgress};
        struct Sharded;
        fn rel(tag: &str, names: &[&str]) -> Release {
            Release {
                tag_name: tag.into(),
                body: None,
                draft: false,
                prerelease: false,
                assets: names
                    .iter()
                    .map(|n| Asset {
                        name: (*n).into(),
                        url: String::new(),
                        browser_download_url: String::new(),
                        size: 0,
                    })
                    .collect(),
            }
        }
        impl Downloader for Sharded {
            fn fetch_release(&self, _r: &str, _t: Option<&str>) -> Result<Release> {
                Ok(rel("v1805", &["manifest.json"]))
            }
            fn fetch_releases(&self, _r: &str) -> Result<Vec<Release>> {
                Ok(vec![
                    rel("v1805", &["manifest.json"]),
                    rel("v1805-assets-1", &["a.vpk", "b.vpk"]),
                    rel("v1805-assets-2", &["c.vpk", "a.vpk"]),
                ])
            }
            fn download(&self, _a: &Asset) -> Result<Vec<u8>> {
                unreachable!()
            }
            fn download_to(&self, _a: &Asset, _d: &Path, _r: u64, _p: ChunkProgress) -> Result<(u64, String)> {
                unreachable!()
            }
        }

        let dl = Sharded;
        let main = dl.fetch_release("r", None).unwrap();
        let merged = merged_game_release(&dl, "r", main).unwrap();
        let mut names: Vec<&str> = merged.assets.iter().map(|a| a.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["a.vpk", "b.vpk", "c.vpk", "manifest.json"]);
        assert_eq!(merged.tag_name, "v1805");
    }
}
