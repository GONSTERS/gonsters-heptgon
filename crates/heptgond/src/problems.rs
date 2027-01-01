//! Tells a webhook about problems of the gateway (NFR-06): a connection or output that is down
//! for a while, a queue that is nearly full, a certificate that expires soon. Each problem is
//! reported when it starts and when it ends.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use heptgon_api::Report;
use heptgon_config::Config;
use heptgon_config::model::{NotifySettings, WebhookSettings};
use heptgon_core::time::UtcTime;
use hyper::Request;
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::pki_types::ServerName;

use crate::control::Backend;

/// How often the problems are looked at.
const EVERY: Duration = Duration::from_secs(10);
/// Longest one request takes.
const TIMEOUT: Duration = Duration::from_secs(10);
/// Part of the size limit of a queue from which it is nearly full.
const QUEUE_FULL: f64 = 0.8;

/// Something that is wrong, and with what.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Problem {
    kind: &'static str,
    target: String,
}

/// A problem that started (`raised`) or ended (`cleared`).
#[derive(Debug)]
pub(crate) struct Note {
    problem: Problem,
    state: &'static str,
}

/// The problems that the webhook knows of.
#[derive(Debug, Default)]
pub(crate) struct Open {
    told: BTreeSet<Problem>,
}

impl Open {
    /// What to tell, given the problems there are now.
    fn observe(&mut self, current: &BTreeSet<Problem>) -> Vec<Note> {
        let note = |state| {
            move |problem: &Problem| Note {
                problem: problem.clone(),
                state,
            }
        };
        let mut notes: Vec<Note> = current.difference(&self.told).map(note("raised")).collect();
        notes.extend(self.told.difference(current).map(note("cleared")));
        self.told.clone_from(current);
        notes
    }

    /// These did not arrive: they are told again.
    fn failed(&mut self, notes: &[Note]) {
        for n in notes {
            if n.state == "raised" {
                self.told.remove(&n.problem);
            } else {
                self.told.insert(n.problem.clone());
            }
        }
    }
}

fn message(note: &Note) -> String {
    let what = match note.problem.kind {
        "connection_down" => ("the connection", "is down"),
        "output_down" => ("the output", "is not connected"),
        "queue_full" => ("the queue of", "is more than 80% full"),
        _ => ("the certificate of", "expires soon or has expired"),
    };
    format!(
        "{}: {} {} {}",
        note.state, what.0, note.problem.target, what.1
    )
}

fn subject(node: &str, note: &Note) -> String {
    format!("Heptgon {node}: {}", message(note))
}

fn body(node: &str, note: &Note, ts: &str) -> String {
    serde_json::json!({
        "node": node,
        "kind": note.problem.kind,
        "target": note.problem.target,
        "state": note.state,
        "message": message(note),
        "ts": ts,
    })
    .to_string()
}

/// The problems now. A connection or output counts when it was down for `after`; `down` keeps
/// when each was first seen down.
fn current(
    config: &Config,
    report: &Report,
    down: &mut BTreeMap<Problem, Instant>,
    after: Duration,
) -> BTreeSet<Problem> {
    let problem = |kind, target: &str| Problem {
        kind,
        target: target.to_owned(),
    };
    let mut lost = BTreeSet::new();
    for c in &report.connections {
        if c.down_since.is_some() {
            lost.insert(problem("connection_down", &c.id));
        }
    }
    let mut now_there = BTreeSet::new();
    for s in &report.sinks {
        if !s.connected {
            lost.insert(problem("output_down", &s.id));
        }
        let q = &s.queue;
        if q.max_bytes > 0 && q.bytes as f64 > q.max_bytes as f64 * QUEUE_FULL {
            now_there.insert(problem("queue_full", &s.id));
        }
    }
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    for (entry, _) in crate::certs::due(config, unix) {
        now_there.insert(problem("certificate_expiring", entry.used_by()));
    }
    down.retain(|p, _| lost.contains(p));
    for p in lost {
        if down.entry(p.clone()).or_insert_with(Instant::now).elapsed() >= after {
            now_there.insert(p);
        }
    }
    now_there
}

/// POSTs `body` to the webhook. An answer of 2xx is success.
async fn post(to: &WebhookSettings, ca_file: Option<&Path>, body: String) -> Result<(), String> {
    let mut request = Request::post(to.path.as_str())
        .header("host", format!("{}:{}", to.url.host, to.url.port))
        .header("content-type", "application/json")
        .header("user-agent", "heptgond");
    if let Some(token) = &to.token {
        let token = token.resolve().map_err(|e| e.to_string())?;
        request = request.header("authorization", format!("Bearer {}", token.expose()));
    }
    let request = request.body(body).map_err(|e| e.to_string())?;
    let stream = TcpStream::connect((to.url.host.as_str(), to.url.port))
        .await
        .map_err(|e| e.to_string())?;
    let status = if to.url.tls {
        let stream = tls(ca_file, &to.url.host, stream).await?;
        send(stream, request).await?
    } else {
        send(stream, request).await?
    };
    if status.is_success() {
        Ok(())
    } else {
        Err(format!("the webhook answered {status}"))
    }
}

/// TLS to `host` over `stream`, checked against `ca_file` or the certificates of the system.
pub(crate) async fn tls(
    ca_file: Option<&Path>,
    host: &str,
    stream: TcpStream,
) -> Result<TlsStream<TcpStream>, String> {
    let ca_pem = match ca_file {
        Some(path) => Some(heptgon_config::read_small_file(path).map_err(|e| e.to_string())?),
        None => None,
    };
    let config = heptgon_sink_http::client_config(&heptgon_mqtt::client::TlsSettings {
        ca_pem,
        identity: None,
    })
    .map_err(|e| e.to_string())?;
    let name = ServerName::try_from(host.to_owned()).map_err(|e| e.to_string())?;
    TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await
        .map_err(|e| e.to_string())
}

async fn send<S>(stream: S, request: Request<String>) -> Result<hyper::StatusCode, String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    let connection = tokio::spawn(connection);
    let answer = sender.send_request(request).await;
    connection.abort();
    answer.map(|r| r.status()).map_err(|e| e.to_string())
}

/// Tells one receiver what it does not know yet. What did not arrive is kept for the next round.
async fn tell(
    open: &mut Open,
    now: &BTreeSet<Problem>,
    node: &str,
    to: &NotifySettings,
    channel: Channel,
) {
    let mut lost = Vec::new();
    for note in open.observe(now) {
        let ts = UtcTime::now().to_rfc3339_millis();
        let ca = to.ca_file.as_deref();
        let sent = tokio::time::timeout(TIMEOUT, async {
            match channel {
                Channel::Webhook => match &to.webhook {
                    Some(hook) => post(hook, ca, body(node, &note, &ts)).await,
                    None => Ok(()),
                },
                Channel::Email => match &to.email {
                    Some(email) => {
                        let text = body(node, &note, &ts);
                        crate::smtp::send(email, ca, &subject(node, &note), &text).await
                    }
                    None => Ok(()),
                },
            }
        })
        .await
        .unwrap_or_else(|_| Err("timed out".to_owned()));
        if let Err(error) = sent {
            tracing::warn!(%error, ?channel, "cannot tell about a problem; trying again");
            lost.push(note);
        }
    }
    open.failed(&lost);
}

#[derive(Debug, Clone, Copy)]
enum Channel {
    Webhook,
    Email,
}

/// Looks at the running config and its state, and tells about problems, until it is aborted.
pub(crate) async fn watch(backend: Arc<Backend>) {
    // Each receiver has its own memory, so that one that fails does not repeat for the other.
    let (mut hook, mut mail) = (Open::default(), Open::default());
    let mut down = BTreeMap::new();
    let mut every = tokio::time::interval(EVERY);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        every.tick().await;
        let Some(config) = backend.running() else {
            continue;
        };
        let Some(to) = config.node.notify.clone() else {
            continue;
        };
        let report = backend.status.report();
        let now = current(&config, &report, &mut down, to.after);
        let node = config.node.id.as_str();
        if to.webhook.is_some() {
            tell(&mut hook, &now, node, &to, Channel::Webhook).await;
        }
        if to.email.is_some() {
            tell(&mut mail, &now, node, &to, Channel::Email).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(of: &[(&'static str, &str)]) -> BTreeSet<Problem> {
        of.iter()
            .map(|(kind, target)| Problem {
                kind,
                target: (*target).to_owned(),
            })
            .collect()
    }

    fn told(notes: &[Note]) -> Vec<(&str, &str, &str)> {
        notes
            .iter()
            .map(|n| (n.problem.kind, n.problem.target.as_str(), n.state))
            .collect()
    }

    #[test]
    fn a_problem_is_told_once_when_it_starts_and_once_when_it_ends() {
        let mut open = Open::default();
        let down = set(&[("connection_down", "plc1")]);
        assert_eq!(
            told(&open.observe(&down)),
            [("connection_down", "plc1", "raised")]
        );
        assert!(open.observe(&down).is_empty());
        assert_eq!(
            told(&open.observe(&set(&[]))),
            [("connection_down", "plc1", "cleared")]
        );
    }

    #[test]
    fn a_note_that_could_not_be_sent_is_told_again() {
        let mut open = Open::default();
        let down = set(&[("output_down", "uns")]);
        let notes = open.observe(&down);
        open.failed(&notes);
        assert_eq!(
            told(&open.observe(&down)),
            [("output_down", "uns", "raised")]
        );
        let notes = open.observe(&set(&[]));
        open.failed(&notes);
        assert_eq!(
            told(&open.observe(&set(&[]))),
            [("output_down", "uns", "cleared")]
        );
    }

    #[tokio::test]
    async fn a_note_is_posted_with_its_token_and_a_refusal_is_an_error() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut seen = Vec::new();
            for answer in ["204 No Content", "500 Internal Server Error"] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let mut n = 0;
                while !String::from_utf8_lossy(&request[..n]).contains("{}") {
                    n += stream.read(&mut request[n..]).await.unwrap();
                }
                seen.push(String::from_utf8_lossy(&request[..n]).into_owned());
                let reply =
                    format!("HTTP/1.1 {answer}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
            seen
        });
        let token = std::env::temp_dir().join(format!("heptgon-hook-{port}"));
        std::fs::write(&token, "s3cret").unwrap();
        std::fs::set_permissions(&token, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .unwrap();
        let config = Config::parse(&format!(
            "node: {{ id: n, enterprise: e, site: s, notify: {{ url: 'http://127.0.0.1:{port}/hook', token: '${{file:{}}}' }} }}
sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://localhost', queue: {{ overflow: drop_oldest }} }}]
connections:
  - {{ id: c, connector: sim, asset: a, points: [{{ path: p, address: toggle, type: bool }}] }}
",
            token.display()
        ))
        .unwrap();
        let to = config.node.notify.unwrap().webhook.unwrap();
        post(&to, None, "{}".to_owned()).await.unwrap();
        let refused = post(&to, None, "{}".to_owned()).await.unwrap_err();
        assert!(refused.contains("500"), "{refused}");
        let seen = server.await.unwrap();
        assert!(
            seen[0].starts_with("POST /hook HTTP/1.1\r\n"),
            "{}",
            seen[0]
        );
        assert!(
            seen[0].contains("authorization: Bearer s3cret\r\n"),
            "{}",
            seen[0]
        );
    }

    #[test]
    fn the_body_names_the_node_the_problem_and_its_state() {
        let note = Note {
            problem: Problem {
                kind: "queue_full",
                target: "uns".to_owned(),
            },
            state: "raised",
        };
        let body: serde_json::Value =
            serde_json::from_str(&body("edge-01", &note, "2026-01-01T00:00:00.000Z")).unwrap();
        assert_eq!(body["node"], "edge-01");
        assert_eq!(
            (body["kind"].as_str(), body["target"].as_str()),
            (Some("queue_full"), Some("uns"))
        );
        assert_eq!(body["state"], "raised");
        assert_eq!(
            body["message"],
            "raised: the queue of uns is more than 80% full"
        );
        assert_eq!(body["ts"], "2026-01-01T00:00:00.000Z");
    }
}
