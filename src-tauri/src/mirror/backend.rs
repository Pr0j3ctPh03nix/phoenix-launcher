use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::downloader::{Asset, ChunkProgress, Downloader, NetKind, Release};
use crate::manifest::Manifest;
use crate::transport::{
    self, make_agent, read_limited, redact_fetch_error, Schemes, UA,
};
use crate::trust::Payload;

use super::layout::{blob_url, doc_url, is_content_hash, sig_name, sig_text, tag_of};

const DL_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DL_IO_TIMEOUT: Duration = Duration::from_secs(30);
const DL_POOL_PER_HOST: usize = 12;

pub struct Mirror {
    base: String,
    payload: &'static str,
    agent: ureq::Agent,
    docs: Mutex<Option<Arc<Documents>>>,
}

struct Documents {
    manifest: Vec<u8>,
    sig: String,
}

impl Mirror {
    pub fn new(base: &str, payload: Payload) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            payload: payload.id(),
            agent: download_agent(),
            docs: Mutex::new(None),
        }
    }

    fn doc_url(&self, name: &str) -> String {
        doc_url(&self.base, self.payload, name)
    }

    fn manifest_sig_name() -> String {
        sig_name(crate::engine::MANIFEST_ASSET)
    }

    fn blob_url(&self, sha256: &str) -> String {
        blob_url(&self.base, self.payload, sha256)
    }

    fn url_of(&self, name: &str) -> String {
        if is_content_hash(name) {
            self.blob_url(name)
        } else {
            self.doc_url(name)
        }
    }

    fn get(&self, url: &str, range: Option<&str>) -> Result<ureq::Response> {
        transport::fetch(&self.agent, url, Schemes::HttpOrHttps, |req, _same_origin| {
            let req = req.set("User-Agent", UA);
            match range {
                Some(v) => req.set("Range", v),
                None => req,
            }
        })
        .map_err(|e| redact_fetch_error(e, "from the mirror"))
    }

    fn read_doc(&self, name: &str, max: u64) -> Result<Vec<u8>> {
        read_limited(self.get(&self.doc_url(name), None)?.into_reader(), max, name)
    }

    fn documents(&self) -> Result<Arc<Documents>> {
        if let Some(d) = self.docs.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            return Ok(d.clone());
        }
        let manifest = self.read_doc(crate::engine::MANIFEST_ASSET, crate::trust::MAX_DOC_BYTES)?;
        let sig = sig_text(self.read_doc(&Self::manifest_sig_name(), crate::trust::MAX_SIG_BYTES)?)?;
        crate::trust::verify(&manifest, &sig).map_err(anyhow::Error::new).with_context(|| {
            format!("verifying the mirror's {}", crate::engine::MANIFEST_ASSET)
        })?;
        let docs = Arc::new(Documents { manifest, sig });
        *self.docs.lock().unwrap_or_else(|e| e.into_inner()) = Some(docs.clone());
        Ok(docs)
    }
}

fn download_agent() -> ureq::Agent {
    make_agent(DL_CONNECT_TIMEOUT, DL_IO_TIMEOUT, DL_POOL_PER_HOST, false)
}

impl Downloader for Mirror {
    fn content_addressed(&self) -> bool {
        true
    }

    fn fetch_release(&self, _repo: &str, tag: Option<&str>) -> Result<Release> {
        let docs = self.documents()?;
        let version = Manifest::parse(&docs.manifest)?.version;
        let tag_name = tag_of(&version);
        if let Some(want) = tag {
            if want != tag_name {
                return Err(anyhow::Error::new(NetKind::Status(404)).context(format!(
                    "the mirror serves {tag_name}, not {want}"
                )));
            }
        }
        let doc = |name: &str, size: u64| Asset {
            name: name.to_string(),
            url: String::new(),
            browser_download_url: String::new(),
            size,
        };
        Ok(Release {
            tag_name,
            assets: vec![
                doc(crate::engine::MANIFEST_ASSET, docs.manifest.len() as u64),
                doc(&Self::manifest_sig_name(), docs.sig.len() as u64),
            ],
            body: None,
            draft: false,
            prerelease: false,
        })
    }

    fn fetch_releases(&self, repo: &str) -> Result<Vec<Release>> {
        Ok(vec![self.fetch_release(repo, None)?])
    }

    fn download(&self, asset: &Asset) -> Result<Vec<u8>> {
        self.download_limited(asset, asset.size)
    }

    fn download_limited(&self, asset: &Asset, max: u64) -> Result<Vec<u8>> {
        let cached = if asset.name == crate::engine::MANIFEST_ASSET {
            Some(self.documents()?.manifest.clone())
        } else if asset.name == Self::manifest_sig_name() {
            Some(self.documents()?.sig.clone().into_bytes())
        } else {
            None
        };
        match cached {
            Some(buf) => {
                if buf.len() as u64 > max {
                    anyhow::bail!("{} is larger than the {max} bytes allowed for it", asset.name);
                }
                Ok(buf)
            }
            None => read_limited(
                self.get(&self.url_of(&asset.name), None)?.into_reader(),
                max,
                &asset.name,
            ),
        }
    }

    fn download_to(
        &self,
        asset: &Asset,
        dest: &std::path::Path,
        resume_from: u64,
        progress: ChunkProgress,
    ) -> Result<(u64, String)> {
        let url = self.url_of(&asset.name);
        crate::downloader::stream_to_file(
            dest,
            resume_from,
            |prefix| {
                let range = prefix.map(|p| format!("bytes={p}-"));
                Ok(transport::body_of(self.get(&url, range.as_deref())?))
            },
            progress,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::normalize_mirror_url;

    fn payload_server(doc: Vec<u8>, sig: Option<String>) -> crate::test_http::TestServer {
        use crate::test_http::{Canned, TestServer};
        TestServer::start(move |_port| {
            let mut routes = std::collections::HashMap::new();
            routes.insert("/mod/manifest.json", Canned::body(doc.clone()));
            if let Some(s) = sig.clone() {
                routes.insert("/mod/manifest.json.minisig", Canned::body(s.into_bytes()));
            }
            routes
        })
    }

    #[test]
    fn a_mirror_addresses_a_payload_by_hash_under_its_own_directory() {
        let hash = "a".repeat(64);
        let m = Mirror::new("https://mirror.example/phx/", Payload::Mod);
        assert_eq!(m.doc_url("manifest.json"), "https://mirror.example/phx/mod/manifest.json");
        assert_eq!(
            m.doc_url("manifest.json.minisig"),
            "https://mirror.example/phx/mod/manifest.json.minisig"
        );
        assert_eq!(m.blob_url(&hash), format!("https://mirror.example/phx/mod/blobs/{hash}"));

        assert_eq!(m.url_of(&hash), m.blob_url(&hash));
        assert_eq!(m.url_of("manifest.json"), m.doc_url("manifest.json"));
        assert_eq!(m.url_of("winmm.dll"), m.doc_url("winmm.dll"));
        assert!(!is_content_hash(&"A".repeat(64)), "uppercase is not the manifest's hash form");
        assert!(!is_content_hash(&"a".repeat(63)));

        let g = Mirror::new("https://mirror.example/phx", Payload::Game);
        assert_eq!(g.blob_url(&hash), format!("https://mirror.example/phx/game/blobs/{hash}"));
    }

    #[test]
    fn a_mirror_fetches_a_blob_by_hash_and_never_authenticates() {
        use crate::test_http::{Canned, TestServer};
        let content = b"the payload bytes".to_vec();
        let hash = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&content));
        let path: &'static str = Box::leak(format!("/game/blobs/{hash}").into_boxed_str());
        let body = content.clone();
        let server = TestServer::start(move |_port| {
            let mut routes = std::collections::HashMap::new();
            routes.insert(path, Canned::body(body));
            routes
        });

        let m = Mirror::new(&format!("http://127.0.0.1:{}", server.port), Payload::Game);
        let dest = std::env::temp_dir().join("phoenix-mirror-blob.bin");
        let _ = std::fs::remove_file(&dest);
        let asset = Asset {
            name: hash.clone(),
            url: String::new(),
            browser_download_url: String::new(),
            size: content.len() as u64,
        };
        let (n, got) = m.download_to(&asset, &dest, 0, &mut |_, _| true).expect("blob download");
        assert_eq!(n, content.len() as u64);
        assert_eq!(got, hash, "the whole-file hash is what the caller verifies against");
        assert_eq!(std::fs::read(&dest).unwrap(), content);
        assert_eq!(server.hits(path), 1);
        assert!(!server.saw_authorization(path), "a mirror has no credentials to send");
        let _ = std::fs::remove_file(&dest);
    }

    #[test]
    fn a_mirror_refuses_a_body_longer_than_the_asset_declares() {
        use crate::test_http::{Canned, TestServer};
        let honest = b"the bytes the manifest signed for".to_vec();
        let hash = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&honest));
        let hostile: Vec<u8> =
            honest.iter().copied().chain(std::iter::repeat(b'X').take(100_000)).collect();
        let exact_path: &'static str = Box::leak(format!("/mod/blobs/{hash}").into_boxed_str());
        let long_path: &'static str =
            Box::leak(format!("/mod/blobs/{}", "e".repeat(64)).into_boxed_str());
        let (exact_body, long_body) = (honest.clone(), hostile);
        let server = TestServer::start(move |_port| {
            let mut routes = std::collections::HashMap::new();
            routes.insert(exact_path, Canned::body(exact_body));
            routes.insert(long_path, Canned::body(long_body));
            routes
        });
        let m = Mirror::new(&format!("http://127.0.0.1:{}", server.port), Payload::Mod);
        let asset = |name: &str| Asset {
            name: name.to_string(),
            url: String::new(),
            browser_download_url: String::new(),
            size: honest.len() as u64,
        };

        let err = m.download(&asset(&"e".repeat(64))).expect_err("an over-long body must be refused");
        assert!(
            format!("{err:#}").contains("larger than"),
            "the refusal must say it was the size, got: {err:#}"
        );
        assert_eq!(server.hits(long_path), 1);
        assert_eq!(m.download(&asset(&hash)).expect("an honest body"), honest);
    }

    #[test]
    fn a_mirror_resumes_from_the_prefix_it_is_handed() {
        use crate::test_http::{Canned, TestServer};
        let content: Vec<u8> = (0..200u8).collect();
        let hash = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&content));
        let path: &'static str = Box::leak(format!("/mod/blobs/{hash}").into_boxed_str());
        let body = content.clone();
        let server = TestServer::start(move |_port| {
            let mut routes = std::collections::HashMap::new();
            routes.insert(path, Canned::body(body));
            routes
        });

        let m = Mirror::new(&format!("http://127.0.0.1:{}", server.port), Payload::Mod);
        let dest = std::env::temp_dir().join("phoenix-mirror-resume.bin");
        std::fs::write(&dest, &content[..80]).unwrap();
        let asset = Asset {
            name: hash.clone(),
            url: String::new(),
            browser_download_url: String::new(),
            size: content.len() as u64,
        };
        let (n, got) = m.download_to(&asset, &dest, 80, &mut |_, _| true).expect("resumed download");
        assert_eq!(server.saw_range(path).as_deref(), Some("bytes=80-"));
        assert_eq!(n, content.len() as u64);
        assert_eq!(got, hash);
        assert_eq!(std::fs::read(&dest).unwrap(), content);
        let _ = std::fs::remove_file(&dest);
    }

    #[test]
    fn a_mirror_names_its_release_from_the_manifest_it_will_be_verified_by() {
        let doc = br#"{"schema":2,"payload_id":"mod","version":"1.4.2","files":[]}"#.to_vec();
        let sig = crate::trust::testing::test_sig(&doc);
        let server = payload_server(doc.clone(), Some(sig.clone()));
        let m = Mirror::new(&format!("http://127.0.0.1:{}", server.port), Payload::Mod);

        let release = m.fetch_release("ignored/repo", None).expect("the mirror's one release");
        assert_eq!(release.tag_name, "v1.4.2");
        let names: Vec<&str> = release.assets.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["manifest.json", "manifest.json.minisig"]);

        let asset = release.asset("manifest.json").unwrap();
        assert_eq!(m.download_limited(asset, crate::trust::MAX_DOC_BYTES).unwrap(), doc);
        let asset = release.asset("manifest.json.minisig").unwrap();
        assert_eq!(
            m.download_limited(asset, crate::trust::MAX_SIG_BYTES).unwrap(),
            sig.into_bytes()
        );
        assert_eq!(server.hits("/mod/manifest.json"), 1, "the manifest is fetched once");
        assert_eq!(server.hits("/mod/manifest.json.minisig"), 1, "and so is its signature");

        let err = m.fetch_release("ignored/repo", Some("v9.9.9")).unwrap_err();
        assert!(
            err.chain().any(|c| matches!(c.downcast_ref::<NetKind>(), Some(NetKind::Status(404)))),
            "expected a status in the chain so the source walk falls through, got: {err:#}"
        );
        assert!(m.fetch_release("ignored/repo", Some("v1.4.2")).is_ok());
    }

    #[test]
    fn fetch_release_verifies_before_it_parses() {
        let doc = br#"{"schema":2,"payload_id":"mod","version":"1.4.2","files":[]}"#.to_vec();
        let sig = crate::trust::testing::test_sig(b"some other document");
        let server = payload_server(doc, Some(sig));
        let m = Mirror::new(&format!("http://127.0.0.1:{}", server.port), Payload::Mod);

        let err = m.fetch_release("ignored/repo", None).unwrap_err();
        assert!(
            err.chain().any(|c| c.downcast_ref::<crate::minisig::SigError>().is_some()),
            "expected the signature refusal, not a parse result: {err:#}"
        );
        assert!(
            !err.chain().any(|c| c.downcast_ref::<serde_json::Error>().is_some()),
            "the document is valid JSON — a serde error here would mean it was parsed first: {err:#}"
        );

        assert!(m.fetch_release("ignored/repo", None).is_err());
        assert_eq!(server.hits("/mod/manifest.json"), 2, "refused bytes must not be remembered");
    }

    #[test]
    fn a_mirror_that_publishes_no_signature_serves_no_release() {
        let doc = br#"{"schema":2,"payload_id":"mod","version":"1.4.2","files":[]}"#.to_vec();
        let server = payload_server(doc, None);
        let m = Mirror::new(&format!("http://127.0.0.1:{}", server.port), Payload::Mod);
        let err = m.fetch_release("ignored/repo", None).unwrap_err();
        assert!(
            err.chain().any(|c| matches!(c.downcast_ref::<NetKind>(), Some(NetKind::Status(404)))),
            "a missing signature is this host failing to serve the release: {err:#}"
        );
    }

    #[test]
    fn a_mirror_failure_is_typed_so_failover_and_retries_can_read_it() {
        use crate::test_http::TestServer;
        let server = TestServer::start(|_port| std::collections::HashMap::new());
        let m = Mirror::new(&format!("http://127.0.0.1:{}", server.port), Payload::Mod);
        let err = m.fetch_release("r", None).unwrap_err();
        assert!(
            err.chain().any(|c| matches!(c.downcast_ref::<NetKind>(), Some(NetKind::Status(404)))),
            "a refusal must carry its status: {err:#}"
        );

        let dead = Mirror::new("http://127.0.0.1:1", Payload::Mod);
        let err = dead.fetch_release("r", None).unwrap_err();
        assert!(
            err.chain().any(|c| matches!(c.downcast_ref::<NetKind>(), Some(NetKind::Transport))),
            "an unreachable host must be Transport: {err:#}"
        );
    }

    #[test]
    fn a_plain_http_mirror_serves_a_release_end_to_end() {
        use crate::test_http::{Canned, TestServer};
        let content = b"the payload bytes, over plain HTTP".to_vec();
        let hash = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&content));
        let doc = format!(
            r#"{{"schema":2,"payload_id":"mod","version":"1.4.2","files":[{{"name":"a.bin","dest":"game/a.bin","sha256":"{hash}","size":{}}}]}}"#,
            content.len()
        )
        .into_bytes();
        let sig = crate::trust::testing::test_sig(&doc);
        let blob_path: &'static str = Box::leak(format!("/mod/blobs/{hash}").into_boxed_str());
        let (body, doc_bytes, sig_bytes) = (content.clone(), doc.clone(), sig.clone());
        let server = TestServer::start(move |_port| {
            let mut routes = std::collections::HashMap::new();
            routes.insert("/mod/manifest.json", Canned::body(doc_bytes.clone()));
            routes.insert("/mod/manifest.json.minisig", Canned::body(sig_bytes.clone().into_bytes()));
            routes.insert(blob_path, Canned::body(body.clone()));
            routes
        });

        let base = format!("http://127.0.0.1:{}", server.port);
        assert_eq!(normalize_mirror_url(&base).as_deref(), Some(base.as_str()), "a published shape");

        let m = Mirror::new(&base, Payload::Mod);
        let release = m.fetch_release("ignored/repo", None).expect("the mirror's one release");
        assert_eq!(release.tag_name, "v1.4.2");
        let asset = Asset {
            name: hash.clone(),
            url: String::new(),
            browser_download_url: String::new(),
            size: content.len() as u64,
        };
        assert_eq!(m.download(&asset).expect("the blob"), content);
        assert!(
            super::super::probe::probe(&base, Payload::Mod, 1_000).healthy(),
            "an http mirror is a usable source"
        );
        for path in ["/mod/manifest.json", "/mod/manifest.json.minisig", blob_path] {
            assert!(!server.saw_authorization(path), "{path}: a mirror has no credential to send");
        }
    }
}
