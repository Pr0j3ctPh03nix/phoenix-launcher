use std::collections::HashSet;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::config::{self, Settings, Source};
use crate::mirror;

use super::measure::{due, key_of, launch_set, measure, nothing_healthy, unix_now};
use super::registry::{adopt, ranking, set_refresh_error, snapshot};
use super::walk::each_source;

const ALL_DEAD_RETRY: Duration = Duration::from_secs(2 * 60);
const SCHEDULER_TICK: Duration = Duration::from_secs(15);

fn timer_set(
    sources: &[Source],
    now: u64,
    since_all_dead: Duration,
) -> (Option<HashSet<Option<String>>>, bool) {
    if nothing_healthy(sources) {
        return match since_all_dead >= ALL_DEAD_RETRY {
            true => (Some(sources.iter().map(key_of).collect()), true),
            false => (None, false),
        };
    }
    let retry: HashSet<Option<String>> =
        sources.iter().filter(|s| due(s, now)).map(key_of).collect();
    ((!retry.is_empty()).then_some(retry), true)
}

pub struct Outcome(mirror::Refresh);

impl Outcome {
    pub fn sources(&self) -> &[Source] {
        &self.0.sources
    }

    pub fn persist(&self) -> Result<()> {
        self.0.persist()
    }
}

pub fn refresh_and_measure(settings: &Settings) -> Outcome {
    let mut refresh = refresh_list(settings);
    let now = unix_now();
    if let Some(want) = launch_set(&refresh.sources, now) {
        refresh.sources = measure(settings, std::mem::take(&mut refresh.sources), &want);
        sort(&mut refresh.sources);
    }
    Outcome(refresh)
}

fn sort(sources: &mut [Source]) {
    sources.sort_by_key(|s| config::rank(s.measured.as_ref()));
}

fn refresh_list(settings: &Settings) -> mirror::Refresh {
    let base = match mirror::bootstrap(settings) {
        Some(r) => {
            adopt(&r.sources);
            r
        }
        None => mirror::unchanged(&settings.sources),
    };
    refresh_list_with(settings, base, &|existing, source, floor| {
        mirror::refresh_from(settings, existing, source, floor)
    })
}

fn refresh_list_with(
    settings: &Settings,
    base: mirror::Refresh,
    fetch: &dyn Fn(&[Source], &Source, u64) -> mirror::Refresh,
) -> mirror::Refresh {
    let floor = base.floor(settings);
    let asked = each_source(&ranking(), &mut HashSet::new(), |source| {
        let attempt = fetch(&base.sources, source, floor);
        match &attempt.error {
            None => Ok(attempt),
            Some(why) => Err(anyhow::anyhow!("{}: {why}", source.label())),
        }
    });
    match asked {
        Ok(applied) => {
            set_refresh_error(None);
            base.then(applied)
        }
        Err(e) => {
            let why = format!("{e:#}");
            set_refresh_error(Some(why.clone()));
            let mut out = base;
            out.error = Some(why);
            out
        }
    }
}

pub fn start() {
    let settings = Settings::load();
    adopt(&settings.sources);
    std::thread::spawn(move || {
        let outcome = refresh_and_measure(&settings);
        let _ = outcome.persist();
        adopt(outcome.sources());
        scheduler();
    });
}

fn scheduler() {
    let mut last_all_dead = Instant::now();
    loop {
        std::thread::sleep(SCHEDULER_TICK);
        let sources = snapshot().sources;
        let (want, restart) = timer_set(&sources, unix_now(), last_all_dead.elapsed());
        if restart {
            last_all_dead = Instant::now();
        }
        let Some(want) = want else { continue };
        let settings = Settings::load();
        let mut refresh = mirror::unchanged(&measure(&settings, sources, &want));
        sort(&mut refresh.sources);
        let _ = refresh.persist();
        adopt(&refresh.sources);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Measured;
    use crate::downloader::fake::Fake;
    use crate::downloader::{Asset, Downloader, NetKind, Release};
    use crate::engine;
    use crate::manifest::UnsupportedSchema;
    use crate::source::measure::MEASUREMENT_TTL;
    use crate::source::registry::{clear_failed, end_measuring, report_active, set_failed};
    use crate::source::walk::{dial_for, walk, Dial};
    use crate::trust::Payload;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    const DOC: &str = r#"{"version":"1.0.0","files":[]}"#;

    static TURN: Mutex<()> = Mutex::new(());

    fn turn() -> std::sync::MutexGuard<'static, ()> {
        TURN.lock().unwrap_or_else(|e| e.into_inner())
    }

    struct Peer {
        inner: Fake,
        fails: Option<NetKind>,
        calls: AtomicU32,
    }

    impl Peer {
        fn serving() -> Arc<Self> {
            Arc::new(Self {
                inner: Fake::new("v1.0.0", DOC, vec![]),
                fails: None,
                calls: AtomicU32::new(0),
            })
        }
        fn failing(kind: NetKind) -> Arc<Self> {
            Arc::new(Self {
                inner: Fake::new("v1.0.0", DOC, vec![]),
                fails: Some(kind),
                calls: AtomicU32::new(0),
            })
        }
        fn calls(&self) -> u32 {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl Downloader for Peer {
        fn fetch_release(&self, r: &str, t: Option<&str>) -> Result<Release> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match self.fails {
                Some(k) => Err(anyhow::Error::new(k).context("scripted failure")),
                None => self.inner.fetch_release(r, t),
            }
        }
        fn fetch_releases(&self, r: &str) -> Result<Vec<Release>> {
            self.inner.fetch_releases(r)
        }
        fn download(&self, a: &Asset) -> Result<Vec<u8>> {
            self.inner.download(a)
        }
        fn download_to(
            &self,
            a: &Asset,
            d: &std::path::Path,
            r: u64,
            p: crate::downloader::ChunkProgress,
        ) -> Result<(u64, String)> {
            self.inner.download_to(a, d, r, p)
        }
    }

    fn ranked(peers: &[Arc<Peer>]) -> (Vec<Source>, Dial) {
        let sources: Vec<Source> =
            (0..peers.len()).map(|i| Source::at(format!("https://s{i}.example"))).collect();
        adopt(&sources);
        clear_failed();
        let by_key: HashMap<Option<String>, Arc<Peer>> =
            sources.iter().map(|s| s.url.clone()).zip(peers.iter().cloned()).collect();
        let dial: Dial =
            Box::new(move |s: &Source| by_key[&s.url].clone() as Arc<dyn Downloader>);
        (sources, dial)
    }

    fn read(sources: &[Source], dial: &Dial) -> Result<String> {
        walk(dial, sources, "r", None, |_dl, rel| Ok(rel.tag_name.clone()))
    }

    #[test]
    fn a_failed_source_hands_the_operation_to_the_next_and_the_operation_retries() {
        let _t = turn();
        let (a, b) = (Peer::failing(NetKind::Transport), Peer::serving());
        let (sources, dial) = ranked(&[a.clone(), b.clone()]);

        assert_eq!(read(&sources, &dial).expect("the second source serves it"), "v1.0.0");
        assert_eq!(a.calls(), 1);
        assert_eq!(b.calls(), 1);

        let snap = snapshot();
        assert!(snap.failed.contains(&sources[0].url), "A is reported failed");
        assert!(!snap.failed.contains(&sources[1].url));
        assert_eq!(snap.active, 1, "B is what the report shows as in use");
    }

    #[test]
    fn every_source_failing_reports_and_does_not_loop() {
        let _t = turn();
        let peers: Vec<Arc<Peer>> =
            (0..3).map(|_| Peer::failing(NetKind::Transport)).collect();
        let (sources, dial) = ranked(&peers);

        let err = read(&sources, &dial).unwrap_err();
        assert!(
            format!("{err:#}").contains("every download source failed"),
            "the exhausted walk has to say so: {err:#}"
        );
        for p in &peers {
            assert_eq!(p.calls(), 1, "each source is asked exactly once per operation");
        }
        let snap = snapshot();
        assert_eq!(snap.active, 2, "the last one tried stays active");
        assert!(sources.iter().all(|s| snap.failed.contains(&s.url)), "every one is reported");

        assert!(read(&sources, &dial).is_err());
        for p in &peers {
            assert_eq!(p.calls(), 2, "a second walk starts from a fresh set and asks them all");
        }
    }

    #[test]
    fn a_failure_that_is_ours_does_not_walk_the_list() {
        let _t = turn();
        let (a, b) = (Peer::serving(), Peer::serving());
        let (sources, dial) = ranked(&[a.clone(), b.clone()]);

        let err = walk(&dial, &sources, "r", None, |_dl, _rel| {
            Err::<(), _>(anyhow::Error::new(UnsupportedSchema { found: 9, supported: 3 }))
        })
        .unwrap_err();
        assert!(err.chain().any(|c| c.downcast_ref::<UnsupportedSchema>().is_some()));
        assert_eq!(a.calls(), 1);
        assert_eq!(b.calls(), 0, "the rest of the list has the same answer");
        let snap = snapshot();
        assert!(!snap.failed.contains(&sources[0].url), "the source answered");

        let (a, b) = (Peer::serving(), Peer::serving());
        let (sources, dial) = ranked(&[a.clone(), b.clone()]);
        let err = walk(&dial, &sources, "r", None, |_dl, _rel| {
            Err::<(), _>(anyhow::Error::new(engine::Cancelled))
        })
        .unwrap_err();
        assert!(err.chain().any(|c| c.downcast_ref::<engine::Cancelled>().is_some()));
        assert_eq!(b.calls(), 0, "a cancel must never advance to the next source");
    }

    #[test]
    fn github_is_ranked_as_a_peer_and_nothing_prefers_it() {
        let at = |bps: u64| Some(Measured { bytes_per_sec: Some(bps), ..Measured::blank(1000) });
        let mut sources = vec![
            Source { url: None, name: None, measured: at(1_000_000) },
            Source { url: Some("https://fast.example".into()), name: None, measured: at(5_000_000) },
        ];
        sort(&mut sources);
        assert_eq!(sources[0].url.as_deref(), Some("https://fast.example"));
        assert!(sources[1].is_github());

        let mut none = vec![Source::default(), Source::at("https://a.example")];
        sort(&mut none);
        assert!(none[0].is_github(), "a stable sort cannot invent a preference");
    }

    #[test]
    fn a_repo_the_build_does_not_name_never_dials_a_mirror() {
        let _t = turn();
        adopt(&[
            Source::default(),
            Source::at("https://m1.example"),
            Source::at("https://m2.example"),
        ]);
        let settings = Settings::default();

        let (_, ranked) = dial_for(&settings, config::DEFAULT_REPO, Payload::Mod);
        assert_eq!(ranked.len(), 3, "the default repo walks the whole ranking");

        for (repo, payload) in [
            ("someone/else", Payload::Mod),
            ("someone/game", Payload::Game),
            ("someone/launcher", Payload::Launcher),
        ] {
            let (_, ranked) = dial_for(&settings, repo, payload);
            assert_eq!(ranked, vec![Source::default()], "{repo} is a GitHub-only run");
        }

        for (repo, payload) in [
            (config::DEFAULT_GAME_REPO, Payload::Game),
            (config::DEFAULT_LAUNCHER_REPO, Payload::Launcher),
            (config::DEFAULT_MIRRORS_REPO, Payload::Mirrors),
        ] {
            assert_eq!(dial_for(&settings, repo, payload).1.len(), 3, "{repo} is not an override");
        }
    }

    #[test]
    fn adopt_never_leaves_the_registry_without_a_source() {
        let _t = turn();
        let sources = vec![Source::default(), Source::at("https://a.example")];
        adopt(&sources);
        report_active(Some("https://a.example"));
        assert_eq!(snapshot().active, 1);

        adopt(&[]);
        let snap = snapshot();
        assert_eq!(snap.sources, sources, "an empty ranking is not a ranking");
        assert_eq!(snap.active, 1, "nothing about the marker changed");

        report_active(Some("https://gone.example"));
        assert_eq!(snapshot().active, 1);
        assert!(snapshot().active < snapshot().sources.len(), "never out of range");
    }

    #[test]
    fn a_new_source_is_the_only_thing_that_starts_a_measuring_pass() {
        let hour = MEASUREMENT_TTL.as_secs();
        let healthy = |at: u64| Some(Measured { bytes_per_sec: Some(1), ..Measured::blank(at) });
        let now = 10 * hour;

        for age in [0, 3 * hour] {
            let all = vec![
                Source { url: None, name: None, measured: healthy(now - age) },
                Source { url: Some("https://a".into()), name: None, measured: healthy(now - age) },
            ];
            assert_eq!(launch_set(&all, now), None, "age {age}");
        }

        let mixed = vec![
            Source { url: None, name: None, measured: healthy(now) },
            Source {
                url: Some("https://stale".into()),
                name: None,
                measured: healthy(now - 3 * hour),
            },
            Source::at("https://new"),
        ];
        let want = launch_set(&mixed, now).expect("an unmeasured source is due");
        assert_eq!(
            want,
            HashSet::from([Some("https://stale".to_string()), Some("https://new".to_string())])
        );

        let failed =
            |at: u64| Source { url: None, name: None, measured: Some(Measured::failed(at, "down")) };
        assert_eq!(launch_set(&[failed(now)], now), None, "not before the TTL");
        let want = launch_set(&[failed(now - hour)], now).expect("an hour later it is");
        assert_eq!(want, HashSet::from([None]));
    }

    #[test]
    fn the_scheduler_retries_failures_hourly_and_a_dead_world_every_two_minutes() {
        let hour = MEASUREMENT_TTL.as_secs();
        let now = 10 * hour;
        let healthy = |at: u64| Some(Measured { bytes_per_sec: Some(1), ..Measured::blank(at) });
        let dead = |at: u64| Some(Measured::failed(at, "down"));
        let long = ALL_DEAD_RETRY;

        let one_works = vec![
            Source { url: None, name: None, measured: healthy(now) },
            Source { url: Some("https://a".into()), name: None, measured: dead(now) },
        ];
        assert_eq!(timer_set(&one_works, now, long), (None, true));
        let older = vec![
            Source { url: None, name: None, measured: healthy(now) },
            Source { url: Some("https://a".into()), name: None, measured: dead(now - hour) },
        ];
        assert_eq!(
            timer_set(&older, now, long),
            (Some(HashSet::from([Some("https://a".to_string())])), true)
        );

        let all_dead = vec![
            Source { url: None, name: None, measured: dead(now) },
            Source { url: Some("https://a".into()), name: None, measured: dead(now) },
        ];
        assert_eq!(timer_set(&all_dead, now, Duration::ZERO), (None, false));
        assert_eq!(
            timer_set(&all_dead, now, long),
            (Some(HashSet::from([None, Some("https://a".to_string())])), true)
        );
    }

    #[test]
    fn a_refused_list_fails_the_source_over_and_a_refusal_everywhere_is_silence() {
        let _t = turn();
        let existing = vec![Source::default(), Source::at("https://a"), Source::at("https://b")];
        adopt(&existing);
        clear_failed();
        let settings = Settings {
            sources: existing.clone(),
            max_serial_seen: [("mirrors".to_string(), 1u64)].into_iter().collect(),
            ..Settings::default()
        };
        let asked = Mutex::new(Vec::<Option<String>>::new());

        let published = vec![Source::default(), Source::at("https://published")];
        let base = mirror::unchanged(&existing);
        let out = refresh_list_with(&settings, base, &|current, source, _floor| {
            asked.lock().unwrap().push(source.url.clone());
            match source.key() {
                Some("https://b") => mirror::unchanged(&published),
                _ => {
                    let mut r = mirror::unchanged(current);
                    r.error = Some(format!("{:?} refused it", source.key()));
                    r
                }
            }
        });
        assert_eq!(
            *asked.lock().unwrap(),
            [None, Some("https://a".to_string()), Some("https://b".to_string())],
            "each source is asked once, in ranking order, until one answers"
        );
        assert_eq!(out.sources, published, "and the answer that came is the one applied");
        assert!(out.error.is_none());
        assert!(snapshot().failed.contains(&None), "the sources that refused it are reported");

        let base = mirror::unchanged(&existing);
        let out = refresh_list_with(&settings, base, &|current, source, _floor| {
            let mut r = mirror::unchanged(current);
            r.error = Some(format!("{:?} refused it", source.key()));
            r
        });
        assert_eq!(out.sources, existing, "a refusal everywhere leaves the list as it was");
        assert!(out.error.is_some());
        assert!(snapshot().refresh_error.is_some(), "the sources report says why");
    }

    #[test]
    fn a_measuring_pass_settles_only_the_sources_it_asked() {
        let _t = turn();
        let sources = vec![Source::default(), Source::at("https://a"), Source::at("https://b")];
        adopt(&sources);
        set_failed(sources.iter().map(key_of).collect());

        end_measuring(&HashSet::from([Some("https://a".to_string())]));

        let snap = snapshot();
        assert!(!snap.failed.contains(&Some("https://a".to_string())));
        assert!(
            snap.failed.contains(&None) && snap.failed.contains(&Some("https://b".to_string())),
            "unasked sources keep their failed state: {:?}",
            snap.failed
        );
        assert!(snap.measuring.is_empty(), "and nothing is left in flight");
    }

    #[test]
    fn a_fetched_list_older_than_the_baked_one_is_refused_on_first_run() {
        let _t = turn();
        let existing = vec![Source::default()];
        adopt(&existing);
        let settings = Settings { sources: existing.clone(), ..Settings::default() };
        assert_eq!(settings.serial_floor(Payload::Mirrors), 0);

        let seen = Mutex::new(Vec::<u64>::new());
        let refuse_below_floor = |current: &[Source], _source: &Source, floor: u64| {
            seen.lock().unwrap().push(floor);
            let mut r = mirror::unchanged(current);
            if 4 < floor {
                r.error = Some("serial 4 is below the floor".into());
            }
            r
        };
        let out =
            refresh_list_with(&settings, mirror::accepted_at(&existing, 5), &refuse_below_floor);

        assert_eq!(*seen.lock().unwrap(), [5]);
        assert!(out.error.is_some());
        assert!(
            out.sources.iter().any(|s| s.key() == Some("https://baked.example")),
            "a refusal leaves the accepted list as it was: {:?}",
            out.sources
        );

        let published = vec![Source::default(), Source::at("https://newer.example")];
        let out = refresh_list_with(&settings, mirror::accepted_at(&existing, 5), &|_c, _s, _f| {
            mirror::unchanged(&published)
        });
        assert_eq!(out.sources, published);
        assert!(out.error.is_none());
    }

    #[test]
    fn a_clock_that_moved_backwards_measures_nothing() {
        let future = Some(Measured { bytes_per_sec: Some(1), ..Measured::blank(9_000_000) });
        let sources = vec![Source { url: None, name: None, measured: future }];
        assert_eq!(launch_set(&sources, 1_000), None);
        assert_eq!(timer_set(&sources, 1_000, ALL_DEAD_RETRY).0, None);
    }
}
