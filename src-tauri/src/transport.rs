use std::fmt;
use std::io::Read;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use anyhow::bail;

use crate::config::Measured;
use crate::downloader::NetKind;

pub const MAX_REDIRECTS: u32 = 5;
pub const UA: &str = concat!("phoenix-launcher/", env!("CARGO_PKG_VERSION"));
pub const PROBE_BYTES: u64 = 512 * 1024;
pub const PROBE_BUDGET: Duration = Duration::from_secs(8);
pub const REASON_MAX: usize = 200;

const DL_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DL_IO_TIMEOUT: Duration = Duration::from_secs(30);
const DL_POOL_PER_HOST: usize = 12;
const PROBE_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_IO_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_POOL_PER_HOST: usize = 4;

static HTTPS_AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    make_agent(DL_CONNECT_TIMEOUT, DL_IO_TIMEOUT, DL_POOL_PER_HOST, true)
});
static DOWNLOAD_AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    make_agent(DL_CONNECT_TIMEOUT, DL_IO_TIMEOUT, DL_POOL_PER_HOST, false)
});
static PROBE_AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    make_agent(PROBE_CONNECT_TIMEOUT, PROBE_IO_TIMEOUT, PROBE_POOL_PER_HOST, false)
});

pub fn https_agent() -> ureq::Agent {
    HTTPS_AGENT.clone()
}

pub fn download_agent() -> ureq::Agent {
    DOWNLOAD_AGENT.clone()
}

pub fn probe_agent() -> ureq::Agent {
    PROBE_AGENT.clone()
}

#[derive(Debug)]
pub enum FetchError {
    Http(Box<ureq::Error>),
    TooManyRedirects,
    BadRedirect(&'static str),
    RefusedScheme(&'static str),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FetchError::Http(e) => write!(f, "{e}"),
            FetchError::TooManyRedirects => write!(f, "too many redirects (max {MAX_REDIRECTS})"),
            FetchError::BadRedirect(reason) => write!(f, "bad redirect: {reason}"),
            FetchError::RefusedScheme(reason) => write!(f, "refused: {reason}"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Schemes {
    HttpsOnly,
    HttpOrHttps,
}

pub fn make_agent(
    connect: Duration,
    io: Duration,
    pool_per_host: usize,
    https_only: bool,
) -> ureq::Agent {
    ureq::builder()
        .timeout_connect(connect)
        .timeout_read(io)
        .timeout_write(io)
        .redirects(0)
        .max_idle_connections_per_host(pool_per_host)
        .https_only(https_only)
        .build()
}

pub fn read_limited(reader: impl Read, max_bytes: u64, what: &str) -> anyhow::Result<Vec<u8>> {
    let mut buf = Vec::new();
    reader.take(max_bytes + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        bail!("{what} is larger than the {max_bytes} bytes allowed for it");
    }
    Ok(buf)
}

pub fn redact_fetch_error(e: FetchError, context: &str) -> anyhow::Error {
    match e {
        FetchError::Http(inner) => match *inner {
            ureq::Error::Status(code, _) => {
                anyhow::Error::new(NetKind::Status(code)).context(format!("HTTP {code} {context}"))
            }
            ureq::Error::Transport(t) => anyhow::Error::new(NetKind::Transport)
                .context(format!("transport error {context}: {}", t.kind())),
        },
        FetchError::TooManyRedirects => anyhow::Error::new(NetKind::Transport)
            .context(format!("too many redirects (max {MAX_REDIRECTS}) {context}")),
        FetchError::BadRedirect(reason) | FetchError::RefusedScheme(reason) => {
            anyhow::Error::new(NetKind::Transport).context(format!("{reason} {context}"))
        }
    }
}

pub fn short_reason(why: impl AsRef<str>) -> String {
    why.as_ref().chars().take(REASON_MAX).collect()
}

pub fn time_read(m: &mut Measured, mut reader: impl Read, what: &str) {
    let started = Instant::now();
    let mut buf = vec![0u8; 32 * 1024];
    let mut got: u64 = 0;
    let mut out_of_budget = false;
    loop {
        if started.elapsed() >= PROBE_BUDGET {
            out_of_budget = true;
            break;
        }
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                got += n as u64;
                if got >= PROBE_BYTES {
                    break;
                }
            }
            Err(e) => {
                if got == 0 {
                    m.error = Some(short_reason(format!("{what}: the transfer failed: {e}")));
                    return;
                }
                m.error = Some(short_reason(format!("the transfer stalled after {} KiB", got / 1024)));
                break;
            }
        }
    }
    if got == 0 {
        m.error = Some("answered, but delivered no data".to_string());
        return;
    }
    m.bytes_per_sec = Some((got as f64 / started.elapsed().as_secs_f64().max(0.001)) as u64);
    if out_of_budget && got < PROBE_BYTES {
        m.error = Some(format!("too slow — {} KiB in {}s", got / 1024, PROBE_BUDGET.as_secs()));
    }
}

pub fn fetch(
    agent: &ureq::Agent,
    url: &str,
    schemes: Schemes,
    configure: impl Fn(ureq::Request, bool) -> ureq::Request,
) -> Result<ureq::Response, FetchError> {
    let start = origin_of(url);
    let mut current = url.to_string();
    let mut chain_used_https = false;
    for _ in 0..=MAX_REDIRECTS {
        if check_hop(schemes, chain_used_https, &current)? {
            chain_used_https = true;
        }
        let same_origin = is_same_or_more_secure_origin(&start, &current);
        let resp = configure(agent.get(&current), same_origin)
            .call()
            .map_err(|e| FetchError::Http(Box::new(e)))?;
        if !(300..400).contains(&resp.status()) {
            return Ok(resp);
        }
        let loc = resp.header("Location").ok_or(FetchError::BadRedirect("no Location header"))?;
        current = resolve(&current, loc).ok_or(FetchError::BadRedirect("unresolvable redirect target"))?;
    }
    Err(FetchError::TooManyRedirects)
}

const NOT_ALLOWED: &str = "the URL's scheme is not one this fetch may use";
const DOWNGRADE: &str = "a redirect chain that has been on https may not go back to http";

fn check_hop(schemes: Schemes, chain_used_https: bool, url: &str) -> Result<bool, FetchError> {
    let secure = match url::Url::parse(url).ok().as_ref().map(url::Url::scheme) {
        Some("https") => true,
        Some("http") if schemes == Schemes::HttpOrHttps => false,
        _ => return Err(FetchError::RefusedScheme(NOT_ALLOWED)),
    };
    if !secure && chain_used_https {
        return Err(FetchError::RefusedScheme(DOWNGRADE));
    }
    Ok(secure)
}

pub fn body_of(resp: ureq::Response) -> crate::downloader::Body {
    let range_start = (resp.status() == 206)
        .then(|| {
            resp.header("Content-Range")
                .and_then(|v| v.split_whitespace().nth(1))
                .and_then(|v| v.split('-').next())
                .and_then(|v| v.parse::<u64>().ok())
        })
        .flatten();
    let content_length = resp.header("Content-Length").and_then(|v| v.parse::<u64>().ok());
    crate::downloader::Body { range_start, content_length, reader: resp.into_reader() }
}

fn origin_of(url: &str) -> Option<(String, String, Option<u16>)> {
    let u = url::Url::parse(url).ok()?;
    Some((u.scheme().to_string(), u.host_str()?.to_string(), u.port_or_known_default()))
}

fn is_same_or_more_secure_origin(
    start: &Option<(String, String, Option<u16>)>,
    current_url: &str,
) -> bool {
    let (Some((s0, h0, p0)), Some((s1, h1, p1))) = (start, origin_of(current_url)) else {
        return false;
    };
    if *h0 != h1 {
        return false;
    }
    (*s0 == s1 && *p0 == p1) || (s0 == "http" && s1 == "https" && *p0 == Some(80) && p1 == Some(443))
}

pub fn resolve(base: &str, location: &str) -> Option<String> {
    let base = url::Url::parse(base).ok()?;
    Some(base.join(location).ok()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_allowlist_and_the_no_downgrade_rule() {
        use Schemes::{HttpOrHttps, HttpsOnly};
        assert!(check_hop(HttpsOnly, false, "https://example.com/a").unwrap());
        assert!(check_hop(HttpOrHttps, false, "https://example.com/a").unwrap());
        assert!(!check_hop(HttpOrHttps, false, "http://example.com/a").unwrap());

        assert!(check_hop(HttpsOnly, false, "http://example.com/a").is_err());

        let err = check_hop(HttpOrHttps, true, "http://example.com/a")
            .expect_err("a chain that has been on https may not go back to http");
        assert!(matches!(err, FetchError::RefusedScheme(DOWNGRADE)), "got {err:?}");
        assert!(
            check_hop(HttpOrHttps, true, "https://example.com/a").unwrap(),
            "staying on https is allowed"
        );

        let refused =
            ["file:///etc/passwd", "ftp://example.com/a", "\\\\attacker\\share", "//attacker/share", ""];
        for url in refused {
            for schemes in [HttpsOnly, HttpOrHttps] {
                for chain in [false, true] {
                    let got = check_hop(schemes, chain, url);
                    assert!(
                        matches!(got, Err(FetchError::RefusedScheme(NOT_ALLOWED))),
                        "{url:?} must be refused under {schemes:?}, got {got:?}"
                    );
                }
            }
        }
    }
}
