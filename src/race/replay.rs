//! One last attempt for an early stall on an anonymous Git pack or archive.
//!
//! A second request can generate a different pack, ZIP timestamp or branch
//! head. Equality of an ETag or a short sample is insufficient. Keep every
//! byte returned so far, up to a hard cap, and compare the replacement from
//! byte zero. Switch only if its complete prefix matches and it is ahead.
//! No tasks outlive the downstream response.
use super::*;
use futures_util::future::BoxFuture;
use std::{future::Future, task::Context};
use tokio::{sync::OwnedSemaphorePermit, time::Sleep};

const MAX_PREFIX: usize = 8 * 1024 * 1024;
const SILENCE: Duration = Duration::from_millis(2500);
const WINDOW: Duration = Duration::from_secs(6);
const MIN_RATE: f64 = 64. * 1024.;
const CHASE_LIMIT: Duration = Duration::from_secs(60);
type Read = Poll<Option<Result<Frame<Bytes>>>>;

enum Phase {
    Watching,
    Opening(BoxFuture<'static, Result<(HttpBody, Lease)>>),
    Comparing(HttpBody, Lease),
    Done,
    Switched,
}

pub struct Replay {
    _permit: OwnedSemaphorePermit,
    plan: Plan,
    request: Option<Request<HttpBody>>,
    response: HeaderMap,
    next: Option<Route>,
    prefix: Vec<u8>,
    chase_from: usize,
    matched: usize,
    phase: Phase,
    pending_since: Option<Instant>,
    wait: Duration,
    window_bytes: usize,
    timer: Pin<Box<Sleep>>,
    failure: Option<Box<dyn std::error::Error + Send + Sync>>,
}

fn compatible(first: &HeaderMap, other: &HeaderMap) -> bool {
    !other.contains_key("set-cookie")
        && !other.contains_key("content-range")
        && !other.contains_key("trailer")
        && [
            "content-type",
            "content-length",
            "content-encoding",
            "content-disposition",
            "content-language",
            "etag",
            "last-modified",
            "content-md5",
            "digest",
            "content-digest",
        ]
        .iter()
        .all(|name| first.get_all(*name).iter().eq(other.get_all(*name).iter()))
}

// If the original is moving again, don't spend a full minute downloading a
// second copy that is falling further behind. Allow the backup to double
// its observed closing speed before deciding it cannot catch up in time.
fn unlikely_to_catch_up(start: usize, current: usize, matched: usize, elapsed: Duration) -> bool {
    let advanced = current - start;
    if elapsed < WINDOW || advanced < 128 * 1024 || matched >= current {
        return false;
    }
    let gain = matched.saturating_sub(advanced);
    let time_left = CHASE_LIMIT.saturating_sub(elapsed);
    2 * gain as u128 * time_left.as_millis() < (current - matched) as u128 * elapsed.as_millis()
}

impl Replay {
    pub(super) fn prepare(
        state: &State,
        plan: &Plan,
        uri: hyper::Uri,
        headers: HeaderMap,
        first: &Exchange,
        next: Option<Route>,
    ) -> Option<Box<Self>> {
        let response = first.response.headers();
        if headers.contains_key("cookie")
            || headers.contains_key("authorization")
            || response.contains_key("set-cookie")
            || response.contains_key("trailer")
            || response.contains_key("content-range")
            || uri.query().is_some()
        {
            return None;
        }
        let permit = state.race_limits.replay.clone().try_acquire_owned().ok()?;
        Some(Box::new(Self {
            _permit: permit,
            plan: plan.clone(),
            request: Some(plan.request(&uri, &headers)),
            response: response.clone(),
            next,
            prefix: Vec::with_capacity(1024 * 1024),
            chase_from: 0,
            matched: 0,
            phase: Phase::Watching,
            pending_since: None,
            wait: Duration::ZERO,
            window_bytes: 0,
            timer: Box::pin(tokio::time::sleep(SILENCE)),
            failure: None,
        }))
    }
    pub fn finished(&self) -> bool {
        matches!(self.phase, Phase::Done | Phase::Switched)
    }
    pub fn switched(&self) -> bool {
        matches!(self.phase, Phase::Switched)
    }
    pub fn recovering_error(&self) -> bool {
        self.failure.is_some()
    }

    fn abandon(&mut self) -> Read {
        self.phase = Phase::Done;
        match self.failure.take() {
            Some(error) => Poll::Ready(Some(Err(error))),
            // The ordinary read was polled first and already registered its waker.
            None => Poll::Pending,
        }
    }

    fn wait_for_backup(&mut self) -> Read {
        let remaining = self
            .timer
            .deadline()
            .saturating_duration_since(Deadline::now());
        if self.failure.is_none()
            && self
                .pending_since
                .is_some_and(|at| at.elapsed() < Duration::from_secs(1))
            && unlikely_to_catch_up(
                self.chase_from,
                self.prefix.len(),
                self.matched,
                CHASE_LIMIT.saturating_sub(remaining),
            )
        {
            return self.abandon();
        }
        Poll::Pending
    }

    fn launch(&mut self, state: &Arc<State>, host: &str, lease: &Lease) {
        let state = state.clone();
        let host = host.to_owned();
        let plan = self.plan.clone();
        let request = self.request.take().unwrap();
        let original = lease.route().clone();
        let force_h1 = lease.protocol() == "http/1.1";
        let next = self.next.take();
        let headers = std::mem::take(&mut self.response);
        self.chase_from = self.prefix.len();
        self.timer.as_mut().reset(Deadline::now() + CHASE_LIMIT);
        self.phase = Phase::Opening(
            async move {
                let route = match next {
                    Some(route) => route,
                    None => state
                        .alternatives(&host, Some(&original), Traffic::Bulk)
                        .await
                        .into_iter()
                        .find(|r| address(r).is_some() && address(r) != address(&original))
                        .unwrap_or(original),
                };
                if matches!(route, Route::Proxy)
                    || state.health.bad(&host, &route)
                    || state.health.throttled(&host)
                {
                    return Err(err("no direct route for recovery"));
                }
                let spare = timeout(
                    CONNECT_LIMIT,
                    state.pool.fresh(&state, &host, &route, force_h1),
                )
                .await??;
                if state.health.throttled(&host) {
                    return Err(err("origin is rate limited"));
                }
                let stats = plan.stats(&state);
                stats.late_attempts.fetch_add(1, Ordering::Relaxed);
                stats.extra_requests.fetch_add(1, Ordering::Relaxed);
                let exchange =
                    Pool::exchange(&state, &host, spare, request, Some(GIT_HEADERS)).await?;
                if exchange.response.status() != StatusCode::OK
                    || !compatible(&headers, exchange.response.headers())
                {
                    stats.mismatches.fetch_add(1, Ordering::Relaxed);
                    return Err(err("incompatible response to recovery request"));
                }
                let (response, lease, _) = exchange.into_http();
                Ok((response.into_body(), lease))
            }
            .boxed(),
        );
    }

    pub fn poll(
        &mut self,
        cx: &mut Context<'_>,
        state: &Arc<State>,
        host: &str,
        body: &mut HttpBody,
        lease: &mut Lease,
    ) -> Read {
        // Always let the original make progress. Backpressure downstream
        // must not trigger another request when the client resumes reading.
        if self.failure.is_none() {
            match Pin::new(&mut *body).poll_frame(cx) {
                Poll::Ready(Some(Ok(frame))) => {
                    if let Some(data) = frame
                        .data_ref()
                        .filter(|d| d.len() <= MAX_PREFIX - self.prefix.len())
                    {
                        if !data.is_empty() {
                            if let Some(at) = self.pending_since.take() {
                                self.wait += at.elapsed();
                            }
                            self.prefix.extend_from_slice(data);
                            // The winning sample arrived before this window.
                            // Include it in verification, never in the new rate.
                            if !self.wait.is_zero() {
                                self.window_bytes += data.len();
                            }
                        }
                    } else {
                        self.phase = Phase::Done;
                    }
                    return Poll::Ready(Some(Ok(frame)));
                }
                Poll::Ready(None) => {
                    self.phase = Phase::Done;
                    return Poll::Ready(None);
                }
                Poll::Ready(Some(Err(e))) => {
                    lease.retire();
                    self.failure = Some(e);
                }
                Poll::Pending => {
                    if self.pending_since.is_none() {
                        self.pending_since = Some(Instant::now());
                        if matches!(self.phase, Phase::Watching) {
                            self.timer.as_mut().reset(Deadline::now() + SILENCE);
                        }
                    }
                }
            }
        }
        if matches!(self.phase, Phase::Watching) {
            let slow = self.wait >= WINDOW
                && (self.window_bytes as f64 / self.wait.as_secs_f64()) < MIN_RATE;
            if self.wait >= WINDOW {
                self.wait = Duration::ZERO;
                self.window_bytes = 0;
            }
            if !slow && self.failure.is_none() && self.timer.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            self.launch(state, host, lease);
        }
        if self.timer.as_mut().poll(cx).is_ready() {
            return self.abandon();
        }
        if let Phase::Opening(work) = &mut self.phase {
            match work.as_mut().poll(cx) {
                Poll::Ready(Ok((body, lease))) => self.phase = Phase::Comparing(body, lease),
                Poll::Ready(Err(_)) => return self.abandon(),
                Poll::Pending => return self.wait_for_backup(),
            }
        }
        let stats = self.plan.stats(state);
        while let Phase::Comparing(candidate, _) = &mut self.phase {
            let data = match Pin::new(candidate).poll_frame(cx) {
                Poll::Pending => return self.wait_for_backup(),
                Poll::Ready(Some(Ok(frame))) => match frame.into_data() {
                    Ok(data) => data,
                    Err(_) => return self.abandon(),
                },
                _ => return self.abandon(),
            };
            let remaining = &self.prefix[self.matched..];
            let overlap = remaining.len().min(data.len());
            if data[..overlap] != remaining[..overlap] {
                stats.mismatches.fetch_add(1, Ordering::Relaxed);
                return self.abandon();
            }
            self.matched += overlap;
            stats
                .discarded_prefix
                .fetch_add(overlap as u64, Ordering::Relaxed);
            if overlap < data.len() {
                let Phase::Comparing(next, winner) =
                    std::mem::replace(&mut self.phase, Phase::Switched)
                else {
                    unreachable!()
                };
                lease.retire();
                *lease = winner;
                *body = next;
                stats.late_wins.fetch_add(1, Ordering::Relaxed);
                state.health.event(host, "verified-stream-recovery");
                return Poll::Ready(Some(Ok(Frame::data(data.slice(overlap..)))));
            }
        }
        self.abandon()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stop_a_losing_chase_only_when_the_original_has_resumed() {
        let mb = 1024 * 1024;
        assert!(!unlikely_to_catch_up(mb, 2 * mb, 0, Duration::from_secs(5)));
        assert!(!unlikely_to_catch_up(mb, mb + 1, 0, WINDOW));
        assert!(unlikely_to_catch_up(mb, 2 * mb, mb, WINDOW));
        assert!(unlikely_to_catch_up(mb, 2 * mb, mb + 1024, WINDOW));
        assert!(!unlikely_to_catch_up(mb, 2 * mb, mb + mb / 2, WINDOW));
        assert!(!unlikely_to_catch_up(mb, 2 * mb, 2 * mb, WINDOW));
    }
    #[test]
    fn entity_changes_and_cookie_responses_are_rejected() {
        let mut first = HeaderMap::new();
        first.insert("content-type", "application/zip".parse().unwrap());
        first.insert("etag", "W/\"same\"".parse().unwrap());
        assert!(compatible(&first, &first));
        for (name, value) in [
            ("etag", "W/\"other\""),
            ("content-type", "text/html"),
            ("content-length", "8"),
            ("content-encoding", "br"),
            ("set-cookie", "session=x"),
        ] {
            let mut other = first.clone();
            other.insert(name, value.parse().unwrap());
            assert!(!compatible(&first, &other));
        }
    }
}
