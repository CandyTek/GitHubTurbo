//! A single owner drives the private IPv4/TCP stack and outbound TCP sockets.
//! There is no SOCKS server and no TLS termination. Only an established
//! client socket to a mapped IP on port 443 can start an upstream dial.
use super::strategy::Connected;
use super::{destination, device::Device, *};
use futures_util::future::BoxFuture;
use smoltcp::{
    iface::{Config, Interface, SocketHandle, SocketSet},
    socket::tcp,
    time::{Duration as Delay, Instant as Timestamp},
    wire::{HardwareAddress, IpCidr, IpProtocol, Ipv4Packet, TcpPacket},
};
use std::{
    future::poll_fn,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::ReadBuf;

pub(crate) const MTU: usize = super::device::MTU;
const CLIENT: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 1);
const SERVER: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 2);
const LIMIT: usize = 64;
const IDLE_SECS: u64 = 300;
pub(crate) type Dial = BoxFuture<'static, Result<Connected>>;

enum Peer {
    Handshake(&'static str),
    Opening(Dial),
    Relay {
        connected: Connected,
        sent_fin: bool,
    },
}
struct Flow {
    destination: Ipv4Addr,
    source_port: u16,
    peer: Peer,
}

pub(crate) struct Stack {
    iface: Interface,
    sockets: SocketSet<'static>,
    flows: HashMap<SocketHandle, Flow>,
    device: Device,
    started: Instant,
    counters: Arc<Counters>,
}

impl Stack {
    pub fn new(seed: u64, counters: Arc<Counters>) -> Result<Self> {
        let mut config = Config::new(HardwareAddress::Ip);
        config.random_seed = seed;
        let mut device = Device::default();
        let mut iface = Interface::new(config, &mut device, Timestamp::from_millis(0));
        iface.update_ip_addrs(|list| {
            let _ = list.push(IpCidr::new(SERVER.into(), 32));
        });
        // This gateway belongs to smoltcp only. Android has no default route
        // to the TUN, and input is restricted again before entering smoltcp.
        iface
            .routes_mut()
            .add_default_ipv4_route(SERVER)
            .map_err(|_| err("vpn"))?;
        iface.set_any_ip(true);
        Ok(Self {
            iface,
            sockets: SocketSet::new(Vec::new()),
            flows: HashMap::new(),
            device,
            started: Instant::now(),
            counters,
        })
    }

    /// DNS packets travel separately to Android's resolver. Invalid and
    /// fragmented packets cannot allocate flow state or open a remote socket.
    pub fn input(&mut self, frame: &[u8]) {
        let Ok(ip) = Ipv4Packet::new_checked(frame) else {
            return;
        };
        if ip.version() != 4
            || ip.src_addr() != CLIENT
            || ip.total_len() as usize != frame.len()
            || frame.len() > MTU
            || ip.more_frags()
            || ip.frag_offset() != 0
        {
            return;
        }
        let address = ip.dst_addr();
        let Some(host) = destination(address) else {
            return;
        };
        match ip.next_header() {
            IpProtocol::Tcp => {
                let Ok(packet) = TcpPacket::new_checked(ip.payload()) else {
                    return;
                };
                if packet.syn()
                    && !packet.ack()
                    && !packet.rst()
                    && !packet.fin()
                    && packet.dst_port() == 443
                    && packet.src_port() != 0
                {
                    self.listen(address, packet.src_port(), host);
                }
                // The stack responds with a reset for unopened ports.
            }
            // There is no UDP listener. Return ICMP unreachable promptly so
            // clients supporting both HTTP/3 and HTTP/2 can fall back to TCP.
            IpProtocol::Udp => {}
            _ => return,
        }
        self.device.input = Some(frame.to_vec());
    }

    fn listen(&mut self, address: Ipv4Addr, port: u16, host: &'static str) {
        if self
            .flows
            .values()
            .any(|f| f.destination == address && f.source_port == port)
        {
            return;
        }
        if self.flows.len() >= LIMIT {
            self.counters.failures.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let mut socket = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; 64 * 1024]),
            tcp::SocketBuffer::new(vec![0; 128 * 1024]),
        );
        socket.set_timeout(Some(Delay::from_secs(10)));
        socket.set_ack_delay(None);
        socket.set_nagle_enabled(false);
        if socket.listen((address, 443)).is_err() {
            return;
        }
        let handle = self.sockets.add(socket);
        self.flows.insert(
            handle,
            Flow {
                destination: address,
                source_port: port,
                peer: Peer::Handshake(host),
            },
        );
    }

    /// The caller drains the bounded egress queue before accepting new input.
    pub fn process(&mut self, mut connect: impl FnMut(&'static str) -> Dial) -> Option<Duration> {
        let now = Timestamp::from_millis(self.started.elapsed().as_millis() as i64);
        self.iface.poll(now, &mut self.device, &mut self.sockets);
        self.flows.retain(|handle, flow| {
            let socket = self.sockets.get_mut::<tcp::Socket>(*handle);
            if !socket.is_active() {
                if matches!(flow.peer, Peer::Relay { .. }) {
                    self.counters.completed.fetch_add(1, Ordering::Relaxed);
                }
                self.sockets.remove(*handle);
                return false;
            }
            if let Peer::Handshake(host) = flow.peer {
                if socket.may_send() {
                    socket.set_timeout(Some(Delay::from_secs(IDLE_SECS)));
                    flow.peer = Peer::Opening(connect(host));
                }
            }
            true
        });
        self.iface.poll_delay(now, &self.sockets).map(Into::into)
    }

    pub fn output(&mut self) -> Option<Vec<u8>> {
        self.device.output.pop_front()
    }

    /// Poll inbound and outbound readiness together, without a background
    /// tick, per-packet JNI calls or detached tasks that outlive the tunnel.
    pub async fn transfer(&mut self) {
        poll_fn(|cx| {
            let mut progress = false;
            for (handle, flow) in &mut self.flows {
                let socket = self.sockets.get_mut::<tcp::Socket>(*handle);
                match flow.transfer(cx, socket, &self.counters) {
                    Ok(changed) => progress |= changed,
                    Err(_) => {
                        if let Peer::Relay { connected, .. } = &flow.peer {
                            if let Some(watch) = &connected.watch {
                                watch.failed();
                            }
                        }
                        self.counters.failures.fetch_add(1, Ordering::Relaxed);
                        socket.abort();
                        progress = true;
                    }
                }
            }
            if progress {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

impl Flow {
    fn transfer(
        &mut self,
        cx: &mut Context<'_>,
        client: &mut tcp::Socket<'_>,
        counters: &Counters,
    ) -> Result<bool> {
        if let Peer::Opening(dial) = &mut self.peer {
            let Poll::Ready(stream) = dial.as_mut().poll(cx) else {
                return Ok(false);
            };
            let connected = stream?;
            connected.stream.set_nodelay(true)?;
            self.peer = Peer::Relay {
                connected,
                sent_fin: false,
            };
            counters.accepted.fetch_add(1, Ordering::Relaxed);
        }
        let Peer::Relay {
            connected,
            sent_fin,
        } = &mut self.peer
        else {
            return Ok(false);
        };
        let stream = &mut connected.stream;
        let mut moved = false;
        if client.can_recv() {
            let n = client.recv(|input| match Pin::new(&mut *stream).poll_write(cx, input) {
                Poll::Ready(Ok(0)) => (0, Err(io::ErrorKind::WriteZero.into())),
                Poll::Ready(Ok(n)) => (n, Ok(n)),
                Poll::Ready(Err(e)) => (0, Err(e)),
                Poll::Pending => (0, Ok(0)),
            })??;
            if n > 0 {
                counters.uploaded.fetch_add(n as u64, Ordering::Relaxed);
                moved = true;
            }
        } else if !client.may_recv() && !*sent_fin {
            if let Poll::Ready(result) = Pin::new(&mut *stream).poll_shutdown(cx) {
                result?;
                *sent_fin = true;
                moved = true;
            }
        }
        if client.can_send() {
            let received = client.send(|output| {
                let mut buf = ReadBuf::new(output);
                match Pin::new(&mut *stream).poll_read(cx, &mut buf) {
                    Poll::Ready(Ok(())) => {
                        let n = buf.filled().len();
                        (n, Ok(Some(n)))
                    }
                    Poll::Ready(Err(e)) => (0, Err(e)),
                    Poll::Pending => (0, Ok(None)),
                }
            })??;
            if let Some(n) = received {
                if n == 0 {
                    client.close();
                } else {
                    counters.downloaded.fetch_add(n as u64, Ordering::Relaxed);
                    if connected
                        .watch
                        .as_mut()
                        .is_some_and(|w| w.received(Instant::now(), n))
                    {
                        connected.watch = None;
                    }
                }
                moved = true;
            }
        }
        Ok(moved)
    }
}
