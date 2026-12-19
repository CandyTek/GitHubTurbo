//! Delayed duplicate requests for selected, read-only GitHub transfers.
//!
//! The ordinary request keeps its pooled connection and gets a head start.
//! If it is still slow, compare actual response bytes on independent verified
//! connections. No response bytes leave this module until one reply is chosen.
//! For a later stall, only a byte-for-byte repeat of everything already sent
//! can take over a public bulk response.
mod replay;
use super::*;
use crate::{
    forward::HttpBody,
    pool::{Exchange, Lease, Pool},
};
use bytes::{Bytes, BytesMut};
use futures_util::{future::poll_fn, stream::FuturesUnordered, FutureExt, StreamExt};
use http_body_util::{BodyExt, Full};
use hyper::{
    body::{Body, Frame},
    HeaderMap, Method, Request, StatusCode,
};
pub use replay::Replay;
use std::{pin::Pin, task::Poll};
use tokio::time::{sleep_until, Instant as Deadline};

pub const MAX_REQUEST: u64 = 1024 * 1024;
const CONNECT_LIMIT: Duration = Duration::from_secs(4);
const GIT_HEADERS: Duration = Duration::from_secs(60);

pub struct Limits {
    bulk: Semaphore,
    replay: Arc<Semaphore>,
    web: Semaphore,
    web_backups: Semaphore,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            bulk: Semaphore::new(2),
            replay: Arc::new(Semaphore::new(2)),
            web: Semaphore::new(8),
            web_backups: Semaphore::new(2),
        }
    }
}

#[derive(Default)]
pub struct Stats {
    considered: AtomicU64,
    started: AtomicU64,
    extra_requests: AtomicU64,
    kept_first: AtomicU64,
    kept_other: AtomicU64,
    steady_skips: AtomicU64,
    failed: AtomicU64,
    suppressed: AtomicU64,
    discarded_prefix: AtomicU64,
    last_decision_ms: AtomicU64,
    late_attempts: AtomicU64,
    late_wins: AtomicU64,
    mismatches: AtomicU64,
}
impl Stats {
    pub fn snapshot(&self) -> serde_json::Value {
        let get = |value: &AtomicU64| value.load(Ordering::Relaxed);
        serde_json::json!({
            "considered":get(&self.considered), "started":get(&self.started),
            "extra_requests":get(&self.extra_requests), "kept_first":get(&self.kept_first),
            "kept_other":get(&self.kept_other), "failed":get(&self.failed),
            "steady_skips":get(&self.steady_skips),
            "suppressed":get(&self.suppressed),
            "discarded_prefix_bytes":get(&self.discarded_prefix),
            "last_decision_ms":get(&self.last_decision_ms),
            "late_attempts":get(&self.late_attempts), "late_wins":get(&self.late_wins),
            "mismatches":get(&self.mismatches),
        })
    }
}

pub fn eligible(
    state: &State,
    host: &str,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
) -> bool {
    state.optimization().git_race
        && host == "github.com"
        && *method == Method::POST
        && routing::repo_path(path) == Some("git-upload-pack")
        && state.config.mode_for(host) != Mode::Proxy
        && !headers.contains_key("authorization")
        && !headers.contains_key("cookie")
        && headers.get_all("content-encoding").iter().count() <= 1
        && headers
            .get("content-encoding")
            .is_none_or(|v| v.as_bytes().eq_ignore_ascii_case(b"gzip"))
        && !headers.contains_key("x-http-method-override")
        && headers
            .get("content-type")
            .is_some_and(|v| v == "application/x-git-upload-pack-request")
        && headers
            .get("content-length")
            .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
            .is_some_and(|length| (1..=MAX_REQUEST).contains(&length))
}

/// A full clone with many refs may gzip its list of wants. Inspect a bounded
/// copy only. The upstream always gets the original bytes and encoding.
pub fn object_request(headers: &HeaderMap, body: &[u8]) -> bool {
    if !headers.contains_key("content-encoding") {
        return wants_objects(body);
    }
    use std::io::Read;
    let mut input = flate2::bufread::GzDecoder::new(body).take(MAX_REQUEST + 1);
    let mut plain = Vec::new();
    input.read_to_end(&mut plain).is_ok()
        && plain.len() as u64 <= MAX_REQUEST
        && input.into_inner().into_inner().is_empty()
        && wants_objects(&plain)
}

// Small object requests use pkt-lines. Skip v2 ls-refs, pushes and arbitrary
// payloads that merely happen to contain the word "want".
pub fn wants_objects(mut body: &[u8]) -> bool {
    while body.len() >= 4 {
        let Some(length) = std::str::from_utf8(&body[..4])
            .ok()
            .and_then(|s| usize::from_str_radix(s, 16).ok())
        else {
            return false;
        };
        if length <= 2 {
            body = &body[4..];
            continue;
        }
        let Some(payload) = body.get(4..length) else {
            return false;
        };
        if let Some(want) = payload.strip_prefix(b"want ") {
            let oid = want
                .split(|b| b.is_ascii_whitespace() || *b == 0)
                .next()
                .unwrap_or_default();
            return matches!(oid.len(), 40 | 64) && oid.iter().all(u8::is_ascii_hexdigit);
        }
        if payload.starts_with(b"command=")
            && payload.strip_suffix(b"\n").unwrap_or(payload) != b"command=fetch"
        {
            return false;
        }
        body = &body[length..];
    }
    false
}

#[derive(Clone)]
pub enum Plan {
    Git(Bytes),
    Archive,
    Metadata,
}

impl Plan {
    pub fn metadata(host: &str, path: &str) -> bool {
        host == "github.com"
            && routing::repo_path(path).is_some_and(|action| {
                [
                    "tree-commit-info/",
                    "latest-commit/",
                    "releases/expanded_assets/",
                ]
                .iter()
                .any(|prefix| {
                    action
                        .strip_prefix(prefix)
                        .is_some_and(|tail| !tail.is_empty())
                })
            })
    }
    /// Called only for bodyless GETs without protocol upgrades. Cookies on
    /// logged-in repository views stay on the same verified origin and are
    /// never cached, persisted or shared with a different request.
    pub fn read(state: &State, host: &str, uri: &hyper::Uri, headers: &HeaderMap) -> Option<Self> {
        let opt = state.optimization();
        if !(opt.repo_boost || opt.archive_race)
            || state.config.mode_for(host) == Mode::Proxy
            || [
                "range",
                "if-range",
                "if-match",
                "if-none-match",
                "if-modified-since",
                "if-unmodified-since",
                "authorization",
                "upgrade",
                "x-http-method-override",
            ]
            .iter()
            .any(|k| headers.contains_key(*k))
            || uri.query().is_some()
        {
            return None;
        }
        if opt.repo_boost && Self::metadata(host, uri.path()) {
            return Some(Self::Metadata);
        }
        let action = routing::repo_path(uri.path())?;
        if opt.archive_race
            && host == "codeload.github.com"
            && ["zip/", "legacy.zip/", "tar.gz/", "legacy.tar.gz/"]
                .iter()
                .any(|p| action.strip_prefix(p).is_some_and(|s| !s.is_empty()))
        {
            return Some(Self::Archive);
        }
        None
    }
    fn bulk(&self) -> bool {
        matches!(self, Self::Git(_) | Self::Archive)
    }
    fn stats<'a>(&self, state: &'a State) -> &'a Stats {
        match self {
            Self::Git(_) => &state.race,
            Self::Archive => &state.archive_race,
            Self::Metadata => &state.repo_boost,
        }
    }
    fn sample_size(&self) -> usize {
        if self.bulk() {
            1024 * 1024
        } else {
            256 * 1024
        }
    }
    fn head_start(&self) -> Duration {
        Duration::from_millis(match self {
            Self::Git(_) => 850,
            Self::Archive => 900,
            Self::Metadata => 650,
        })
    }
    // An expired session or a gateway can serve an HTML page with status
    // 200. Do not let that displace a slower pack, archive or JSON reply.
    fn usable_backup(&self, uri: &hyper::Uri, headers: &HeaderMap) -> bool {
        if headers.contains_key("content-range")
            || headers.get("content-length").is_some_and(|v| v == "0")
        {
            return false;
        }
        let Some(value) = headers.get("content-type") else {
            return true;
        };
        let Ok(value) = value.to_str() else {
            return false;
        };
        let mime = value
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        match self {
            Self::Git(_) => mime == "application/x-git-upload-pack-result",
            Self::Archive => matches!(
                mime.as_str(),
                "application/zip"
                    | "application/gzip"
                    | "application/x-gzip"
                    | "application/x-zip-compressed"
                    | "application/octet-stream"
                    | "application/x-tar"
            ),
            Self::Metadata
                if routing::repo_path(uri.path())
                    .is_some_and(|action| action.starts_with("releases/expanded_assets/")) =>
            {
                mime == "text/html"
            }
            Self::Metadata => mime == "application/json" || mime.ends_with("+json"),
        }
    }
    pub(super) fn request(&self, uri: &hyper::Uri, headers: &HeaderMap) -> Request<HttpBody> {
        let (method, body) = match self {
            Self::Git(bytes) => (Method::POST, bytes.clone()),
            _ => (Method::GET, Bytes::new()),
        };
        let mut request = Request::new(
            Full::new(body)
                .map_err(|never| match never {})
                .boxed_unsync(),
        );
        *request.method_mut() = method;
        *request.uri_mut() = uri.clone();
        *request.headers_mut() = headers.clone();
        request
    }

    pub async fn send(
        &self,
        state: &Arc<State>,
        host: &str,
        lease: Lease,
        request: Request<HttpBody>,
        budget: Option<Duration>,
    ) -> Result<Exchange> {
        let stats = self.stats(state);
        let slots = if self.bulk() {
            &state.race_limits.bulk
        } else {
            &state.race_limits.web
        };
        let permit = slots.try_acquire();
        if permit.is_err() || matches!(lease.route(), Route::Proxy) || state.health.throttled(host)
        {
            stats.suppressed.fetch_add(1, Ordering::Relaxed);
            return Pool::exchange(state, host, lease, request, budget).await;
        }
        stats.considered.fetch_add(1, Ordering::Relaxed);
        let original = lease.route().clone();
        let traffic = Traffic::classify(host, request.uri().path());
        let backups = async {
            let mut alternatives = state.alternatives(host, Some(&original), traffic).await;
            let mut seen = std::collections::HashSet::from([address(&original)]);
            alternatives.retain(|r| address(r).is_some() && seen.insert(address(r)));
            alternatives
        };
        self.contest(state, host, lease, request, budget, backups)
            .await
    }
}

fn address(route: &Route) -> Option<SocketAddr> {
    match route {
        Route::Direct(a) | Route::DirectNoSni(a) => Some(*a),
        Route::Proxy => None,
    }
}

// Retain one prefix per live response. On selection, put the winner's actual
// bytes and trailers back in front of its remaining stream without copying it.
struct Sample {
    index: usize,
    exchange: Exchange,
    prefix: BytesMut,
    trailers: Option<Frame<Bytes>>,
    first: Option<Instant>,
    progress: Option<Instant>,
}
// At the deadline the primary has had a head start. Account for how fast
// each reply is still advancing. Discount very short bursts and give no
// credit for future throughput to a connection that has stopped.
fn projected(bytes: u64, age: Duration, idle: Duration) -> u64 {
    if idle >= Duration::from_secs(1) {
        return 0;
    }
    bytes + bytes * 3000 / age.as_millis().max(1500) as u64
}
impl Sample {
    fn sustained(&self) -> bool {
        self.first
            .zip(self.progress)
            .is_some_and(|(first, last)| last.duration_since(first) >= Duration::from_millis(450))
    }
    fn steady_start(&self) -> bool {
        self.prefix.len() >= 512 * 1024
            && self.sustained()
            && self
                .progress
                .is_some_and(|last| last.elapsed() <= Duration::from_millis(250))
    }
    // Waiting for a whole MiB on two weak links can prolong contention for
    // seconds. Require both a sustained lead and enough time for the later
    // connection to demonstrate its actual rate. A burst alone never wins.
    fn clear_lead(&self, other: &Self) -> bool {
        let bytes = self.prefix.len();
        let behind = other.prefix.len();
        if bytes < 384 * 1024 || bytes < behind + 128 * 1024 || !self.sustained() {
            return false;
        }
        let age = other.exchange.received_at.elapsed();
        if age < Duration::from_millis(1250) {
            return false;
        }
        let rate = bytes as f64 / self.exchange.received_at.elapsed().as_secs_f64();
        let other_rate = behind as f64 / age.as_secs_f64();
        other
            .progress
            .is_none_or(|last| last.elapsed() >= Duration::from_secs(1))
            || rate >= 1.5 * other_rate
            || (self.index == 0 && age >= Duration::from_secs(2) && rate >= other_rate)
    }
    fn finish(mut self, raced: bool) -> Exchange {
        let frames = &mut self.exchange.prefix;
        let size = self.prefix.len();
        if size != 0 {
            frames.push_back(Ok(Frame::data(self.prefix.freeze())));
        }
        if let Some(frame) = self.trailers {
            frames.push_back(Ok(frame));
        }
        self.exchange.prefetched = size as u64;
        if raced {
            let tag = if self.index == 0 { "primary" } else { "backup" };
            self.exchange
                .response
                .headers_mut()
                .insert("x-github-turbo-race", tag.parse().unwrap());
        }
        self.exchange
    }
}

async fn next_frame(streams: &mut [Sample]) -> (usize, Option<Result<Frame<Bytes>>>) {
    poll_fn(|cx| {
        for (i, sample) in streams.iter_mut().enumerate() {
            if let Poll::Ready(frame) = Pin::new(sample.exchange.response.body_mut()).poll_frame(cx)
            {
                return Poll::Ready((i, frame.map(|result| result.map_err(Into::into))));
            }
        }
        Poll::Pending
    })
    .await
}

impl Plan {
    /// Only headers and the first bounded prefix are contested. Dropping the
    /// local futures cancels dials and uploads as well as losing responses.
    pub(super) async fn contest(
        &self,
        state: &Arc<State>,
        host: &str,
        primary: Lease,
        request: Request<HttpBody>,
        budget: Option<Duration>,
        alternatives: impl std::future::Future<Output = Vec<Route>> + Send,
    ) -> Result<Exchange> {
        let stats = self.stats(state);
        let budget = budget.or(Some(GIT_HEADERS));
        let original = primary.route().clone();
        let try_http1 = self.bulk() && primary.protocol() == "h2";
        let uri = request.uri().clone();
        let headers = request.headers().clone();
        let mut pending = FuturesUnordered::new();
        pending.push(
            async {
                (
                    0,
                    Pool::exchange(state, host, primary, request, budget).await,
                )
            }
            .boxed(),
        );

        let mut streams = Vec::<Sample>::new();
        let mut refused = None;
        let mut failure = None;
        let mut extra = 0usize;
        let mut remaining = if self.bulk() { 2 } else { 1 };
        let mut web_permit = None;
        let started = Deadline::now();
        let mut next = started + self.head_start();
        let mut decide = None;
        let alternatives = alternatives.shared();
        let chosen = loop {
            if streams.is_empty() && pending.is_empty() {
                if remaining == 0 {
                    if extra > 0 {
                        stats.failed.fetch_add(1, Ordering::Relaxed);
                    }
                    return refused
                        .ok_or_else(|| failure.unwrap_or_else(|| err("all read attempts failed")));
                }
                next = Deadline::now();
            }
            if streams.len() == 1 && pending.is_empty() && remaining == 0 {
                break 0;
            }
            tokio::select! {
                biased;
                Some((index, result)) = pending.next(), if !pending.is_empty() => {
                    let exchange = match result {
                        Ok(exchange) => exchange,
                        Err(error) => {
                            failure = Some(error);
                            continue;
                        }
                    };
                    let status = exchange.response.status();
                    if status != StatusCode::OK {
                        let wrong = status == StatusCode::MISDIRECTED_REQUEST ||
                            routing::wrong_edge(host, status.as_u16(), exchange.response.headers());
                        if routing::rate_limited(status.as_u16(), exchange.response.headers()) {
                            remaining = 0;
                        }
                        if index == 0 && !wrong && !status.is_server_error() {
                            return Ok(exchange);
                        }
                        if wrong {
                            state.health.fail(host, exchange.lease.route(), health::Failure::Rejected);
                        } else if status.is_server_error() {
                            state.health.fail(host, exchange.lease.route(), health::Failure::Server);
                        } else {
                            remaining = 0;
                        }
                        if refused.is_none() || index == 0 {
                            refused = Some(exchange);
                        }
                        continue;
                    }
                    if index > 0 && !self.usable_backup(&uri, exchange.response.headers()) {
                        failure = Some(err("unexpected backup representation"));
                        remaining = 0;
                        continue;
                    }
                    streams.push(Sample { index, exchange, prefix: BytesMut::new(), trailers: None, first: None, progress: None });
                    // Do not hold a slow pack indefinitely waiting for a MiB.
                    decide.get_or_insert_with(|| Deadline::now() + Duration::from_secs(if self.bulk() { 5 } else { 3 }));
                }
                _ = sleep_until(decide.unwrap_or(next)), if decide.is_some() && !streams.is_empty() => {
                    let now = Instant::now();
                    break streams.iter().enumerate().max_by_key(|(_,s)| {
                        let age = now.saturating_duration_since(s.exchange.received_at);
                        let idle = s.progress.map_or(age, |at| now.saturating_duration_since(at));
                        let size = s.prefix.len() as u64;
                        (projected(size, age, idle), size, std::cmp::Reverse(s.index))
                    }).unwrap().0;
                }
                (i, frame) = next_frame(&mut streams), if !streams.is_empty() => {
                    match frame {
                        None if streams[i].index > 0 && streams[i].prefix.is_empty() => {
                            streams.swap_remove(i);
                            failure = Some(err("empty backup response"));
                            remaining = 0;
                        }
                        None => break i,
                        Some(Err(error)) => {
                            let broken = streams.swap_remove(i);
                            stats.discarded_prefix.fetch_add(broken.prefix.len() as u64, Ordering::Relaxed);
                            broken.exchange.lease.retire();
                            state.health.fail(host, broken.exchange.lease.route(), health::Failure::Network);
                            failure = Some(error);
                            if streams.is_empty() { decide = None; }
                        }
                        Some(Ok(frame)) => match frame.into_data() {
                            Ok(chunk) => {
                                if !chunk.is_empty() {
                                    let now = Instant::now();
                                    streams[i].first.get_or_insert(now);
                                    streams[i].progress = Some(now);
                                }
                                streams[i].prefix.extend_from_slice(&chunk);
                                if streams[i].prefix.len() >= self.sample_size()
                                    || (self.bulk() && streams.len() == 2 && streams[i].clear_lead(&streams[1-i]))
                                {
                                    break i;
                                }
                            }
                            Err(trailers) => {
                                streams[i].trailers = Some(trailers);
                                break i;
                            }
                        }
                    }
                }
                // Never open a third simultaneous copy. Keep the spare attempt
                // available if one of two live dials fails after this timer.
                _ = sleep_until(next), if remaining > 0 && streams.len() + pending.len() < 2 => {
                    remaining -= 1;
                    if self.bulk() && extra == 0 && streams.first().is_some_and(Sample::steady_start) {
                        stats.steady_skips.fetch_add(1, Ordering::Relaxed);
                        break 0;
                    }
                    if state.health.throttled(host) {
                        stats.suppressed.fetch_add(1, Ordering::Relaxed);
                        remaining = 0;
                        continue;
                    }
                    if !self.bulk() {
                        web_permit = state.race_limits.web_backups.try_acquire().ok();
                        if web_permit.is_none() {
                            stats.suppressed.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    }
                    if extra == 0 {
                        stats.started.fetch_add(1, Ordering::Relaxed);
                    }
                    extra += 1;
                    let index = extra;
                    let backups = alternatives.clone();
                    let original = &original;
                    let uri = &uri;
                    let headers = &headers;
                    pending.push(async move {
                        let attempt = async {
                            let spare = if self.bulk() { None } else {
                                state.pool.web_spare(state, host).await
                            };
                            let lease = if let Some(lease) = spare {
                                lease
                            } else {
                                let routes = backups.await;
                                // Another TCP connection to the same address is still
                                // useful when DNS or an override supplies just one IP.
                                let route = routes.get(index-1).unwrap_or(original);
                                if state.health.bad(host, route) {
                                    return Err(err("backup route is cooling down"));
                                }
                                let h1 = try_http1 && index == 1;
                                timeout(CONNECT_LIMIT, state.pool.fresh(state, host, route, h1)).await??
                            };
                            if state.health.throttled(host) {
                                return Err(err("origin is rate limited"));
                            }
                            stats.extra_requests.fetch_add(1, Ordering::Relaxed);
                            Pool::exchange(state, host, lease, self.request(uri, headers), budget).await
                        };
                        (index, attempt.await)
                    }.boxed());
                    next = Deadline::now() + Duration::from_millis(1100);
                }
            }
        };
        drop(pending);
        drop(web_permit);
        let winner = streams.swap_remove(chosen);
        stats
            .last_decision_ms
            .store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
        if extra > 0 {
            let discarded = streams.iter().map(|s| s.prefix.len() as u64).sum();
            stats
                .discarded_prefix
                .fetch_add(discarded, Ordering::Relaxed);
            if winner.index == 0 {
                stats.kept_first.fetch_add(1, Ordering::Relaxed);
            } else {
                stats.kept_other.fetch_add(1, Ordering::Relaxed);
                state.health.event(
                    host,
                    match self {
                        Self::Git(_) => "git-backup-won",
                        Self::Archive => "archive-backup-won",
                        Self::Metadata => "metadata-backup-won",
                    },
                );
                if self.bulk() {
                    for sample in &streams {
                        sample.exchange.lease.retire();
                    }
                    state
                        .cache_route_for(host, Traffic::Bulk, winner.exchange.lease.route().clone())
                        .await;
                }
            }
        }
        let completed =
            winner.trailers.is_some() || winner.exchange.response.body().is_end_stream();
        let mut exchange = winner.finish(extra > 0);
        if self.bulk() && extra < 2 && !completed {
            let route = alternatives
                .peek()
                .and_then(|routes| routes.get(extra))
                .cloned();
            exchange.replay = Replay::prepare(state, self, uri, headers, &exchange, route);
        }
        Ok(exchange)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_backups_do_not_replace_slower_documents() {
        let mut headers = HeaderMap::new();
        let git = Plan::Git(Bytes::new());
        let tree = "/org/name/tree-commit-info/main".parse().unwrap();
        let assets = "/org/name/releases/expanded_assets/v1".parse().unwrap();
        headers.insert("content-type", "text/html; charset=utf-8".parse().unwrap());
        assert!(!git.usable_backup(&tree, &headers));
        assert!(!Plan::Archive.usable_backup(&tree, &headers));
        assert!(!Plan::Metadata.usable_backup(&tree, &headers));
        assert!(Plan::Metadata.usable_backup(&assets, &headers));
        headers.insert("content-type", "application/json".parse().unwrap());
        assert!(Plan::Metadata.usable_backup(&tree, &headers));
        headers.insert("content-length", "0".parse().unwrap());
        assert!(!Plan::Metadata.usable_backup(&tree, &headers));
    }
    #[test]
    fn gzip_requires_a_valid_bounded_object_request() {
        use std::io::Write;
        let mut headers = HeaderMap::new();
        headers.insert("content-encoding", "gzip".parse().unwrap());
        let gzip = |data: &[u8]| {
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(data).unwrap();
            encoder.finish().unwrap()
        };
        let want = b"0011command=fetch00010032want 7fd1a60b01f91b314f59955a4e4d4e80d8edf11d\n0000";
        let mut encoded = gzip(want);
        assert!(object_request(&headers, &encoded));
        assert!(!object_request(
            &headers,
            &gzip(b"0014command=ls-refs\n0000")
        ));
        assert!(!object_request(&headers, &encoded[..encoded.len() - 1]));
        encoded.extend_from_slice(b"trailing garbage");
        assert!(!object_request(&headers, &encoded));
        let mut oversized = want.to_vec();
        oversized.resize(MAX_REQUEST as usize + 1, 0);
        assert!(!object_request(&headers, &gzip(&oversized)));
    }
    #[test]
    fn deadline_accounts_for_head_start_but_rejects_stalls_and_tiny_bursts() {
        let live = Duration::from_millis(50);
        let primary = projected(500_000, Duration::from_secs(5), live);
        assert!(projected(460_000, Duration::from_secs(3), live) > primary);
        assert!(projected(300_000, Duration::from_secs(3), live) < primary);
        assert!(projected(100_000, live, live) < primary);
        assert!(projected(900_000, Duration::from_secs(5), Duration::from_secs(2)) < primary);
    }
}
