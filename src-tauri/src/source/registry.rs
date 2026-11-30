use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use crate::config::{Settings, Source};

struct Registry {
    sources: Vec<Source>,
    active: usize,
    failed: HashSet<Option<String>>,
    measuring: HashSet<Option<String>>,
    refresh_error: Option<String>,
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

fn registry() -> &'static Mutex<Registry> {
    REGISTRY.get_or_init(|| {
        Mutex::new(Registry {
            sources: Settings::load_cached().sources,
            active: 0,
            failed: HashSet::new(),
            measuring: HashSet::new(),
            refresh_error: None,
        })
    })
}

type Sink = Box<dyn Fn() + Send + Sync>;
static SINK: Mutex<Option<Sink>> = Mutex::new(None);

pub fn on_change(sink: impl Fn() + Send + Sync + 'static) {
    *SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(sink));
}

fn notify() {
    let sink = SINK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(sink) = sink.as_ref() {
        sink();
    }
}

pub struct Snapshot {
    pub sources: Vec<Source>,
    pub active: usize,
    pub failed: HashSet<Option<String>>,
    pub measuring: HashSet<Option<String>>,
    pub refresh_error: Option<String>,
}

pub fn snapshot() -> Snapshot {
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    Snapshot {
        sources: reg.sources.clone(),
        active: reg.active,
        failed: reg.failed.clone(),
        measuring: reg.measuring.clone(),
        refresh_error: reg.refresh_error.clone(),
    }
}

pub fn adopt(sources: &[Source]) {
    if sources.is_empty() {
        return;
    }
    let initial = Mutex::new(Registry {
        sources: sources.to_vec(),
        active: 0,
        failed: HashSet::new(),
        measuring: HashSet::new(),
        refresh_error: None,
    });
    if let Err(unused) = REGISTRY.set(initial) {
        drop(unused);
        let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        reg.sources = sources.to_vec();
        reg.active = 0;
    }
    notify();
}

pub(super) fn ranking() -> Vec<Source> {
    registry().lock().unwrap_or_else(|e| e.into_inner()).sources.clone()
}

pub(super) fn next<'a>(
    ranking: &'a [Source],
    tried: &HashSet<Option<String>>,
) -> Option<&'a Source> {
    ranking.iter().find(|s| !tried.contains(&s.url))
}

pub fn report_active(key: Option<&str>) {
    mark(key, false);
}

pub fn report_failed(key: Option<&str>) {
    mark(key, true);
}

fn mark(key: Option<&str>, failed: bool) {
    {
        let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        let owned = key.map(str::to_string);
        if let Some(i) = reg.sources.iter().position(|s| s.url == owned) {
            reg.active = i;
        }
        if failed {
            reg.failed.insert(owned);
        } else {
            reg.failed.remove(&owned);
        }
    }
    notify();
}

pub(super) fn set_refresh_error(why: Option<String>) {
    registry().lock().unwrap_or_else(|e| e.into_inner()).refresh_error = why;
}

pub(super) fn begin_measuring(want: &HashSet<Option<String>>) {
    registry().lock().unwrap_or_else(|e| e.into_inner()).measuring = want.clone();
    notify();
}

pub(super) fn end_measuring(asked: &HashSet<Option<String>>) {
    {
        let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        reg.measuring.clear();
        reg.failed.retain(|k| !asked.contains(k));
    }
    notify();
}

#[cfg(test)]
pub(super) fn clear_failed() {
    registry().lock().unwrap_or_else(|e| e.into_inner()).failed.clear();
}

#[cfg(test)]
pub(super) fn set_failed(failed: HashSet<Option<String>>) {
    registry().lock().unwrap_or_else(|e| e.into_inner()).failed = failed;
}
