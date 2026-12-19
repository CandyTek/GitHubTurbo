use super::{device::Device, stack::Stack, *};
use hickory_proto::{op::Query, rr::Name};
use smoltcp::{
    iface::{Config, Interface, SocketHandle, SocketSet},
    socket::tcp,
    time::Instant as Timestamp,
    wire::{HardwareAddress, IpCidr, Ipv4Packet, TcpPacket},
};

fn query(domain: &str, kind: RecordType) -> Message {
    let mut msg = Message::new();
    msg.set_id(73)
        .set_recursion_desired(true)
        .add_query(Query::query(Name::from_ascii(domain).unwrap(), kind));
    msg
}

#[test]
fn mappings_are_stable_scoped_and_disjoint_from_public_dns() {
    assert_eq!(
        destination(Ipv4Addr::new(198, 18, 1, 2)),
        Some("api.github.com")
    );
    assert_eq!(destination(Ipv4Addr::new(198, 18, 0, 2)), None);
    assert_eq!(destination(Ipv4Addr::new(198, 18, 1, 0)), None);
    assert_eq!(destination(Ipv4Addr::new(198, 18, 1, 255)), None);
    for (i, host) in HOSTS.iter().enumerate() {
        let request = query(&host.to_uppercase(), RecordType::A);
        let bytes = dns(&request.to_vec().unwrap()).unwrap();
        let response = Message::from_vec(&bytes).unwrap();
        assert_eq!(response.queries(), request.queries());
        assert_eq!(response.id(), 73);
        let ip = Ipv4Addr::new(198, 18, 1, (i + 1) as u8);
        assert_eq!(response.answers()[0].data(), Some(&RData::A(A(ip))));
        assert_eq!(destination(ip), Some(*host));
        assert!(mobile::dns_answer(&request, IpAddr::V4(ip)).is_none());
    }
    for kind in [RecordType::AAAA, RecordType::HTTPS, RecordType::SVCB] {
        let answer = dns(&query("api.github.com", kind).to_vec().unwrap()).unwrap();
        assert!(Message::from_vec(&answer).unwrap().answers().is_empty());
    }
    for host in [
        "api.github.com.example.net",
        "evil.github.io",
        "ssh.github.com",
        "example.org",
    ] {
        assert!(dns(&query(host, RecordType::A).to_vec().unwrap()).is_none());
    }
    assert!(dns(&query("github.com", RecordType::TXT).to_vec().unwrap()).is_none());
    let mut signed = query("github.com", RecordType::A);
    signed
        .extensions_mut()
        .get_or_insert_with(Default::default)
        .set_dnssec_ok(true);
    assert!(dns(&signed.to_vec().unwrap()).is_none());
    assert!(dns(&[0; 8]).is_none());
}

// A real TCP peer on the client side of a simulated TUN. The upstream is
// an ordinary loopback socket, so these tests send no requests to GitHub.
struct Client {
    iface: Interface,
    sockets: SocketSet<'static>,
    handle: SocketHandle,
    device: Device,
    start: Instant,
}
impl Client {
    fn new(port: u16) -> Self {
        let mut device = Device::default();
        let mut iface = Interface::new(
            Config::new(HardwareAddress::Ip),
            &mut device,
            Timestamp::from_millis(0),
        );
        let local = Ipv4Addr::new(198, 18, 0, 1);
        iface.update_ip_addrs(|ips| ips.push(IpCidr::new(local.into(), 16)).unwrap());
        let mut sockets = SocketSet::new(Vec::new());
        let mut socket = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; 131072]),
            tcp::SocketBuffer::new(vec![0; 65536]),
        );
        socket.set_ack_delay(None);
        socket.set_nagle_enabled(false);
        socket
            .connect(
                iface.context(),
                (Ipv4Addr::new(198, 18, 1, 2), port),
                (local, 34321),
            )
            .unwrap();
        let handle = sockets.add(socket);
        Self {
            iface,
            sockets,
            handle,
            device,
            start: Instant::now(),
        }
    }

    fn socket(&mut self) -> &mut tcp::Socket<'static> {
        self.sockets.get_mut::<tcp::Socket>(self.handle)
    }

    fn step(&mut self, input: Option<Vec<u8>>) {
        self.device.input = input;
        let now = Timestamp::from_millis(self.start.elapsed().as_millis() as i64);
        self.iface.poll(now, &mut self.device, &mut self.sockets);
    }
}

#[test]
fn only_a_valid_tcp_handshake_to_443_may_start_a_dial() {
    let mut stack = Stack::new(71, Default::default()).unwrap();
    for port in [22, 443] {
        let mut client = Client::new(port);
        client.step(None);
        let open = client.device.output.pop_front().unwrap();
        for end in 0..open.len() {
            stack.input(&open[..end]);
            stack.process(|_| panic!("dial on truncated frame"));
            assert!(stack.output().is_none());
        }
        stack.input(&open);
        stack.process(|_| panic!("dial before handshake"));
        let response = stack.output().unwrap();
        let ip = Ipv4Packet::new_checked(response.as_slice()).unwrap();
        let tcp = TcpPacket::new_checked(ip.payload()).unwrap();
        assert_eq!(tcp.rst(), port != 443);
        assert_eq!(tcp.syn(), port == 443);
    }
}

#[tokio::test]
async fn full_duplex_preserves_bytes_across_packet_boundaries_and_half_close() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let payload: Vec<u8> = (0..2_000_147u32)
        .map(|n| n.wrapping_mul(397) as u8)
        .collect();
    let expected = payload.clone();
    let remote = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await.unwrap();
        let mut input = Vec::new();
        peer.read_to_end(&mut input).await.unwrap();
        assert_eq!(input, expected);
        peer.write_all(&expected).await.unwrap();
        peer.shutdown().await.unwrap();
    });
    let counters = Arc::new(Counters::default());
    let mut stack = Stack::new(29, counters.clone()).unwrap();
    let mut client = Client::new(443);
    let mut sent = 0usize;
    let mut received = Vec::<u8>::new();
    let start = Instant::now();
    loop {
        assert!(
            start.elapsed().as_secs() < 8,
            "stalled {sent} {} {:?}",
            received.len(),
            client.socket().state()
        );
        if client.socket().can_send() {
            sent += client.socket().send_slice(&payload[sent..]).unwrap();
            if sent == payload.len() {
                client.socket().close();
            }
        }
        while client.socket().can_recv() {
            client
                .socket()
                .recv(|bytes| {
                    received.extend_from_slice(bytes);
                    (bytes.len(), ())
                })
                .unwrap();
        }
        client.step(None);
        let dial = |name: &'static str| -> stack::Dial {
            assert_eq!(name, "api.github.com");
            Box::pin(async move {
                Ok(strategy::Connected {
                    stream: TcpStream::connect(address).await?,
                    watch: None,
                })
            })
        };
        while let Some(frame) = client.device.output.pop_front() {
            stack.input(&frame);
            stack.process(dial);
            while let Some(bytes) = stack.output() {
                client.step(Some(bytes));
            }
        }
        stack.process(dial);
        while let Some(bytes) = stack.output() {
            client.step(Some(bytes));
        }
        if !client.socket().is_open() && !client.socket().can_recv() {
            break;
        }
        tokio::select! {
            _ = stack.transfer() => {},
            _ = tokio::time::sleep(Duration::from_millis(1)) => {},
        }
    }
    remote.await.unwrap();
    assert_eq!(received.len(), payload.len());
    assert_eq!(received, payload);
    assert_eq!(counters.accepted.load(Ordering::Relaxed), 1);
    assert_eq!(counters.failures.load(Ordering::Relaxed), 0);
    assert_eq!(counters.uploaded.load(Ordering::Relaxed), sent as u64);
    assert_eq!(counters.downloaded.load(Ordering::Relaxed), sent as u64);
}
