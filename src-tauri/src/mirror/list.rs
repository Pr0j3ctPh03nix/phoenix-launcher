use anyhow::{Context, Result};

use crate::config::{normalize_mirror_url, Settings, Source};
use crate::downloader::Downloader;
use crate::github::Github;
use crate::transport::{self, read_limited, FetchError, Schemes, UA};
use crate::trust::{Payload, MIRRORS_ASSET};

use super::layout::{probe_agent, root_url, short_fetch, sig_name, sig_text};
use super::signed;

const MIRRORS_MAX_BYTES: u64 = 1 << 20;

pub const BAKED: Option<(&[u8], &str)> = include!(concat!(env!("OUT_DIR"), "/baked_mirrors.rs"));

pub struct Refresh {
    pub sources: Vec<Source>,
    pub error: Option<String>,
    serial: Option<u64>,
}

impl Refresh {
    pub fn then(self, later: Refresh) -> Refresh {
        Refresh {
            sources: later.sources,
            error: later.error,
            serial: self.serial.max(later.serial),
        }
    }

    pub fn floor(&self, settings: &Settings) -> u64 {
        settings.serial_floor(Payload::Mirrors).max(self.serial.unwrap_or(0))
    }

    pub fn persist(&self) -> Result<()> {
        let (sources, serial) = (self.sources.clone(), self.serial);
        Settings::update(move |s| {
            s.sources = sources;
            if let Some(n) = serial {
                s.advance_serial(Payload::Mirrors, n);
            }
        })
    }
}

fn apply(existing: &[Source], answer: Result<Option<signed::SignedList>>) -> Refresh {
    match answer {
        Ok(Some(list)) => Refresh {
            sources: rebuild(existing, list.hosts()),
            error: None,
            serial: Some(list.serial()),
        },
        Ok(None) => Refresh { sources: existing.to_vec(), error: None, serial: None },
        Err(e) => {
            Refresh { sources: existing.to_vec(), error: Some(format!("{e:#}")), serial: None }
        }
    }
}

pub fn unchanged(existing: &[Source]) -> Refresh {
    apply(existing, Ok(None))
}

pub fn refresh_from(
    settings: &Settings,
    existing: &[Source],
    source: &Source,
    floor: u64,
) -> Refresh {
    apply(existing, fetch_list_from(settings, source, floor))
}

pub fn bootstrap(settings: &Settings) -> Option<Refresh> {
    if settings.serial_floor(Payload::Mirrors) != 0 {
        return None;
    }
    let (doc, sig) = BAKED?;
    let applied = apply(&settings.sources, signed::verify(doc, sig, 0).map(Some));
    applied.error.is_none().then_some(applied)
}

#[cfg(test)]
pub fn accepted_at(existing: &[Source], serial: u64) -> Refresh {
    let doc = list_doc("mirrors", serial, &entry("phx-baked", "https://baked.example", r#"["mod"]"#));
    let sig = crate::trust::testing::test_sig(doc.as_bytes());
    let applied = apply(existing, signed::verify(doc.as_bytes(), &sig, 0).map(Some));
    assert!(applied.error.is_none(), "the fixture must be a document this reader accepts");
    applied
}

#[cfg(test)]
fn list_doc(payload_id: &str, serial: u64, mirrors: &str) -> String {
    format!(
        "{{\n  \"format\": 1,\n  \"payload_id\": \"{payload_id}\",\n  \"serial\": {serial},\n  \
         \"signed_at\": \"2026-09-01T11:00:00Z\",\n  \"mirrors\": [{mirrors}]\n}}\n"
    )
}

#[cfg(test)]
fn entry(name: &str, url: &str, payloads: &str) -> String {
    format!(r#"{{"base_url": "{url}", "name": "{name}", "country": "FI", "payloads": {payloads}}}"#)
}

fn rebuild(existing: &[Source], hosts: &[signed::Host]) -> Vec<Source> {
    let published: Vec<(String, &str)> = {
        let mut seen = std::collections::HashSet::new();
        hosts
            .iter()
            .filter_map(|h| normalize_mirror_url(&h.url).map(|u| (u, h.name.as_str())))
            .filter(|(u, _)| seen.insert(u.clone()))
            .collect()
    };
    let mut out: Vec<Source> = existing
        .iter()
        .filter_map(|s| match s.is_github() {
            true => Some(s.clone()),
            false => published
                .iter()
                .find(|(u, _)| Some(u.as_str()) == s.key())
                .map(|(_, name)| Source { name: Some((*name).to_string()), ..s.clone() }),
        })
        .collect();
    if !out.iter().any(Source::is_github) {
        out.insert(0, Source::default());
    }
    for (url, name) in published {
        if !out.iter().any(|s| s.key() == Some(url.as_str())) {
            out.push(Source::named(url, name));
        }
    }
    out
}

fn fetch_list_from(
    settings: &Settings,
    source: &Source,
    floor: u64,
) -> Result<Option<signed::SignedList>> {
    match source.key() {
        None => fetch_list_from_github(settings, floor),
        Some(base) => fetch_list_from_mirror(base, floor),
    }
}

fn fetch_list_from_github(settings: &Settings, floor: u64) -> Result<Option<signed::SignedList>> {
    let repo = settings.mirrors_repo();
    let gh = Github::for_repo(settings, repo);
    let release = gh
        .fetch_release(repo, None)
        .with_context(|| format!("fetching the latest {repo} release"))?;
    let Some(doc_asset) = release.asset(MIRRORS_ASSET) else { return Ok(None) };
    let sig_asset_name = sig_name(MIRRORS_ASSET);
    let sig_asset = release.asset(&sig_asset_name).ok_or_else(|| {
        anyhow::Error::new(crate::trust::TrustError::Unsigned(MIRRORS_ASSET.to_string()))
    })?;
    let doc = gh.download_limited(doc_asset, MIRRORS_MAX_BYTES)?;
    let sig = sig_text(gh.download_limited(sig_asset, crate::trust::MAX_SIG_BYTES)?)?;
    signed::verify(&doc, &sig, floor).map(Some)
}

fn fetch_list_from_mirror(base: &str, floor: u64) -> Result<Option<signed::SignedList>> {
    let agent = probe_agent();
    let get = |name: &str, max: u64| -> Result<Option<Vec<u8>>> {
        let url = root_url(base, name);
        match transport::fetch(&agent, &url, Schemes::HttpOrHttps, |req, _same_origin| {
            req.set("User-Agent", UA)
        }) {
            Ok(r) => Ok(Some(read_limited(r.into_reader(), max, "the document")?)),
            Err(FetchError::Http(inner)) if matches!(*inner, ureq::Error::Status(404, _)) => Ok(None),
            Err(e) => Err(anyhow::anyhow!("{name}: {}", short_fetch(e))),
        }
    };
    let Some(doc) = get(MIRRORS_ASSET, MIRRORS_MAX_BYTES)? else {
        anyhow::bail!("this host serves no {MIRRORS_ASSET}");
    };
    let sig = get(&sig_name(MIRRORS_ASSET), crate::trust::MAX_SIG_BYTES)?.ok_or_else(|| {
        anyhow::Error::new(crate::trust::TrustError::Unsigned(MIRRORS_ASSET.to_string()))
    })?;
    signed::verify(&doc, &sig_text(sig)?, floor).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Measured;

    const ALL: &str = r#"["mod", "launcher", "game"]"#;

    fn measured(url: &str) -> Source {
        Source {
            url: Some(url.to_string()),
            name: Some("was-called-this".to_string()),
            measured: Some(Measured { bytes_per_sec: Some(1), ..Measured::blank(1_000) }),
        }
    }

    fn host(url: &str) -> signed::Host {
        named_host(url, "phx-test")
    }

    fn named_host(url: &str, name: &str) -> signed::Host {
        signed::Host { url: url.to_string(), name: name.to_string() }
    }

    fn list_server(doc: Option<Vec<u8>>, sig: Option<String>) -> crate::test_http::TestServer {
        use crate::test_http::{Canned, TestServer};
        TestServer::start(move |_port| {
            let mut routes = std::collections::HashMap::new();
            if let Some(d) = doc {
                routes.insert("/mirrors.json", Canned::body(d));
            }
            if let Some(s) = sig {
                routes.insert("/mirrors.json.minisig", Canned::body(s.into_bytes()));
            }
            routes
        })
    }

    fn verify_signed(doc: &str, floor: u64) -> Result<signed::SignedList> {
        signed::verify(doc.as_bytes(), &crate::trust::testing::test_sig(doc.as_bytes()), floor)
    }

    #[test]
    fn rebuild_keeps_rank_and_leaves_new_mirrors_unmeasured() {
        let existing =
            vec![measured("https://fast"), Source::default(), measured("https://slow")];
        let out =
            rebuild(&existing, &[host("https://slow"), host("https://new"), host("https://fast")]);
        assert_eq!(out[0].key(), Some("https://fast"));
        assert!(out[1].is_github());
        assert_eq!(out[2].key(), Some("https://slow"));
        assert_eq!(out[3].key(), Some("https://new"));
        assert!(out[0].measured.is_some(), "a surviving host keeps what it measured");
        assert!(out[3].measured.is_none(), "and a new one has nothing yet — so a pass is due");
    }

    #[test]
    fn rebuild_removes_only_unpublished_mirrors() {
        let existing =
            vec![Source::default(), measured("https://gone"), measured("https://kept")];
        let out = rebuild(&existing, &[host("https://kept")]);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|s| s.key() != Some("https://gone")));
    }

    #[test]
    fn a_refresh_keeps_measurements_by_url() {
        let existing =
            vec![measured("https://a"), Source::default(), measured("https://dropped")];
        let out = rebuild(&existing, &[host("https://b"), host("https://a")]);

        let by_url = |u: &str| out.iter().find(|s| s.key() == Some(u)).cloned();
        assert!(by_url("https://a").unwrap().measured.is_some(), "reordered, not re-measured");
        assert!(by_url("https://b").unwrap().measured.is_none(), "newly published: no answer yet");
        assert!(by_url("https://dropped").is_none(), "unpublished hosts leave");
        assert!(out.iter().any(Source::is_github), "and the built-in source is never in the list");
    }

    #[test]
    fn rebuild_takes_the_published_name_and_keeps_merging_by_url() {
        let existing = vec![Source::default(), measured("https://a")];
        let out = rebuild(&existing, &[named_host("https://a", "phx-ca-1"), host("https://b")]);

        let by_url = |u: &str| out.iter().find(|s| s.key() == Some(u)).cloned().unwrap();
        assert_eq!(by_url("https://a").name.as_deref(), Some("phx-ca-1"), "renamed, not re-keyed");
        assert!(by_url("https://a").measured.is_some(), "the same host, so the same measurement");
        assert_eq!(by_url("https://b").name.as_deref(), Some("phx-test"), "a new one arrives named");
        assert_eq!(out.iter().find(|s| s.is_github()).unwrap().name, None, "the UI names that one");
    }

    #[test]
    fn mirror_fetch_refuses_a_scheme_outside_the_allowlist() {
        for base in [
            "file:///etc/passwd",
            "ftp://mirror.example",
            "\\\\attacker\\share",
            "//attacker/share",
        ] {
            let result = fetch_list_from_mirror(base, 0);
            assert!(result.is_err(), "expected {base} to be refused, got {result:?}");
        }
    }

    #[test]
    fn mirror_fetch_refuses_a_redirect_chain_past_the_cap() {
        use crate::test_http::{Canned, TestServer};
        let server = TestServer::start(|_port| {
            let mut routes = std::collections::HashMap::new();
            routes.insert("/loop", Canned::redirect("/loop"));
            routes
        });

        let url = format!("http://127.0.0.1:{}/loop", server.port);
        let err = transport::fetch(&probe_agent(), &url, Schemes::HttpOrHttps, |req, _same_origin| req)
            .expect_err("an endless redirect must not be followed forever");
        assert!(matches!(err, FetchError::TooManyRedirects), "expected TooManyRedirects, got {err:?}");
    }

    #[test]
    fn a_signed_list_from_a_mirror_is_accepted() {
        let doc = list_doc(
            "mirrors",
            5,
            &format!(
                "{}, {}",
                entry("phx-fi-1", "https://fi1.example", ALL),
                entry("phx-ru-1", "https://ru1.example", r#"["mod"]"#)
            ),
        );
        let sig = crate::trust::testing::test_sig(doc.as_bytes());
        let server = list_server(Some(doc.into_bytes()), Some(sig));
        let base = format!("http://127.0.0.1:{}", server.port);

        let list = fetch_list_from_mirror(&base, 0)
            .expect("a correctly signed list must verify")
            .expect("must not read as absent");
        let urls: Vec<&str> = list.hosts().iter().map(|h| h.url.as_str()).collect();
        assert_eq!(urls, ["https://fi1.example", "https://ru1.example"]);
        assert_eq!(list.serial(), 5, "the number the caller ratchets the floor with");
        assert_eq!(server.hits("/mirrors.json"), 1);
        assert_eq!(server.hits("/mirrors.json.minisig"), 1);
    }

    #[test]
    fn a_tampered_list_is_a_refusal_not_an_answer() {
        let doc = list_doc("mirrors", 5, &entry("phx-fi-1", "https://fi1.example", ALL));
        let sig = crate::trust::testing::test_sig(doc.as_bytes());
        let tampered = doc.replace("https://fi1.example", "https://evil.example");
        assert_ne!(tampered, doc, "the fixture must actually differ");

        let server = list_server(Some(tampered.into_bytes()), Some(sig));
        let base = format!("http://127.0.0.1:{}", server.port);
        let got = fetch_list_from_mirror(&base, 0);
        assert!(got.is_err(), "a rewritten host must be refused, got {got:?}");
    }

    #[test]
    fn a_valid_signature_over_another_payloads_document_is_refused() {
        use crate::trust::TrustError;
        let doc = list_doc("mod", 5, &entry("phx-fi-1", "https://fi1.example", ALL));
        let err = verify_signed(&doc, 0).expect_err("a mod document is not a mirror list");
        assert!(
            matches!(
                err.downcast_ref::<TrustError>(),
                Some(TrustError::WrongPayload { expected: "mirrors", found: Some(got) }) if got == "mod"
            ),
            "expected a payload refusal, got: {err:#}"
        );
    }

    #[test]
    fn a_list_older_than_this_machine_has_accepted_is_refused() {
        use crate::trust::TrustError;
        let doc = list_doc("mirrors", 5, &entry("phx-fi-1", "https://fi1.example", ALL));
        assert_eq!(
            verify_signed(&doc, 5).expect("the same list, checked again").serial(),
            5,
            "re-reading current list must succeed"
        );
        let err = verify_signed(&doc, 9).expect_err("serial 5 is below a floor of 9");
        assert!(
            matches!(
                err.downcast_ref::<TrustError>(),
                Some(TrustError::StaleSerial { payload: "mirrors", found: Some(5), floor: 9 })
            ),
            "expected a stale-serial refusal, got: {err:#}"
        );
    }

    #[test]
    fn a_mirror_list_at_serial_zero_is_refused() {
        let doc = list_doc("mirrors", 0, &entry("phx-fi-1", "https://fi1.example", ALL));
        let err = verify_signed(&doc, 0).expect_err("serial 0 cannot be ordered against anything");
        assert!(
            format!("{err:#}").contains("serial 0"),
            "the refusal has to name what is wrong with it: {err:#}"
        );
        let existing = vec![Source::default(), Source::at("https://kept.example")];
        let out = apply(&existing, verify_signed(&doc, 0).map(Some));
        assert_eq!(out.sources, existing);
        assert!(out.error.is_some());

        let doc = list_doc("mirrors", 1, &entry("phx-fi-1", "https://fi1.example", ALL));
        assert_eq!(verify_signed(&doc, 0).expect("serial 1 is a serial").serial(), 1);
    }

    #[test]
    fn a_mirror_without_mirrors_json_is_a_broken_host() {
        let bare = list_server(None, None);
        let base = format!("http://127.0.0.1:{}", bare.port);
        let got = fetch_list_from_mirror(&base, 0);
        assert!(got.is_err(), "a host that serves no list has failed, not answered: {got:?}");

        let doc = list_doc("mirrors", 5, &entry("phx-fi-1", "https://fi1.example", ALL));
        let server = list_server(Some(doc.into_bytes()), None);
        let base = format!("http://127.0.0.1:{}", server.port);
        let got = fetch_list_from_mirror(&base, 0);
        assert!(got.is_err(), "an unsigned list must not pass for an absent one: {got:?}");
    }

    #[test]
    fn the_baked_list_goes_through_the_same_gate_as_a_fetched_one() {
        let doc = list_doc("mirrors", 5, &entry("phx-fi-1", "https://fi1.example", ALL));
        let existing = vec![Source::default()];

        let applied = apply(&existing, verify_signed(&doc, 0).map(Some));
        assert_eq!(applied.sources.len(), 2, "the baked hosts arrive");
        assert!(applied.sources[1].measured.is_none(), "unmeasured, so a pass is due");
        assert_eq!(applied.serial, Some(5), "and it ratchets");

        assert!(verify_signed(&doc, 6).is_err(), "serial 5 is below a floor of 6");
        let applied = apply(&existing, verify_signed(&doc, 6).map(Some));
        assert_eq!(applied.sources, existing);
        assert_eq!(applied.serial, None);
    }

    #[test]
    fn a_build_with_no_baked_list_degenerates_to_github_only() {
        let settings = Settings::default();
        assert_eq!(settings.sources, vec![Source::default()]);
        assert_eq!(settings.serial_floor(Payload::Mirrors), 0, "a fresh machine's floor");
        match BAKED {
            None => assert!(bootstrap(&settings).is_none(), "nothing baked, nothing to bootstrap"),
            Some(_) => {
                let applied = bootstrap(&settings).expect("a baked list applies at floor 0");
                assert!(applied.sources[0].is_github(), "and never displaces the built-in source");
                assert!(applied.sources.len() > 1, "while the baked hosts arrive beside it");
                assert!(applied.sources[1].measured.is_none(), "unmeasured, so a pass is due");
                assert!(applied.serial.is_some(), "and it ratchets");
            }
        }
        let taken = Settings {
            max_serial_seen: [("mirrors".to_string(), 9u64)].into_iter().collect(),
            ..Settings::default()
        };
        assert!(bootstrap(&taken).is_none(), "the bootstrap is for a machine with no list at all");
    }

    #[test]
    fn a_signed_document_this_reader_cannot_act_on_is_still_refused() {
        let good = entry("phx-fi-1", "https://fi1.example", ALL);
        let future = list_doc("mirrors", 5, &good).replace("\"format\": 1", "\"format\": 2");
        assert!(verify_signed(&future, 0).is_err(), "an unknown format must not be read");

        for bad in ["https://fi1.example/", " https://fi1.example", "fi1.example"] {
            let doc = list_doc("mirrors", 5, &entry("phx-fi-1", bad, ALL));
            assert!(verify_signed(&doc, 0).is_err(), "{bad:?} is not a canonical base_url");
        }

        let doc = list_doc("mirrors", 5, &entry("phx-fi-1", "https://fi1.example", "[]"));
        assert!(verify_signed(&doc, 0).is_err(), "a mirror that serves no payload is never used");
        let doc = list_doc("mirrors", 5, &entry("", "https://fi1.example", ALL));
        assert!(verify_signed(&doc, 0).is_err(), "a nameless registration is not one");
    }

    #[test]
    fn a_verified_empty_list_replaces_the_set_while_silence_leaves_it_alone() {
        let existing = vec![Source::default(), measured("https://kept")];

        let empty = verify_signed(&list_doc("mirrors", 5, ""), 0).expect("an empty list is valid");
        let applied = apply(&existing, Ok(Some(empty)));
        assert_eq!(applied.sources, vec![Source::default()], "an empty list is an instruction");
        assert_eq!(applied.serial, Some(5), "and it still ratchets");
        assert!(applied.error.is_none());

        for silence in [Ok(None), Err(anyhow::anyhow!("the source is dark"))] {
            let applied = apply(&existing, silence);
            assert_eq!(applied.sources, existing, "silence must never read as empty");
            assert_eq!(applied.serial, None, "nothing was accepted");
        }
    }

    #[test]
    fn mirror_fetch_refuses_a_bad_scheme_introduced_mid_chain() {
        use crate::test_http::{Canned, TestServer};
        let server = TestServer::start(|_port| {
            let mut routes = std::collections::HashMap::new();
            routes.insert("/to-file", Canned::redirect("file:///nope"));
            routes.insert("/to-ftp", Canned::redirect("ftp://attacker.example/x"));
            routes
        });
        for path in ["/to-file", "/to-ftp"] {
            let url = format!("http://127.0.0.1:{}{path}", server.port);
            let err = transport::fetch(&probe_agent(), &url, Schemes::HttpOrHttps, |req, _| req)
                .expect_err("a redirect to a scheme outside the allowlist must not be followed");
            assert!(matches!(err, FetchError::RefusedScheme(_)), "{path}: got {err:?}");
        }
    }

    #[test]
    fn an_http_mirror_may_send_the_chain_up_to_https() {
        use crate::test_http::{Canned, TestServer};
        let server = TestServer::start(|_port| {
            let mut routes = std::collections::HashMap::new();
            routes.insert("/up", Canned::redirect("https://127.0.0.1:1/dest"));
            routes
        });
        let url = format!("http://127.0.0.1:{}/up", server.port);
        let err = transport::fetch(&probe_agent(), &url, Schemes::HttpOrHttps, |req, _| req)
            .expect_err("nothing is listening on port 1");
        assert!(
            matches!(err, FetchError::Http(ref inner) if matches!(**inner, ureq::Error::Transport(_))),
            "the upgrade must be tried, not refused: {err:?}"
        );
    }
}
