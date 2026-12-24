//! Helpers shared by the connector end-to-end and chaos tests: the broker and test-server
//! settings from the environment, a TCP proxy that can be cut and restored, small waits.
#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stderr
)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const BROKER: u16 = 11883;

pub fn host() -> String {
    std::env::var("HEPTGON_TEST_MQTT_HOST").unwrap_or_else(|_| "127.0.0.1".into())
}

pub fn require(var: &str) -> bool {
    std::env::var_os(var).is_some()
}

pub fn broker_up() -> bool {
    // A few tries: a loaded port forward (Docker Desktop) drops a connect now and then.
    let up = (0..3).any(|_| {
        (host().as_str(), BROKER)
            .to_socket_addrs()
            .ok()
            .and_then(|mut a| a.next())
            .is_some_and(|a| TcpStream::connect_timeout(&a, Duration::from_secs(2)).is_ok())
    });
    if !up {
        assert!(
            !require("HEPTGON_REQUIRE_BROKER"),
            "broker not reachable on {}:{BROKER} and HEPTGON_REQUIRE_BROKER is set",
            host()
        );
        eprintln!("SKIPPED: no broker (run: just testenv-up)");
    }
    up
}

/// `host:port` of a test server from the environment, or `None` (skip) when it is not set.
pub fn server(var: &str, default_port: Option<u16>) -> Option<(String, u16)> {
    match std::env::var(var) {
        Ok(v) => match v.rsplit_once(':') {
            Some((h, p)) => Some((h.to_owned(), p.parse().unwrap())),
            None => Some((v, default_port.unwrap())),
        },
        Err(_) => {
            assert!(
                !require("HEPTGON_REQUIRE_SIMS"),
                "HEPTGON_REQUIRE_SIMS is set but {var} is not"
            );
            eprintln!("SKIPPED: {var} is not set");
            None
        }
    }
}

pub fn unique(prefix: &str) -> String {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let c = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}{}x{n}x{c}", std::process::id())
}

/// A free local port that no other call in this process has handed out. Tests run in parallel:
/// bind-then-release alone can give two tests the same port before either binds it.
pub fn free_port() -> u16 {
    static ISSUED: Mutex<Vec<u16>> = Mutex::new(Vec::new());
    loop {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut issued = ISSUED.lock().unwrap();
        if !issued.contains(&port) {
            issued.push(port);
            return port;
        }
    }
}

pub fn wait_until(what: &str, timeout: Duration, mut cond: impl FnMut() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A TCP proxy the test can cut and restore, so the "server" can go away without touching it.
pub struct Proxy {
    pub port: u16,
    upstream: (String, u16),
    /// The stop flag and relay thread of the current run. Every run gets its own flag: a thread
    /// that is slow to notice a cut must not be revived by the next `restore`.
    run: Mutex<Option<(Arc<AtomicBool>, JoinHandle<()>)>>,
    udp: bool,
    /// While set, what the server sends is damaged on the way.
    garble: Arc<AtomicBool>,
}

impl Proxy {
    pub fn start(upstream: (String, u16)) -> Arc<Self> {
        Self::with(upstream, false)
    }

    /// The same for a protocol over UDP: datagrams are relayed, and dropped while cut.
    pub fn start_udp(upstream: (String, u16)) -> Arc<Self> {
        Self::with(upstream, true)
    }

    fn with(upstream: (String, u16), udp: bool) -> Arc<Self> {
        let p = Arc::new(Self {
            udp,
            garble: Arc::new(AtomicBool::new(false)),
            port: free_port(),
            upstream,
            run: Mutex::new(None),
        });
        p.restore();
        p
    }

    pub fn restore(self: &Arc<Self>) {
        let mut run = self.run.lock().unwrap();
        if run.is_some() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        if self.udp {
            let socket = loop {
                match std::net::UdpSocket::bind(("127.0.0.1", self.port)) {
                    Ok(s) => break s,
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            };
            let (flag, upstream) = (stop.clone(), self.upstream.clone());
            let garble = self.garble.clone();
            let relay = std::thread::spawn(move || relay_udp(socket, &upstream, &flag, &garble));
            *run = Some((stop, relay));
            return;
        }
        let listener = loop {
            match TcpListener::bind(("127.0.0.1", self.port)) {
                Ok(l) => break l,
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        listener.set_nonblocking(true).unwrap();
        let (flag, upstream) = (stop.clone(), self.upstream.clone());
        let garble = self.garble.clone();
        let accept = std::thread::spawn(move || {
            let stop = flag;
            while !stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((down, _)) => {
                        let (stop, upstream) = (stop.clone(), upstream.clone());
                        let garble = garble.clone();
                        // Not here: a slow connect would hold up every later connection.
                        std::thread::spawn(move || relay_tcp(down, &upstream, &stop, garble));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        });
        *run = Some((stop, accept));
    }

    pub fn garble(&self, on: bool) {
        self.garble.store(on, Ordering::SeqCst);
    }

    pub fn cut(&self) {
        if let Some((stop, relay)) = self.run.lock().unwrap().take() {
            stop.store(true, Ordering::SeqCst);
            // Once it has ended the port is free for `restore`.
            relay.join().unwrap();
        }
        // The pipes notice within their read timeout.
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// Connects one accepted client to the server and relays until either side ends or a cut.
fn relay_tcp(
    down: TcpStream,
    upstream: &(String, u16),
    stop: &Arc<AtomicBool>,
    garble: Arc<AtomicBool>,
) {
    let Ok(up) = TcpStream::connect((upstream.0.as_str(), upstream.1)) else {
        return;
    };
    let none = Arc::new(AtomicBool::new(false));
    for (a, b, garble) in [
        (down.try_clone().unwrap(), up.try_clone().unwrap(), none),
        (up, down, garble),
    ] {
        let stop = stop.clone();
        std::thread::spawn(move || pipe(a, b, &stop, &garble));
    }
}

/// Forwards datagrams both ways, one upstream socket per client address.
fn relay_udp(
    socket: std::net::UdpSocket,
    upstream: &(String, u16),
    stop: &Arc<AtomicBool>,
    garble: &Arc<AtomicBool>,
) {
    let wait = Some(Duration::from_millis(50));
    socket.set_read_timeout(wait).unwrap();
    let mut clients = std::collections::HashMap::new();
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::SeqCst) {
        let Ok((n, client)) = socket.recv_from(&mut buf) else {
            continue;
        };
        let up = clients.entry(client).or_insert_with(|| {
            let up = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
            up.connect((upstream.0.as_str(), upstream.1)).unwrap();
            up.set_read_timeout(wait).unwrap();
            let (down, from, stop) = (
                socket.try_clone().unwrap(),
                up.try_clone().unwrap(),
                stop.clone(),
            );
            let garble = garble.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while !stop.load(Ordering::SeqCst) {
                    if let Ok(n) = from.recv(&mut buf) {
                        let n = damage(&mut buf, n, &garble);
                        let _ = down.send_to(&buf[..n], client);
                    }
                }
            });
            up
        });
        let _ = up.send(&buf[..n]);
    }
}

/// Damages `buf[..n]` in three of four chunks: flipped bytes, a run of 0xFF (huge lengths and
/// counts) or a cut. Returns the new length. The sequence is the same in every run.
fn damage(buf: &mut [u8], n: usize, on: &AtomicBool) -> usize {
    static SEED: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    if !on.load(Ordering::SeqCst) || n == 0 {
        return n;
    }
    let mut x = SEED.fetch_add(0x2545_F491_4F6C_DD1D, Ordering::SeqCst);
    let mut next = |below: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 32) as usize % below
    };
    match next(4) {
        0 => {
            for _ in 0..=next(3) {
                let at = next(n);
                buf[at] ^= 1 << next(8);
            }
        }
        1 => {
            let at = next(n);
            let end = n.min(at + 1 + next(4));
            buf[at..end].fill(0xFF);
        }
        2 => return 1 + next(n),
        _ => {}
    }
    n
}

fn pipe(mut from: TcpStream, mut to: TcpStream, stop: &AtomicBool, garble: &AtomicBool) {
    from.set_read_timeout(Some(Duration::from_millis(100))).ok();
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::SeqCst) {
        match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let n = damage(&mut buf, n, garble);
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
    let _ = from.shutdown(std::net::Shutdown::Both);
    let _ = to.shutdown(std::net::Shutdown::Both);
}
