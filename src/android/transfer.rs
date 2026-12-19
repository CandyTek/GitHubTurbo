use super::*;
use http_body_util::BodyExt;
use ring::digest::{Context, SHA256};
use std::{os::fd::FromRawFd, sync::atomic::AtomicU64};

#[derive(Default)]
struct Progress {
    received: AtomicU64,
    total: AtomicU64,
    first_ms: AtomicU64,
    elapsed: AtomicU64,
    result: Lock<Option<std::result::Result<String, String>>>,
}

pub(super) struct Job {
    progress: Arc<Progress>,
    handle: JoinHandle<()>,
    started: Instant,
}

impl Job {
    pub fn start(engine: &Engine, input: &str, fd: i32) -> Result<Self> {
        let (url, _) = mobile::source(input).map_err(|_| err("url"))?;
        // Java owns its ParcelFileDescriptor until this call returns. Duplicate
        // it here so stopping a job never closes a descriptor the VM may reuse.
        let owned = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
        if owned < 0 {
            return Err(err("file"));
        }
        // SAFETY: fcntl created a fresh, exclusively owned descriptor above.
        let file = unsafe { std::fs::File::from_raw_fd(owned) };
        let progress = Arc::new(Progress::default());
        let writes = progress.clone();
        let state = engine.state.clone();
        state.app_download.store(true, Ordering::Relaxed);
        let started = Instant::now();
        let handle = engine.runtime.spawn(async move {
            let result = stream(state, url, file, &writes, started).await;
            writes
                .elapsed
                .store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
            *writes.result.lock().unwrap() = Some(result);
        });
        Ok(Self {
            progress,
            handle,
            started,
        })
    }
    pub fn snapshot(&self) -> Value {
        let status = self.progress.result.lock().unwrap();
        let (phase, detail) = match status.as_ref() {
            Some(Ok(hash)) => ("done", hash.as_str()),
            Some(Err(reason)) => ("failed", reason.as_str()),
            None if self.handle.is_finished() => ("failed", "interrupted"),
            None => ("active", ""),
        };
        let elapsed = if status.is_some() {
            self.progress.elapsed.load(Ordering::Relaxed)
        } else {
            self.started.elapsed().as_millis() as u64
        };
        json!({"phase":phase,"detail":detail,
             "first_ms":self.progress.first_ms.load(Ordering::Relaxed),
             "received":self.progress.received.load(Ordering::Relaxed),
             "length":self.progress.total.load(Ordering::Relaxed),
             "ms":elapsed})
    }
    pub fn cancel(self, runtime: &Runtime) {
        self.handle.abort();
        let _ = runtime.block_on(self.handle);
    }
}

async fn stream(
    state: Arc<State>,
    url: reqwest::Url,
    file: std::fs::File,
    progress: &Progress,
    started: Instant,
) -> std::result::Result<String, String> {
    let response = timeout(Duration::from_secs(90), mobile::fetch(&state, url))
        .await
        .map_err(|_| "timeout")?
        .map_err(|e| {
            let msg = e.to_string();
            if (msg.starts_with("HTTP ") && msg.len() == 8) || msg == "representation" {
                msg
            } else {
                "network".to_owned()
            }
        })?;
    let length = response
        .headers()
        .get(hyper::header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
    progress
        .total
        .store(length.unwrap_or_default(), Ordering::Relaxed);
    let mut reader = response.into_body();
    let mut writer =
        tokio::io::BufWriter::with_capacity(256 * 1024, tokio::fs::File::from_std(file));
    let mut sum = Context::new(&SHA256);
    let mut size = 0u64;
    while let Some(frame) = timeout(Duration::from_secs(90), reader.frame())
        .await
        .map_err(|_| "timeout")?
    {
        if let Ok(data) = frame.map_err(|_| "interrupted")?.into_data() {
            if size == 0 && !data.is_empty() {
                progress
                    .first_ms
                    .store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
            }
            writer.write_all(&data).await.map_err(|_| "storage")?;
            sum.update(&data);
            size += data.len() as u64;
            progress.received.store(size, Ordering::Relaxed);
        }
    }
    if size == 0 || length.is_some_and(|length| length != size) {
        return Err("length".into());
    }
    writer.flush().await.map_err(|_| "storage")?;
    writer.get_ref().sync_all().await.map_err(|_| "storage")?;
    Ok(sum
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
