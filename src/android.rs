//! Android hosts one runtime in its foreground service. The management surface
//! is JNI only. Socket clients have no access to settings or filesystem paths.
use super::*;
use jni::{
    objects::{JByteArray, JClass, JString},
    sys::{jbyteArray, jstring},
    JNIEnv,
};
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Mutex as Lock};
use tokio::{runtime::Runtime, task::JoinHandle};

mod transfer;
mod tunnel;

/// Dropping the listener aborts the JoinSet even while an unrelated in-app
/// transfer continues. Account for the closed connection on cancellation too.
struct Connection(Arc<State>);
impl Drop for Connection {
    fn drop(&mut self) {
        self.0.counters.completed.fetch_add(1, Ordering::Relaxed);
    }
}

struct Engine {
    runtime: Runtime,
    state: Arc<State>,
    proxy: Option<JoinHandle<()>>,
    tunnel: Option<tunnel::Tunnel>,
    verify_first: bool,
    transfer: Option<transfer::Job>,
    dns_hits: Arc<AtomicU64>,
}
static ENGINE: Lock<Option<Engine>> = Lock::new(None);

fn options(value: &Value) -> Optimization {
    let on = |name: &str| value[name].as_bool().unwrap_or(false);
    Optimization {
        prewarm: false,
        host_sources: false,
        release_api_fallback: false,
        download_boost: on("download_boost"),
        archive_race: on("archive_race"),
        git_race: on("git_race"),
        repo_boost: on("repo_boost"),
        ..Default::default()
    }
}

impl Engine {
    fn new(args: &Value) -> Result<Self> {
        let dir = PathBuf::from(args["directory"].as_str().ok_or_else(|| err("directory"))?);
        if !dir.is_absolute() {
            return Err(err("directory"));
        }
        // No desktop overrides, upstream, user paths or administrator ports
        // should be packaged into an APK when building in an existing checkout.
        let config = Config {
            listen: "127.0.0.1:18080".parse()?,
            mode: Mode::Direct,
            upstream: None,
            host_modes: Default::default(),
            ip_overrides: Default::default(),
            connect_timeout_ms: 5000,
            probe_timeout_ms: 6000,
            cache_seconds: 180,
            max_connections: 64,
            max_routes: 96,
            idle_timeout_seconds: 300,
            transparent: transparent::Config {
                enabled: args["enhanced"] == true,
                try_without_sni: false,
                state_dir: dir,
                ..Default::default()
            },
            optimization: options(args),
        };
        if config.transparent.enabled {
            transparent::init_ca(&config.transparent, config.listen)?;
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(6)
            .thread_name("turbo-net")
            .enable_all()
            .build()?;
        let state = {
            let _guard = runtime.enter();
            State::new(config)?
        };
        let maintenance = state.clone();
        runtime.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                maintenance.pool.prune().await;
                maintenance.warm.prune().await;
            }
        });
        Ok(Self {
            runtime,
            state,
            proxy: None,
            tunnel: None,
            verify_first: args["vpn_verified"] == true,
            transfer: None,
            dns_hits: Default::default(),
        })
    }
    fn stop_proxy(&mut self) {
        if let Some(tunnel) = self.tunnel.take() {
            tunnel.stop(&self.runtime);
        }
        if let Some(task) = self.proxy.take() {
            task.abort();
            let _ = self.runtime.block_on(task);
        }
    }
    fn start_proxy(&mut self) -> Result<()> {
        if self.tunnel.is_some() {
            return Err(err("vpn"));
        }
        if self.proxy.as_ref().is_some_and(|p| !p.is_finished()) {
            return Ok(());
        }
        let state = self.state.clone();
        let listener = self
            .runtime
            .block_on(TcpListener::bind(state.config.listen))?;
        let slots = Arc::new(Semaphore::new(state.config.max_connections));
        self.proxy = Some(self.runtime.spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    Some(_) = connections.join_next(), if !connections.is_empty()=>{},
                    request = listener.accept() => {
                        let Ok((stream,peer)) = request else {break};
                        if !peer.ip().is_loopback() {continue;}
                        let Ok(slot) = slots.clone().try_acquire_owned() else {continue};
                        state.counters.accepted.fetch_add(1, Ordering::Relaxed);
                        let connection = Connection(state.clone());
                        connections.spawn(async move {
                            let _slot = slot;
                            if handle(stream, connection.0.clone()).await.is_err() {
                                connection.0.counters.failures.fetch_add(1, Ordering::Relaxed);
                            }
                        });
                    }
                }
            }
        }));
        Ok(())
    }
    fn snapshot(&self) -> Value {
        let count = &self.state.counters;
        let accepted = count.accepted.load(Ordering::Relaxed);
        let completed = count.completed.load(Ordering::Relaxed);
        let vpn = self.tunnel.as_ref();
        let value = |n: &AtomicU64| n.load(Ordering::Relaxed);
        let vpn_count =
            |field: fn(&Counters) -> &AtomicU64| vpn.map_or(0, |t| value(field(&t.counters)));
        let opened = vpn_count(|c| &c.accepted);
        json!({
            "ok":true, "version":env!("CARGO_PKG_VERSION"),
            "proxy":self.proxy.as_ref().is_some_and(|p|!p.is_finished()),
            "app_vpn":vpn.is_some_and(|t| !t.job.is_finished()),
            "vpn_dns":vpn.map_or(0,|t|value(&t.dns)),
            "vpn_opened":opened,
            "vpn_extra":vpn.map_or(0,|t|value(&t.strategy.extra)),
            "vpn_won":vpn.map_or(0,|t|value(&t.strategy.won)),
            "vpn_connect_ms":vpn.map_or(0,|t|value(&t.strategy.last_ms)),
            "vpn_verified": self.verify_first,
            "vpn_slow":vpn.map_or(0,|t|value(&t.strategy.history.detected)),
            "vpn_switched":vpn.map_or(0,|t|value(&t.strategy.history.switched)),
            "vpn_retained":vpn.map_or(0,|t|value(&t.strategy.history.retained)),
            "vpn_retired":vpn.map_or(0,|t|value(&t.strategy.history.retired)),
            "vpn_active":opened.saturating_sub(vpn_count(|c| &c.completed)),
            "vpn_failed":vpn_count(|c| &c.failures),
            "vpn_received":vpn_count(|c| &c.downloaded),
            "vpn_sent":vpn_count(|c| &c.uploaded),
            "enhanced":self.state.config.transparent.enabled,
            "port":self.state.config.listen.port(),
            "seconds":self.state.started.elapsed().as_secs(),
            "bytes":count.downloaded.load(Ordering::Relaxed),
            "accepted":accepted, "connections":accepted.saturating_sub(completed),
            "failures":count.failures.load(Ordering::Relaxed),
            "dns":self.dns_hits.load(Ordering::Relaxed),
            "routes":self.runtime.block_on(self.state.routes.lock()).len(),
            "tls_reused":self.runtime.block_on(self.state.warm.snapshot())["reused"],
            "download":self.transfer.as_ref().map(transfer::Job::snapshot),
            "rescue":self.state.rescue.snapshot(),
            "git":self.state.race.snapshot(),
            "archive":self.state.archive_race.snapshot(),
            "metadata":self.state.repo_boost.snapshot(),
            "options":self.state.optimization(),
        })
    }
    fn cancel(&mut self) {
        if let Some(job) = self.transfer.take() {
            job.cancel(&self.runtime);
            self.state.app_download.store(false, Ordering::Relaxed);
        }
    }
    fn shutdown(mut self) {
        self.stop_proxy();
        self.cancel();
        self.runtime.shutdown_timeout(Duration::from_secs(2));
    }
}

fn handle_call(args: Value) -> Result<Value> {
    let op = args["op"].as_str().unwrap_or("");
    if op == "describe" {
        let (_, name) =
            mobile::source(args["url"].as_str().unwrap_or("")).map_err(|_| err("url"))?;
        return Ok(json!({"ok":true,"name":name}));
    }
    let mut slot = ENGINE.lock().map_err(|_| err("state"))?;
    if op == "shutdown" {
        if let Some(engine) = slot.take() {
            engine.shutdown()
        }
        return Ok(json!({"ok":true}));
    }
    if op == "start" && slot.is_none() {
        *slot = Some(Engine::new(&args).map_err(|_| err("init"))?);
    }
    let engine = slot.as_mut().ok_or_else(|| err("offline"))?;
    match op {
        "start" | "status" => {}
        "proxy" => engine.start_proxy().map_err(|_| err("port"))?,
        "app_vpn" => {
            if engine.proxy.is_some() || engine.tunnel.is_some() {
                return Err(err("vpn"));
            }
            let descriptor = |key: &str| {
                args[key]
                    .as_i64()
                    .and_then(|n| i32::try_from(n).ok())
                    .filter(|n| *n >= 0)
                    .ok_or_else(|| err("vpn"))
            };
            engine.tunnel = Some(
                tunnel::Tunnel::start(engine, descriptor("tun")?, descriptor("dns")?)
                    .map_err(|_| err("vpn"))?,
            );
        }
        "disconnect" => engine.stop_proxy(),
        "settings" => {
            *engine.state.options.write().map_err(|_| err("state"))? = options(&args);
            engine.verify_first = args["vpn_verified"] == true;
            if let Some(tunnel) = &engine.tunnel {
                tunnel.strategy.history.reset();
                tunnel
                    .strategy
                    .verify_first
                    .store(engine.verify_first, Ordering::Relaxed);
            }
        }
        "network" => engine.runtime.block_on(async {
            if let Some(tunnel) = &engine.tunnel {
                tunnel.strategy.history.reset();
            }
            engine.state.routes.lock().await.clear();
            engine.state.pool.clear().await;
            engine.state.warm.clear().await;
            engine.state.resolver.clear().await;
            engine.state.performance.clear();
            engine.state.download_memo.clear();
        }),
        "download" => {
            if engine.transfer.is_some() {
                return Err(err("busy"));
            }
            let input = args["url"].as_str().ok_or_else(|| err("url"))?;
            let fd = args["fd"]
                .as_i64()
                .and_then(|i| i32::try_from(i).ok())
                .filter(|i| *i >= 0)
                .ok_or_else(|| err("file"))?;
            engine.transfer = Some(transfer::Job::start(engine, input, fd)?);
        }
        "cancel" => engine.cancel(),
        _ => return Err(err("operation")),
    }
    Ok(engine.snapshot())
}

#[no_mangle]
pub extern "system" fn Java_io_github_candytek_turbo_NativeCore_call(
    mut env: JNIEnv,
    _: JClass,
    command: JString,
) -> jstring {
    let result = env
        .get_string(&command)
        .ok()
        .and_then(|s| serde_json::from_str(&String::from(s)).ok())
        .ok_or_else(|| err("arguments"))
        .and_then(handle_call)
        .unwrap_or_else(|e| json!({"ok":false,"error":e.to_string()}));
    env.new_string(result.to_string())
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_io_github_candytek_turbo_NativeCore_isTarget(
    env: JNIEnv,
    _: JClass,
    query: JByteArray,
) -> jni::sys::jboolean {
    env.convert_byte_array(query)
        .ok()
        .is_some_and(|data| mobile::dns_question(&data).is_some())
        .into()
}

/// Replies only to well-formed questions for GitHub. A timeout, unsupported
/// family or unknown host falls back to Android's underlying network.
fn answer(packet: &[u8]) -> Option<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    {
        let guard = ENGINE.lock().ok()?;
        let engine = guard.as_ref()?;
        if let Some(tunnel) = &engine.tunnel {
            let response = vpn::dns(packet)?;
            tunnel.dns.fetch_add(1, Ordering::Relaxed);
            return Some(response);
        }
        let (query, host, kind) = mobile::dns_question(packet)?;
        let state = engine.state.clone();
        let hits = engine.dns_hits.clone();
        if kind == hickory_proto::rr::RecordType::AAAA && !state.resolver.ipv6_usable() {
            return None;
        }
        engine.runtime.spawn(async move {
            if let Ok(Ok(Route::Direct(addr))) =
                timeout(Duration::from_millis(2200), state.select(&host)).await
            {
                if let Some(data) = mobile::dns_answer(&query, addr.ip()) {
                    if tx.send(data).is_ok() {
                        hits.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        });
    }
    rx.recv_timeout(Duration::from_millis(2400)).ok()
}

#[no_mangle]
pub extern "system" fn Java_io_github_candytek_turbo_NativeCore_resolve(
    env: JNIEnv,
    _: JClass,
    query: JByteArray,
) -> jbyteArray {
    env.convert_byte_array(query)
        .ok()
        .and_then(|packet| answer(&packet))
        .and_then(|data| env.byte_array_from_slice(&data).ok())
        .map(|a| a.into_raw())
        .unwrap_or(std::ptr::null_mut())
}
