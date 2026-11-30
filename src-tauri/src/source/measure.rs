use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::config::{Measured, Settings, Source};
use crate::mirror;
use crate::trust::Payload;

use super::registry::{begin_measuring, end_measuring};

pub(super) const MEASUREMENT_TTL: Duration = Duration::from_secs(60 * 60);
const PROBE_PAYLOAD: Payload = Payload::Mod;

pub(super) fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn aged(m: &Measured, now: u64) -> bool {
    Duration::from_secs(now.saturating_sub(m.at)) >= MEASUREMENT_TTL
}

pub(super) fn due(s: &Source, now: u64) -> bool {
    match &s.measured {
        None => true,
        Some(m) => !m.healthy() && aged(m, now),
    }
}

fn stale(s: &Source, now: u64) -> bool {
    s.measured.as_ref().is_some_and(|m| aged(m, now))
}

pub(super) fn launch_set(sources: &[Source], now: u64) -> Option<HashSet<Option<String>>> {
    sources
        .iter()
        .any(|s| due(s, now))
        .then(|| sources.iter().filter(|s| due(s, now) || stale(s, now)).map(key_of).collect())
}

pub(super) fn nothing_healthy(sources: &[Source]) -> bool {
    !sources.iter().any(|s| s.measured.as_ref().is_some_and(Measured::healthy))
}

pub(super) fn key_of(s: &Source) -> Option<String> {
    s.url.clone()
}

pub(super) fn measure(
    settings: &Settings,
    mut sources: Vec<Source>,
    want: &HashSet<Option<String>>,
) -> Vec<Source> {
    let jobs: Vec<usize> = sources
        .iter()
        .enumerate()
        .filter(|(_, s)| want.contains(&s.url))
        .map(|(i, _)| i)
        .collect();
    if jobs.is_empty() {
        return sources;
    }
    begin_measuring(want);
    let now = unix_now();
    let taken: Vec<Measured> = std::thread::scope(|scope| {
        let handles: Vec<_> = jobs
            .iter()
            .map(|&i| {
                let s = &sources[i];
                scope.spawn(move || probe(settings, s, now))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| Measured::failed(now, "the probe crashed")))
            .collect()
    });
    for (&i, m) in jobs.iter().zip(taken) {
        sources[i].measured = Some(m);
    }
    end_measuring(want);
    sources
}

fn probe(settings: &Settings, source: &Source, now: u64) -> Measured {
    match source.key() {
        None => crate::github::probe(settings, &settings.source_repo, now),
        Some(url) => mirror::probe(url, PROBE_PAYLOAD, now),
    }
}
