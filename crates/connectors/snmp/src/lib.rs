//! SNMP connector: reads objects with GET, over SNMPv3 (authenticated, optionally encrypted) or
//! SNMPv2c.
//!
//! Requirements: FR-C09, FR-C05 (bad quality, never a made-up value), FR-M07 (no SET). The crate
//! has its own small client (ADR-0025) that can build a `GetRequest` and nothing else.
//!
//! **Fidelity:** tested against net-snmp and an in-process agent. Nothing here shows compatibility
//! with a real device (`docs/connectors/snmp.md`).

mod ber;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;
mod pdu;
mod usm;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use heptgon_connector_sdk::{
    Capabilities, Connector, ConnectorError, Identity, PointSpec, Reading,
};
use heptgon_core::epoch::Epoch;
use heptgon_core::quality::QualityReason;
use heptgon_core::value::DataType;
use tokio::net::{UdpSocket, lookup_host};
use tokio::sync::Mutex;
use tokio::time::timeout;

use pdu::Pdu;
use usm::{Engine, Keys};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Times a request is sent before the agent counts as silent.
const ATTEMPTS: u32 = 2;
/// Most objects in one GET.
const BATCH: usize = 20;
/// Error status: the answer would not fit.
const TOO_BIG: i64 = 1;

/// Hash of SNMPv3 authentication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthProtocol {
    /// HMAC-SHA-96.
    Sha1,
    /// HMAC-SHA-256 (RFC 7860).
    Sha256,
}

/// How to speak to the agent. `Debug` never shows a secret.
#[derive(Clone, PartialEq, Eq)]
pub enum Security {
    /// SNMPv2c: the community is sent in clear text.
    V2c {
        /// Community string.
        community: Vec<u8>,
    },
    /// SNMPv3 with authentication, and encryption when `privacy` is set.
    V3 {
        /// User name.
        user: String,
        /// Authentication hash.
        auth_protocol: AuthProtocol,
        /// Authentication password.
        auth: Vec<u8>,
        /// Privacy password (AES-128).
        privacy: Option<Vec<u8>>,
    },
}

impl std::fmt::Debug for Security {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::V2c { .. } => "V2c",
            Self::V3 { .. } => "V3",
        })
    }
}

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnmpOptions {
    /// Host name or IP address of the agent.
    pub host: String,
    /// UDP port (161 by default).
    pub port: u16,
    /// Version and credentials.
    pub security: Security,
    /// Longest wait for one answer, repeats included.
    pub timeout: Duration,
}

/// sysDescr, sysName, then manufacturer, model, firmware, software and serial of entity 1.
const IDENTITY_OIDS: [&str; 7] = [
    "1.3.6.1.2.1.1.1.0",
    "1.3.6.1.2.1.1.5.0",
    "1.3.6.1.2.1.47.1.1.1.1.12.1",
    "1.3.6.1.2.1.47.1.1.1.1.13.1",
    "1.3.6.1.2.1.47.1.1.1.1.9.1",
    "1.3.6.1.2.1.47.1.1.1.1.10.1",
    "1.3.6.1.2.1.47.1.1.1.1.11.1",
];

#[derive(Debug)]
struct Link {
    socket: UdpSocket,
    wait: Duration,
    salt: u64,
    /// SNMPv3 state: the engine as discovered, when its time was read, and the keys.
    v3: Option<(Engine, Instant, Keys)>,
}

/// The SNMP connector.
#[derive(Debug)]
pub struct SnmpConnector {
    options: SnmpOptions,
    link: Mutex<Option<Link>>,
}

impl SnmpConnector {
    /// Builds the connector and checks the credentials and every point's object identifier.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the problem.
    pub fn new(options: SnmpOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        if let Security::V3 {
            user,
            auth,
            privacy,
            ..
        } = &options.security
            && (user.is_empty()
                || user.len() > 32
                || auth.len() < 8
                || privacy.as_ref().is_some_and(|p| p.len() < 8))
        {
            return Err(ConnectorError::Config(
                "SNMPv3 needs a user of 1 to 32 characters and passwords of at least 8".into(),
            ));
        }
        if let Some(p) = points.iter().find(|p| ber::oid(&p.address).is_none()) {
            return Err(ConnectorError::Config(format!(
                "point '{}': '{}' is not an object identifier such as 1.3.6.1.2.1.1.3.0",
                p.id, p.address
            )));
        }
        Ok(Self {
            options,
            link: Mutex::new(None),
        })
    }
}

fn io(e: &std::io::Error) -> ConnectorError {
    ConnectorError::Connect(e.kind().to_string())
}

fn refused(message: &str) -> ConnectorError {
    ConnectorError::Protocol(message.into())
}

const REJECTED: &str = "the agent rejected the credentials (user, password or protocol)";

/// Whether a message ends the wait for an answer.
fn takes(kind: u8, authentic: bool, trusted_answer: bool) -> bool {
    trusted_answer || (kind == pdu::REPORT && authentic)
}

impl Link {
    /// Sends `message` and waits for a datagram `accept` recognises.
    async fn exchange<T>(
        &self,
        message: &[u8],
        accept: impl Fn(&[u8]) -> Option<T>,
    ) -> Result<T, ConnectorError> {
        let mut buf = vec![0u8; 65_535];
        for _ in 0..ATTEMPTS {
            self.socket.send(message).await.map_err(|e| io(&e))?;
            let answer = timeout(self.wait / ATTEMPTS, async {
                loop {
                    let n = self.socket.recv(&mut buf).await.map_err(|e| io(&e))?;
                    if let Some(a) = accept(&buf[..n]) {
                        return Ok::<_, ConnectorError>(a);
                    }
                }
            })
            .await;
            if let Ok(answer) = answer {
                return answer;
            }
        }
        Err(ConnectorError::Timeout(
            "no usable answer from the agent (wrong credentials also look like this)".into(),
        ))
    }

    /// A random id: with ids in sequence, answers recorded earlier would fit again some day.
    fn next_id(&mut self) -> Result<i32, ConnectorError> {
        self.salt = self.salt.wrapping_add(1);
        let random = Epoch::generate()
            .map_err(|e| ConnectorError::Connect(e.to_string()))?
            .as_u64();
        Ok(i32::try_from(random >> 33).unwrap_or(0))
    }

    async fn discover(&mut self) -> Result<Engine, ConnectorError> {
        let id = self.next_id()?;
        let message = usm::wrap(
            id,
            &Engine::default(),
            &[],
            None,
            self.salt,
            &pdu::get(id, &[]),
        );
        self.exchange(&message, |d| {
            let r = usm::unwrap(d, None)?;
            // An engine ID is 5 to 32 bytes (RFC 3411); it is sent back in every request.
            (r.message_id == i64::from(id) && (5..=32).contains(&r.engine.id.len()))
                .then_some(r.engine)
        })
        .await
    }

    async fn get(&mut self, security: &Security, oids: &[&[u8]]) -> Result<Pdu, ConnectorError> {
        let id = self.next_id()?;
        let request = pdu::get(id, oids);
        let wanted = move |p: &Pdu| p.request_id == i64::from(id) && p.kind == pdu::RESPONSE;
        match security {
            Security::V2c { community } => {
                let message = ber::seq(&[ber::int(1), ber::tlv(ber::OCTETS, community), request]);
                self.exchange(&message, |d| {
                    let mut all = d;
                    let mut body = ber::expect(&mut all, ber::SEQUENCE)?;
                    (ber::take_int(&mut body)? == 1).then_some(())?;
                    ber::expect(&mut body, ber::OCTETS)?;
                    pdu::parse(body).filter(wanted)
                })
                .await
            }
            Security::V3 { user, .. } => {
                // A second try after the agent corrects our idea of its clock.
                for _ in 0..2 {
                    let Some((engine, read_at, keys)) = &self.v3 else {
                        return Err(ConnectorError::Connect("not connected".into()));
                    };
                    let mut now = engine.clone();
                    now.time = now
                        .time
                        .saturating_add(u32::try_from(read_at.elapsed().as_secs()).unwrap_or(0));
                    let message =
                        usm::wrap(id, &now, user.as_bytes(), Some(keys), self.salt, &request);
                    let private = keys.privacy.is_some();
                    // A report that is not authentic can come from anyone: it must not end the
                    // wait. It only chooses the error text if nothing better arrives.
                    let reported = AtomicBool::new(false);
                    let outcome = self
                        .exchange(&message, |d| {
                            let r = usm::unwrap(d, Some(keys))?;
                            if r.message_id != i64::from(id) {
                                return None;
                            }
                            let p = pdu::parse(&r.pdu)?;
                            // A response must be as protected as the request; only a report,
                            // which carries no data, may be less.
                            let trusted =
                                r.authentic && (r.private || !private) && now.accepts(&r.engine);
                            reported.fetch_or(p.kind == pdu::REPORT, Ordering::Relaxed);
                            takes(p.kind, r.authentic, trusted && wanted(&p)).then_some((r, p))
                        })
                        .await;
                    let (received, answer) = match outcome {
                        Err(ConnectorError::Timeout(_)) if reported.load(Ordering::Relaxed) => {
                            return Err(refused(REJECTED));
                        }
                        other => other?,
                    };
                    if answer.kind == pdu::RESPONSE {
                        return Ok(answer);
                    }
                    // usmStatsNotInTimeWindows, authenticated: take over the agent's clock.
                    let not_in_time = [0x2B, 6, 1, 6, 3, 15, 1, 1, 2, 0];
                    if !(received.authentic && answer.binds.iter().any(|b| b.0 == not_in_time)) {
                        return Err(refused(REJECTED));
                    }
                    if let Some(state) = &mut self.v3 {
                        state.0 = received.engine;
                        state.1 = Instant::now();
                    }
                    self.salt = self.salt.wrapping_add(1);
                }
                Err(refused("the agent kept rejecting our time"))
            }
        }
    }
}

impl Connector for SnmpConnector {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            browse: false,
            read: true,
            subscribe: false,
            batch: true,
            data_types: vec![
                DataType::Bool,
                DataType::Int32,
                DataType::Int64,
                DataType::UInt32,
                DataType::UInt64,
                DataType::String,
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        let o = &self.options;
        let peer = lookup_host((o.host.as_str(), o.port))
            .await
            .map_err(|e| io(&e))?
            .next()
            .ok_or_else(|| ConnectorError::Connect("host has no address".into()))?;
        let local = if peer.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        let socket = UdpSocket::bind(local).await.map_err(|e| io(&e))?;
        socket.connect(peer).await.map_err(|e| io(&e))?;
        // Salts must not repeat for a key: start from the clock.
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(0));
        let mut link = Link {
            socket,
            wait: o.timeout,
            salt: seed,
            v3: None,
        };
        if let Security::V3 {
            auth_protocol,
            auth,
            privacy,
            ..
        } = &o.security
        {
            let engine = link.discover().await?;
            let keys = Keys {
                protocol: *auth_protocol,
                auth: usm::localized_key(*auth_protocol, auth, &engine.id),
                privacy: privacy
                    .as_ref()
                    .map(|p| usm::localized_key(*auth_protocol, p, &engine.id)),
            };
            link.v3 = Some((engine, Instant::now(), keys));
        }
        // UDP has no connection: an answer to an empty GET shows the agent accepts us.
        link.get(&o.security, &[]).await?;
        *self.link.get_mut() = Some(link);
        Ok(())
    }

    async fn disconnect(&mut self) {
        self.link.get_mut().take();
    }

    async fn identify(&mut self) -> Result<Identity, ConnectorError> {
        let mut guard = self.link.lock().await;
        let Some(mut link) = guard.take() else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        // MIB-2 system, then the first entity of ENTITY-MIB. An object the agent lacks is
        // only absent from the answer.
        let oids: Vec<Vec<u8>> = IDENTITY_OIDS.iter().filter_map(|o| ber::oid(o)).collect();
        let oids: Vec<&[u8]> = oids.iter().map(Vec::as_slice).collect();
        let answer = link.get(&self.options.security, &oids).await?;
        *guard = Some(link);
        if answer.error_status != 0 {
            return Err(ConnectorError::Protocol(
                "the agent refused the request".into(),
            ));
        }
        let text = |i: usize| {
            let oid = oids.get(i)?;
            let (_, tag, value) = answer.binds.iter().find(|b| b.0 == *oid)?;
            // 0x04 is an octet string.
            (*tag == 0x04).then(|| Identity::text(value)).flatten()
        };
        Ok(Identity {
            vendor: text(2),
            model: text(3).or_else(|| text(0)),
            firmware: text(4).or_else(|| text(5)),
            serial: text(6),
            name: text(1),
        })
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        let mut out = vec![Reading::bad(QualityReason::ConfigError); points.len()];
        let wanted: Vec<(usize, Vec<u8>)> = points
            .iter()
            .enumerate()
            .filter_map(|(i, p)| Some((i, ber::oid(&p.address)?)))
            .collect();
        let mut guard = self.link.lock().await;
        let Some(mut link) = guard.take() else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        let mut todo: Vec<&[(usize, Vec<u8>)]> = wanted.chunks(BATCH).collect();
        while let Some(chunk) = todo.pop() {
            let oids: Vec<&[u8]> = chunk.iter().map(|(_, o)| o.as_slice()).collect();
            let answer = link.get(&self.options.security, &oids).await?;
            if answer.error_status == TOO_BIG && chunk.len() > 1 {
                let (a, b) = chunk.split_at(chunk.len() / 2);
                todo.extend([a, b]);
                continue;
            }
            for (i, oid) in chunk {
                let bind = answer.binds.iter().find(|b| b.0 == *oid);
                out[*i] = match bind {
                    // Tags 0x80 to 0x82 say there is no such object.
                    Some((_, tag, value))
                        if answer.error_status == 0 && !(0x80..=0x82).contains(tag) =>
                    {
                        pdu::decode(*tag, value, &points[*i].data_type).map_or_else(
                            || Reading::bad(QualityReason::TypeMismatch),
                            |v| Reading::good(v, None),
                        )
                    }
                    _ => Reading::bad(QualityReason::SourceReported),
                };
            }
        }
        *guard = Some(link);
        Ok(out)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// An old answer is only of use to somebody who can guess the id of the next request.
    #[tokio::test]
    async fn request_ids_do_not_follow_each_other() {
        let mut link = Link {
            socket: UdpSocket::bind("127.0.0.1:0").await.unwrap(),
            wait: Duration::from_secs(1),
            salt: 0,
            v3: None,
        };
        let ids: Vec<i64> = (0..8).map(|_| link.next_id().unwrap().into()).collect();
        assert!(ids.iter().all(|id| *id >= 0));
        assert!(ids.windows(2).all(|w| (w[1] - w[0]).abs() > 1), "{ids:?}");
    }
}

#[cfg(test)]
mod report_tests {
    use super::{pdu, takes};

    #[test]
    fn only_an_authentic_report_ends_the_wait() {
        assert!(!takes(pdu::REPORT, false, false));
        assert!(takes(pdu::REPORT, true, false));
        assert!(takes(pdu::RESPONSE, true, true));
        assert!(!takes(pdu::RESPONSE, false, false));
    }
}
