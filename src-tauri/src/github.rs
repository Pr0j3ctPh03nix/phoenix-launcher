use anyhow::{bail, Context, Result};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::config::{Measured, Settings};
use crate::downloader::{Asset, ChunkProgress, Downloader, NetKind, Release};
use crate::transport::{
    self, make_agent, read_limited, redact_fetch_error, short_reason, time_read, FetchError,
    Schemes, PROBE_BYTES, UA,
};
use crate::trust::MIRRORS_ASSET;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const POOL_PER_HOST: usize = 12;

pub struct Github {
    token: Option<String>,
    lead_with_token: bool,
    authed: AtomicBool,
    agent: ureq::Agent,
    schemes: Schemes,
}

impl Github {
    pub fn for_repo(settings: &Settings, repo: &str) -> Self {
        let token = settings.token();
        Self {
            lead_with_token: lead_with_token(token, repo, &settings.source_repo),
            ..Self::new(token)
        }
    }

    pub fn new(token: Option<&str>) -> Self {
        Self {
            token: token.map(str::to_string),
            lead_with_token: token.is_some(),
            authed: AtomicBool::new(false),
            agent: agent(),
            schemes: Schemes::HttpsOnly,
        }
    }

    pub fn ranged_asset(
        &self,
        asset: &Asset,
        bytes: u64,
    ) -> Result<(bool, Box<dyn Read + Send + Sync + 'static>)> {
        let resp = asset_response(self, asset, Some(format!("bytes=0-{}", bytes.saturating_sub(1))))?;
        Ok((resp.status() == 206, resp.into_reader()))
    }

    fn upfront(&self) -> Option<&str> {
        (self.lead_with_token || self.authed.load(Ordering::Relaxed))
            .then_some(self.token.as_deref())
            .flatten()
    }

    fn with_credentials<T>(&self, call: impl Fn(Option<&str>) -> Result<T>) -> Result<T> {
        if let Some(t) = self.upfront() {
            return call(Some(t));
        }
        let e = match call(None) {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        let refused =
            e.chain().any(|c| matches!(c.downcast_ref::<NetKind>(), Some(NetKind::Status(_))));
        let (Some(t), true) = (self.token.as_deref(), refused) else { return Err(e) };
        let v = call(Some(t)).context("tried anonymously and with a token")?;
        self.authed.store(true, Ordering::Relaxed);
        Ok(v)
    }

    fn api_headers(
        &self,
        req: ureq::Request,
        same_origin: bool,
        token: Option<&str>,
    ) -> ureq::Request {
        let req = req
            .set("User-Agent", UA)
            .set("Accept", "application/vnd.github+json")
            .set("X-GitHub-Api-Version", "2022-11-28");
        match (token, same_origin) {
            (Some(t), true) => req.set("Authorization", &format!("Bearer {t}")),
            _ => req,
        }
    }
}

pub fn probe(settings: &Settings, repo: &str, now: u64) -> Measured {
    let gh = Github::for_repo(settings, repo);
    let mut m = Measured::blank(now);

    let started = Instant::now();
    let release = match gh.fetch_release(repo, None) {
        Ok(r) => r,
        Err(e) => {
            let why = format!("release lookup: {}", net_reason(&e));
            return Measured::failed(now, short_reason(why));
        }
    };
    m.latency_ms = Some(started.elapsed().as_millis() as u64);
    m.tag = Some(release.tag_name.clone());

    let Some(asset) = probe_asset(&release) else {
        m.error = Some("the release carries no asset to test".to_string());
        return m;
    };
    match gh.ranged_asset(asset, PROBE_BYTES) {
        Ok((range_ok, reader)) => {
            m.range_ok = range_ok;
            time_read(&mut m, reader, &asset.name);
        }
        Err(e) => m.error = Some(short_reason(format!("{}: {e}", asset.name))),
    }
    m
}

fn probe_asset(release: &Release) -> Option<&Asset> {
    let usable = |a: &&Asset| {
        a.name != MIRRORS_ASSET
            && a.name != crate::engine::MANIFEST_ASSET
            && !a.name.ends_with(".sha256")
    };
    match release.assets.iter().filter(usable).max_by_key(|a| a.size) {
        Some(a) if a.size > 0 => Some(a),
        _ => release.assets.iter().find(usable).or_else(|| release.assets.first()),
    }
}

fn net_reason(e: &anyhow::Error) -> String {
    e.chain()
        .find_map(|c| c.downcast_ref::<NetKind>())
        .map_or_else(|| "failed".to_string(), NetKind::to_string)
}

fn lead_with_token(token: Option<&str>, repo: &str, source_repo: &str) -> bool {
    token.is_some() && repo == source_repo
}

fn agent() -> ureq::Agent {
    make_agent(CONNECT_TIMEOUT, IO_TIMEOUT, POOL_PER_HOST, true)
}

fn api_url(repo: &str, tag: Option<&str>) -> String {
    match tag {
        Some(t) => format!("https://api.github.com/repos/{repo}/releases/tags/{t}"),
        None => format!("https://api.github.com/repos/{repo}/releases/latest"),
    }
}

fn net_err(e: ureq::Error) -> anyhow::Error {
    match e {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let trimmed = body.trim_start();
            if trimmed.starts_with('<') {
                return anyhow::Error::new(NetKind::Status(code));
            }
            let snippet: String = trimmed.chars().take(200).collect();
            anyhow::Error::new(NetKind::Status(code)).context(format!("HTTP {code}: {snippet}"))
        }
        ureq::Error::Transport(t) => {
            anyhow::Error::new(NetKind::Transport).context(format!("transport error: {t}"))
        }
    }
}

fn net_err_fetch(e: FetchError) -> anyhow::Error {
    match e {
        FetchError::Http(inner) => net_err(*inner),
        FetchError::TooManyRedirects => anyhow::Error::new(NetKind::Transport)
            .context(format!("too many redirects (max {})", transport::MAX_REDIRECTS)),
        FetchError::BadRedirect(reason) | FetchError::RefusedScheme(reason) => {
            anyhow::Error::new(NetKind::Transport).context(reason)
        }
    }
}

fn asset_response(gh: &Github, asset: &Asset, range: Option<String>) -> Result<ureq::Response> {
    let with_range = |req: ureq::Request| match &range {
        Some(v) => req.set("Range", v),
        None => req,
    };
    let Some(t) = gh.upfront() else {
        return transport::fetch(
            &gh.agent,
            &asset.browser_download_url,
            gh.schemes,
            |req, _same_origin| with_range(req.set("User-Agent", UA)),
        )
        .map_err(net_err_fetch);
    };
    let first = with_range(
        gh.agent
            .get(&asset.url)
            .set("User-Agent", UA)
            .set("Accept", "application/octet-stream")
            .set("Authorization", &format!("Bearer {t}")),
    )
    .call();
    match first {
        Ok(r) if (200..300).contains(&r.status()) => Ok(r),
        Ok(r) if (300..400).contains(&r.status()) => {
            let loc = r.header("Location").ok_or_else(|| {
                anyhow::Error::new(NetKind::Transport)
                    .context("redirect response without a Location header")
            })?;
            let resolved = transport::resolve(&asset.url, loc).ok_or_else(|| {
                anyhow::Error::new(NetKind::Transport)
                    .context(format!("unresolvable redirect target for {}", asset.name))
            })?;
            let context = format!("fetching {} from storage", asset.name);
            transport::fetch(&gh.agent, &resolved, gh.schemes, |req, _same_origin| {
                with_range(req.set("User-Agent", UA))
            })
            .map_err(|e| redact_fetch_error(e, &context))
        }
        Ok(r) => bail!("asset download returned HTTP {}", r.status()),
        Err(e) => Err(net_err(e)),
    }
}

impl Downloader for Github {
    fn fetch_releases(&self, repo: &str) -> Result<Vec<Release>> {
        let url = format!("https://api.github.com/repos/{repo}/releases?per_page=100");
        self.with_credentials(|token| {
            let resp =
                transport::fetch(&self.agent, &url, self.schemes, |req, same_origin| {
                    self.api_headers(req, same_origin, token)
                })
                .map_err(net_err_fetch)?;
            resp.into_json().context("parsing the releases JSON")
        })
    }

    fn fetch_release(&self, repo: &str, tag: Option<&str>) -> Result<Release> {
        let url = api_url(repo, tag);
        self.with_credentials(|token| {
            let resp =
                transport::fetch(&self.agent, &url, self.schemes, |req, same_origin| {
                    self.api_headers(req, same_origin, token)
                })
                .map_err(net_err_fetch)?;
            resp.into_json().context("parsing the release JSON")
        })
    }

    fn download(&self, asset: &Asset) -> Result<Vec<u8>> {
        let mut buf = Vec::new();
        asset_response(self, asset, None)?.into_reader().read_to_end(&mut buf)?;
        Ok(buf)
    }

    fn download_limited(&self, asset: &Asset, max: u64) -> Result<Vec<u8>> {
        read_limited(asset_response(self, asset, None)?.into_reader(), max, &asset.name)
    }

    fn download_to(
        &self,
        asset: &Asset,
        dest: &Path,
        resume_from: u64,
        progress: ChunkProgress,
    ) -> Result<(u64, String)> {
        crate::downloader::stream_to_file(
            dest,
            resume_from,
            |prefix| {
                let range = prefix.map(|p| format!("bytes={p}-"));
                Ok(transport::body_of(asset_response(self, asset, range)?))
            },
            progress,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_http::{Canned, TestServer};
    use std::collections::HashMap;
    use std::io::Write;
    use std::net::TcpListener;
    use std::time::Duration;

    fn test_agent() -> ureq::Agent {
        make_agent(CONNECT_TIMEOUT, IO_TIMEOUT, 1, false)
    }

    #[test]
    fn github_agent_refuses_non_https_urls_cleanly() {
        let a = agent();
        for url in [
            "http://example.com/asset",
            "file:///etc/passwd",
            "\\\\attacker\\share",
            "//attacker/share",
        ] {
            let result = a.get(url).call();
            assert!(result.is_err(), "expected {url} to be refused, got {result:?}");
        }
    }

    #[test]
    fn the_github_policy_refuses_http_before_a_socket_is_opened() {
        let gh = Github::new(None);
        assert_eq!(gh.schemes, Schemes::HttpsOnly, "production has exactly one value");

        let url = "http://127.0.0.1:1/asset";
        let err = transport::fetch(&test_agent(), url, gh.schemes, |req, _| req)
            .expect_err("a plain-HTTP asset URL is not something this backend may fetch");
        assert!(matches!(err, FetchError::RefusedScheme(_)), "got {err:?}");
        let err = transport::fetch(&test_agent(), url, Schemes::HttpOrHttps, |req, _| req)
            .expect_err("nothing is listening on port 1");
        assert!(matches!(err, FetchError::Http(ref inner) if matches!(**inner, ureq::Error::Transport(_))), "got {err:?}");
    }

    #[test]
    fn github_agent_refuses_a_redirect_chain_past_the_cap() {
        let server = TestServer::start(|_port| {
            let mut routes = HashMap::new();
            routes.insert("/loop", Canned::redirect("/loop"));
            routes
        });

        let url = format!("http://127.0.0.1:{}/loop", server.port);
        let err = transport::fetch(&test_agent(), &url, Schemes::HttpOrHttps, |req, _same_origin| req)
            .expect_err("must not follow forever");
        assert!(matches!(err, FetchError::TooManyRedirects), "expected TooManyRedirects, got {err:?}");
    }

    #[test]
    fn github_agent_refuses_a_bad_scheme_introduced_mid_chain() {
        let server = TestServer::start(|_port| {
            let mut routes = HashMap::new();
            routes.insert("/start", Canned::redirect("file:///nope"));
            routes
        });
        let url = format!("http://127.0.0.1:{}/start", server.port);
        let err = transport::fetch(&test_agent(), &url, Schemes::HttpOrHttps, |req, _same_origin| req)
            .expect_err("a redirect to a non-http(s) scheme must be refused, not followed");
        assert!(matches!(err, FetchError::RefusedScheme(_)), "expected a scheme refusal, got {err:?}");
    }

    #[test]
    fn authorization_survives_a_same_host_redirect_but_not_a_cross_host_one() {
        let gh = Github::new(Some("test-token"));
        let same_host_server = TestServer::start(|_port| {
            let mut routes = HashMap::new();
            routes.insert("/same", Canned::redirect("/same-dest"));
            routes.insert("/same-dest", Canned::ok());
            routes
        });
        let cross_host_server = TestServer::start(|port| {
            let mut routes = HashMap::new();
            routes.insert("/cross", Canned::redirect(format!("http://localhost:{port}/cross-dest")));
            routes.insert("/cross-dest", Canned::ok());
            routes
        });

        transport::fetch(
            &test_agent(),
            &format!("http://127.0.0.1:{}/same", same_host_server.port),
            Schemes::HttpOrHttps,
            |req, same_origin| gh.api_headers(req, same_origin, gh.upfront()),
        )
        .expect("same-host redirect should succeed");
        assert!(
            same_host_server.saw_authorization("/same-dest"),
            "a same-host redirect must keep the token"
        );

        transport::fetch(
            &test_agent(),
            &format!("http://127.0.0.1:{}/cross", cross_host_server.port),
            Schemes::HttpOrHttps,
            |req, same_origin| gh.api_headers(req, same_origin, gh.upfront()),
        )
        .expect("cross-host redirect should still succeed, just without the token");
        assert!(
            !cross_host_server.saw_authorization("/cross-dest"),
            "a cross-host redirect must NOT carry the token to the new host"
        );
    }

    #[test]
    fn download_limited_stops_reading_a_host_that_sends_past_the_cap() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback listener");
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 4096];
            let mut req = Vec::new();
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                match Read::read(&mut stream, &mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => req.extend_from_slice(&buf[..n]),
                }
            }
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
            let chunk = vec![b'A'; 64 * 1024];
            for _ in 0..64 {
                if stream.write_all(&chunk).is_err() {
                    return;
                }
            }
        });

        let gh = Github { agent: test_agent(), schemes: Schemes::HttpOrHttps, ..Github::new(None) };
        let asset = Asset {
            name: "endless".into(),
            url: String::new(),
            browser_download_url: format!("http://{addr}/endless"),
            size: 0,
        };
        let cap = 256 * 1024;
        let err = gh.download_limited(&asset, cap).expect_err("an endless body must be refused");
        assert!(
            err.to_string().contains("larger than"),
            "expected the size-cap refusal, got: {err}"
        );
    }

    #[test]
    fn a_refusal_earns_the_credential_retry_and_being_offline_does_not() {
        let gh = Github { lead_with_token: false, ..Github::new(Some("t")) };
        let seen = std::sync::Mutex::new(Vec::<Option<String>>::new());
        let answer = |kind: NetKind| {
            move |token: Option<&str>| -> Result<&'static str> {
                match token {
                    Some(_) => Ok("served"),
                    None => Err(anyhow::Error::new(kind).context("scripted refusal")),
                }
            }
        };

        let refused = answer(NetKind::Status(404));
        let got = gh.with_credentials(|t| {
            seen.lock().unwrap().push(t.map(str::to_string));
            refused(t)
        });
        assert_eq!(got.unwrap(), "served");
        assert_eq!(
            *seen.lock().unwrap(),
            [None, Some("t".to_string())],
            "anonymously first, then with the credential"
        );

        let gh = Github { lead_with_token: false, ..Github::new(Some("t")) };
        let seen = std::sync::Mutex::new(Vec::<Option<String>>::new());
        let dark = answer(NetKind::Transport);
        let got = gh.with_credentials(|t| {
            seen.lock().unwrap().push(t.map(str::to_string));
            dark(t)
        });
        assert!(got.is_err(), "an unreachable host is not a credentials problem");
        assert_eq!(*seen.lock().unwrap(), [None], "asked exactly once");
    }

    #[test]
    fn only_the_source_repo_leads_with_the_credential() {
        let (tok, src) = (Some("t"), "Pr0j3ctPh03nix/client-dist-staging");
        assert!(lead_with_token(tok, src, src), "the private source repo leads with the token");
        assert!(
            !lead_with_token(tok, "Pr0j3ctPh03nix/phoenix-launcher", src),
            "a public repo must still be asked anonymously first"
        );
        assert!(
            !lead_with_token(None, src, src),
            "with no credential there is nothing to lead with"
        );
    }

    #[test]
    fn the_credential_latches_for_the_asset_download_that_follows() {
        let gh = Github { lead_with_token: false, ..Github::new(Some("t")) };
        assert_eq!(gh.upfront(), None, "nothing has been proved yet");
        gh.with_credentials(|token| match token {
            Some(_) => Ok(()),
            None => Err(anyhow::Error::new(NetKind::Status(404)).context("private")),
        })
        .expect("the credential retry serves it");
        assert_eq!(gh.upfront(), Some("t"), "and the download that follows inherits it");

        let gh = Github { lead_with_token: false, ..Github::new(Some("t")) };
        gh.with_credentials(|_| Ok(())).unwrap();
        assert_eq!(gh.upfront(), None);
    }
}
