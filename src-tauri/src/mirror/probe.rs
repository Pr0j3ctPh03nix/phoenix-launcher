use std::time::Instant;

use crate::config::Measured;
use crate::manifest::Manifest;
use crate::transport::{
    self, read_limited, short_reason, time_read, Schemes, PROBE_BYTES, UA,
};
use crate::trust::Payload;

use super::layout::{blob_url, doc_url, is_content_hash, probe_agent, short_fetch, tag_of};

fn fetch_probe_manifest(
    agent: &ureq::Agent,
    base: &str,
    payload: Payload,
) -> std::result::Result<Manifest, String> {
    let url = doc_url(base, payload.id(), crate::engine::MANIFEST_ASSET);
    let resp = transport::fetch(agent, &url, Schemes::HttpOrHttps, |req, _same_origin| {
        req.set("User-Agent", UA)
    })
    .map_err(|e| format!("{}: {}", crate::engine::MANIFEST_ASSET, short_fetch(e)))?;
    let doc = read_limited(resp.into_reader(), crate::trust::MAX_DOC_BYTES, "the document")
        .map_err(|e| format!("{}: {e}", crate::engine::MANIFEST_ASSET))?;
    Manifest::parse(&doc)
        .map_err(|e| format!("{} is not readable: {e:#}", crate::engine::MANIFEST_ASSET))
}

pub fn probe(base: &str, payload: Payload, now: u64) -> Measured {
    let agent = probe_agent();
    let mut m = Measured::blank(now);

    let started = Instant::now();
    let manifest = match fetch_probe_manifest(&agent, base, payload) {
        Ok(manifest) => manifest,
        Err(why) => return Measured::failed(now, short_reason(why)),
    };
    m.latency_ms = Some(started.elapsed().as_millis() as u64);
    m.tag = Some(tag_of(&manifest.version));

    let Some(sha256) = probe_blob(&manifest) else {
        m.error = Some("the release carries no blob to test".to_string());
        return m;
    };
    let label = format!("blob {}", &sha256[..12]);
    let blob = blob_url(base, payload.id(), sha256);
    let range = format!("bytes=0-{}", PROBE_BYTES - 1);
    let resp = match transport::fetch(&agent, &blob, Schemes::HttpOrHttps, |req, _same_origin| {
        req.set("User-Agent", UA).set("Range", &range)
    }) {
        Ok(r) => r,
        Err(e) => {
            m.error = Some(short_reason(format!("{label}: {}", short_fetch(e))));
            return m;
        }
    };
    m.range_ok = resp.status() == 206;
    time_read(&mut m, resp.into_reader(), &label);
    m
}

fn probe_blob(m: &Manifest) -> Option<&str> {
    let bundles = m.bundles.iter().map(|b| (b.psha256.as_str(), b.psize));
    let named = m
        .payload_entries()
        .filter(|(name, _, size)| name.is_some() && *size > 0)
        .map(|(_, sha256, size)| (sha256, size));
    bundles
        .chain(named)
        .filter(|(sha256, _)| is_content_hash(sha256))
        .max_by_key(|&(_, size)| size)
        .map(|(sha256, _)| sha256)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::REASON_MAX;

    fn manifest_doc(files: &str, bundles: &str) -> String {
        format!(
            r#"{{"schema":3,"payload_id":"mod","version":"1.4.2","files":[{files}],"bundles":[{bundles}]}}"#
        )
    }

    fn leak(path: String) -> &'static str {
        Box::leak(path.into_boxed_str())
    }

    #[test]
    fn a_probe_measures_a_content_addressed_mirror() {
        use crate::test_http::{Canned, TestServer};
        let (bundle, member, loose) = ("b".repeat(64), "c".repeat(64), "d".repeat(64));
        let doc = manifest_doc(
            &format!(
                r#"{{"name":"notes.txt","dest":"game/notes.txt","sha256":"{loose}","size":24}},
                   {{"dest":"game/big.vpk","sha256":"{member}","size":65536}}"#
            ),
            &format!(
                r#"{{"name":"payload.phxb","codec":"zstd","psize":40960,
                     "psha256":"{bundle}","size":65536,"members":["{member}"]}}"#
            ),
        );
        let packed: Vec<u8> = (0..40960u32).map(|i| i as u8).collect();
        let (bundle_path, loose_path) =
            (leak(format!("/mod/blobs/{bundle}")), leak(format!("/mod/blobs/{loose}")));
        let body = packed.clone();
        let server = TestServer::start(move |_port| {
            let mut routes = std::collections::HashMap::new();
            routes.insert("/mod/manifest.json", Canned::body(doc.into_bytes()));
            routes.insert(bundle_path, Canned::body(body));
            routes.insert(loose_path, Canned::body(b"twenty-four bytes, here.".to_vec()));
            routes
        });

        let base = format!("http://127.0.0.1:{}", server.port);
        let m = probe(&base, Payload::Mod, 1_000);

        assert!(m.error.is_none(), "a healthy mirror must not report one: {:?}", m.error);
        assert!(m.healthy());
        assert_eq!(m.at, 1_000, "the pass stamps every measurement with one instant");
        assert!(m.bytes_per_sec.is_some(), "throughput is the measurement, not latency");
        assert!(m.latency_ms.is_some());
        assert_eq!(m.tag.as_deref(), Some("v1.4.2"));
        assert_eq!(
            server.saw_range(bundle_path).as_deref(),
            Some(format!("bytes=0-{}", PROBE_BYTES - 1).as_str())
        );
        assert!(m.range_ok);
        assert_eq!(server.hits(bundle_path), 1);
        assert_eq!(server.hits("/releases.json"), 0, "no release index exists to ask for");
    }

    #[test]
    fn the_probe_never_times_a_small_file_when_a_large_one_exists() {
        use crate::test_http::{Canned, TestServer};
        let (bundle, member, loose) = ("b".repeat(64), "c".repeat(64), "d".repeat(64));
        let doc = manifest_doc(
            &format!(
                r#"{{"name":"notes.txt","dest":"game/notes.txt","sha256":"{loose}","size":24}},
                   {{"dest":"game/big.vpk","sha256":"{member}","size":65536}}"#
            ),
            &format!(
                r#"{{"name":"payload.phxb","codec":"zstd","psize":40960,
                     "psha256":"{bundle}","size":65536,"members":["{member}"]}}"#
            ),
        );
        let (bundle_path, loose_path) =
            (leak(format!("/mod/blobs/{bundle}")), leak(format!("/mod/blobs/{loose}")));
        let server = TestServer::start(move |_port| {
            let mut routes = std::collections::HashMap::new();
            routes.insert("/mod/manifest.json", Canned::body(doc.into_bytes()));
            routes.insert(bundle_path, Canned::body(vec![7u8; 40960]));
            routes.insert(loose_path, Canned::body(b"twenty-four bytes, here.".to_vec()));
            routes
        });

        let base = format!("http://127.0.0.1:{}", server.port);
        let m = probe(&base, Payload::Mod, 1_000);
        assert!(m.healthy());
        assert_eq!(server.hits(loose_path), 0, "the small file must never be the measurement");
        assert_eq!(server.hits(bundle_path), 1);
    }

    #[test]
    fn the_probe_picks_the_biggest_entry_that_has_a_blob_of_its_own() {
        let (bundle, member, loose) = ("b".repeat(64), "c".repeat(64), "d".repeat(64));
        let bundled = manifest_doc(
            &format!(
                r#"{{"name":"notes.txt","dest":"game/notes.txt","sha256":"{loose}","size":24}},
                   {{"dest":"game/big.vpk","sha256":"{member}","size":65536}}"#
            ),
            &format!(
                r#"{{"name":"payload.phxb","codec":"zstd","psize":40960,
                     "psha256":"{bundle}","size":65536,"members":["{member}"]}}"#
            ),
        );
        let m = Manifest::parse(bundled.as_bytes()).expect("a valid schema-3 manifest");
        assert_eq!(probe_blob(&m), Some(bundle.as_str()));

        let loose_only = manifest_doc(
            &format!(
                r#"{{"name":"big.vpk","dest":"game/big.vpk","sha256":"{member}","size":9999}},
                   {{"name":"notes.txt","dest":"game/notes.txt","sha256":"{loose}","size":24}}"#
            ),
            "",
        );
        let m = Manifest::parse(loose_only.as_bytes()).expect("a valid bundle-less manifest");
        assert_eq!(probe_blob(&m), Some(member.as_str()));

        let empty_only = manifest_doc(
            &format!(r#"{{"name":"marker","dest":"game/marker","sha256":"{loose}","size":0}}"#),
            "",
        );
        let m = Manifest::parse(empty_only.as_bytes()).expect("a valid empty-entry manifest");
        assert_eq!(probe_blob(&m), None);
    }

    #[test]
    fn a_host_that_serves_no_manifest_fails_the_probe() {
        use crate::test_http::TestServer;
        let server = TestServer::start(|_port| std::collections::HashMap::new());
        let base = format!("http://127.0.0.1:{}", server.port);
        let m = probe(&base, Payload::Mod, 1_000);
        assert!(!m.healthy());
        assert!(m.bytes_per_sec.is_none() && m.latency_ms.is_none() && m.tag.is_none());
        let why = m.error.expect("a failed probe must say why");
        assert!(why.contains("manifest.json") && why.contains("404"), "unhelpful reason: {why}");
    }

    #[test]
    fn a_hostile_manifest_cannot_write_an_unbounded_reason_into_the_settings() {
        use crate::test_http::{Canned, TestServer};
        let junk = "A".repeat(50_000);
        let doc = manifest_doc(
            &format!(
                r#"{{"name":"a.vpk","dest":"game/a.vpk","sha256":"{}","size":"{junk}"}}"#,
                "d".repeat(64)
            ),
            "",
        );
        let server = TestServer::start(move |_port| {
            let mut routes = std::collections::HashMap::new();
            routes.insert("/mod/manifest.json", Canned::body(doc.clone().into_bytes()));
            routes
        });

        let base = format!("http://127.0.0.1:{}", server.port);
        let m = probe(&base, Payload::Mod, 1_000);

        let why = m.error.expect("an unreadable manifest is a failed measurement");
        assert!(
            why.chars().count() <= REASON_MAX,
            "the reason is persisted, so it is capped: {} chars",
            why.chars().count()
        );
        assert!(!why.contains(&junk), "and the host's own text is not what it is made of");
        assert!(why.contains("is not readable"), "it still says what went wrong: {why}");
    }
}
