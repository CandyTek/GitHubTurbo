//! Passive, in-memory hints for the next connection to a file host. A TLS
//! tunnel has no file boundaries: never splice, replay or classify requests.
use super::*;
use std::sync::Mutex as Lock;

const WINDOW: Duration = Duration::from_secs(4);
const MAX_GAP: Duration = Duration::from_secs(1);
const FRESH: Duration = Duration::from_secs(180);

pub(super) fn enabled(options: &Optimization, host: &str) -> bool {
    match host {
        "release-assets.githubusercontent.com" | "objects.githubusercontent.com" => {
            options.download_boost
        }
        "codeload.github.com" => options.archive_race,
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Pending,
    Checking,
    Ready(SocketAddr),
    Trying(SocketAddr),
    Preferred(SocketAddr),
    Retired,
}

#[derive(Clone, Copy)]
struct Hint {
    at: Instant,
    slow: SocketAddr,
    phase: Phase,
}

#[derive(Clone, Copy)]
pub(super) struct Choice {
    at: Instant,
    pub address: SocketAddr,
}

#[derive(Default)]
pub(crate) struct History {
    generation: AtomicU64,
    // At most one experiment per file host per three minutes. Keep both
    // successes and failures here, separate from normal verified routes.
    recent: Lock<HashMap<&'static str, Hint>>,
    changed: tokio::sync::Notify,
    pub detected: AtomicU64,
    pub switched: AtomicU64,
    pub retained: AtomicU64,
    pub retired: AtomicU64,
}

impl History {
    pub fn reset(&self) {
        if let Ok(mut recent) = self.recent.lock() {
            self.generation.fetch_add(1, Ordering::Relaxed);
            recent.clear();
        }
    }

    pub(super) fn epoch(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    pub(super) fn take(&self, host: &'static str) -> Option<Choice> {
        let mut entries = self.recent.lock().ok()?;
        let hint = entries.get_mut(host)?;
        if hint.at.elapsed() >= FRESH {
            entries.remove(host);
            return None;
        }
        // Never wait for address discovery in a client's connect path.
        let address = match hint.phase {
            Phase::Ready(addr) => {
                hint.phase = Phase::Trying(addr);
                addr
            }
            Phase::Preferred(addr) => addr,
            _ => return None,
        };
        Some(Choice {
            address,
            at: hint.at,
        })
    }

    /// A TCP or TLS handshake says nothing about sustained throughput. Only
    /// the stream that used this choice can promote it. A late success must
    /// never resurrect a retired address or affect a newer experiment.
    pub(super) fn feedback(&self, host: &'static str, choice: Choice, good: bool) {
        let Ok(mut entries) = self.recent.lock() else {
            return;
        };
        let Some(hint) = entries.get_mut(host) else {
            return;
        };
        if hint.at != choice.at || hint.at.elapsed() >= FRESH {
            return;
        }
        let trying = hint.phase == Phase::Trying(choice.address);
        if good && trying {
            hint.phase = Phase::Preferred(choice.address);
            self.retained.fetch_add(1, Ordering::Relaxed);
        } else if !good && (trying || hint.phase == Phase::Preferred(choice.address)) {
            hint.phase = Phase::Retired;
            self.retired.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn report(&self, host: &'static str, epoch: u64, slow: SocketAddr, now: Instant) {
        let Ok(mut entries) = self.recent.lock() else {
            return;
        };
        if self.epoch() != epoch
            || entries
                .get(host)
                .is_some_and(|h| now.duration_since(h.at) < FRESH)
        {
            return;
        }
        entries.insert(
            host,
            Hint {
                at: now,
                slow,
                phase: Phase::Pending,
            },
        );
        self.detected.fetch_add(1, Ordering::Relaxed);
        self.changed.notify_one();
    }

    fn pending(&self) -> Option<(&'static str, Hint)> {
        let mut entries = self.recent.lock().ok()?;
        let (host, hint) = entries
            .iter_mut()
            .find(|(_, h)| h.phase == Phase::Pending)?;
        hint.phase = Phase::Checking;
        Some((*host, *hint))
    }

    fn finish(&self, host: &'static str, previous: Hint, other: SocketAddr) {
        if let Ok(mut entries) = self.recent.lock() {
            if let Some(hint) = entries.get_mut(host) {
                if hint.at == previous.at
                    && hint.slow == previous.slow
                    && other != hint.slow
                    && hint.phase == Phase::Checking
                {
                    hint.phase = Phase::Ready(other);
                }
            }
        }
    }

    /// Only enabled file flows can enqueue work. A single worker bounds the
    /// cost, and the owner drops it together with the tunnel on disconnect.
    pub(crate) async fn prepare(&self, state: &Arc<State>) {
        loop {
            self.changed.notified().await;
            while let Some((host, hint)) = self.pending() {
                if let Ok(Ok(other)) = timeout(
                    Duration::from_secs(4),
                    Box::pin(alternative(state, host, hint.slow)),
                )
                .await
                {
                    self.finish(host, hint, other);
                }
            }
        }
    }

    pub(super) fn watch(
        self: &Arc<Self>,
        host: &'static str,
        address: SocketAddr,
        epoch: u64,
    ) -> Watch {
        Watch {
            choice: None,
            history: self.clone(),
            host,
            address,
            epoch,
            elapsed: None,
            bytes: 0,
        }
    }
}

pub(super) struct Watch {
    pub(super) choice: Option<Choice>,
    history: Arc<History>,
    host: &'static str,
    address: SocketAddr,
    epoch: u64,
    elapsed: Option<(Instant, Instant)>,
    bytes: u64,
}

impl Watch {
    pub(super) fn failed(&self) {
        if let Some(choice) = self.choice {
            self.history.feedback(self.host, choice, false);
        }
    }

    /// Only measure a continuous stream. A long gap could be idle keep-alive,
    /// server-side archive creation, or the app pausing its reader.
    pub fn received(&mut self, now: Instant, n: usize) -> bool {
        if self.epoch != self.history.epoch() {
            return true;
        }
        let (start, last) = self.elapsed.get_or_insert((now, now));
        if now.duration_since(*last) > MAX_GAP {
            *start = now;
            self.bytes = 0;
        }
        *last = now;
        self.bytes += n as u64;
        let duration = now.duration_since(*start);
        // On a very slow connection it can take longer than four seconds
        // to accumulate a meaningful sample. Do not discard it every window.
        if self.bytes < 128 * 1024 || (duration < WINDOW && self.bytes < 2 * 1024 * 1024) {
            return false;
        }
        if routing::slow_flow(self.bytes, duration) {
            if self.choice.is_some() {
                self.failed();
            } else {
                self.history
                    .report(self.host, self.epoch, self.address, now);
            }
            return true;
        }
        if self.bytes >= 2 * 1024 * 1024 {
            if let Some(choice) = self.choice {
                self.history.feedback(self.host, choice, true);
            }
        }
        self.bytes = 0;
        self.elapsed = None;
        false
    }
}

/// Validate at most two alternatives in the background. The Android
/// probe checks TLS only and never sends an HTTP request.
async fn alternative(
    state: &Arc<State>,
    host: &'static str,
    avoid: SocketAddr,
) -> Result<SocketAddr> {
    let candidates = state
        .alternatives(host, Some(&Route::Direct(avoid)), Traffic::Bulk)
        .await;
    let addresses = candidates
        .into_iter()
        .filter_map(|route| match route {
            Route::Direct(addr) if addr != avoid => Some(addr),
            _ => None,
        })
        .take(2)
        .collect();
    match state.probe_addresses_for(host, addresses, true).await? {
        Route::Direct(addr) => Ok(addr),
        _ => Err(err("no alternate direct address")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ZIP: &str = "codeload.github.com";

    #[test]
    fn only_opted_in_file_hosts_are_measured() {
        let mut options = Optimization::default();
        assert!(!enabled(&options, ZIP));
        options.archive_race = true;
        assert!(enabled(&options, ZIP));
        assert!(!enabled(&options, "release-assets.githubusercontent.com"));
        options.download_boost = true;
        assert!(enabled(&options, "release-assets.githubusercontent.com"));
        assert!(!enabled(&options, "github.com"));
        assert!(!enabled(&options, "api.github.com"));
    }

    #[test]
    fn continuous_slow_data_issues_one_short_lived_hint() {
        let history = Arc::new(History::default());
        let addr = "140.82.113.3:443".parse().unwrap();
        let mut watch = history.watch(ZIP, addr, history.epoch());
        let now = Instant::now();
        for i in 0..=8 {
            assert_eq!(
                watch.received(now + Duration::from_millis(i * 500), 80 * 1024),
                i == 8
            );
        }
        assert_eq!(history.detected.load(Ordering::Relaxed), 1);
        assert_eq!(history.switched.load(Ordering::Relaxed), 0);
        assert!(history.take("api.github.com").is_none());
        assert!(history.take(ZIP).is_none());
        let (_, hint) = history.pending().unwrap();
        assert!(history.pending().is_none());
        let other = "140.82.113.4:443".parse().unwrap();
        history.finish(ZIP, hint, addr);
        assert!(history.take(ZIP).is_none());
        history.finish(ZIP, hint, other);
        assert_eq!(history.take(ZIP).unwrap().address, other);
        assert!(history.take(ZIP).is_none());
        history.reset();
        history.report(ZIP, history.epoch(), addr, now - FRESH);
        let (_, expired) = history.pending().unwrap();
        history.finish(ZIP, expired, other);
        assert!(history.take(ZIP).is_none());
    }

    #[tokio::test]
    async fn idle_worker_and_stale_results_cannot_affect_new_connections() {
        let history = History::default();
        let config = serde_json::from_str(include_str!("../../config.json")).unwrap();
        let state = State::new(config).unwrap();
        assert!(timeout(Duration::from_millis(5), history.prepare(&state))
            .await
            .is_err());
        assert!(state.routes.lock().await.is_empty());
        let addr = "140.82.113.3:443".parse().unwrap();
        history.report(ZIP, history.epoch(), addr, Instant::now());
        let (_, stale) = history.pending().unwrap();
        history.report(ZIP, history.epoch(), addr, Instant::now());
        assert!(history.pending().is_none());
        history.reset();
        history.finish(ZIP, stale, "140.82.113.4:443".parse().unwrap());
        assert!(history.take(ZIP).is_none());
    }

    #[tokio::test]
    async fn an_unfinished_check_cannot_block_a_download_and_a_ready_route_is_used_once() {
        let original = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let alternate = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let old = original.local_addr().unwrap();
        let next = alternate.local_addr().unwrap();
        let mut config: crate::Config =
            serde_json::from_str(include_str!("../../config.json")).unwrap();
        config.optimization.archive_race = true;
        let state = State::new(config).unwrap();
        state.cache_route(ZIP, Route::Direct(old)).await;
        let strategy = crate::vpn::strategy::Strategy::default();
        strategy.verify_first.store(true, Ordering::Relaxed);
        let history = &strategy.history;
        history.report(ZIP, history.epoch(), old, Instant::now());
        let (_, checking) = history.pending().unwrap();
        // Deliberately withhold the alternate. The cached, working address
        // must still accept new connections while validation is in flight.
        let first = timeout(
            Duration::from_millis(650),
            strategy.connect(state.clone(), ZIP),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(first.stream.peer_addr().unwrap(), old);
        assert_eq!(history.switched.load(Ordering::Relaxed), 0);
        history.finish(ZIP, checking, next);
        let mut second = strategy.connect(state.clone(), ZIP).await.unwrap();
        assert_eq!(second.stream.peer_addr().unwrap(), next);
        assert_eq!(history.switched.load(Ordering::Relaxed), 1);
        assert_eq!(strategy.extra.load(Ordering::Relaxed), 0);
        assert!(history.take(ZIP).is_none());

        // Fast TCP setup on a bad CDN edge must not poison the shared
        // route cache, the next VPN connection, or the built-in downloader.
        let now = Instant::now();
        let watch = second.watch.as_mut().unwrap();
        for i in 0..=8 {
            assert_eq!(
                watch.received(now + Duration::from_millis(500 * i), 48 * 1024),
                i == 8
            );
        }
        let third = strategy.connect(state.clone(), ZIP).await.unwrap();
        assert_eq!(third.stream.peer_addr().unwrap(), old);
        assert_eq!(history.retired.load(Ordering::Relaxed), 1);
        assert_eq!(history.retained.load(Ordering::Relaxed), 0);
        assert!(history.pending().is_none());
        assert_eq!(state.connect(ZIP).await.unwrap().peer_addr().unwrap(), old);
    }

    #[test]
    fn very_slow_continuous_data_gets_time_to_reach_the_sample_floor() {
        let history = Arc::new(History::default());
        let addr = "140.82.113.3:443".parse().unwrap();
        let mut watch = history.watch(ZIP, addr, history.epoch());
        let now = Instant::now();
        for i in 0..16 {
            assert_eq!(
                watch.received(now + Duration::from_millis(i * 500), 8 * 1024),
                i == 15
            );
        }
        let (host, hint) = history.pending().unwrap();
        assert_eq!(host, ZIP);
        assert_eq!(hint.slow, addr);
    }

    #[test]
    fn a_fast_trial_can_be_reused_but_a_slowdown_retires_it_for_this_window() {
        let history = Arc::new(History::default());
        let primary = "140.82.113.3:443".parse().unwrap();
        let other = "140.82.113.4:443".parse().unwrap();
        let now = Instant::now();
        history.report(ZIP, history.epoch(), primary, now);
        let (_, hint) = history.pending().unwrap();
        history.finish(ZIP, hint, other);
        let mut watch = history.watch(ZIP, other, history.epoch());
        let choice = history.take(ZIP).unwrap();
        watch.choice = Some(choice);

        // A good first byte or a tiny response alone is insufficient.
        assert!(!watch.received(now, 16 * 1024));
        assert!(history.take(ZIP).is_none());
        for i in 1..=8 {
            assert!(!watch.received(now + Duration::from_millis(i * 400), 256 * 1024));
        }
        assert_eq!(history.take(ZIP).unwrap().address, other);
        assert_eq!(history.retained.load(Ordering::Relaxed), 1);
        assert_eq!(history.take(ZIP).unwrap().address, other);
        for i in 0..=8 {
            assert_eq!(
                watch.received(now + Duration::from_millis(4000 + i * 500), 64 * 1024),
                i == 8
            );
        }
        history.feedback(ZIP, choice, true);
        history.report(ZIP, history.epoch(), primary, now + Duration::from_secs(9));
        history.report(ZIP, history.epoch(), other, now + Duration::from_secs(12));
        assert!(history.take(ZIP).is_none());
        assert!(history.pending().is_none());
        assert_eq!(history.retired.load(Ordering::Relaxed), 1);
        assert_eq!(history.detected.load(Ordering::Relaxed), 1);

        // After the window, a new experiment is allowed. A stale read
        // from a connection on the old route cannot approve it.
        history.report(ZIP, history.epoch(), primary, now + FRESH);
        let (_, fresh) = history.pending().unwrap();
        history.finish(ZIP, fresh, other);
        let latest = history.take(ZIP).unwrap();
        history.feedback(ZIP, choice, true);
        assert!(history.take(ZIP).is_none());
        history.feedback(ZIP, latest, true);
        let mut resumed = history.watch(ZIP, other, history.epoch());
        resumed.choice = history.take(ZIP);
        assert_eq!(resumed.choice.unwrap().address, other);
        resumed.failed();
        assert!(history.take(ZIP).is_none());
        assert_eq!(history.retired.load(Ordering::Relaxed), 2);
        history.reset();
        assert!(history.take(ZIP).is_none());
    }

    #[test]
    fn healthy_or_idle_connections_and_previous_networks_are_ignored() {
        let history = Arc::new(History::default());
        let mut watch = history.watch(ZIP, "140.82.113.4:443".parse().unwrap(), history.epoch());
        let now = Instant::now();
        for i in 0..=8 {
            assert!(!watch.received(now + Duration::from_millis(500 * i), 512 * 1024));
            assert!(!watch.received(now + Duration::from_millis(500 * i), 32));
        }
        for i in 0..=8 {
            assert!(!watch.received(now + Duration::from_secs(6 + i * 2), 64 * 1024));
        }
        history.reset();
        assert!(watch.received(now + Duration::from_secs(23), 64 * 1024));
        assert!(history.take(ZIP).is_none());
    }
}
