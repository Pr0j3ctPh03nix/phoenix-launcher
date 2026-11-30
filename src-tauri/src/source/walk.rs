use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::Result;

use crate::config::{self, Settings, Source};
use crate::downloader::{Asset, Downloader, Release};
use crate::engine;
use crate::github::Github;
use crate::manifest::{UnsupportedCodec, UnsupportedSchema};
use crate::mirror::Mirror;
use crate::trust::Payload;

use super::registry::{next, ranking, report_active, report_failed};

pub(crate) type Dial = Box<dyn Fn(&Source) -> Arc<dyn Downloader> + Send + Sync>;

fn default_repo(payload: Payload) -> &'static str {
    match payload {
        Payload::Mod => config::DEFAULT_REPO,
        Payload::Launcher => config::DEFAULT_LAUNCHER_REPO,
        Payload::Game => config::DEFAULT_GAME_REPO,
        Payload::Mirrors => config::DEFAULT_MIRRORS_REPO,
    }
}

pub(super) fn dial_for(settings: &Settings, repo: &str, payload: Payload) -> (Dial, Vec<Source>) {
    let ranking = match repo == default_repo(payload) {
        true => ranking(),
        false => vec![Source::default()],
    };
    let settings = settings.clone();
    let repo = repo.to_string();
    let dial: Dial = Box::new(move |s: &Source| match s.key() {
        None => Arc::new(Github::for_repo(&settings, &repo)) as Arc<dyn Downloader>,
        Some(url) => Arc::new(Mirror::new(url, payload)),
    });
    (dial, ranking)
}

fn ours(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<UnsupportedSchema>().is_some()
            || c.downcast_ref::<UnsupportedCodec>().is_some()
            || c.downcast_ref::<engine::Cancelled>().is_some()
    })
}

pub fn with_active<T>(
    settings: &Settings,
    repo: &str,
    payload: Payload,
    tag: Option<&str>,
    op: impl Fn(&dyn Downloader, &Release) -> Result<T>,
) -> Result<T> {
    let (dial, ranking) = dial_for(settings, repo, payload);
    walk(&dial, &ranking, repo, tag, op)
}

pub fn with_active_dl<T>(
    settings: &Settings,
    repo: &str,
    payload: Payload,
    op: impl Fn(&dyn Downloader) -> Result<T>,
) -> Result<T> {
    let (dial, ranking) = dial_for(settings, repo, payload);
    each_source(&ranking, &mut HashSet::new(), |source| op(dial(source).as_ref()))
}

pub(crate) fn walk<T>(
    dial: &Dial,
    ranking: &[Source],
    repo: &str,
    tag: Option<&str>,
    op: impl Fn(&dyn Downloader, &Release) -> Result<T>,
) -> Result<T> {
    each_source(ranking, &mut HashSet::new(), |source| {
        let dl = dial(source);
        let release = dl.fetch_release(repo, tag)?;
        op(dl.as_ref(), &release)
    })
}

pub(super) fn each_source<T>(
    ranking: &[Source],
    tried: &mut HashSet<Option<String>>,
    attempt: impl Fn(&Source) -> Result<T>,
) -> Result<T> {
    let mut last: Option<anyhow::Error> = None;
    while let Some(source) = next(ranking, tried) {
        match attempt(source) {
            Ok(v) => {
                report_active(source.key());
                return Ok(v);
            }
            Err(e) if ours(&e) => {
                report_active(source.key());
                return Err(e);
            }
            Err(e) => {
                report_failed(source.key());
                tried.insert(source.url.clone());
                last = Some(e);
            }
        }
    }
    Err(match last {
        Some(e) => e.context("every download source failed"),
        None => anyhow::anyhow!("no download source is configured"),
    })
}

pub(super) struct Opened {
    pub(super) key: Option<String>,
    pub(super) dl: Arc<dyn Downloader>,
    pub(super) release: Release,
}

pub(super) fn open_one(
    dial: &Dial,
    source: &Source,
    repo: &str,
    payload: Payload,
    tag: Option<&str>,
) -> Result<Opened> {
    let dl = dial(source);
    let release = dl.fetch_release(repo, tag)?;
    let release = match payload {
        Payload::Game if !dl.content_addressed() => {
            engine::merged_game_release(dl.as_ref(), repo, release)?
        }
        _ => release,
    };
    Ok(Opened { key: source.url.clone(), dl, release })
}

pub(super) fn open_next(
    dial: &Dial,
    ranking: &[Source],
    repo: &str,
    payload: Payload,
    tag: Option<&str>,
    tried: &mut HashSet<Option<String>>,
) -> Result<Opened> {
    each_source(ranking, tried, |source| open_one(dial, source, repo, payload, tag))
}

fn by_content(sha256: &str, size: u64) -> Asset {
    Asset {
        name: sha256.to_string(),
        url: String::new(),
        browser_download_url: String::new(),
        size,
    }
}

pub fn asset_for(
    dl: &dyn Downloader,
    release: &Release,
    name: &str,
    sha256: &str,
    size: u64,
) -> Option<Asset> {
    match dl.content_addressed() {
        true => Some(by_content(sha256, size)),
        false => release.asset(name).cloned(),
    }
}

pub struct Resolved {
    dl: Arc<dyn Downloader>,
    index: HashMap<String, Asset>,
    by_hash: bool,
}

impl Resolved {
    pub fn new(dl: Arc<dyn Downloader>, release: &Release) -> Self {
        let by_hash = dl.content_addressed();
        let index = match by_hash {
            true => HashMap::new(),
            false => release.assets.iter().map(|a| (a.name.clone(), a.clone())).collect(),
        };
        Self { dl, index, by_hash }
    }

    pub fn dl(&self) -> &dyn Downloader {
        self.dl.as_ref()
    }

    pub fn asset_for(&self, name: &str, sha256: &str, size: u64) -> Option<Asset> {
        match self.by_hash {
            true => Some(by_content(sha256, size)),
            false => self.index.get(name).cloned(),
        }
    }

    pub fn carries(&self, name: &str) -> bool {
        self.by_hash || self.index.contains_key(name)
    }
}
