use std::collections::HashSet;
use std::sync::{Arc, Mutex, RwLock};

use anyhow::Result;

use crate::config::{Settings, Source};
use crate::downloader::Release;
use crate::engine;
use crate::manifest::Manifest;
use crate::trust::Payload;

use super::registry::report_failed;
use super::walk::{dial_for, each_source, open_next, open_one, Dial, Resolved};

struct Live {
    gen: u64,
    key: Option<String>,
    resolved: Arc<Resolved>,
    release: Arc<Release>,
}

pub struct Wire {
    repo: String,
    payload: Payload,
    requested_tag: Option<String>,
    ranking: Vec<Source>,
    settings: Settings,
    dial: Dial,
    inner: RwLock<Live>,
    tried: Mutex<HashSet<Option<String>>>,
}

impl Wire {
    pub fn open(
        settings: &Settings,
        repo: &str,
        payload: Payload,
        tag: Option<&str>,
    ) -> Result<Self> {
        let (dial, ranking) = dial_for(settings, repo, payload);
        Self::with_dial(dial, ranking, settings, repo, payload, tag)
    }

    pub(crate) fn with_dial(
        dial: Dial,
        ranking: Vec<Source>,
        settings: &Settings,
        repo: &str,
        payload: Payload,
        tag: Option<&str>,
    ) -> Result<Self> {
        let mut tried = HashSet::new();
        let opened = open_next(&dial, &ranking, repo, payload, tag, &mut tried)?;
        Ok(Self {
            repo: repo.to_string(),
            payload,
            requested_tag: tag.map(str::to_string),
            ranking,
            settings: settings.clone(),
            dial,
            inner: RwLock::new(Live {
                gen: 0,
                key: opened.key,
                resolved: Arc::new(Resolved::new(opened.dl, &opened.release)),
                release: Arc::new(opened.release),
            }),
            tried: Mutex::new(tried),
        })
    }

    pub fn current(&self) -> (u64, Arc<Resolved>, Arc<Release>) {
        let live = self.inner.read().unwrap_or_else(|e| e.into_inner());
        (live.gen, live.resolved.clone(), live.release.clone())
    }

    pub fn release(&self) -> Arc<Release> {
        self.inner.read().unwrap_or_else(|e| e.into_inner()).release.clone()
    }

    pub fn fail(&self, seen: u64) -> Result<bool> {
        if self.inner.read().unwrap_or_else(|e| e.into_inner()).gen != seen {
            return Ok(false);
        }
        let mut tried = self.tried.lock().unwrap_or_else(|e| e.into_inner());
        let (failed_key, tag) = {
            let live = self.inner.read().unwrap_or_else(|e| e.into_inner());
            if live.gen != seen {
                return Ok(false);
            }
            (live.key.clone(), live.release.tag_name.clone())
        };
        report_failed(failed_key.as_deref());
        tried.insert(failed_key);
        let opened = open_next(
            &self.dial,
            &self.ranking,
            &self.repo,
            self.payload,
            Some(&tag),
            &mut tried,
        )?;
        let resolved = Arc::new(Resolved::new(opened.dl, &opened.release));
        let release = Arc::new(opened.release);
        let mut live = self.inner.write().unwrap_or_else(|e| e.into_inner());
        *live = Live { gen: live.gen + 1, key: opened.key, resolved, release };
        Ok(true)
    }

    pub fn manifest(&self) -> Result<Manifest> {
        let mut tried = self.tried.lock().unwrap_or_else(|e| e.into_inner());
        each_source(&self.ranking, &mut tried, |source| {
            let live = {
                let cur = self.inner.read().unwrap_or_else(|e| e.into_inner());
                (cur.key == source.url).then(|| (cur.resolved.clone(), cur.release.clone()))
            };
            let (resolved, release) = match live {
                Some(already_open) => already_open,
                None => {
                    let opened = open_one(
                        &self.dial,
                        source,
                        &self.repo,
                        self.payload,
                        self.requested_tag.as_deref(),
                    )?;
                    let resolved = Arc::new(Resolved::new(opened.dl, &opened.release));
                    let release = Arc::new(opened.release);
                    let mut cur = self.inner.write().unwrap_or_else(|e| e.into_inner());
                    *cur = Live {
                        gen: cur.gen + 1,
                        key: opened.key,
                        resolved: resolved.clone(),
                        release: release.clone(),
                    };
                    (resolved, release)
                }
            };
            engine::manifest_of(&self.settings, resolved.dl(), &release, self.payload)
        })
    }
}
