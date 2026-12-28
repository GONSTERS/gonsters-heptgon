//! Watches the gateway clock (FR-R08): every edge time, and many sample times, come from it.

use std::collections::HashMap;
use std::io;
use std::time::{Duration, Instant};

use heptgon_core::time::UtcTime;
use tokio::net::{UdpSocket, lookup_host};

/// A difference between wall clock and monotonic clock above this is a step.
const STEP_SECONDS: f64 = 2.0;

/// 2026-01-01T00:00:00Z. A clock before it was never set, for example after a dead RTC battery.
const EARLIEST_NANOS: i128 = 1_767_225_600 * 1_000_000_000;

/// `true` if the wall clock can be right.
pub(crate) fn plausible(wall_ns: i128) -> bool {
    wall_ns >= EARLIEST_NANOS
}

/// The last pair of clock readings.
pub(crate) struct ClockWatch {
    wall_ns: i128,
    mono: Instant,
}

impl ClockWatch {
    pub(crate) fn new(wall_ns: i128, mono: Instant) -> Self {
        Self { wall_ns, mono }
    }

    /// The seconds the wall clock was stepped since the last call, if it was.
    pub(crate) fn observe(&mut self, wall_ns: i128, mono: Instant) -> Option<f64> {
        let wall = (wall_ns - self.wall_ns) as f64 / 1e9;
        let step = wall - mono.saturating_duration_since(self.mono).as_secs_f64();
        *self = Self::new(wall_ns, mono);
        (step.abs() > STEP_SECONDS).then_some(step)
    }
}

/// Seconds between the NTP era (1900) and the Unix epoch.
const NTP_UNIX: i128 = 2_208_988_800;
const NTP_WAIT: Duration = Duration::from_secs(3);

fn to_ntp(unix_ns: i128) -> u64 {
    let secs = (unix_ns.div_euclid(1_000_000_000) + NTP_UNIX) as u64;
    let frac = (unix_ns.rem_euclid(1_000_000_000) << 32) / 1_000_000_000;
    (secs << 32) | frac as u64
}

/// NTP time to Unix nanoseconds; era 0 (until 2036) and era 1.
fn from_ntp(stamp: u64) -> i128 {
    let mut secs = i128::from(stamp >> 32);
    if secs < NTP_UNIX {
        secs += 1 << 32;
    }
    (secs - NTP_UNIX) * 1_000_000_000 + ((i128::from(stamp & 0xffff_ffff) * 1_000_000_000) >> 32)
}

/// The offset in seconds of an SNTP reply: positive when the server is ahead of us.
fn reply_offset(reply: &[u8], sent: u64, t1: i128, t4: i128) -> Option<f64> {
    let stamp = |at: usize| Some(u64::from_be_bytes(reply.get(at..at + 8)?.try_into().ok()?));
    // Server mode, a synchronised server, and the answer to this very question.
    let server = reply.first()? & 0x07 == 4 && reply.first()? >> 6 != 3;
    if !server || !(1..=15).contains(reply.get(1)?) || stamp(24)? != sent {
        return None;
    }
    let (t2, t3) = (from_ntp(stamp(32)?), from_ntp(stamp(40)?));
    Some(((t2 - t1) + (t3 - t4)) as f64 / 2e9)
}

/// Asks `server` (`host:port`) once how far the wall clock is off (SNTP, RFC 4330).
///
/// # Errors
/// The server cannot be reached, does not answer in time, or answers something else.
pub(crate) async fn ntp_offset(server: &str) -> io::Result<f64> {
    tokio::time::timeout(NTP_WAIT, async {
        let addr = lookup_host(server)
            .await?
            .next()
            .ok_or_else(|| io::Error::other("the name has no address"))?;
        let local = if addr.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        let socket = UdpSocket::bind(local).await?;
        socket.connect(addr).await?;
        let t1 = UtcTime::now().unix_nanos();
        let sent = to_ntp(t1);
        let mut ask = [0_u8; 48];
        ask[0] = 0x23; // version 4, client
        ask[40..].copy_from_slice(&sent.to_be_bytes());
        socket.send(&ask).await?;
        let mut reply = [0_u8; 68];
        let n = socket.recv(&mut reply).await?;
        let t4 = UtcTime::now().unix_nanos();
        reply_offset(reply.get(..n).unwrap_or_default(), sent, t1, t4)
            .ok_or_else(|| io::Error::other("not a usable NTP reply"))
    })
    .await
    .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

/// Compares the source time of a value that changed with the gateway time: the clock of a PLC.
/// A value that did not change keeps its old source time, and the first one of a point can be old
/// too, so only a source time that moved counts.
#[derive(Default)]
pub(crate) struct SourceClock {
    last: HashMap<usize, i128>,
}

impl SourceClock {
    /// Gateway time minus source time in seconds, if this reading says something about it.
    pub(crate) fn observe(&mut self, point: usize, source_ns: i128, edge_ns: i128) -> Option<f64> {
        let before = self.last.insert(point, source_ns)?;
        (before != source_ns).then(|| (edge_ns - source_ns) as f64 / 1e9)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn only_a_step_over_two_seconds_is_reported_once() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let ns = |s: i128| EARLIEST_NANOS + s * 1_000_000_000;
        let mut watch = ClockWatch::new(ns(0), at(0));
        assert_eq!(watch.observe(ns(10), at(10)), None);
        assert_eq!(watch.observe(ns(12), at(11)), None, "1 s of drift");
        assert_eq!(watch.observe(ns(3613), at(12)), Some(3600.0));
        assert_eq!(watch.observe(ns(3614), at(13)), None);
        assert_eq!(watch.observe(ns(3605), at(14)), Some(-10.0));
    }

    #[test]
    fn a_clock_before_2026_is_not_set() {
        assert!(plausible(EARLIEST_NANOS));
        assert!(!plausible(EARLIEST_NANOS - 1));
        assert!(!plausible(0));
    }

    #[test]
    fn only_a_source_time_that_moved_says_something() {
        let mut clock = SourceClock::default();
        let s = 1_000_000_000_i128;
        assert_eq!(clock.observe(0, 10 * s, 100 * s), None, "first value");
        assert_eq!(clock.observe(0, 10 * s, 200 * s), None, "unchanged");
        assert_eq!(clock.observe(0, 20 * s, 200 * s), Some(180.0));
        assert_eq!(clock.observe(1, 20 * s, 200 * s), None, "another point");
    }

    #[tokio::test]
    async fn an_ntp_server_that_is_ahead_gives_a_positive_offset() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap().to_string();
        let task = tokio::spawn(async move {
            for ahead in [10_i128, 0] {
                let mut ask = [0_u8; 48];
                let (_, from) = server.recv_from(&mut ask).await.unwrap();
                let now = to_ntp(UtcTime::now().unix_nanos() + ahead * 1_000_000_000);
                let mut reply = [0_u8; 48];
                reply[0] = 0x24;
                reply[1] = 2;
                // The second answer is not to this question.
                if ahead != 0 {
                    reply[24..32].copy_from_slice(&ask[40..]);
                }
                reply[32..40].copy_from_slice(&now.to_be_bytes());
                reply[40..48].copy_from_slice(&now.to_be_bytes());
                server.send_to(&reply, from).await.unwrap();
            }
        });
        let offset = ntp_offset(&addr).await.unwrap();
        assert!((9.9..10.1).contains(&offset), "{offset}");
        assert!(ntp_offset(&addr).await.is_err());
        task.await.unwrap();
    }
}
