//! What systemd is told (FR-R07): the `sd_notify` protocol, one datagram per state.
//!
//! Without `NOTIFY_SOCKET` nothing is sent. A failed send never stops or slows the daemon.

use std::ffi::OsStr;
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The socket systemd listens on, if it gave one.
pub(crate) struct Notifier {
    target: Option<(UnixDatagram, SocketAddr)>,
}

impl Notifier {
    /// A notifier for `address`: a path, or `@name` in the abstract namespace.
    pub(crate) fn new(address: Option<&OsStr>) -> Self {
        let target = address.filter(|a| !a.is_empty()).and_then(|address| {
            let parsed = match address.as_bytes().strip_prefix(b"@") {
                Some(name) => SocketAddr::from_abstract_name(name),
                None => SocketAddr::from_pathname(address),
            };
            let socket = UnixDatagram::unbound().and_then(|s| {
                s.set_nonblocking(true)?;
                Ok(s)
            });
            match (socket, parsed) {
                (Ok(socket), Ok(address)) => Some((socket, address)),
                (Err(e), _) | (_, Err(e)) => {
                    tracing::warn!(error = %e, "cannot use NOTIFY_SOCKET");
                    None
                }
            }
        });
        Self { target }
    }

    /// The notifier of this process.
    pub(crate) fn from_env() -> Self {
        Self::new(std::env::var_os("NOTIFY_SOCKET").as_deref())
    }

    /// Sends one state, for example `READY=1`.
    pub(crate) fn send(&self, state: &str) {
        if let Some((socket, address)) = &self.target
            && let Err(e) = socket.send_to_addr(state.as_bytes(), address)
        {
            tracing::debug!(error = %e, state, "cannot notify systemd");
        }
    }
}

/// How often to ping: a third of `WATCHDOG_USEC`, if the watchdog is meant for this process.
pub(crate) fn watchdog_interval(
    usec: Option<&OsStr>,
    pid: Option<&OsStr>,
    own_pid: u32,
) -> Option<Duration> {
    if let Some(pid) = pid
        && pid.to_str()?.parse::<u32>().ok()? != own_pid
    {
        return None;
    }
    let usec: u64 = usec?.to_str()?.parse().ok()?;
    Some(Duration::from_micros(usec / 3)).filter(|every| !every.is_zero())
}

/// Pings the watchdog, but only while `beats` moves.
pub(crate) async fn watchdog(notifier: Arc<Notifier>, every: Duration, beats: Arc<AtomicU64>) {
    let mut seen = 0;
    loop {
        tokio::time::sleep(every).await;
        let now = beats.load(Ordering::Relaxed);
        if now != seen {
            seen = now;
            notifier.send("WATCHDOG=1");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listener(name: &str) -> (UnixDatagram, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!("hg-n-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let socket = UnixDatagram::bind(&path).unwrap();
        socket.set_nonblocking(true).unwrap();
        (socket, path)
    }

    fn received(socket: &UnixDatagram) -> Vec<String> {
        let mut buf = [0; 64];
        std::iter::from_fn(|| {
            let n = socket.recv(&mut buf).ok()?;
            Some(String::from_utf8_lossy(&buf[..n]).into_owned())
        })
        .collect()
    }

    #[test]
    fn the_watchdog_interval_is_a_third_and_only_for_this_process() {
        let get = |usec: &str, pid: Option<&str>| {
            watchdog_interval(Some(OsStr::new(usec)), pid.map(OsStr::new), 7)
        };
        assert_eq!(get("60000000", None), Some(Duration::from_secs(20)));
        assert_eq!(get("60000000", Some("7")), Some(Duration::from_secs(20)));
        assert_eq!(get("60000000", Some("8")), None);
        assert_eq!(get("0", None), None);
        assert_eq!(get("soon", None), None);
        assert_eq!(watchdog_interval(None, None, 7), None);
    }

    #[test]
    fn a_state_reaches_a_socket_path_and_no_socket_is_silent() {
        let (socket, path) = listener("send");
        Notifier::new(Some(path.as_os_str())).send("READY=1");
        assert_eq!(received(&socket), ["READY=1"]);
        Notifier::new(None).send("READY=1");
        Notifier::new(Some(OsStr::new("/nonexistent/socket"))).send("READY=1");
    }

    #[tokio::test(start_paused = true)]
    async fn it_pings_only_while_the_beats_move() {
        let (socket, path) = listener("beats");
        let beats = Arc::new(AtomicU64::new(0));
        let notifier = Arc::new(Notifier::new(Some(path.as_os_str())));
        let every = Duration::from_secs(1);
        let task = tokio::spawn(watchdog(notifier, every, Arc::clone(&beats)));
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(received(&socket).is_empty(), "no beat yet");
        beats.store(1, Ordering::Relaxed);
        tokio::time::sleep(every).await;
        assert_eq!(received(&socket), ["WATCHDOG=1"]);
        tokio::time::sleep(3 * every).await;
        assert!(received(&socket).is_empty(), "the beats stopped");
        task.abort();
    }
}
