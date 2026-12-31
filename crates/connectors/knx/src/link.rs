//! One tunnel: a task that acknowledges telegrams, keeps the tunnel alive and reports values.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use heptgon_connector_sdk::ConnectorError;
use heptgon_connector_sdk::push::PushSender;
use heptgon_core::value::DataType;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout};

use crate::frame::{self, Payload};

/// How often the tunnel is checked, and after how many unanswered checks it is given up.
const HEARTBEAT: Duration = Duration::from_secs(60);
const HEARTBEAT_RETRY: Duration = Duration::from_secs(10);
const HEARTBEAT_TRIES: u8 = 3;
/// The bus carries some twenty telegrams a second: questions are asked far slower than that.
const READ_GAP: Duration = Duration::from_millis(200);
const ACK_WAIT: Duration = Duration::from_secs(1);

/// What the task knows and the connector reads.
#[derive(Debug, Default)]
pub(crate) struct Shared {
    /// The last value of each configured group.
    pub(crate) values: Mutex<HashMap<u16, Payload>>,
    pub(crate) lost: AtomicBool,
}

impl Shared {
    pub(crate) fn values(&self) -> MutexGuard<'_, HashMap<u16, Payload>> {
        self.values.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One point that wants a group.
pub(crate) struct Entry {
    pub(crate) group: u16,
    pub(crate) index: usize,
    pub(crate) ty: DataType,
}

pub(crate) enum Command {
    Subscribe(Vec<Entry>, PushSender),
    Stop,
}

#[derive(Debug)]
pub(crate) struct Link {
    pub(crate) commands: mpsc::Sender<Command>,
    pub(crate) task: JoinHandle<()>,
}

pub(crate) async fn socket(host: &str, port: u16) -> Result<UdpSocket, ConnectorError> {
    let io = |e: std::io::Error| ConnectorError::Connect(e.kind().to_string());
    let socket = UdpSocket::bind("0.0.0.0:0").await.map_err(io)?;
    socket.connect((host, port)).await.map_err(io)?;
    Ok(socket)
}

/// Sends `request` and waits for the answer of the wanted service.
pub(crate) async fn ask(
    socket: &UdpSocket,
    request: &[u8],
    wanted: u16,
    wait: Duration,
) -> Result<Vec<u8>, ConnectorError> {
    let io = |e: std::io::Error| ConnectorError::Connect(e.kind().to_string());
    socket.send(request).await.map_err(io)?;
    let answer = async {
        let mut buffer = [0u8; 1024];
        loop {
            let n = socket.recv(&mut buffer).await.map_err(io)?;
            if let Some((service, body)) = frame::unpack(&buffer[..n])
                && service == wanted
            {
                return Ok(body.to_vec());
            }
        }
    };
    timeout(wait, answer)
        .await
        .map_err(|_| ConnectorError::Timeout("no answer from the KNX interface".into()))?
}

/// Opens a tunnel and starts its task. `groups` are the ones worth keeping; with `read_at_start`
/// each is asked for once after the subscription.
pub(crate) async fn open(
    host: &str,
    port: u16,
    wait: Duration,
    groups: Vec<u16>,
    read_at_start: bool,
    shared: Arc<Shared>,
) -> Result<Link, ConnectorError> {
    let socket = socket(host, port).await?;
    let body = ask(
        &socket,
        &frame::connect_request(),
        frame::CONNECT_RESPONSE,
        wait,
    )
    .await?;
    let channel = match body[..] {
        [channel, 0, ..] => channel,
        [_, 0x24, ..] => {
            return Err(ConnectorError::Connect(
                "the KNX interface has no free tunnel".into(),
            ));
        }
        [_, status, ..] => {
            return Err(ConnectorError::Connect(format!(
                "the KNX interface refused the tunnel (status {status:#04x})"
            )));
        }
        _ => return Err(ConnectorError::Protocol("short connect response".into())),
    };
    let (commands, receiver) = mpsc::channel(4);
    let tunnel = Tunnel {
        socket,
        channel,
        shared,
        groups: groups.iter().copied().collect(),
        questions: if read_at_start {
            groups.into()
        } else {
            VecDeque::new()
        },
        entries: Vec::new(),
        sender: None,
        expected: 0,
        seq: 0,
        unacked: None,
    };
    Ok(Link {
        commands,
        task: tokio::spawn(tunnel.run(receiver)),
    })
}

struct Tunnel {
    socket: UdpSocket,
    channel: u8,
    shared: Arc<Shared>,
    groups: HashSet<u16>,
    /// Groups still to ask for, each once.
    questions: VecDeque<u16>,
    entries: Vec<Entry>,
    sender: Option<PushSender>,
    /// Sequence number of the next telegram of the interface.
    expected: u8,
    /// Sequence number of our next question.
    seq: u8,
    /// The question that waits for its acknowledgement, and whether it was sent twice.
    unacked: Option<(Vec<u8>, bool)>,
}

impl Tunnel {
    async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        let mut buffer = [0u8; 1024];
        let mut beat = Instant::now() + HEARTBEAT;
        let mut unanswered = 0u8;
        let mut question_at = Instant::now();
        let error = loop {
            let asking =
                self.sender.is_some() && (self.unacked.is_some() || !self.questions.is_empty());
            tokio::select! {
                received = self.socket.recv(&mut buffer) => {
                    let n = match received {
                        Ok(n) => n,
                        Err(e) => break ConnectorError::Connect(e.kind().to_string()),
                    };
                    let Some((service, body)) = frame::unpack(&buffer[..n]) else { continue };
                    match (service, body) {
                        (frame::TUNNEL_REQUEST, [4, channel, seq, _, cemi @ ..])
                            if *channel == self.channel =>
                        {
                            let repeat = *seq == self.expected.wrapping_sub(1);
                            if *seq != self.expected && !repeat {
                                continue;
                            }
                            if self.send(&frame::tunnel_ack(*channel, *seq)).await.is_err() {
                                break ConnectorError::Connect("cannot send".into());
                            }
                            if !repeat {
                                self.expected = self.expected.wrapping_add(1);
                                self.telegram(cemi);
                            }
                        }
                        (frame::TUNNEL_ACK, [4, channel, seq, status])
                            if *channel == self.channel && *seq == self.seq && self.unacked.is_some() =>
                        {
                            if *status != 0 {
                                break ConnectorError::Protocol("a question was refused".into());
                            }
                            self.unacked = None;
                            self.seq = self.seq.wrapping_add(1);
                            question_at = Instant::now() + READ_GAP;
                        }
                        (frame::STATE_RESPONSE, [channel, status, ..]) if *channel == self.channel => {
                            if *status != 0 {
                                break ConnectorError::Connect("the tunnel is gone".into());
                            }
                            unanswered = 0;
                            beat = Instant::now() + HEARTBEAT;
                        }
                        (frame::DISCONNECT_REQUEST, [channel, ..]) if *channel == self.channel => {
                            let _ = self.send(&frame::disconnect_response(*channel)).await;
                            break ConnectorError::Connect("the KNX interface closed the tunnel".into());
                        }
                        _ => {}
                    }
                }
                command = commands.recv() => match command {
                    Some(Command::Subscribe(entries, sender)) => {
                        self.entries = entries;
                        self.sender = Some(sender);
                        // What arrived before the subscription.
                        let known: Vec<_> = self.shared.values().keys().copied().collect();
                        for group in known {
                            self.report(group);
                        }
                        question_at = Instant::now();
                    }
                    Some(Command::Stop) | None => {
                        let _ = self.send(&frame::disconnect_request(self.channel)).await;
                        return;
                    }
                },
                () = sleep_until(beat) => {
                    if unanswered == HEARTBEAT_TRIES {
                        break ConnectorError::Timeout("the KNX interface stopped answering".into());
                    }
                    unanswered += 1;
                    if self.send(&frame::state_request(self.channel)).await.is_err() {
                        break ConnectorError::Connect("cannot send".into());
                    }
                    beat = Instant::now() + HEARTBEAT_RETRY;
                }
                () = sleep_until(question_at), if asking => {
                    let packet = match self.unacked.take() {
                        Some((_, true)) => break ConnectorError::Timeout("a question got no acknowledgement".into()),
                        Some((packet, false)) => {
                            self.unacked = Some((packet.clone(), true));
                            packet
                        }
                        None => {
                            let Some(group) = self.questions.pop_front() else { continue };
                            let packet = frame::group_read(self.channel, self.seq, group);
                            self.unacked = Some((packet.clone(), false));
                            packet
                        }
                    };
                    if self.send(&packet).await.is_err() {
                        break ConnectorError::Connect("cannot send".into());
                    }
                    question_at = Instant::now() + ACK_WAIT;
                }
            }
        };
        self.shared.lost.store(true, Ordering::SeqCst);
        if let Some(sender) = &self.sender {
            sender.close(error.clone());
        }
        // A subscription that was asked for and not yet taken gets the same reason.
        commands.close();
        while let Ok(command) = commands.try_recv() {
            if let Command::Subscribe(_, sender) = command {
                sender.close(error.clone());
            }
        }
    }

    async fn send(&self, packet: &[u8]) -> std::io::Result<()> {
        self.socket.send(packet).await.map(|_| ())
    }

    fn telegram(&mut self, cemi: &[u8]) {
        if let Some((group, payload)) = frame::group_value(cemi)
            && self.groups.contains(&group)
        {
            self.shared.values().insert(group, payload);
            self.report(group);
        }
    }

    fn report(&self, group: u16) {
        let Some(sender) = &self.sender else { return };
        let Some(payload) = self.shared.values().get(&group).cloned() else {
            return;
        };
        for entry in self.entries.iter().filter(|e| e.group == group) {
            sender.send(entry.index, crate::reading(&payload, &entry.ty));
        }
    }
}
