//! Keep a download moving when its connection turns out to be slow.
//!
//! Speed here is a property of the TCP connection, not of the address: connections
//! opened at the same moment to the same IP can differ by 40x. So a download starts
//! as the ordinary single GET and costs nothing extra while that GET is fast. Only
//! once it has measurably fallen behind does it continue from the current offset
//! over several new connections, dropping any that are slow and letting fast ones
//! take over unfinished work. Output stays in byte order, and every Range reply must
//! carry the original strong ETag and the exact span, so bytes from different
//! connections are known to belong to one entity.
use super::*;
use crate::{forward::HttpBody, pool::Lease, routing::SLOW_FLOW_BYTES_PER_SECOND};
use bytes::{Bytes, BytesMut};
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::{body::Frame, HeaderMap, Request, StatusCode};
use std::{collections::VecDeque, sync::atomic::AtomicBool};

/// How often a read wakes up to re-check its speed, the client and cancellation.
const TICK: Duration = Duration::from_millis(250);
/// Time spent waiting on upstream before the single GET is judged. Time spent
/// waiting on a slow client does not count: that is not upstream's fault.
const GATE: Duration = Duration::from_secs(1);
/// Too little left to be worth new connections.
const MIN_REMAINING: u64 = 1024 * 1024;
// Optional earlier fan-out for a moderately fast but capped single connection.
const BOOST_GATE: Duration = Duration::from_millis(600);
const BOOST_BYTES_PER_SECOND: f64 = 4. * 1024. * 1024.;
// A pause near EOF can dominate completion even with just a few bytes left.
const STALL: Duration = Duration::from_secs(2);
// Allow slower, useful flows to finish when replacements are exhausted, but
// never let a completely silent response hold a rescue slot indefinitely.
const IDLE_LIMIT: Duration = Duration::from_secs(12);
const HELP_AFTER: Duration = Duration::from_millis(550);
const LEAD: u64 = 128 * 1024;
const SPAN: u64 = 1024 * 1024;
const FLOWS: usize = 4;
/// Spans a flow may work on ahead of the client. Bounds buffered memory.
const WINDOW_SPANS: usize = 8;
/// A second flow may take over a span somebody is still working on.
const MAX_OWNERS: u8 = 2;
const CONNECT_LIMIT: Duration = Duration::from_millis(2500);
const FIRST_BYTE_LIMIT: Duration = Duration::from_millis(2500);
/// A flow must have run this long before its speed is judged.
const FLOW_GRACE: Duration = Duration::from_secs(1);
const MOVING_GRACE: Duration = Duration::from_secs(3);
const TRICKLE: f64 = 64. * 1024.;
/// Connections that may be dropped for speed, plus one for each span delivered.
/// When every connection is slow, keep what there is instead of churning.
const DROP_BUDGET: u64 = 4;
const RATE_LIFETIME: Duration = Duration::from_secs(12);
const MAX_FAILURES: u32 = 6;

/// Private in-process request extension. A header from a proxy client must
/// never activate the Android downloader's additional scheduling budget.
#[derive(Clone, Copy)]
pub struct AppDownload;

pub struct Download {
    pub state: Arc<State>,
    pub host: String,
    pub uri: hyper::Uri,
    pub headers: HeaderMap,
    pub etag: String,
    pub offset: u64,
    pub total: u64,
    pub route: Route,
    pub boost: bool,
    pub app_download: bool,
}
#[derive(Default)]
pub struct Stats {
    triggered: AtomicU64,
    completed: AtomicU64,
    failed: AtomicU64,
    flows: AtomicU64,
    extra_workers: AtomicU64,
    dropped: AtomicU64,
    early: AtomicU64,
    helped: AtomicU64,
    refused: AtomicU64,
    stalled: AtomicU64,
    range_requests: AtomicU64,
    range_bytes: AtomicU64,
}
impl Stats {
    pub fn snapshot(&self) -> serde_json::Value {
        let get = |value: &AtomicU64| value.load(Ordering::Relaxed);
        serde_json::json!({
            "triggered":get(&self.triggered), "completed":get(&self.completed),
            "failed":get(&self.failed), "flows":get(&self.flows), "dropped":get(&self.dropped),
            "extra_workers":get(&self.extra_workers),
            "early":get(&self.early), "helped":get(&self.helped), "refused":get(&self.refused),
            "stalled":get(&self.stalled),
            "range_requests":get(&self.range_requests), "range_bytes":get(&self.range_bytes),
        })
    }
}
struct Span {
    end: u64,
    /// Everything before this offset has been received.
    pos: u64,
    owners: u8,
    claimed: Option<(Instant, u64)>,
    progress: Instant,
    /// Received but not yet handed to the client.
    buffer: BytesMut,
}
impl Span {
    fn needs_help(&self, slow: f64) -> bool {
        self.pos < self.end
            && self.owners > 0
            && self.owners < MAX_OWNERS
            && self.claimed.is_some_and(|(at, from)| {
                let age = at.elapsed();
                self.progress.elapsed() >= STALL
                    || (self.end - self.pos >= LEAD
                        && age >= HELP_AFTER
                        && (self.pos == from
                            || (self.pos - from) as f64 / age.as_secs_f64() < slow))
            })
    }
}
// Only the reordering window is allocated. A server-provided Content-Length
// must not turn into an allocation or a linear scan over the entire file.
struct Table {
    base: u64,
    total: u64,
    next: u64,
    step: u64,
    window: usize,
    best: Option<(Instant, f64)>,
    next_replacement: usize,
    received: u64,
    spans: VecDeque<Span>,
    // Claims use absolute indices. Late completions from an old owner cannot
    // affect a new span which has moved into its slot.
    head: usize,
}
enum Claim {
    Span(usize, u64, u64),
    Wait,
    Done,
}
impl Table {
    fn new(base: u64, total: u64, boost: bool) -> Self {
        // Balance the last few MiB across the workers. For large Releases,
        // amortize the round trips with 2 MiB ranges, keeping the same 8 MiB
        // limit on payload waiting for the client.
        let step = if boost {
            (total - base).div_ceil(FLOWS as u64).clamp(SPAN, 2 * SPAN)
        } else {
            SPAN
        };
        let window = (WINDOW_SPANS as u64 * SPAN / step) as usize;
        let mut table = Self {
            base,
            total,
            next: base,
            step,
            window,
            best: None,
            next_replacement: 0,
            received: 0,
            spans: VecDeque::with_capacity(window),
            head: 0,
        };
        table.fill();
        table
    }
    fn fill(&mut self) {
        while self.next < self.total && self.spans.len() < self.window {
            let end = self.next.saturating_add(self.step).min(self.total);
            self.spans.push_back(Span {
                end,
                pos: self.next,
                owners: 0,
                claimed: None,
                progress: Instant::now(),
                buffer: BytesMut::new(),
            });
            self.next = end;
        }
    }
    /// A low absolute speed can simply be the path's limit. Only replace
    /// a progressing flow when another one has demonstrated twice its rate.
    fn observed(&self) -> f64 {
        self.best
            .filter(|(at, _)| at.elapsed() <= RATE_LIFETIME)
            .map_or(0., |(_, rate)| rate)
    }
    fn record(&mut self, bytes: u64, elapsed: Duration) {
        if bytes >= LEAD && (elapsed >= FLOW_GRACE || bytes >= SPAN / 2) {
            let rate = bytes as f64 / elapsed.as_secs_f64().max(0.1);
            if rate >= self.observed() {
                self.best = Some((Instant::now(), rate));
            }
        }
    }
    fn slow_threshold(&self) -> f64 {
        (self.observed() * 0.5).min(SLOW_FLOW_BYTES_PER_SECOND)
    }
    // Lending an idle worker to a lagging span is cheap. Discarding a
    // moving connection needs much stronger evidence. One unusually fast
    // span must not cause the other three workers to reconnect in a loop.
    fn replace_trickle(&mut self, index: usize, bytes: u64, elapsed: Duration) -> bool {
        if elapsed < MOVING_GRACE
            || self.head < self.next_replacement
            || bytes as f64 / elapsed.as_secs_f64() >= (self.observed() * 0.25).min(TRICKLE)
        {
            return false;
        }
        let span = index.checked_sub(self.head).and_then(|i| self.spans.get(i));
        if !span.is_some_and(|s| s.owners == 1 && s.end - s.pos >= LEAD) {
            return false;
        }
        self.next_replacement = self.head + FLOWS;
        true
    }
    // Reassess once, after the initial group has had a chance to deliver.
    // Count distinct payload (also out-of-order), not only client-facing
    // output, so a single lagging head never makes fast peers look slow.
    fn spare_workers(&self, elapsed: Duration) -> usize {
        if elapsed < MOVING_GRACE
            || self.received < TRICKLE as u64
            || self.received as f64 / elapsed.as_secs_f64() >= SLOW_FLOW_BYTES_PER_SECOND
            || self.observed() >= SLOW_FLOW_BYTES_PER_SECOND
            || self.spans.iter().filter(|s| s.owners != 0).count() < FLOWS
        {
            return 0;
        }
        self.spans
            .iter()
            .filter(|s| s.owners == 0 && s.pos < s.end)
            .count()
            .min(FLOWS)
    }
    fn claim_unassigned(&mut self) -> Claim {
        let Some(index) = self
            .spans
            .iter()
            .position(|s| s.pos < s.end && s.owners == 0)
        else {
            return Claim::Done;
        };
        self.assign(index)
    }
    fn assign(&mut self, index: usize) -> Claim {
        let span = &mut self.spans[index];
        if span.owners == 0 {
            span.progress = Instant::now();
            span.claimed = Some((span.progress, span.pos));
        }
        span.owners += 1;
        Claim::Span(self.head + index, span.pos, span.end)
    }
    fn claim(&mut self) -> Claim {
        let open = |span: &Span| span.pos < span.end;
        // An idle worker should unblock the client before filling the back of
        // the window. Avoid doubling a young request or a nearly-finished span.
        let threshold = self.slow_threshold();
        let stalled_head = self.spans.front().is_some_and(|s| s.needs_help(threshold));
        let index = stalled_head
            .then_some(0)
            .or_else(|| self.spans.iter().position(|s| open(s) && s.owners == 0))
            .or_else(|| {
                // With four wide spans there may be no more unclaimed work
                // until the head clears. Let an idle worker help it even above
                // the normal slow-flow threshold, without dropping its owner.
                let idle_threshold = if self.step > SPAN {
                    (self.observed() * 0.5).min(BOOST_BYTES_PER_SECOND)
                } else {
                    threshold
                };
                self.spans.iter().position(|s| s.needs_help(idle_threshold))
            });
        match index {
            Some(index) => self.assign(index),
            None if self.next == self.total && !self.spans.iter().any(open) => Claim::Done,
            None => Claim::Wait,
        }
    }
    fn release(&mut self, index: usize) {
        if let Some(s) = index
            .checked_sub(self.head)
            .and_then(|i| self.spans.get_mut(i))
        {
            s.owners -= 1;
        }
    }
    fn frontier(&self) -> u64 {
        self.spans
            .iter()
            .find(|s| s.pos < s.end)
            .map_or(self.next, |s| s.pos)
    }
    /// Store only new contiguous bytes within each span. An overtaken flow
    /// can still finish a read after its former span has left the window.
    fn write(&mut self, mut at: u64, mut data: &[u8]) -> u64 {
        if at < self.base {
            return 0;
        }
        let mut accepted = 0;
        let floor = self
            .base
            .saturating_add((self.head as u64).saturating_mul(self.step));
        if at < floor {
            let skip = (floor - at).min(data.len() as u64) as usize;
            data = &data[skip..];
            at += skip as u64;
        }
        while !data.is_empty() && at < self.total {
            let index = ((at - self.base) / self.step) as usize - self.head;
            let Some(span) = self.spans.get_mut(index) else {
                break;
            };
            let take = data.len().min((span.end - at) as usize);
            let (piece, rest) = data.split_at(take);
            let piece_end = at + take as u64;
            if at <= span.pos && piece_end > span.pos {
                accepted += piece_end - span.pos;
                span.buffer
                    .extend_from_slice(&piece[(span.pos - at) as usize..]);
                span.pos = piece_end;
                span.progress = Instant::now();
            }
            at = piece_end;
            data = rest;
        }
        self.received += accepted;
        accepted
    }
    fn take(&mut self) -> (Option<Bytes>, bool) {
        while let Some(span) = self.spans.front_mut() {
            if !span.buffer.is_empty() {
                return (Some(std::mem::take(&mut span.buffer).freeze()), false);
            }
            if span.pos < span.end {
                return (None, false);
            }
            self.spans.pop_front();
            self.head += 1;
            self.fill();
        }
        (None, true)
    }
    fn span_done(&self, index: usize) -> bool {
        index
            .checked_sub(self.head)
            .and_then(|i| self.spans.get(i))
            .is_none_or(|s| s.pos >= s.end)
    }
    fn within_window(&self, at: u64) -> bool {
        at < self.next
    }
}
struct Ctx {
    download: Download,
    routes: tokio::sync::OnceCell<Vec<Route>>,
    table: std::sync::Mutex<Table>,
    wake: tokio::sync::Notify,
    /// The server does not honour Range for this entity. Never splice from it.
    refused: AtomicBool,
    dropped: AtomicU64,
}
impl Ctx {
    fn may_drop(&self) -> bool {
        let delivered = self.table.lock().unwrap().head as u64;
        self.dropped.load(Ordering::Relaxed) < DROP_BUDGET + delivered
    }
    fn note_drop(&self) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
        self.download
            .state
            .rescue
            .dropped
            .fetch_add(1, Ordering::Relaxed);
    }
    fn write(&self, at: u64, data: &[u8]) -> u64 {
        let accepted = self.table.lock().unwrap().write(at, data);
        self.wake.notify_one();
        accepted
    }
}

pub fn start(download: Download, body: HttpBody, lease: Lease) -> HttpBody {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Frame<Bytes>>>(4);
    tokio::spawn(single(download, body, lease, tx));
    StreamBody::new(futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    }))
    .boxed_unsync()
}

/// The healthy path: forward the original response and watch its speed.
async fn single(
    download: Download,
    mut body: HttpBody,
    lease: Lease,
    tx: tokio::sync::mpsc::Sender<Result<Frame<Bytes>>>,
) {
    let started = Instant::now();
    let (mut sent, mut window_bytes) = (0u64, 0u64);
    let (mut window_wait, mut total_wait) = (Duration::ZERO, Duration::ZERO);
    let mut silence = Duration::ZERO;
    let (gate, target) = if download.boost {
        (BOOST_GATE, BOOST_BYTES_PER_SECOND)
    } else {
        (GATE, SLOW_FLOW_BYTES_PER_SECOND)
    };
    let state = download.state.clone();
    // A resumed 206 measures only the caller's selected suffix.
    let learn = state.optimization().adaptive_routing && !download.headers.contains_key("range");
    loop {
        if tx.is_closed() {
            if routing::slow_flow(sent, total_wait) {
                lease.retire();
            }
            return;
        }
        let before = Instant::now();
        let next = timeout(TICK, body.frame()).await;
        let waited = before.elapsed();
        window_wait += waited;
        total_wait += waited;
        silence += waited;
        match next {
            Err(_) => {}
            Ok(None) => {
                if learn {
                    state.performance.record(
                        &download.host,
                        &download.route,
                        sent,
                        started.elapsed(),
                        true,
                    );
                }
                return;
            }
            Ok(Some(Err(error))) => {
                // The original connection died. With validators in hand the rest
                // of the file can still be fetched instead of failing the client.
                lease.retire();
                if learn {
                    state.performance.record(
                        &download.host,
                        &download.route,
                        sent,
                        started.elapsed(),
                        false,
                    );
                    state
                        .health
                        .fail(&download.host, &download.route, health::Failure::Network);
                }
                let at = download.offset + sent;
                match state.split_slots.clone().try_acquire_owned() {
                    Ok(permit)
                        if at < download.total && !state.health.throttled(&download.host) =>
                    {
                        rescue(download, None, at, tx, permit, 0.).await;
                    }
                    _ => {
                        let _ = tx.send(Err(error)).await;
                    }
                }
                return;
            }
            Ok(Some(Ok(frame))) => {
                let len = frame.data_ref().map_or(0, |data| data.len() as u64);
                if len > 0 {
                    silence = Duration::ZERO;
                }
                if tx.send(Ok(frame)).await.is_err() {
                    if routing::slow_flow(sent, total_wait) {
                        lease.retire();
                    }
                    return;
                }
                sent += len;
                window_bytes += len;
            }
        }
        if window_wait >= gate || silence >= STALL {
            let rate = window_bytes as f64 / window_wait.as_secs_f64();
            window_bytes = 0;
            window_wait = Duration::ZERO;
            let at = download.offset + sent;
            let left = download.total.saturating_sub(at);
            let stalled = silence >= STALL && left > 0;
            if (stalled || (rate < target && left >= MIN_REMAINING))
                && !state.health.throttled(&download.host)
            {
                if let Ok(permit) = state.split_slots.clone().try_acquire_owned() {
                    if stalled {
                        state.rescue.stalled.fetch_add(1, Ordering::Relaxed);
                    } else if download.boost {
                        state.rescue.early.fetch_add(1, Ordering::Relaxed);
                    }
                    rescue(download, Some((body, lease)), at, tx, permit, rate).await;
                    return;
                }
            }
        }
    }
}

/// Addresses to spread new connections over, beginning with the one already in use.
async fn flow_routes(download: &Download) -> Vec<Route> {
    let mut routes = vec![download.route.clone()];
    let state = &download.state;
    if state.config.ip_overrides.contains_key(&download.host) {
        return routes;
    }
    let (ipv4, no_sni) = match &download.route {
        Route::Direct(address) => (address.is_ipv4(), false),
        Route::DirectNoSni(address) => (address.is_ipv4(), true),
        Route::Proxy => return routes,
    };
    if let Ok(Ok(ips)) = timeout(
        Duration::from_millis(500),
        state.resolver.resolve(&download.host),
    )
    .await
    {
        for ip in ips.into_iter().filter(|ip| ip.is_ipv4() == ipv4) {
            let address = SocketAddr::new(ip, 443);
            let route = if no_sni {
                Route::DirectNoSni(address)
            } else {
                Route::Direct(address)
            };
            if !routes.contains(&route) && !state.health.bad(&download.host, &route) {
                routes.push(route);
            }
        }
    }
    routes
}

async fn rescue(
    download: Download,
    original: Option<(HttpBody, Lease)>,
    base: u64,
    tx: tokio::sync::mpsc::Sender<Result<Frame<Bytes>>>,
    _permit: tokio::sync::OwnedSemaphorePermit,
    initial_rate: f64,
) {
    let state = download.state.clone();
    state.rescue.triggered.fetch_add(1, Ordering::Relaxed);
    state.health.event(&download.host, "flow-rescue");
    if let Some((_, lease)) = &original {
        // The task may be aborted before reader() gets to run its cleanup.
        lease.retire();
    }
    let wide = download.boost
        && (initial_rate >= SLOW_FLOW_BYTES_PER_SECOND
            || download.total - base <= WINDOW_SPANS as u64 * SPAN);
    // Only slow, opted-in in-app Release files with >8 MiB left qualify.
    // The same 8 MiB reorder window and validator checks always apply.
    let mut evaluate = (download.app_download && download.boost && !wide).then(Instant::now);
    let table = Table::new(base, download.total, wide);
    let ctx = Arc::new(Ctx {
        download,
        routes: tokio::sync::OnceCell::new(),
        table: std::sync::Mutex::new(table),
        wake: tokio::sync::Notify::new(),
        refused: AtomicBool::new(false),
        dropped: AtomicU64::new(0),
    });
    // Dropping the set aborts every flow, including when the client goes away.
    let mut jobs = JoinSet::new();
    for index in 0..FLOWS {
        jobs.spawn(worker(ctx.clone(), index));
    }
    if let Some((body, lease)) = original {
        jobs.spawn(reader(ctx.clone(), body, lease, base));
    }
    loop {
        if let Some(started) = evaluate {
            if started.elapsed() >= MOVING_GRACE {
                evaluate = None;
                if !ctx.refused.load(Ordering::Relaxed)
                    && !state.health.throttled(&ctx.download.host)
                {
                    let spare = ctx.table.lock().unwrap().spare_workers(started.elapsed());
                    for index in FLOWS..FLOWS + spare {
                        jobs.spawn(worker(ctx.clone(), index));
                    }
                }
            }
        }
        // Read this first: flows finishing after this point leave data for take().
        let exhausted = jobs.is_empty();
        let (data, done) = ctx.table.lock().unwrap().take();
        if let Some(data) = data {
            if tx.send(Ok(Frame::data(data))).await.is_err() {
                return;
            }
            continue;
        }
        if done {
            state.rescue.completed.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if exhausted {
            // Ending short lets the client's own resume take over.
            state.rescue.failed.fetch_add(1, Ordering::Relaxed);
            let _ = tx
                .send(Err(err(
                    "no usable connection for the rest of the download",
                )))
                .await;
            return;
        }
        tokio::select! {
            _ = ctx.wake.notified() => {}
            _ = jobs.join_next() => {}
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            _ = tx.closed() => return,
        }
    }
}

/// A 206 header alone says nothing about the speed of its body. Keep the
/// original GET until other connections have overtaken it in *contiguous*
/// bytes. An ignored Range or a slow replacement cannot stall a good stream.
async fn reader(ctx: Arc<Ctx>, mut body: HttpBody, _lease: Lease, mut at: u64) {
    let total = ctx.download.total;
    let mut last = Instant::now();
    while at < total {
        let (inside, lead) = {
            let table = ctx.table.lock().unwrap();
            (table.within_window(at), table.frontier().saturating_sub(at))
        };
        if lead >= LEAD && !ctx.refused.load(Ordering::Relaxed) {
            break;
        }
        if !inside {
            tokio::time::sleep(Duration::from_millis(20)).await;
            last = Instant::now();
            continue;
        }
        match timeout(TICK, body.frame()).await {
            Err(_) if last.elapsed() < IDLE_LIMIT => {}
            Ok(Some(Ok(frame))) => {
                if let Some(data) = frame.data_ref().filter(|data| !data.is_empty()) {
                    if data.len() as u64 > total - at {
                        break;
                    }
                    // A frame can straddle the end of the reordering window.
                    // Keep its tail until the client has made space for it.
                    let mut rest = data.as_ref();
                    while !rest.is_empty() {
                        let room = ctx.table.lock().unwrap().next.saturating_sub(at) as usize;
                        if room == 0 {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            continue;
                        }
                        let (piece, tail) = rest.split_at(room.min(rest.len()));
                        ctx.write(at, piece);
                        at += piece.len() as u64;
                        rest = tail;
                    }
                    last = Instant::now();
                }
            }
            _ => break,
        }
    }
}

enum Outcome {
    /// The span is finished and the connection is good for another.
    Finished,
    /// Someone else finished the span first.
    Overtaken,
    /// The connection was too slow to keep.
    Slow,
    Failed,
    /// The server is not honouring Range for this entity.
    Refused,
}

async fn worker(ctx: Arc<Ctx>, index: usize) {
    let mut flow = None;
    let mut next_route = index;
    let mut first_extra_claim = index >= FLOWS;
    let mut failures = 0;
    while !ctx.refused.load(Ordering::Relaxed)
        && !ctx.download.state.health.throttled(&ctx.download.host)
    {
        let claim = {
            let mut table = ctx.table.lock().unwrap();
            // Supplemental workers never duplicate an in-flight request.
            let claim = if index >= FLOWS {
                table.claim_unassigned()
            } else {
                table.claim()
            };
            if let Claim::Span(index, ..) = claim {
                if table.spans[index - table.head].owners > 1 {
                    ctx.download
                        .state
                        .rescue
                        .helped
                        .fetch_add(1, Ordering::Relaxed);
                }
            }
            claim
        };
        let (span, start, end) = match claim {
            Claim::Done => return,
            Claim::Wait => {
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            Claim::Span(span, start, end) => (span, start, end),
        };
        if first_extra_claim {
            first_extra_claim = false;
            ctx.download
                .state
                .rescue
                .extra_workers
                .fetch_add(1, Ordering::Relaxed);
        }
        let outcome = fetch(&ctx, &mut flow, &mut next_route, span, start, end).await;
        ctx.table.lock().unwrap().release(span);
        match outcome {
            Outcome::Finished => failures = 0,
            Outcome::Overtaken => {
                failures = 0;
                // Abandoning a body ends an HTTP/1.1 connection but only one
                // stream of an HTTP/2 connection.
                if flow.as_ref().is_some_and(|f: &Lease| f.protocol() != "h2") {
                    flow = None;
                }
            }
            Outcome::Slow => {
                failures = 0;
                flow = None;
                ctx.note_drop();
            }
            Outcome::Failed => {
                flow = None;
                failures += 1;
                if failures >= MAX_FAILURES {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(100 * failures as u64)).await;
            }
            Outcome::Refused => {
                if !ctx.refused.swap(true, Ordering::Relaxed) {
                    ctx.download
                        .state
                        .rescue
                        .refused
                        .fetch_add(1, Ordering::Relaxed);
                }
                return;
            }
        }
    }
}

fn range_request(download: &Download, start: u64, end: u64) -> Result<Request<HttpBody>> {
    let mut request = Request::new(
        Full::new(Bytes::new())
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *request.uri_mut() = download.uri.clone();
    *request.headers_mut() = download.headers.clone();
    let headers = request.headers_mut();
    for key in [
        "if-none-match",
        "if-modified-since",
        "content-length",
        "transfer-encoding",
        "connection",
    ] {
        headers.remove(key);
    }
    headers.insert("host", download.host.parse()?);
    headers.insert("accept-encoding", "identity".parse()?);
    headers.insert("range", format!("bytes={start}-{}", end - 1).parse()?);
    headers.insert("if-range", download.etag.parse()?);
    Ok(request)
}

async fn fetch(
    ctx: &Ctx,
    flow: &mut Option<Lease>,
    next_route: &mut usize,
    span: usize,
    start: u64,
    end: u64,
) -> Outcome {
    let download = &ctx.download;
    let state = &download.state;
    if flow.as_ref().is_some_and(Lease::is_closed) {
        *flow = None;
    }
    if flow.is_none() {
        // Keep the original stream and first helper moving while the other
        // workers look up additional addresses, at most once per download.
        let route = if *next_route == 0 {
            &download.route
        } else {
            let routes = ctx.routes.get_or_init(|| flow_routes(download)).await;
            &routes[*next_route % routes.len()]
        };
        if ctx.refused.load(Ordering::Relaxed)
            || state.health.throttled(&download.host)
            || ctx.table.lock().unwrap().span_done(span)
        {
            return Outcome::Overtaken;
        }
        *next_route += 1;
        match timeout(CONNECT_LIMIT, state.pool.flow(state, &download.host, route)).await {
            Ok(Ok(lease)) => *flow = Some(lease),
            _ => return Outcome::Failed,
        }
        state.rescue.flows.fetch_add(1, Ordering::Relaxed);
    }
    let lease = flow.as_ref().unwrap();
    if ctx.refused.load(Ordering::Relaxed) || state.health.throttled(&download.host) {
        return Outcome::Refused;
    }
    let Ok(request) = range_request(download, start, end) else {
        return Outcome::Failed;
    };
    state.rescue.range_requests.fetch_add(1, Ordering::Relaxed);
    let reply = if ctx.may_drop() {
        match timeout(FIRST_BYTE_LIMIT, lease.request(&download.host, request)).await {
            Ok(reply) => reply,
            Err(_) => return Outcome::Slow,
        }
    } else {
        match timeout(IDLE_LIMIT, lease.request(&download.host, request)).await {
            Ok(reply) => reply,
            Err(_) => return Outcome::Failed,
        }
    };
    let Ok(response) = reply else {
        return Outcome::Failed;
    };
    let status = response.status();
    if status != StatusCode::PARTIAL_CONTENT {
        // 200 means If-Range failed: the entity changed or Range is unsupported.
        // Anything else may be temporary, such as a CDN error on this connection.
        if routing::rate_limited(status.as_u16(), response.headers()) {
            state
                .health
                .throttle(&download.host, lease.route(), response.headers());
        }
        return if matches!(
            status,
            StatusCode::OK
                | StatusCode::TOO_MANY_REQUESTS
                | StatusCode::UNAUTHORIZED
                | StatusCode::FORBIDDEN
                | StatusCode::RANGE_NOT_SATISFIABLE
        ) {
            Outcome::Refused
        } else {
            Outcome::Failed
        };
    }
    if !segmented::matches_range(
        response.headers(),
        &download.etag,
        (start, end - 1, download.total),
    ) {
        return Outcome::Refused;
    }
    let mut body = response.into_body();
    let began = Instant::now();
    let mut at = start;
    let mut last = began;
    loop {
        if last.elapsed() >= IDLE_LIMIT {
            return Outcome::Failed;
        }
        if at < end && ctx.table.lock().unwrap().span_done(span) {
            return Outcome::Overtaken;
        }
        match timeout(TICK, body.frame()).await {
            Err(_) => {}
            Ok(None) => {
                return if at == end {
                    Outcome::Finished
                } else {
                    Outcome::Failed
                };
            }
            Ok(Some(Err(_))) => return Outcome::Failed,
            Ok(Some(Ok(frame))) => {
                if let Some(data) = frame.data_ref() {
                    if data.len() as u64 > end - at {
                        return Outcome::Refused;
                    }
                    if !data.is_empty() {
                        let accepted = ctx.write(at, data);
                        state
                            .rescue
                            .range_bytes
                            .fetch_add(accepted, Ordering::Relaxed);
                        at += data.len() as u64;
                        last = Instant::now();
                    }
                }
            }
        }
        let elapsed = began.elapsed();
        if at >= end || elapsed >= FLOW_GRACE {
            let mut table = ctx.table.lock().unwrap();
            table.record(at - start, elapsed);
            let lagging =
                last.elapsed() < STALL && table.replace_trickle(span, at - start, elapsed);
            drop(table);
            if at < end && (last.elapsed() >= STALL || lagging) && ctx.may_drop() {
                return Outcome::Slow;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn drain(table: &mut Table) -> Vec<u8> {
        let mut out = Vec::new();
        while let (Some(bytes), _) = table.take() {
            out.extend_from_slice(&bytes);
        }
        out
    }
    #[test]
    fn overlapping_flows_keep_each_byte_once_and_in_order() {
        let total = 3 * SPAN + 10;
        let data: Vec<u8> = (0..total).map(|i| (i % 251) as u8).collect();
        let base = 100;
        let mut table = Table::new(base, total, false);
        let at = |offset: u64| &data[offset as usize..];
        // A later span arrives first and must not be emitted ahead of the head.
        table.write(base + SPAN, &at(base + SPAN)[..SPAN as usize]);
        assert_eq!(table.take(), (None, false));
        // Two flows race over the head span, overlapping and out of step.
        table.write(base, &at(base)[..1000]);
        assert_eq!(table.write(base + 500, &at(base + 500)[..1000]), 500);
        assert_eq!(table.write(base, &at(base)[..200]), 0);
        let first = drain(&mut table);
        assert_eq!(first, at(base)[..1500]);
        // A write that would leave a gap is ignored, never stored out of place.
        table.write(base + 2000, &at(base + 2000)[..10]);
        assert_eq!(table.take(), (None, false));
        // One write may span a boundary, as the original GET's frames do.
        table.write(base + 1500, &at(base + 1500)[..(SPAN - 1500) as usize]);
        table.write(base + 2 * SPAN, at(base + 2 * SPAN));
        let rest = drain(&mut table);
        assert_eq!(rest, at(base + 1500));
        assert_eq!(table.take(), (None, true));
    }
    #[test]
    fn mobile_workers_only_claim_new_spans_after_sustained_low_throughput() {
        let mut table = Table::new(17, 12 * SPAN, false);
        for _ in 0..FLOWS {
            assert!(matches!(table.claim(), Claim::Span(..)));
        }
        assert_eq!(table.spare_workers(MOVING_GRACE), 0);
        let block = vec![7; 128 * 1024];
        table.write(17, &block);
        table.write(17, &block);
        table.write(17 + 2 * SPAN, &block);
        assert_eq!(table.received, 256 * 1024);
        assert_eq!(table.spare_workers(FLOW_GRACE), 0);
        assert_eq!(table.spare_workers(MOVING_GRACE), FLOWS);
        table.spans[0].progress = Instant::now() - STALL;
        for i in FLOWS..2 * FLOWS {
            assert!(matches!(table.claim_unassigned(), Claim::Span(n, ..) if n == i));
        }
        assert!(matches!(table.claim_unassigned(), Claim::Done));
        assert_eq!(table.spare_workers(MOVING_GRACE), 0);
        assert_eq!(table.spans[0].owners, 1);
        assert_eq!(table.spans.len(), WINDOW_SPANS);
        table.release(6);
        assert_eq!(table.spare_workers(MOVING_GRACE), 1);
        table.write(17 + 2 * SPAN, &vec![7; 2 * SPAN as usize]);
        assert_eq!(
            table.spare_workers(MOVING_GRACE),
            0,
            "out-of-order bytes count too"
        );
    }

    #[test]
    fn claims_prefer_untouched_spans_then_help_the_client_facing_one() {
        let mut table = Table::new(0, 3 * SPAN, false);
        let span = |claim| match claim {
            Claim::Span(index, ..) => index,
            _ => panic!("expected a span"),
        };
        assert_eq!(span(table.claim()), 0);
        assert_eq!(span(table.claim()), 1);
        assert_eq!(span(table.claim()), 2);
        assert!(
            matches!(table.claim(), Claim::Wait),
            "do not duplicate healthy spans"
        );
        for s in &mut table.spans {
            s.claimed = Some((Instant::now() - HELP_AFTER, s.pos));
        }
        assert_eq!(span(table.claim()), 0, "duplicate the head span first");
        assert_eq!(span(table.claim()), 1);
        assert_eq!(span(table.claim()), 2);
        assert!(matches!(table.claim(), Claim::Wait));
        table.release(1);
        assert_eq!(span(table.claim()), 1);
    }
    #[test]
    fn claims_stay_inside_the_window_until_the_client_catches_up() {
        let mut table = Table::new(0, 20 * SPAN, false);
        let data = vec![0u8; SPAN as usize];
        for _ in 0..WINDOW_SPANS {
            assert!(matches!(table.claim(), Claim::Span(index, ..) if index < WINDOW_SPANS));
        }
        assert!(matches!(table.claim(), Claim::Wait));
        assert!(table.within_window(0));
        assert!(!table.within_window(WINDOW_SPANS as u64 * SPAN));
        table.write(0, &data);
        drain(&mut table);
        table.take();
        assert!(matches!(table.claim(), Claim::Span(WINDOW_SPANS, ..)));
    }

    #[test]
    fn boost_balances_four_ranges_and_stays_inside_the_memory_budget() {
        for size in [4 * SPAN + 1, 5 * SPAN, 8 * SPAN, 64 * SPAN, u64::MAX - 3] {
            let mut table = Table::new(3, 3 + size, true);
            assert!(table.next - 3 <= 8 * SPAN);
            for i in 0..FLOWS {
                assert!(matches!(table.claim(), Claim::Span(n, ..) if n == i));
            }
            assert!(matches!(table.claim(), Claim::Wait));
            let first = table.spans.front_mut().unwrap();
            first.claimed = Some((Instant::now() - HELP_AFTER, first.pos));
            table.write(3, &vec![42; 512 * 1024]);
            assert!(
                matches!(table.claim(), Claim::Wait),
                "healthy ranges are not duplicated"
            );
            table.spans[0].progress = Instant::now() - STALL;
            assert!(matches!(table.claim(), Claim::Span(0, 524291, _)));
        }
    }
    #[test]
    fn moving_workers_need_a_persistent_extreme_gap_and_share_a_replacement_budget() {
        let mut table = Table::new(0, 10 * SPAN, false);
        for _ in 0..FLOWS {
            assert!(matches!(table.claim(), Claim::Span(..)));
        }
        table.record(SPAN, Duration::from_secs(1));
        assert!(!table.replace_trickle(0, 10, FLOW_GRACE));
        assert!(!table.replace_trickle(0, 256 * 1024, MOVING_GRACE));
        assert!(table.replace_trickle(0, 10, MOVING_GRACE));
        assert!(!table.replace_trickle(1, 10, MOVING_GRACE));
        for i in 0..FLOWS {
            table.write(i as u64 * SPAN, &vec![1; SPAN as usize]);
        }
        assert_eq!(drain(&mut table).len(), FLOWS * SPAN as usize);
        assert!(matches!(table.claim(), Claim::Span(FLOWS, ..)));
        assert!(table.replace_trickle(FLOWS, 10, MOVING_GRACE));
    }

    #[test]
    fn idle_worker_can_help_a_wide_span_without_retiring_a_moving_flow() {
        let mut table = Table::new(0, 64 * SPAN, true);
        for _ in 0..FLOWS {
            assert!(matches!(table.claim(), Claim::Span(..)));
        }
        table.write(0, &vec![1; SPAN as usize]);
        table.spans[0].claimed = Some((Instant::now() - Duration::from_secs(1), 0));
        table.record(2 * SPAN, Duration::from_millis(400));
        assert!(!table.spans[0].needs_help(table.slow_threshold()));
        assert!(matches!(table.claim(), Claim::Span(0, SPAN, _)));
    }

    #[test]
    fn scheduling_is_bounded_and_late_writes_do_not_corrupt_the_window() {
        let mut table = Table::new(7, u64::MAX, false);
        let data = vec![42; SPAN as usize];
        assert_eq!(table.spans.len(), WINDOW_SPANS);
        for index in 0..(WINDOW_SPANS * 3) {
            let start = 7 + index as u64 * SPAN;
            assert!(matches!(table.claim(), Claim::Span(i, s, _) if i == index && s == start));
            table.write(start, &data);
            assert_eq!(drain(&mut table), data);
            table.write(start, b"late bytes");
            table.release(index);
            assert!(table.span_done(index));
            assert_eq!(table.frontier(), start + SPAN);
            assert_eq!(table.spans.len(), WINDOW_SPANS);
        }
        let mut end = Table::new(u64::MAX - 4, u64::MAX, false);
        end.write(u64::MAX - 4, b"tail");
        assert_eq!(drain(&mut end), b"tail");
        assert!(matches!(end.claim(), Claim::Done));
    }

    #[test]
    fn a_delayed_front_span_gets_help_before_filling_the_whole_window() {
        let mut table = Table::new(0, 10 * SPAN, false);
        table.record(SPAN, Duration::from_secs(1));
        assert!(matches!(table.claim(), Claim::Span(0, 0, _)));
        table.write(0, b"abc");
        table.spans[0].claimed = Some((Instant::now() - HELP_AFTER, 0));
        assert!(matches!(table.claim(), Claim::Span(0, 3, _)));
        assert!(matches!(table.claim(), Claim::Span(1, _, _)));
        assert_eq!(table.spans[0].owners, MAX_OWNERS);
    }
}
