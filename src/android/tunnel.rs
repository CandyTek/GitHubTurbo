//! Own the TUN descriptor in the Rust runtime. Only DNS packets cross the
//! private datagram pair to Android. Web traffic never goes through JNI.
use super::*;
use crate::vpn::{
    stack::{Stack, MTU},
    strategy::Strategy,
};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    fs::File,
    io::{Read, Write},
    os::fd::{FromRawFd, OwnedFd},
};
use tokio::{io::unix::AsyncFd, net::UnixDatagram};

pub(super) struct Tunnel {
    pub job: JoinHandle<io::Result<()>>,
    pub counters: Arc<Counters>,
    pub dns: AtomicU64,
    pub strategy: Arc<Strategy>,
}

fn duplicate(source: i32) -> io::Result<OwnedFd> {
    // The caller retains its ParcelFileDescriptor until the JNI call returns.
    let fd = unsafe { libc::fcntl(source, libc::F_DUPFD_CLOEXEC, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fcntl allocated a new descriptor owned only by Rust.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || flags & libc::O_NONBLOCK == 0 {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    Ok(owned)
}

impl Tunnel {
    pub fn start(engine: &Engine, tun: i32, dns: i32) -> Result<Self> {
        let _guard = engine.runtime.enter();
        let mut seed = [0; 8];
        SystemRandom::new()
            .fill(&mut seed)
            .map_err(|_| err("vpn"))?;
        let counters = Arc::new(Counters::default());
        let stack = Stack::new(u64::from_ne_bytes(seed), counters.clone())?;
        let file = File::from(duplicate(tun)?);
        // SAFETY: this owned File has a stable, nonblocking descriptor. It is
        // never replaced, deregistered elsewhere or closed while registered.
        let device = unsafe { AsyncFd::register(file) }?;
        let dns = UnixDatagram::from_std(duplicate(dns)?.into())?;
        let strategy = Arc::new(Strategy::default());
        strategy
            .verify_first
            .store(engine.verify_first, Ordering::Relaxed);
        let job = engine.runtime.spawn(run(
            stack,
            engine.state.clone(),
            strategy.clone(),
            device,
            dns,
        ));
        Ok(Self {
            job,
            strategy,
            counters,
            dns: AtomicU64::new(0),
        })
    }

    pub fn stop(self, runtime: &Runtime) {
        self.job.abort();
        let _ = runtime.block_on(self.job);
    }
}

async fn write(tun: &AsyncFd<File>, frame: &[u8]) -> io::Result<()> {
    let size = tun
        .async_io(tokio::io::Interest::WRITABLE, |mut file| file.write(frame))
        .await?;
    if size != frame.len() {
        return Err(io::ErrorKind::WriteZero.into());
    }
    Ok(())
}

async fn run(
    mut stack: Stack,
    state: Arc<State>,
    strategy: Arc<Strategy>,
    tun: AsyncFd<File>,
    dns: UnixDatagram,
) -> io::Result<()> {
    let mut incoming = vec![0; MTU];
    let mut reply = vec![0; MTU];
    let prepare = strategy.history.prepare(&state);
    tokio::pin!(prepare);
    loop {
        let next = stack.process(|host| {
            let state = state.clone();
            let strategy = strategy.clone();
            Box::pin(async move {
                // Only dial. Never call handle(), the enhanced HTTP proxy,
                // or any code that can terminate this client's TLS session.
                timeout(Duration::from_secs(15), strategy.connect(state, host)).await?
            })
        });
        while let Some(frame) = stack.output() {
            write(&tun, &frame).await?;
        }
        let timer = async {
            match next {
                Some(delay) => tokio::time::sleep(delay.max(Duration::from_millis(1))).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            result = tun.async_io(tokio::io::Interest::READABLE, |mut file| file.read(&mut incoming)) => {
                let size = result?;
                if size == 0 { return Err(io::ErrorKind::UnexpectedEof.into()); }
                let frame = &incoming[..size];
                if frame.get(16..20) == Some(&[198,18,0,2]) {
                    // DNS has its own bounded queue and can retry under load.
                    if let Err(e) = dns.try_send(frame) {
                        if e.kind() != io::ErrorKind::WouldBlock { return Err(e); }
                    }
                } else {
                    stack.input(frame);
                }
            }
            result = dns.recv(&mut reply) => {
                let size = result?;
                if size == 0 { return Err(io::ErrorKind::UnexpectedEof.into()); }
                write(&tun, &reply[..size]).await?;
            }
            _ = stack.transfer() => {}
            _ = &mut prepare => return Err(io::ErrorKind::Interrupted.into()),
            _ = timer => {}
        }
    }
}
