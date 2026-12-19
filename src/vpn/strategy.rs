//! Delay speculative work on healthy networks. A slow system lookup or
//! connect can race the existing TLS-checked route. No application bytes
//! are read by either candidate until exactly one socket has been selected.
use super::*;
use std::{future::Future, sync::atomic::AtomicBool};

const HEAD_START: Duration = Duration::from_millis(160);

#[derive(Default)]
pub(crate) struct Strategy {
    pub verify_first: AtomicBool,
    pub extra: AtomicU64,
    pub won: AtomicU64,
    pub last_ms: AtomicU64,
    pub history: Arc<bulk::History>,
}

pub(crate) struct Connected {
    pub stream: TcpStream,
    pub(super) watch: Option<bulk::Watch>,
}

impl Strategy {
    pub async fn connect(&self, state: Arc<State>, host: &'static str) -> Result<Connected> {
        let start = Instant::now();
        let monitor = bulk::enabled(&state.optimization(), host);
        let epoch = self.history.epoch();
        let prepared = if monitor {
            self.history.take(host)
        } else {
            None
        };
        let mut used = None;
        let stream = if let Some(choice) = prepared {
            let route = Route::Direct(choice.address);
            let other = async { state.dial(host, &route).await.map(|s| (s, true)) };
            let fallback = async {
                Box::pin(self.normal(&state, host))
                    .await
                    .map(|s| (s, false))
            };
            let result = self.choose(other, fallback).await;
            if matches!(result, Ok((_, true))) && epoch == self.history.epoch() {
                self.history.switched.fetch_add(1, Ordering::Relaxed);
                used = Some(choice);
            } else {
                self.history.feedback(host, choice, false);
            }
            result?.0
        } else {
            self.normal(&state, host).await?
        };
        self.last_ms
            .store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
        let watch = if monitor {
            stream.peer_addr().ok().map(|address| {
                let mut watch = self.history.watch(host, address, epoch);
                watch.choice = used;
                watch
            })
        } else {
            None
        };
        Ok(Connected { stream, watch })
    }

    async fn normal(&self, state: &Arc<State>, host: &'static str) -> Result<TcpStream> {
        let checked = self.verify_first.load(Ordering::Relaxed);
        let traffic = Traffic::classify(host, "/");
        // The shared route cache contains only verified routes. Never insert
        // an Android DNS answer into it just because a TCP connection worked.
        let cached = state
            .routes
            .lock()
            .await
            .get(&traffic.key(host))
            .is_some_and(|entry| state.route_fresh(host, traffic, entry));
        // The full route-selection future contains TLS and DNS races. Keep
        // it off the tunnel thread's stack and allocate it only if polled.
        let verified = async { Box::pin(state.connect(host)).await };
        if checked {
            verified.await
        } else if cached {
            self.choose(verified, system(state, host)).await
        } else {
            self.choose(system(state, host), verified).await
        }
    }

    async fn choose<T>(
        &self,
        first: impl Future<Output = Result<T>>,
        backup: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        tokio::pin!(first);
        let early = tokio::time::timeout(HEAD_START, &mut first).await;
        if let Ok(Ok(stream)) = early {
            return Ok(stream);
        }
        self.extra.fetch_add(1, Ordering::Relaxed);
        let second = async {
            let stream = backup.await?;
            self.won.fetch_add(1, Ordering::Relaxed);
            Ok(stream)
        };
        if early.is_ok() {
            // The first candidate already failed. Never poll a completed future.
            return second.await;
        }
        tokio::pin!(second);
        tokio::select! {
            primary = &mut first => match primary {
                Ok(stream) => Ok(stream),
                Err(_) => second.await,
            },
            other = &mut second => match other {
                Ok(stream) => Ok(stream),
                Err(_) => first.await,
            },
        }
    }
}

/// This UID is excluded by VpnService's per-app allowlist. Resolve on
/// Android's current underlying network and keep its normal address order.
async fn system(state: &State, host: &'static str) -> Result<TcpStream> {
    let candidate = tokio::net::lookup_host((host, 443))
        .await?
        .filter(|addr| public_ip(addr.ip()))
        .map(Route::Direct)
        .find(|route| state.family_usable(route) && !state.health.bad(host, route))
        .ok_or_else(|| err("no usable system route"))?;
    state.dial(host, &candidate).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::{pending, ready};

    #[tokio::test]
    async fn checked_mode_reuses_a_cached_route_without_an_external_lookup() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let config = serde_json::from_str(include_str!("../../config.json")).unwrap();
        let state = State::new(config).unwrap();
        state
            .cache_route("codeload.github.com", Route::Direct(address))
            .await;
        let strategy = Arc::new(Strategy::default());
        strategy.verify_first.store(true, Ordering::Relaxed);
        let connected = strategy
            .connect(state, "codeload.github.com")
            .await
            .unwrap();
        assert_eq!(connected.stream.peer_addr().unwrap(), address);
        assert_eq!(strategy.extra.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn a_fast_connection_never_polls_the_spare() {
        let strategy = Strategy::default();
        let result = strategy
            .choose(ready(Ok(42)), async { panic!("extra work on a fast path") })
            .await;
        assert_eq!(result.unwrap(), 42);
        assert_eq!(strategy.extra.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn failures_and_stalls_allow_a_single_spare() {
        let strategy = Strategy::default();
        let failed = || ready(Err(err("blocked")));
        assert_eq!(strategy.choose(failed(), ready(Ok(8))).await.unwrap(), 8);
        assert_eq!(strategy.choose(pending(), ready(Ok(9))).await.unwrap(), 9);
        assert!(strategy.choose::<i32>(failed(), failed()).await.is_err());
        assert_eq!(strategy.extra.load(Ordering::Relaxed), 3);
        assert_eq!(strategy.won.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn a_failed_spare_does_not_cancel_the_working_connection() {
        let strategy = Strategy::default();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let result = strategy
            .choose(async { Ok(rx.await?) }, async {
                tx.send(17).unwrap();
                Err(err("spare failed"))
            })
            .await;
        assert_eq!(result.unwrap(), 17);
        assert_eq!(strategy.won.load(Ordering::Relaxed), 0);
    }
}
