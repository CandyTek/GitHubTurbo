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

#[derive(Default)]
pub(crate) struct History {
    generation: AtomicU64,
    // Bounded by the three static names above. A hint is consumed once.
    recent: Lock<HashMap<&'static str, (Instant, SocketAddr)>>,
    pub detected: AtomicU64,
    pub switched: AtomicU64,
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

    pub(super) fn take(&self, host: &'static str) -> Option<SocketAddr> {
        let (time, address) = self.recent.lock().ok()?.remove(host)?;
        (time.elapsed() < FRESH).then_some(address)
    }

    pub(super) fn watch(
        self: &Arc<Self>,
        host: &'static str,
        address: SocketAddr,
        epoch: u64,
    ) -> Watch {
        Watch {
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
    history: Arc<History>,
    host: &'static str,
    address: SocketAddr,
    epoch: u64,
    elapsed: Option<(Instant, Instant)>,
    bytes: u64,
}

impl Watch {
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
        if duration < WINDOW {
            return false;
        }
        if self.bytes >= 128 * 1024 && routing::slow_flow(self.bytes, duration) {
            if let Ok(mut recent) = self.history.recent.lock() {
                if self.epoch == self.history.epoch() {
                    recent.insert(self.host, (now, self.address));
                    self.history.detected.fetch_add(1, Ordering::Relaxed);
                }
            }
            return true;
        }
        self.bytes = 0;
        self.elapsed = None;
        false
    }
}

/// Give a different, certificate-checked address a bounded head start. A
/// failed attempt falls through to the normal policy. No HTTP is sent here.
pub(super) async fn alternative(
    state: &Arc<State>,
    host: &'static str,
    avoid: SocketAddr,
) -> Result<TcpStream> {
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
    let route = state.probe_addresses_for(host, addresses, true).await?;
    let stream = state.dial(host, &route).await?;
    state.cache_route_for(host, Traffic::Bulk, route).await;
    Ok(stream)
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
        assert_eq!(history.take(ZIP), Some(addr));
        assert!(history.take(ZIP).is_none());
        history
            .recent
            .lock()
            .unwrap()
            .insert(ZIP, (now - FRESH, addr));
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
