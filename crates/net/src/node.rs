use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use futures::StreamExt;
use libp2p::core::muxing::StreamMuxerBox;
use libp2p::core::transport::{ListenerId, PortUse};
use libp2p::core::{Endpoint, Multiaddr, Transport};
use libp2p::multiaddr::Protocol;
use libp2p::request_response::{
    self, Message, OutboundRequestId, ProtocolSupport, ResponseChannel,
};
use libp2p::swarm::dial_opts::DialOpts;
use libp2p::swarm::{
    ConnectionDenied, ConnectionId, FromSwarm, NetworkBehaviour, Swarm, SwarmEvent,
    THandlerInEvent, THandlerOutEvent, ToSwarm, dummy,
};
use libp2p::{PeerId, autonat, identify, ping, quic};
use rand::rngs::StdRng;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, interval_at, timeout};

use crate::identity::{
    format_peer_id, keypair_from_secret, owc_peer_id, public_key_bytes, wire_peer_id,
};
use crate::igd::{IgdLease, MapFailure};
use crate::line::{
    ERR_DELIVERY_FAILED, ERR_INVALID, ERR_NOT_HELD, ERR_NOT_OPEN, ERR_OVERLOADED, ERR_TIMED_OUT,
    ERR_TOO_LARGE, ERR_UNAUTHORIZED, LINE_PROTOCOL, LINE_VERSION, LineCodec, LineHolder,
    MAX_CALLBACK_ADDRS, MAX_CALLBACK_INPUT_ADDRS, MAX_SMALL_MESSAGE_BYTES, REQ_CALLBACK_NOTICE,
    REQ_DELIVER, REQ_DIRECT_MESSAGE, REQ_FIND_LINES, REQ_INCOMING_MESSAGE, REQ_REGISTER_LINE,
    REQ_REQUEST_CALLBACK, REQ_UNREGISTER_LINE, RESP_ACCEPTED, RESP_DELIVERED, RESP_ERROR,
    RESP_FORWARDED, RESP_LINES, RESP_REGISTERED, RateWindow, SmallMessage, WireRequest,
    WireResponse, parse_direct_quic_addr, validate_holders,
};
use crate::policy::{DialPolicy, GatedTransport, PublicOnly, multiaddr_ip};

const IDENTIFY_PROTOCOL: &str = "/owc/1.0.0";
const AUTONAT_V2_DIAL_REQUEST: &str = "/libp2p/autonat/2/dial-request";
const DEFAULT_IGD_SEARCH_TIMEOUT: Duration = Duration::from_secs(2);
const DEFAULT_IGD_LEASE_SECONDS: u32 = 3600;
const DEFAULT_UNMAP_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_PROBE_INTERVAL: Duration = Duration::from_secs(1);
const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_SEED_RETRY_INTERVAL: Duration = Duration::from_secs(2);
const DEFAULT_PING_INTERVAL: Duration = Duration::from_secs(15);
const DEFAULT_IDLE_CONNECTION_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_TARGET_OPEN_LINES: usize = 2;
const DEFAULT_LINE_RENEW_INTERVAL: Duration = Duration::from_secs(20);
const DEFAULT_LINE_EXPIRY: Duration = Duration::from_secs(75);
const DEFAULT_LINE_MAINTAIN_INTERVAL: Duration = Duration::from_secs(1);
const LINE_FALLBACK_DELAY: Duration = Duration::from_secs(5);
const DEFAULT_FORWARD_TIMEOUT: Duration = Duration::from_secs(4);
const LINE_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CALLBACK_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const SWEEP_INTERVAL: Duration = Duration::from_millis(500);
const DEFAULT_MAX_INBOX_MESSAGES: usize = 64;
const DEFAULT_MAX_INBOX_PER_SENDER: usize = 8;
const MAX_HELD_LINES: usize = 256;
const MAX_PENDING_FORWARDS: usize = 64;
const MAX_PENDING_PER_CALLER: usize = 4;
const MAX_PENDING_PER_TARGET: usize = 8;
const CALLBACK_WINDOW: Duration = Duration::from_secs(10);
const DEFAULT_MAX_CALLBACKS_PER_CALLER: usize = 8;
const MAX_GLOBAL_CALLBACKS: usize = 64;
const MAX_TARGET_CALLBACK_DIALS: usize = 8;
const DEFAULT_DIAL_COOLDOWN: Duration = Duration::from_secs(2);
const REGISTER_COOLDOWN: Duration = Duration::from_secs(5);
const MAX_CONCURRENT_LINE_STREAMS: usize = 16;
const MAX_INBOUND_CONNECTIONS: usize = 256;
const MAX_INBOUND_PER_PEER: usize = 4;
const LISTEN_READY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Unknown,
    Open,
    Closed,
}

impl Reach {
    pub fn as_str(self) -> &'static str {
        match self {
            Reach::Unknown => "unknown",
            Reach::Open => "open",
            Reach::Closed => "closed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortMapState {
    NotAttempted,
    Mapped(SocketAddr),
    NonPublicExternal(IpAddr),
    Unavailable(String),
    RenewalFailed(String),
}

impl PortMapState {
    pub fn status_tag(&self) -> Option<String> {
        match self {
            PortMapState::NotAttempted => None,
            PortMapState::Mapped(_) => Some("mapped".to_owned()),
            PortMapState::NonPublicExternal(ip) => Some(format!("cgnat:{ip}")),
            PortMapState::Unavailable(reason) => Some(format!("unavailable:{reason}")),
            PortMapState::RenewalFailed(reason) => Some(format!("renewal_failed:{reason}")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetStatus {
    pub reach: Reach,
    pub connected_peers: u32,
    pub listen_addresses: Vec<String>,
    pub external_addresses: Vec<String>,
    pub mapped_port: Option<u16>,
    pub port_map: PortMapState,
    pub open_lines: Vec<String>,
    pub held_lines: u32,
}

#[derive(Clone, Debug)]
pub struct NetConfig {
    pub secret: [u8; 32],
    pub listen: Vec<Multiaddr>,
    pub seeds: Vec<Multiaddr>,
    pub enable_igd: bool,
    pub(crate) igd_search_timeout: Duration,
    pub(crate) igd_lease_seconds: u32,
    pub(crate) unmap_timeout: Duration,
    pub(crate) probe_interval: Duration,
    pub(crate) handshake_timeout: Duration,
    pub(crate) seed_retry_interval: Duration,
    pub(crate) ping_interval: Duration,
    pub(crate) idle_connection_timeout: Duration,
    pub(crate) target_open_lines: usize,
    pub(crate) line_renew_interval: Duration,
    pub(crate) line_expiry: Duration,
    pub(crate) line_maintain_interval: Duration,
    pub(crate) forward_timeout: Duration,
    pub(crate) max_inbox_messages: usize,
    pub(crate) max_inbox_per_sender: usize,
    pub(crate) max_callbacks_per_caller: usize,
    pub(crate) dial_cooldown: Duration,
}

impl NetConfig {
    pub fn new(secret: [u8; 32]) -> NetConfig {
        NetConfig {
            secret,
            listen: default_listen_addrs(),
            seeds: Vec::new(),
            enable_igd: true,
            igd_search_timeout: DEFAULT_IGD_SEARCH_TIMEOUT,
            igd_lease_seconds: DEFAULT_IGD_LEASE_SECONDS,
            unmap_timeout: DEFAULT_UNMAP_TIMEOUT,
            probe_interval: DEFAULT_PROBE_INTERVAL,
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            seed_retry_interval: DEFAULT_SEED_RETRY_INTERVAL,
            ping_interval: DEFAULT_PING_INTERVAL,
            idle_connection_timeout: DEFAULT_IDLE_CONNECTION_TIMEOUT,
            target_open_lines: DEFAULT_TARGET_OPEN_LINES,
            line_renew_interval: DEFAULT_LINE_RENEW_INTERVAL,
            line_expiry: DEFAULT_LINE_EXPIRY,
            line_maintain_interval: DEFAULT_LINE_MAINTAIN_INTERVAL,
            forward_timeout: DEFAULT_FORWARD_TIMEOUT,
            max_inbox_messages: DEFAULT_MAX_INBOX_MESSAGES,
            max_inbox_per_sender: DEFAULT_MAX_INBOX_PER_SENDER,
            max_callbacks_per_caller: DEFAULT_MAX_CALLBACKS_PER_CALLER,
            dial_cooldown: DEFAULT_DIAL_COOLDOWN,
        }
    }
}

fn default_listen_addrs() -> Vec<Multiaddr> {
    vec![
        "/ip4/0.0.0.0/udp/0/quic-v1"
            .parse()
            .expect("valid ipv4 listen multiaddr"),
        "/ip6/::/udp/0/quic-v1"
            .parse()
            .expect("valid ipv6 listen multiaddr"),
    ]
}

pub(crate) fn quic_multiaddr(addr: SocketAddr) -> Multiaddr {
    let mut multiaddr = Multiaddr::empty();
    match addr.ip() {
        IpAddr::V4(ip) => multiaddr.push(Protocol::Ip4(ip)),
        IpAddr::V6(ip) => multiaddr.push(Protocol::Ip6(ip)),
    }
    multiaddr.push(Protocol::Udp(addr.port()));
    multiaddr.push(Protocol::QuicV1);
    multiaddr
}

fn quic_socket_addr(addr: &Multiaddr) -> Option<SocketAddr> {
    let mut ip = None;
    let mut port = None;
    let mut is_quic = false;
    for protocol in addr.iter() {
        match protocol {
            Protocol::Ip4(v4) => ip = Some(IpAddr::V4(v4)),
            Protocol::Ip6(v6) => ip = Some(IpAddr::V6(v6)),
            Protocol::Udp(p) => port = Some(p),
            Protocol::QuicV1 => is_quic = true,
            _ => {}
        }
    }
    if !is_quic {
        return None;
    }
    Some(SocketAddr::new(ip?, port?))
}

fn strip_p2p(addr: &Multiaddr) -> Multiaddr {
    addr.iter()
        .filter(|protocol| !matches!(protocol, Protocol::P2p(_)))
        .collect()
}

fn embedded_p2p(addr: &Multiaddr) -> Option<PeerId> {
    addr.iter().find_map(|protocol| match protocol {
        Protocol::P2p(peer) => Some(peer),
        _ => None,
    })
}

struct CandidateEmitter {
    queued: VecDeque<Multiaddr>,
    inbound_connections: HashMap<ConnectionId, PeerId>,
    inbound_per_peer: HashMap<PeerId, usize>,
}

impl CandidateEmitter {
    fn new() -> Self {
        Self {
            queued: VecDeque::new(),
            inbound_connections: HashMap::new(),
            inbound_per_peer: HashMap::new(),
        }
    }

    fn emit(&mut self, addr: Multiaddr) {
        self.queued.push_back(addr);
    }
}

impl NetworkBehaviour for CandidateEmitter {
    type ConnectionHandler = dummy::ConnectionHandler;
    type ToSwarm = ();

    fn handle_established_inbound_connection(
        &mut self,
        _: ConnectionId,
        peer: PeerId,
        _: &Multiaddr,
        _: &Multiaddr,
    ) -> Result<Self::ConnectionHandler, ConnectionDenied> {
        let per_peer = self.inbound_per_peer.get(&peer).copied().unwrap_or(0);
        if self.inbound_connections.len() >= MAX_INBOUND_CONNECTIONS
            || per_peer >= MAX_INBOUND_PER_PEER
        {
            return Err(ConnectionDenied::new(io::Error::other(
                "inbound connection limit reached",
            )));
        }
        Ok(dummy::ConnectionHandler)
    }

    fn handle_established_outbound_connection(
        &mut self,
        _: ConnectionId,
        _: PeerId,
        _: &Multiaddr,
        _: Endpoint,
        _: PortUse,
    ) -> Result<Self::ConnectionHandler, ConnectionDenied> {
        Ok(dummy::ConnectionHandler)
    }

    fn on_swarm_event(&mut self, event: FromSwarm) {
        match event {
            FromSwarm::ConnectionEstablished(established) => {
                if established.endpoint.is_listener()
                    && self
                        .inbound_connections
                        .insert(established.connection_id, established.peer_id)
                        .is_none()
                {
                    *self
                        .inbound_per_peer
                        .entry(established.peer_id)
                        .or_insert(0) += 1;
                }
            }
            FromSwarm::ConnectionClosed(closed) => {
                if let Some(peer) = self.inbound_connections.remove(&closed.connection_id)
                    && let Some(count) = self.inbound_per_peer.get_mut(&peer)
                {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        self.inbound_per_peer.remove(&peer);
                    }
                }
            }
            _ => {}
        }
    }

    fn on_connection_handler_event(
        &mut self,
        _: PeerId,
        _: ConnectionId,
        event: THandlerOutEvent<Self>,
    ) {
        match event {}
    }

    fn poll(&mut self, _: &mut Context<'_>) -> Poll<ToSwarm<Self::ToSwarm, THandlerInEvent<Self>>> {
        if let Some(addr) = self.queued.pop_front() {
            return Poll::Ready(ToSwarm::NewExternalAddrCandidate(addr));
        }
        Poll::Pending
    }
}

mod behaviour {
    #![allow(unreachable_code)]

    use libp2p::{autonat, identify, ping, request_response};

    use super::CandidateEmitter;
    use crate::line::LineCodec;

    #[derive(libp2p::swarm::NetworkBehaviour)]
    pub(super) struct Behaviour {
        pub(super) identify: identify::Behaviour,
        pub(super) ping: ping::Behaviour,
        pub(super) autonat_client: autonat::v2::client::Behaviour,
        pub(super) autonat_server: autonat::v2::server::Behaviour,
        pub(super) line: request_response::Behaviour<LineCodec>,
        pub(super) candidates: CandidateEmitter,
    }
}

use behaviour::{Behaviour, BehaviourEvent};

enum Command {
    #[cfg(test)]
    Dial {
        addr: Multiaddr,
        reply: oneshot::Sender<Result<PeerId, String>>,
    },
    #[cfg(test)]
    ProbeCandidate {
        addr: Multiaddr,
        reply: oneshot::Sender<Result<(), String>>,
    },
    #[cfg(test)]
    SendRawLine {
        via: Multiaddr,
        request: WireRequest,
        reply: oneshot::Sender<Result<WireResponse, String>>,
    },
    FindLines {
        via: Multiaddr,
        target: [u8; 32],
        reply: oneshot::Sender<Result<Vec<LineHolder>, String>>,
    },
    SendSmallMessage {
        via: Multiaddr,
        target: [u8; 32],
        payload: Vec<u8>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SendDirectMessage {
        target: [u8; 32],
        payload: Vec<u8>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    RequestCallback {
        via: Multiaddr,
        target: [u8; 32],
        reply: oneshot::Sender<Result<(), String>>,
    },
    TakeMessages {
        reply: oneshot::Sender<Vec<SmallMessage>>,
    },
    Shutdown {
        reply: oneshot::Sender<Result<(), String>>,
    },
}

#[derive(Clone)]
pub struct NetClient {
    commands: mpsc::UnboundedSender<Command>,
    status: watch::Receiver<NetStatus>,
}

impl NetClient {
    pub fn status(&self) -> NetStatus {
        self.status.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<NetStatus> {
        self.status.clone()
    }

    pub async fn find_lines(
        &self,
        via: Multiaddr,
        target: [u8; 32],
    ) -> Result<Vec<LineHolder>, String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::FindLines {
                via,
                target,
                reply: tx,
            })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before find_lines finished".to_owned())?
    }

    pub async fn send_small_message(
        &self,
        via: Multiaddr,
        target: [u8; 32],
        payload: Vec<u8>,
    ) -> Result<(), String> {
        if payload.len() > MAX_SMALL_MESSAGE_BYTES {
            return Err(format!(
                "message exceeds {MAX_SMALL_MESSAGE_BYTES} byte limit"
            ));
        }
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::SendSmallMessage {
                via,
                target,
                payload,
                reply: tx,
            })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before message delivery finished".to_owned())?
    }

    pub async fn send_direct_message(
        &self,
        target: [u8; 32],
        payload: Vec<u8>,
    ) -> Result<(), String> {
        if payload.len() > MAX_SMALL_MESSAGE_BYTES {
            return Err(format!(
                "message exceeds {MAX_SMALL_MESSAGE_BYTES} byte limit"
            ));
        }
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::SendDirectMessage {
                target,
                payload,
                reply: tx,
            })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before direct message finished".to_owned())?
    }

    pub async fn request_callback(&self, via: Multiaddr, target: [u8; 32]) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::RequestCallback {
                via,
                target,
                reply: tx,
            })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before callback finished".to_owned())?
    }

    pub async fn take_messages(&self) -> Result<Vec<SmallMessage>, String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::TakeMessages { reply: tx })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before reading inbox".to_owned())
    }
}

pub struct NetHandle {
    client: NetClient,
    #[cfg(test)]
    refused_dials: Arc<Mutex<Vec<Multiaddr>>>,
    task: JoinHandle<()>,
}

impl NetHandle {
    pub fn client(&self) -> NetClient {
        self.client.clone()
    }

    pub fn status(&self) -> NetStatus {
        self.client.status()
    }

    pub fn subscribe(&self) -> watch::Receiver<NetStatus> {
        self.client.subscribe()
    }

    #[cfg(test)]
    pub(crate) fn refused_addrs(&self) -> Vec<Multiaddr> {
        self.refused_dials
            .lock()
            .map(|list| list.clone())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) async fn dial(&self, addr: Multiaddr) -> Result<PeerId, String> {
        let (tx, rx) = oneshot::channel();
        self.client
            .commands
            .send(Command::Dial { addr, reply: tx })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before dial finished".to_owned())?
    }

    #[cfg(test)]
    pub(crate) async fn probe_candidate(&self, addr: Multiaddr) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.client
            .commands
            .send(Command::ProbeCandidate { addr, reply: tx })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before probe queued".to_owned())?
    }

    #[cfg(test)]
    pub(crate) async fn send_raw_line(
        &self,
        via: Multiaddr,
        request: WireRequest,
    ) -> Result<WireResponse, String> {
        let (tx, rx) = oneshot::channel();
        self.client
            .commands
            .send(Command::SendRawLine {
                via,
                request,
                reply: tx,
            })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before raw line request finished".to_owned())?
    }

    pub async fn shutdown(self) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        let result = if self
            .client
            .commands
            .send(Command::Shutdown { reply: tx })
            .is_ok()
        {
            rx.await
                .unwrap_or_else(|_| Err("network task ended before confirming shutdown".to_owned()))
        } else {
            Ok(())
        };
        let _ = self.task.await;
        result
    }
}

pub async fn start(config: NetConfig) -> Result<NetHandle, String> {
    start_with_policy(config, PublicOnly).await
}

pub(crate) async fn start_with_policy<P: DialPolicy + Unpin>(
    config: NetConfig,
    policy: P,
) -> Result<NetHandle, String> {
    let keypair = keypair_from_secret(config.secret).map_err(|error| error.to_string())?;
    let local_owc_id =
        public_key_bytes(&keypair).ok_or_else(|| "peer keypair is not ed25519".to_owned())?;
    let wire_peer_id = keypair.public().to_peer_id();
    let refused_dials = Arc::new(Mutex::new(Vec::new()));

    let mut quic_config = quic::Config::new(&keypair);
    quic_config.handshake_timeout = config.handshake_timeout;
    let quic_transport = quic::tokio::Transport::new(quic_config);
    let transport = GatedTransport::new(quic_transport, policy.clone(), Arc::clone(&refused_dials))
        .map(|(peer_id, muxer), _| (peer_id, StreamMuxerBox::new(muxer)))
        .boxed();

    let identify = identify::Behaviour::new(identify::Config::new(
        IDENTIFY_PROTOCOL.to_owned(),
        keypair.public(),
    ));
    let ping = ping::Behaviour::new(ping::Config::new().with_interval(config.ping_interval));
    let autonat_client = autonat::v2::client::Behaviour::new(
        rand::make_rng::<StdRng>(),
        autonat::v2::client::Config::default().with_probe_interval(config.probe_interval),
    );
    let autonat_server = autonat::v2::server::Behaviour::default();
    let line = request_response::Behaviour::with_codec(
        LineCodec,
        [(LINE_PROTOCOL, ProtocolSupport::Full)],
        request_response::Config::default()
            .with_request_timeout(LINE_REQUEST_TIMEOUT)
            .with_max_concurrent_streams(MAX_CONCURRENT_LINE_STREAMS),
    );
    let behaviour = Behaviour {
        identify,
        ping,
        autonat_client,
        autonat_server,
        line,
        candidates: CandidateEmitter::new(),
    };

    let mut swarm = Swarm::new(
        transport,
        behaviour,
        wire_peer_id,
        libp2p::swarm::Config::with_tokio_executor()
            .with_idle_connection_timeout(config.idle_connection_timeout),
    );

    let mut expected_listeners: HashSet<ListenerId> = HashSet::new();
    let mut last_listen_error = None;
    for addr in &config.listen {
        match swarm.listen_on(addr.clone()) {
            Ok(id) => {
                expected_listeners.insert(id);
            }
            Err(error) => {
                last_listen_error = Some(format!("{addr}: {error}"));
            }
        }
    }
    if expected_listeners.is_empty() {
        return Err(last_listen_error.unwrap_or_else(|| "no listen addresses given".to_owned()));
    }

    let mut listen_addrs: Vec<Multiaddr> = Vec::new();
    let mut ready_listeners: HashSet<ListenerId> = HashSet::new();
    let _ = timeout(LISTEN_READY_TIMEOUT, async {
        while ready_listeners.len() < expected_listeners.len() {
            match swarm.select_next_some().await {
                SwarmEvent::NewListenAddr {
                    listener_id,
                    address,
                } => {
                    ready_listeners.insert(listener_id);
                    if !listen_addrs.contains(&address) {
                        listen_addrs.push(address);
                    }
                }
                SwarmEvent::ListenerError { listener_id, .. }
                | SwarmEvent::ListenerClosed { listener_id, .. } => {
                    expected_listeners.remove(&listener_id);
                }
                _ => {}
            }
        }
    })
    .await;

    if listen_addrs.is_empty() {
        return Err("failed to bind any QUIC listen socket".to_owned());
    }

    let initial_status = NetStatus {
        reach: Reach::Unknown,
        connected_peers: 0,
        listen_addresses: listen_addrs.iter().map(ToString::to_string).collect(),
        external_addresses: Vec::new(),
        mapped_port: None,
        port_map: PortMapState::NotAttempted,
        open_lines: Vec::new(),
        held_lines: 0,
    };
    let (status_tx, status_rx) = watch::channel(initial_status);
    let (commands_tx, commands_rx) = mpsc::unbounded_channel();

    let task = tokio::spawn(run_loop(
        swarm,
        local_owc_id,
        config,
        policy,
        listen_addrs,
        status_tx,
        commands_rx,
    ));

    Ok(NetHandle {
        client: NetClient {
            commands: commands_tx,
            status: status_rx,
        },
        #[cfg(test)]
        refused_dials,
        task,
    })
}

struct ActiveLine {
    owc_id: [u8; 32],
    holder_addrs: Vec<String>,
}

struct HeldLine {
    last_renewed: Instant,
    announced_holders: Vec<LineHolder>,
}

enum ForwardKind {
    Deliver,
    Callback,
}

struct PendingForward {
    caller: PeerId,
    target: PeerId,
    kind: ForwardKind,
    channel: ResponseChannel<WireResponse>,
    deadline: Instant,
}

enum OutboundOp {
    Register {
        peer: PeerId,
    },
    Unregister,
    FindLines {
        reply: oneshot::Sender<Result<Vec<LineHolder>, String>>,
    },
    Deliver {
        reply: oneshot::Sender<Result<(), String>>,
    },
    DirectMessage {
        reply: oneshot::Sender<Result<(), String>>,
    },
    RequestCallback {
        target: PeerId,
        reply: oneshot::Sender<Result<(), String>>,
    },
    #[cfg(test)]
    Raw {
        reply: oneshot::Sender<Result<WireResponse, String>>,
    },
}

struct PendingViaOp {
    request: WireRequest,
    op: OutboundOp,
    deadline: Instant,
}

struct PendingCallbackWait {
    reply: oneshot::Sender<Result<(), String>>,
    deadline: Instant,
}

struct LoopState {
    local_owc_id: [u8; 32],
    listen_addrs: Vec<Multiaddr>,
    submitted_candidates: HashSet<Multiaddr>,
    verified_external: BTreeSet<Multiaddr>,
    failed_candidates: HashSet<Multiaddr>,
    igd_done: bool,
    igd_lease: Option<IgdLease>,
    port_map: PortMapState,
    autonat_servers: HashSet<PeerId>,
    connection_remote_ips: HashMap<ConnectionId, IpAddr>,
    peer_addrs: HashMap<PeerId, HashMap<ConnectionId, Multiaddr>>,
    open_peer_candidates: Vec<Multiaddr>,
    in_flight_line_dials: HashMap<ConnectionId, Multiaddr>,
    dial_cooldown: HashMap<Multiaddr, Instant>,
    register_cooldown: HashMap<PeerId, Instant>,
    non_open_peers: HashSet<PeerId>,
    active_lines: BTreeMap<PeerId, ActiveLine>,
    held_lines: HashMap<PeerId, HeldLine>,
    pending_forwards: HashMap<OutboundRequestId, PendingForward>,
    pending_outbound: HashMap<OutboundRequestId, OutboundOp>,
    pending_via_ops: HashMap<ConnectionId, PendingViaOp>,
    pending_callbacks: HashMap<PeerId, Vec<PendingCallbackWait>>,
    caller_callback_rates: HashMap<PeerId, RateWindow>,
    global_callback_rate: RateWindow,
    target_callback_rate: RateWindow,
    inbox: VecDeque<SmallMessage>,
    line_fallback_at: Instant,
    pending_dials: HashMap<ConnectionId, oneshot::Sender<Result<PeerId, String>>>,
    reach: Reach,
}

impl LoopState {
    fn verified_external_strings(&self) -> Vec<String> {
        self.verified_external
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    fn announced_holders(&self) -> Vec<LineHolder> {
        self.active_lines
            .values()
            .map(|line| LineHolder {
                peer_id: line.owc_id,
                addrs: line.holder_addrs.clone(),
            })
            .collect()
    }

    fn snapshot(&self, swarm: &Swarm<Behaviour>) -> NetStatus {
        let mut listen_addresses: Vec<String> =
            self.listen_addrs.iter().map(ToString::to_string).collect();
        listen_addresses.sort();
        let external_addresses = self.verified_external_strings();
        let mut open_lines: Vec<String> = self
            .active_lines
            .values()
            .map(|line| format_peer_id(&line.owc_id))
            .collect();
        open_lines.sort();
        NetStatus {
            reach: self.reach,
            connected_peers: swarm.connected_peers().count() as u32,
            listen_addresses,
            external_addresses,
            mapped_port: self.igd_lease.as_ref().map(|lease| lease.external().port()),
            port_map: self.port_map.clone(),
            open_lines,
            held_lines: self.held_lines.len() as u32,
        }
    }

    fn emit_status(&self, swarm: &Swarm<Behaviour>, status_tx: &watch::Sender<NetStatus>) {
        let _ = status_tx.send(self.snapshot(swarm));
    }

    fn recompute_reach(
        &mut self,
        swarm: &mut Swarm<Behaviour>,
        config: &NetConfig,
        status_tx: &watch::Sender<NetStatus>,
    ) {
        let all_submitted_failed = self
            .submitted_candidates
            .iter()
            .all(|addr| self.failed_candidates.contains(addr));
        self.reach = if !self.verified_external.is_empty() {
            Reach::Open
        } else if self.igd_done
            && !self.failed_candidates.is_empty()
            && all_submitted_failed
            && !self.autonat_servers.is_empty()
        {
            Reach::Closed
        } else {
            Reach::Unknown
        };
        if self.reach == Reach::Open {
            let drained: Vec<PeerId> = self.active_lines.keys().copied().collect();
            self.active_lines.clear();
            for holder in drained {
                if swarm.is_connected(&holder) {
                    let id = swarm
                        .behaviour_mut()
                        .line
                        .send_request(&holder, WireRequest::unregister_line());
                    self.pending_outbound.insert(id, OutboundOp::Unregister);
                }
            }
        }
        maintain_open_lines(swarm, self, config, Instant::now());
        self.emit_status(swarm, status_tx);
    }

    fn wants_open_lines(&self, now: Instant, config: &NetConfig) -> bool {
        if config.target_open_lines == 0
            || self.open_peer_candidates.is_empty()
            || self.reach == Reach::Open
        {
            return false;
        }
        if self.reach == Reach::Closed {
            return true;
        }
        self.igd_done && now >= self.line_fallback_at
    }

    fn pending_registration_count(&self) -> usize {
        self.pending_outbound
            .values()
            .filter(|op| matches!(op, OutboundOp::Register { .. }))
            .count()
    }

    fn is_registering(&self, peer: &PeerId) -> bool {
        self.pending_outbound
            .values()
            .any(|op| matches!(op, OutboundOp::Register { peer: p } if p == peer))
    }

    fn connected_peer_for_addr(
        &self,
        swarm: &Swarm<Behaviour>,
        addr: &Multiaddr,
    ) -> Option<PeerId> {
        if let Some(peer) = embedded_p2p(addr) {
            return swarm.is_connected(&peer).then_some(peer);
        }
        let target = strip_p2p(addr);
        self.peer_addrs.iter().find_map(|(peer, addrs)| {
            (swarm.is_connected(peer) && addrs.values().any(|seen| *seen == target))
                .then_some(*peer)
        })
    }

    fn pending_forwards_for_caller(&self, caller: PeerId) -> usize {
        self.pending_forwards
            .values()
            .filter(|entry| entry.caller == caller)
            .count()
    }

    fn pending_forwards_for_target(&self, target: PeerId) -> usize {
        self.pending_forwards
            .values()
            .filter(|entry| entry.target == target)
            .count()
    }

    fn accept_inbox_message(
        &mut self,
        config: &NetConfig,
        from: [u8; 32],
        payload: Vec<u8>,
    ) -> bool {
        if self.inbox.len() >= config.max_inbox_messages {
            return false;
        }
        let per_sender = self.inbox.iter().filter(|item| item.from == from).count();
        if per_sender >= config.max_inbox_per_sender {
            return false;
        }
        self.inbox.push_back(SmallMessage { from, payload });
        true
    }
}

fn dial_seeds(swarm: &mut Swarm<Behaviour>, seeds: &[Multiaddr]) {
    for seed in seeds {
        let _ = swarm.dial(DialOpts::unknown_peer_id().address(seed.clone()).build());
    }
}

fn send_register_line(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, peer: PeerId) {
    if state.is_registering(&peer) {
        return;
    }
    let request = WireRequest::register_line(state.announced_holders());
    let id = swarm.behaviour_mut().line.send_request(&peer, request);
    state
        .pending_outbound
        .insert(id, OutboundOp::Register { peer });
}

fn remove_active_line(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    peer: PeerId,
    now: Instant,
) -> bool {
    if state.active_lines.remove(&peer).is_none() {
        return false;
    }
    let remaining: Vec<PeerId> = state.active_lines.keys().copied().collect();
    for holder in remaining {
        if swarm.is_connected(&holder) {
            send_register_line(swarm, state, holder);
        }
    }
    maintain_open_lines(swarm, state, config, now);
    true
}

fn maintain_open_lines(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    now: Instant,
) {
    if !state.wants_open_lines(now, config) {
        return;
    }
    let target = config.target_open_lines;

    let connected: Vec<PeerId> = swarm.connected_peers().copied().collect();
    for peer in connected {
        if state.active_lines.len() + state.pending_registration_count() >= target {
            break;
        }
        if state.active_lines.contains_key(&peer)
            || state.is_registering(&peer)
            || state.non_open_peers.contains(&peer)
        {
            continue;
        }
        if state
            .register_cooldown
            .get(&peer)
            .is_some_and(|&until| now < until)
        {
            continue;
        }
        send_register_line(swarm, state, peer);
    }

    let in_flight = state.active_lines.len()
        + state.pending_registration_count()
        + state.in_flight_line_dials.len();
    if in_flight >= target {
        return;
    }

    let mut needed = target - in_flight;
    let candidates = state.open_peer_candidates.clone();
    for candidate in candidates {
        if needed == 0 {
            break;
        }
        let normalized = strip_p2p(&candidate);
        if state.connected_peer_for_addr(swarm, &candidate).is_some() {
            continue;
        }
        if state
            .in_flight_line_dials
            .values()
            .any(|addr| strip_p2p(addr) == normalized)
        {
            continue;
        }
        if state
            .dial_cooldown
            .get(&normalized)
            .is_some_and(|&until| now < until)
        {
            continue;
        }
        let opts = match embedded_p2p(&candidate) {
            Some(peer) => DialOpts::peer_id(peer).addresses(vec![normalized]).build(),
            None => DialOpts::unknown_peer_id()
                .address(candidate.clone())
                .build(),
        };
        let connection_id = opts.connection_id();
        if swarm.dial(opts).is_ok() {
            state.in_flight_line_dials.insert(connection_id, candidate);
            needed -= 1;
        } else {
            state
                .dial_cooldown
                .insert(strip_p2p(&candidate), now + config.dial_cooldown);
        }
    }
}

fn send_via_addr(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    via: Multiaddr,
    request: WireRequest,
    op: OutboundOp,
) {
    let deadline = Instant::now() + LINE_REQUEST_TIMEOUT;
    if let Some(peer) = state.connected_peer_for_addr(swarm, &via) {
        let id = swarm.behaviour_mut().line.send_request(&peer, request);
        state.pending_outbound.insert(id, op);
        return;
    }
    let opts = match embedded_p2p(&via) {
        Some(peer) => DialOpts::peer_id(peer)
            .addresses(vec![strip_p2p(&via)])
            .build(),
        None => DialOpts::unknown_peer_id().address(via).build(),
    };
    let connection_id = opts.connection_id();
    match swarm.dial(opts) {
        Ok(()) => {
            state.pending_via_ops.insert(
                connection_id,
                PendingViaOp {
                    request,
                    op,
                    deadline,
                },
            );
        }
        Err(error) => fail_outbound_op(op, error.to_string()),
    }
}

fn fail_outbound_op(op: OutboundOp, message: String) {
    match op {
        OutboundOp::Register { .. } | OutboundOp::Unregister => {}
        OutboundOp::FindLines { reply } => {
            let _ = reply.send(Err(message));
        }
        OutboundOp::Deliver { reply }
        | OutboundOp::DirectMessage { reply }
        | OutboundOp::RequestCallback { reply, .. } => {
            let _ = reply.send(Err(message));
        }
        #[cfg(test)]
        OutboundOp::Raw { reply } => {
            let _ = reply.send(Err(message));
        }
    }
}

fn fail_response(response: &WireResponse, fallback: &str) -> String {
    if response.kind == RESP_ERROR
        && let Some(message) = response.error_message.as_deref()
    {
        return message.to_owned();
    }
    fallback.to_owned()
}

fn sweep_expired(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    status_tx: &watch::Sender<NetStatus>,
    now: Instant,
) {
    let before_held = state.held_lines.len();
    state
        .held_lines
        .retain(|_, held| now.saturating_duration_since(held.last_renewed) <= config.line_expiry);
    let held_changed = state.held_lines.len() != before_held;

    let expired_forwards: Vec<OutboundRequestId> = state
        .pending_forwards
        .iter()
        .filter(|(_, entry)| now >= entry.deadline || !entry.channel.is_open())
        .map(|(&id, _)| id)
        .collect();
    for id in expired_forwards {
        if let Some(entry) = state.pending_forwards.remove(&id)
            && entry.channel.is_open()
        {
            let _ = swarm.behaviour_mut().line.send_response(
                entry.channel,
                WireResponse::error(ERR_TIMED_OUT, "target did not respond in time"),
            );
        }
    }

    let expired_via: Vec<ConnectionId> = state
        .pending_via_ops
        .iter()
        .filter(|(_, entry)| now >= entry.deadline)
        .map(|(&id, _)| id)
        .collect();
    for id in expired_via {
        if let Some(entry) = state.pending_via_ops.remove(&id) {
            fail_outbound_op(entry.op, "connecting to open peer timed out".to_owned());
        }
    }

    for waiters in state.pending_callbacks.values_mut() {
        let mut remaining = Vec::new();
        for waiter in waiters.drain(..) {
            if now >= waiter.deadline {
                let _ = waiter
                    .reply
                    .send(Err("direct callback timed out".to_owned()));
            } else {
                remaining.push(waiter);
            }
        }
        *waiters = remaining;
    }
    state
        .pending_callbacks
        .retain(|_, waiters| !waiters.is_empty());

    state.dial_cooldown.retain(|_, &mut until| now < until);
    state.register_cooldown.retain(|_, &mut until| now < until);
    state
        .caller_callback_rates
        .retain(|_, window| !window.is_empty(now));

    if held_changed {
        state.emit_status(swarm, status_tx);
    }
}

async fn run_loop<P: DialPolicy + Unpin>(
    mut swarm: Swarm<Behaviour>,
    local_owc_id: [u8; 32],
    config: NetConfig,
    policy: P,
    listen_addrs: Vec<Multiaddr>,
    status_tx: watch::Sender<NetStatus>,
    mut commands: mpsc::UnboundedReceiver<Command>,
) {
    let ipv4_port = listen_addrs
        .iter()
        .filter_map(quic_socket_addr)
        .find(|addr| addr.is_ipv4())
        .map(|addr| addr.port());
    let should_map = config.enable_igd && !config.seeds.is_empty() && ipv4_port.is_some();

    let mut open_peer_candidates = Vec::new();
    for seed in &config.seeds {
        let normalized = strip_p2p(seed);
        if !open_peer_candidates
            .iter()
            .any(|seen| strip_p2p(seen) == normalized)
        {
            open_peer_candidates.push(seed.clone());
        }
    }

    let now = Instant::now();
    let mut state = LoopState {
        local_owc_id,
        listen_addrs: listen_addrs.clone(),
        submitted_candidates: HashSet::new(),
        verified_external: BTreeSet::new(),
        failed_candidates: HashSet::new(),
        igd_done: !should_map,
        igd_lease: None,
        port_map: PortMapState::NotAttempted,
        autonat_servers: HashSet::new(),
        connection_remote_ips: HashMap::new(),
        peer_addrs: HashMap::new(),
        open_peer_candidates,
        in_flight_line_dials: HashMap::new(),
        dial_cooldown: HashMap::new(),
        register_cooldown: HashMap::new(),
        non_open_peers: HashSet::new(),
        active_lines: BTreeMap::new(),
        held_lines: HashMap::new(),
        pending_forwards: HashMap::new(),
        pending_outbound: HashMap::new(),
        pending_via_ops: HashMap::new(),
        pending_callbacks: HashMap::new(),
        caller_callback_rates: HashMap::new(),
        global_callback_rate: RateWindow::new(CALLBACK_WINDOW, MAX_GLOBAL_CALLBACKS),
        target_callback_rate: RateWindow::new(CALLBACK_WINDOW, MAX_TARGET_CALLBACK_DIALS),
        inbox: VecDeque::new(),
        line_fallback_at: now + LINE_FALLBACK_DELAY,
        pending_dials: HashMap::new(),
        reach: Reach::Unknown,
    };

    for addr in &listen_addrs {
        if multiaddr_ip(addr).is_some_and(|ip| policy.allows(ip))
            && state.submitted_candidates.insert(addr.clone())
        {
            swarm.behaviour_mut().candidates.emit(addr.clone());
        }
    }

    let mut igd_task: Option<JoinHandle<Result<IgdLease, MapFailure>>> =
        if should_map && let Some(port) = ipv4_port {
            let policy_for_igd = policy.clone();
            let search_timeout = config.igd_search_timeout;
            let lease_seconds = config.igd_lease_seconds;
            Some(tokio::spawn(async move {
                IgdLease::map_udp(port, &policy_for_igd, search_timeout, lease_seconds).await
            }))
        } else {
            dial_seeds(&mut swarm, &config.seeds);
            None
        };

    let mut renew_task: Option<JoinHandle<Result<(), String>>> = None;
    let renew_period = Duration::from_secs(u64::from(config.igd_lease_seconds.max(60)) / 2);
    let mut renew_tick = interval_at(Instant::now() + renew_period, renew_period);
    let mut seed_retry_tick = interval_at(
        Instant::now() + config.seed_retry_interval,
        config.seed_retry_interval,
    );
    let mut line_renew_tick = interval_at(
        Instant::now() + config.line_renew_interval,
        config.line_renew_interval,
    );
    let mut line_maintain_tick = interval_at(
        Instant::now() + config.line_maintain_interval,
        config.line_maintain_interval,
    );
    let mut sweep_tick = interval_at(Instant::now() + SWEEP_INTERVAL, SWEEP_INTERVAL);

    let mut shutdown_reply: Option<oneshot::Sender<Result<(), String>>> = None;

    loop {
        tokio::select! {
            joined = async {
                match igd_task.as_mut() {
                    Some(handle) => handle.await,
                    None => std::future::pending().await,
                }
            }, if igd_task.is_some() => {
                igd_task = None;
                state.igd_done = true;
                state.line_fallback_at = Instant::now() + LINE_FALLBACK_DELAY;
                match joined {
                    Ok(Ok(lease)) => {
                        let external = lease.external();
                        state.port_map = PortMapState::Mapped(external);
                        state.igd_lease = Some(lease);
                        let candidate = quic_multiaddr(external);
                        if state.submitted_candidates.insert(candidate.clone()) {
                            swarm.behaviour_mut().candidates.emit(candidate);
                        }
                    }
                    Ok(Err(MapFailure::NonPublicExternal(ip))) => {
                        state.port_map = PortMapState::NonPublicExternal(ip);
                    }
                    Ok(Err(MapFailure::Unavailable(reason))) => {
                        state.port_map = PortMapState::Unavailable(reason);
                    }
                    Err(error) => {
                        state.port_map = PortMapState::Unavailable(error.to_string());
                    }
                }
                dial_seeds(&mut swarm, &config.seeds);
                state.recompute_reach(&mut swarm, &config, &status_tx);
            }
            _ = renew_tick.tick(), if state.igd_lease.is_some() && renew_task.is_none() => {
                if let Some(lease) = state.igd_lease.clone() {
                    let deadline = config.unmap_timeout;
                    renew_task = Some(tokio::spawn(async move { lease.renew(deadline).await }));
                }
            }
            joined = async {
                match renew_task.as_mut() {
                    Some(handle) => handle.await,
                    None => std::future::pending().await,
                }
            }, if renew_task.is_some() => {
                renew_task = None;
                match joined {
                    Ok(Ok(())) => {
                        if let Some(lease) = state.igd_lease.as_ref() {
                            state.port_map = PortMapState::Mapped(lease.external());
                        }
                    }
                    Ok(Err(error)) => {
                        if let Some(lease) = state.igd_lease.as_ref() {
                            let expired = quic_multiaddr(lease.external());
                            state.verified_external.remove(&expired);
                            swarm.remove_external_address(&expired);
                        }
                        state.port_map = PortMapState::RenewalFailed(error);
                        state.recompute_reach(&mut swarm, &config, &status_tx);
                    }
                    Err(error) => {
                        state.port_map = PortMapState::RenewalFailed(error.to_string());
                        state.recompute_reach(&mut swarm, &config, &status_tx);
                    }
                }
            }
            _ = seed_retry_tick.tick(), if state.igd_done && !config.seeds.is_empty() => {
                if swarm.connected_peers().count() == 0 {
                    dial_seeds(&mut swarm, &config.seeds);
                }
            }
            _ = line_maintain_tick.tick() => {
                maintain_open_lines(&mut swarm, &mut state, &config, Instant::now());
            }
            _ = line_renew_tick.tick(), if !state.active_lines.is_empty() => {
                let peers: Vec<PeerId> = state.active_lines.keys().copied().collect();
                for peer in peers {
                    if swarm.is_connected(&peer) {
                        send_register_line(&mut swarm, &mut state, peer);
                    }
                }
            }
            _ = sweep_tick.tick() => {
                sweep_expired(&mut swarm, &mut state, &config, &status_tx, Instant::now());
            }
            command = commands.recv() => {
                match command {
                    #[cfg(test)]
                    Some(Command::Dial { addr, reply }) => {
                        let opts = DialOpts::unknown_peer_id().address(addr).build();
                        let connection_id = opts.connection_id();
                        match swarm.dial(opts) {
                            Ok(()) => {
                                state.pending_dials.insert(connection_id, reply);
                            }
                            Err(error) => {
                                let _ = reply.send(Err(error.to_string()));
                            }
                        }
                    }
                    #[cfg(test)]
                    Some(Command::ProbeCandidate { addr, reply }) => {
                        swarm.behaviour_mut().candidates.emit(addr);
                        let _ = reply.send(Ok(()));
                    }
                    #[cfg(test)]
                    Some(Command::SendRawLine { via, request, reply }) => {
                        send_via_addr(
                            &mut swarm,
                            &mut state,
                            via,
                            request,
                            OutboundOp::Raw { reply },
                        );
                    }
                    Some(Command::FindLines { via, target, reply }) => {
                        send_via_addr(
                            &mut swarm,
                            &mut state,
                            via,
                            WireRequest::find_lines(target),
                            OutboundOp::FindLines { reply },
                        );
                    }
                    Some(Command::SendSmallMessage { via, target, payload, reply }) => {
                        send_via_addr(
                            &mut swarm,
                            &mut state,
                            via,
                            WireRequest::deliver(target, payload),
                            OutboundOp::Deliver { reply },
                        );
                    }
                    Some(Command::SendDirectMessage { target, payload, reply }) => {
                        match wire_peer_id(target) {
                            Ok(peer) if swarm.is_connected(&peer) => {
                                let id = swarm
                                    .behaviour_mut()
                                    .line
                                    .send_request(&peer, WireRequest::direct_message(payload));
                                state
                                    .pending_outbound
                                    .insert(id, OutboundOp::DirectMessage { reply });
                            }
                            Ok(_) => {
                                let _ = reply.send(Err("peer is not directly connected".to_owned()));
                            }
                            Err(error) => {
                                let _ = reply.send(Err(error.to_string()));
                            }
                        }
                    }
                    Some(Command::RequestCallback { via, target, reply }) => {
                        let addrs: Vec<String> = state
                            .verified_external_strings()
                            .into_iter()
                            .take(MAX_CALLBACK_INPUT_ADDRS)
                            .collect();
                        if addrs.is_empty() {
                            let _ = reply.send(Err(
                                "only an open peer can request a direct callback".to_owned(),
                            ));
                        } else {
                            match wire_peer_id(target) {
                                Ok(target_peer) if swarm.is_connected(&target_peer) => {
                                    let _ = reply.send(Ok(()));
                                }
                                Ok(target_peer) => {
                                    send_via_addr(
                                        &mut swarm,
                                        &mut state,
                                        via,
                                        WireRequest::request_callback(target, addrs),
                                        OutboundOp::RequestCallback {
                                            target: target_peer,
                                            reply,
                                        },
                                    );
                                }
                                Err(error) => {
                                    let _ = reply.send(Err(error.to_string()));
                                }
                            }
                        }
                    }
                    Some(Command::TakeMessages { reply }) => {
                        let drained: Vec<SmallMessage> = state.inbox.drain(..).collect();
                        let _ = reply.send(drained);
                    }
                    Some(Command::Shutdown { reply }) => {
                        shutdown_reply = Some(reply);
                        break;
                    }
                    None => break,
                }
            }
            event = swarm.select_next_some() => {
                handle_swarm_event(&mut swarm, &mut state, &config, &policy, &status_tx, event);
            }
        }
    }

    for (_, reply) in state.pending_dials.drain() {
        let _ = reply.send(Err("network is stopping".to_owned()));
    }
    for (_, op) in state.pending_outbound.drain() {
        fail_outbound_op(op, "network is stopping".to_owned());
    }
    for (_, pending) in state.pending_via_ops.drain() {
        fail_outbound_op(pending.op, "network is stopping".to_owned());
    }
    for (_, waiters) in state.pending_callbacks.drain() {
        for waiter in waiters {
            let _ = waiter.reply.send(Err("network is stopping".to_owned()));
        }
    }
    state.pending_forwards.clear();
    drop(swarm);

    if let Some(handle) = renew_task {
        handle.abort();
    }
    if state.igd_lease.is_none()
        && let Some(handle) = igd_task
        && let Ok(Ok(lease)) = handle.await
    {
        state.igd_lease = Some(lease);
    }

    let unmap_result = match state.igd_lease.take() {
        Some(lease) => lease.unmap(config.unmap_timeout).await,
        None => Ok(()),
    };

    if let Some(reply) = shutdown_reply {
        let _ = reply.send(unmap_result);
    }
}

fn handle_swarm_event<P: DialPolicy>(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    policy: &P,
    status_tx: &watch::Sender<NetStatus>,
    event: SwarmEvent<BehaviourEvent>,
) {
    match event {
        SwarmEvent::NewListenAddr { address, .. } => {
            if !state.listen_addrs.contains(&address) {
                state.listen_addrs.push(address.clone());
                if multiaddr_ip(&address).is_some_and(|ip| policy.allows(ip))
                    && state.submitted_candidates.insert(address.clone())
                {
                    swarm.behaviour_mut().candidates.emit(address);
                }
                state.recompute_reach(swarm, config, status_tx);
            }
        }
        SwarmEvent::ExpiredListenAddr { address, .. } => {
            state.listen_addrs.retain(|item| item != &address);
            if state.verified_external.remove(&address) {
                swarm.remove_external_address(&address);
            }
            state.recompute_reach(swarm, config, status_tx);
        }
        SwarmEvent::ConnectionEstablished {
            peer_id,
            connection_id,
            endpoint,
            ..
        } => {
            let remote = endpoint.get_remote_address();
            if let Some(ip) = multiaddr_ip(remote) {
                state.connection_remote_ips.insert(connection_id, ip);
            }
            let normalized = strip_p2p(remote);
            state
                .peer_addrs
                .entry(peer_id)
                .or_default()
                .insert(connection_id, normalized.clone());
            if let Some(candidate) = state.in_flight_line_dials.remove(&connection_id) {
                state.dial_cooldown.remove(&strip_p2p(&candidate));
            }
            state.dial_cooldown.remove(&normalized);

            if let Some(reply) = state.pending_dials.remove(&connection_id) {
                let _ = reply.send(Ok(peer_id));
            }
            if let Some(waiters) = state.pending_callbacks.remove(&peer_id) {
                for waiter in waiters {
                    let _ = waiter.reply.send(Ok(()));
                }
            }
            if let Some(via_op) = state.pending_via_ops.remove(&connection_id) {
                let id = swarm
                    .behaviour_mut()
                    .line
                    .send_request(&peer_id, via_op.request);
                state.pending_outbound.insert(id, via_op.op);
            }
            maintain_open_lines(swarm, state, config, Instant::now());
            state.emit_status(swarm, status_tx);
        }
        SwarmEvent::OutgoingConnectionError {
            connection_id,
            error,
            ..
        } => {
            if let Some(candidate) = state.in_flight_line_dials.remove(&connection_id) {
                state
                    .dial_cooldown
                    .insert(strip_p2p(&candidate), Instant::now() + config.dial_cooldown);
            }
            if let Some(reply) = state.pending_dials.remove(&connection_id) {
                let _ = reply.send(Err(error.to_string()));
            }
            if let Some(via_op) = state.pending_via_ops.remove(&connection_id) {
                fail_outbound_op(via_op.op, error.to_string());
            }
        }
        SwarmEvent::ConnectionClosed {
            peer_id,
            connection_id,
            num_established,
            ..
        } => {
            state.connection_remote_ips.remove(&connection_id);
            if let Some(addrs) = state.peer_addrs.get_mut(&peer_id) {
                addrs.remove(&connection_id);
                if addrs.is_empty() {
                    state.peer_addrs.remove(&peer_id);
                }
            }
            if num_established == 0 {
                state.autonat_servers.remove(&peer_id);
                state.non_open_peers.remove(&peer_id);
                state.held_lines.remove(&peer_id);
                remove_active_line(swarm, state, config, peer_id, Instant::now());
            }
            state.emit_status(swarm, status_tx);
        }
        SwarmEvent::Behaviour(BehaviourEvent::Ping(ping::Event {
            peer,
            result: Err(_),
            ..
        })) => {
            if state.active_lines.contains_key(&peer) && swarm.is_connected(&peer) {
                send_register_line(swarm, state, peer);
            }
        }
        SwarmEvent::Behaviour(BehaviourEvent::Identify(identify::Event::Received {
            peer_id,
            info,
            ..
        })) => {
            if info
                .protocols
                .iter()
                .any(|protocol| protocol.as_ref() == AUTONAT_V2_DIAL_REQUEST)
            {
                state.autonat_servers.insert(peer_id);
                state.recompute_reach(swarm, config, status_tx);
            }
        }
        SwarmEvent::Behaviour(BehaviourEvent::AutonatClient(autonat::v2::client::Event {
            tested_addr,
            server,
            result,
            ..
        })) => {
            state.autonat_servers.insert(server);
            match result {
                Ok(()) => {
                    if multiaddr_ip(&tested_addr).is_some_and(|ip: IpAddr| policy.allows(ip)) {
                        state.failed_candidates.remove(&tested_addr);
                        state.verified_external.insert(tested_addr);
                    }
                }
                Err(_) => {
                    state.failed_candidates.insert(tested_addr);
                }
            }
            state.recompute_reach(swarm, config, status_tx);
        }
        SwarmEvent::Behaviour(BehaviourEvent::Line(event)) => {
            handle_line_event(swarm, state, config, policy, status_tx, event);
        }
        _ => {}
    }
}

fn handle_line_event<P: DialPolicy>(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    policy: &P,
    status_tx: &watch::Sender<NetStatus>,
    event: request_response::Event<WireRequest, WireResponse>,
) {
    match event {
        request_response::Event::Message {
            peer,
            connection_id,
            message,
        } => match message {
            Message::Request {
                request, channel, ..
            } => handle_inbound_line_request(
                swarm,
                state,
                config,
                policy,
                status_tx,
                peer,
                connection_id,
                request,
                channel,
            ),
            Message::Response {
                request_id,
                response,
            } => handle_outbound_line_response(
                swarm, state, config, policy, status_tx, request_id, response,
            ),
        },
        request_response::Event::OutboundFailure {
            request_id, error, ..
        } => handle_outbound_line_failure(
            swarm,
            state,
            config,
            status_tx,
            request_id,
            error.to_string(),
        ),
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_inbound_line_request<P: DialPolicy>(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    policy: &P,
    status_tx: &watch::Sender<NetStatus>,
    peer: PeerId,
    connection_id: ConnectionId,
    request: WireRequest,
    channel: ResponseChannel<WireResponse>,
) {
    if request.version != LINE_VERSION {
        let _ = swarm.behaviour_mut().line.send_response(
            channel,
            WireResponse::error(ERR_INVALID, "unsupported line protocol version"),
        );
        return;
    }
    let Some(sender_owc_id) = owc_peer_id(&peer) else {
        let _ = swarm.behaviour_mut().line.send_response(
            channel,
            WireResponse::error(ERR_UNAUTHORIZED, "peer id is not an ed25519 identity"),
        );
        return;
    };

    match request.kind {
        REQ_REGISTER_LINE => {
            if state.reach != Reach::Open {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_NOT_OPEN, "peer is not open"),
                );
                return;
            }
            let announced = request.holders.unwrap_or_default();
            if let Err(reason) = validate_holders(&announced) {
                let _ = swarm
                    .behaviour_mut()
                    .line
                    .send_response(channel, WireResponse::error(ERR_INVALID, reason));
                return;
            }
            if !state.held_lines.contains_key(&peer) && state.held_lines.len() >= MAX_HELD_LINES {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_OVERLOADED, "open line capacity reached"),
                );
                return;
            }
            state.held_lines.insert(
                peer,
                HeldLine {
                    last_renewed: Instant::now(),
                    announced_holders: announced,
                },
            );
            let holder_addrs: Vec<String> = state
                .verified_external_strings()
                .into_iter()
                .take(MAX_CALLBACK_ADDRS)
                .collect();
            let _ = swarm
                .behaviour_mut()
                .line
                .send_response(channel, WireResponse::registered(holder_addrs));
            state.emit_status(swarm, status_tx);
        }
        REQ_UNREGISTER_LINE => {
            if state.held_lines.remove(&peer).is_some() {
                state.emit_status(swarm, status_tx);
            }
            let _ = swarm
                .behaviour_mut()
                .line
                .send_response(channel, WireResponse::accepted());
        }
        REQ_FIND_LINES => {
            let Some(target_owc) = request.peer else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "missing target peer id"),
                );
                return;
            };
            let Ok(target_wire) = wire_peer_id(target_owc) else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "invalid target peer id"),
                );
                return;
            };
            let mut holders = Vec::new();
            if let Some(held) = state.held_lines.get(&target_wire) {
                holders.push(LineHolder {
                    peer_id: state.local_owc_id,
                    addrs: state
                        .verified_external_strings()
                        .into_iter()
                        .take(MAX_CALLBACK_ADDRS)
                        .collect(),
                });
                for announced in &held.announced_holders {
                    if !holders.iter().any(|seen| seen.peer_id == announced.peer_id) {
                        holders.push(announced.clone());
                    }
                }
            }
            let _ = swarm
                .behaviour_mut()
                .line
                .send_response(channel, WireResponse::lines(holders));
        }
        REQ_DELIVER => {
            let Some(target_owc) = request.peer else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "missing target peer id"),
                );
                return;
            };
            let Some(payload) = request.payload else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "missing message payload"),
                );
                return;
            };
            if payload.len() > MAX_SMALL_MESSAGE_BYTES {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(
                        ERR_TOO_LARGE,
                        format!("message exceeds {MAX_SMALL_MESSAGE_BYTES} bytes"),
                    ),
                );
                return;
            }
            let Ok(target_wire) = wire_peer_id(target_owc) else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "invalid target peer id"),
                );
                return;
            };
            if !state.held_lines.contains_key(&target_wire) || !swarm.is_connected(&target_wire) {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_NOT_HELD, "no open line held for target peer"),
                );
                return;
            }
            if state.pending_forwards.len() >= MAX_PENDING_FORWARDS
                || state.pending_forwards_for_caller(peer) >= MAX_PENDING_PER_CALLER
                || state.pending_forwards_for_target(target_wire) >= MAX_PENDING_PER_TARGET
            {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_OVERLOADED, "too many in-flight line requests"),
                );
                return;
            }
            let outbound_id = swarm.behaviour_mut().line.send_request(
                &target_wire,
                WireRequest::incoming_message(sender_owc_id, payload),
            );
            state.pending_forwards.insert(
                outbound_id,
                PendingForward {
                    caller: peer,
                    target: target_wire,
                    kind: ForwardKind::Deliver,
                    channel,
                    deadline: Instant::now() + config.forward_timeout,
                },
            );
        }
        REQ_INCOMING_MESSAGE => {
            if !state.active_lines.contains_key(&peer) {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(
                        ERR_UNAUTHORIZED,
                        "sender does not hold an active open line",
                    ),
                );
                return;
            }
            let Some(from) = request.peer else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "missing sender peer id"),
                );
                return;
            };
            let Some(payload) = request.payload else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "missing message payload"),
                );
                return;
            };
            if payload.len() > MAX_SMALL_MESSAGE_BYTES {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(
                        ERR_TOO_LARGE,
                        format!("message exceeds {MAX_SMALL_MESSAGE_BYTES} bytes"),
                    ),
                );
                return;
            }
            if !state.accept_inbox_message(config, from, payload) {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_OVERLOADED, "peer message inbox is full"),
                );
                return;
            }
            let _ = swarm
                .behaviour_mut()
                .line
                .send_response(channel, WireResponse::accepted());
        }
        REQ_DIRECT_MESSAGE => {
            let Some(payload) = request.payload else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "missing message payload"),
                );
                return;
            };
            if payload.len() > MAX_SMALL_MESSAGE_BYTES {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(
                        ERR_TOO_LARGE,
                        format!("message exceeds {MAX_SMALL_MESSAGE_BYTES} bytes"),
                    ),
                );
                return;
            }
            if !state.accept_inbox_message(config, sender_owc_id, payload) {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_OVERLOADED, "peer message inbox is full"),
                );
                return;
            }
            let _ = swarm
                .behaviour_mut()
                .line
                .send_response(channel, WireResponse::accepted());
        }
        REQ_REQUEST_CALLBACK => {
            let now = Instant::now();
            let Some(target_owc) = request.peer else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "missing target peer id"),
                );
                return;
            };
            let Some(raw_addrs) = request.addrs else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "missing callback addresses"),
                );
                return;
            };
            if raw_addrs.is_empty() || raw_addrs.len() > MAX_CALLBACK_INPUT_ADDRS {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(
                        ERR_INVALID,
                        format!("callback requires 1..={MAX_CALLBACK_INPUT_ADDRS} addresses"),
                    ),
                );
                return;
            }
            let Some(&caller_ip) = state.connection_remote_ips.get(&connection_id) else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "caller remote address is unknown"),
                );
                return;
            };
            let mut clean_addrs = Vec::new();
            for raw in &raw_addrs {
                match parse_direct_quic_addr(raw, Some(peer), policy) {
                    Ok((addr, ip)) if ip == caller_ip => {
                        let rendered = addr.to_string();
                        if !clean_addrs.contains(&rendered)
                            && clean_addrs.len() < MAX_CALLBACK_ADDRS
                        {
                            clean_addrs.push(rendered);
                        }
                    }
                    Ok(_) => {}
                    Err(reason) => {
                        let _ = swarm
                            .behaviour_mut()
                            .line
                            .send_response(channel, WireResponse::error(ERR_INVALID, reason));
                        return;
                    }
                }
            }
            if clean_addrs.is_empty() {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(
                        ERR_INVALID,
                        format!("no callback address matches caller ip {caller_ip}"),
                    ),
                );
                return;
            }
            let Ok(target_wire) = wire_peer_id(target_owc) else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "invalid target peer id"),
                );
                return;
            };
            if !state.held_lines.contains_key(&target_wire) || !swarm.is_connected(&target_wire) {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_NOT_HELD, "no open line held for target peer"),
                );
                return;
            }
            let caller_window = state.caller_callback_rates.entry(peer).or_insert_with(|| {
                RateWindow::new(CALLBACK_WINDOW, config.max_callbacks_per_caller)
            });
            if !caller_window.allow(now) || !state.global_callback_rate.allow(now) {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_OVERLOADED, "callback rate limit exceeded"),
                );
                return;
            }
            if state.pending_forwards.len() >= MAX_PENDING_FORWARDS
                || state.pending_forwards_for_caller(peer) >= MAX_PENDING_PER_CALLER
                || state.pending_forwards_for_target(target_wire) >= MAX_PENDING_PER_TARGET
            {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_OVERLOADED, "too many in-flight line requests"),
                );
                return;
            }
            let outbound_id = swarm.behaviour_mut().line.send_request(
                &target_wire,
                WireRequest::callback_notice(sender_owc_id, clean_addrs),
            );
            state.pending_forwards.insert(
                outbound_id,
                PendingForward {
                    caller: peer,
                    target: target_wire,
                    kind: ForwardKind::Callback,
                    channel,
                    deadline: now + config.forward_timeout,
                },
            );
        }
        REQ_CALLBACK_NOTICE => {
            if !state.active_lines.contains_key(&peer) {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(
                        ERR_UNAUTHORIZED,
                        "sender does not hold an active open line",
                    ),
                );
                return;
            }
            let Some(from_owc) = request.peer else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "missing caller peer id"),
                );
                return;
            };
            let Ok(from_wire) = wire_peer_id(from_owc) else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "invalid caller peer id"),
                );
                return;
            };
            let Some(raw_addrs) = request.addrs else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "missing callback addresses"),
                );
                return;
            };
            if raw_addrs.is_empty() || raw_addrs.len() > MAX_CALLBACK_ADDRS {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(
                        ERR_INVALID,
                        format!("callback requires 1..={MAX_CALLBACK_ADDRS} addresses"),
                    ),
                );
                return;
            }
            let mut dial_addrs = Vec::with_capacity(raw_addrs.len());
            for raw in &raw_addrs {
                match parse_direct_quic_addr(raw, Some(from_wire), policy) {
                    Ok((addr, _)) => dial_addrs.push(addr),
                    Err(reason) => {
                        let _ = swarm
                            .behaviour_mut()
                            .line
                            .send_response(channel, WireResponse::error(ERR_INVALID, reason));
                        return;
                    }
                }
            }
            if !swarm.is_connected(&from_wire) {
                if !state.target_callback_rate.allow(Instant::now()) {
                    let _ = swarm.behaviour_mut().line.send_response(
                        channel,
                        WireResponse::error(ERR_OVERLOADED, "callback dial rate limit exceeded"),
                    );
                    return;
                }
                let _ = swarm.dial(DialOpts::peer_id(from_wire).addresses(dial_addrs).build());
            }
            let _ = swarm
                .behaviour_mut()
                .line
                .send_response(channel, WireResponse::accepted());
        }
        _ => {
            let _ = swarm.behaviour_mut().line.send_response(
                channel,
                WireResponse::error(ERR_INVALID, "unknown line request kind"),
            );
        }
    }
}

fn validate_registered_addrs<P: DialPolicy>(
    raw_addrs: &[String],
    holder: PeerId,
    policy: &P,
) -> Result<Vec<String>, String> {
    if raw_addrs.len() > MAX_CALLBACK_ADDRS {
        return Err(format!(
            "too many holder addresses (max {MAX_CALLBACK_ADDRS})"
        ));
    }
    let mut clean = Vec::with_capacity(raw_addrs.len());
    for raw in raw_addrs {
        let (addr, _) = parse_direct_quic_addr(raw, Some(holder), policy)?;
        clean.push(addr.to_string());
    }
    Ok(clean)
}

fn handle_outbound_line_response<P: DialPolicy>(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    policy: &P,
    status_tx: &watch::Sender<NetStatus>,
    request_id: OutboundRequestId,
    response: WireResponse,
) {
    if let Some(forward) = state.pending_forwards.remove(&request_id) {
        if forward.channel.is_open() {
            let reply = if response.version == LINE_VERSION && response.kind == RESP_ACCEPTED {
                match forward.kind {
                    ForwardKind::Deliver => WireResponse::delivered(),
                    ForwardKind::Callback => WireResponse::forwarded(),
                }
            } else {
                WireResponse::error(
                    response.error_code.unwrap_or(ERR_DELIVERY_FAILED),
                    fail_response(&response, "target rejected request"),
                )
            };
            let _ = swarm
                .behaviour_mut()
                .line
                .send_response(forward.channel, reply);
        }
        return;
    }

    let Some(op) = state.pending_outbound.remove(&request_id) else {
        return;
    };

    if response.version != LINE_VERSION {
        match op {
            OutboundOp::Register { peer: expected } => {
                let now = Instant::now();
                state
                    .register_cooldown
                    .insert(expected, now + REGISTER_COOLDOWN);
                if remove_active_line(swarm, state, config, expected, now) {
                    state.emit_status(swarm, status_tx);
                }
            }
            OutboundOp::Unregister => {}
            other => fail_outbound_op(other, "unsupported line protocol version".to_owned()),
        }
        return;
    }

    match op {
        OutboundOp::Unregister => {}
        OutboundOp::Register { peer: expected } => {
            if state.reach == Reach::Open {
                if response.kind == RESP_REGISTERED && swarm.is_connected(&expected) {
                    let id = swarm
                        .behaviour_mut()
                        .line
                        .send_request(&expected, WireRequest::unregister_line());
                    state.pending_outbound.insert(id, OutboundOp::Unregister);
                }
                return;
            }
            let validated_addrs = if response.kind == RESP_REGISTERED {
                response
                    .addrs
                    .as_deref()
                    .ok_or_else(|| "missing holder addresses".to_owned())
                    .and_then(|addrs| validate_registered_addrs(addrs, expected, policy))
            } else {
                Err(fail_response(&response, "registration rejected"))
            };
            if let Ok(holder_addrs) = validated_addrs {
                if let Some(owc_id) = owc_peer_id(&expected) {
                    let was_new = !state.active_lines.contains_key(&expected);
                    state.active_lines.insert(
                        expected,
                        ActiveLine {
                            owc_id,
                            holder_addrs,
                        },
                    );
                    if was_new && state.active_lines.len() > 1 {
                        let holders: Vec<PeerId> = state.active_lines.keys().copied().collect();
                        for holder in holders {
                            if swarm.is_connected(&holder) {
                                send_register_line(swarm, state, holder);
                            }
                        }
                    }
                    state.emit_status(swarm, status_tx);
                }
            } else {
                let now = Instant::now();
                if response.kind == RESP_ERROR && response.error_code == Some(ERR_NOT_OPEN) {
                    state.non_open_peers.insert(expected);
                } else {
                    state
                        .register_cooldown
                        .insert(expected, now + REGISTER_COOLDOWN);
                }
                if remove_active_line(swarm, state, config, expected, now) {
                    state.emit_status(swarm, status_tx);
                }
            }
        }
        OutboundOp::FindLines { reply } => {
            if response.kind == RESP_LINES {
                let _ = reply.send(Ok(response.holders.unwrap_or_default()));
            } else {
                let _ = reply.send(Err(fail_response(&response, "find_lines failed")));
            }
        }
        OutboundOp::Deliver { reply } => {
            if response.kind == RESP_DELIVERED {
                let _ = reply.send(Ok(()));
            } else {
                let _ = reply.send(Err(fail_response(&response, "message delivery failed")));
            }
        }
        OutboundOp::DirectMessage { reply } => {
            if response.kind == RESP_ACCEPTED {
                let _ = reply.send(Ok(()));
            } else {
                let _ = reply.send(Err(fail_response(&response, "direct message failed")));
            }
        }
        OutboundOp::RequestCallback { target, reply } => {
            if response.kind == RESP_FORWARDED {
                if swarm.is_connected(&target) {
                    let _ = reply.send(Ok(()));
                } else {
                    state
                        .pending_callbacks
                        .entry(target)
                        .or_default()
                        .push(PendingCallbackWait {
                            reply,
                            deadline: Instant::now() + CALLBACK_WAIT_TIMEOUT,
                        });
                }
            } else {
                let _ = reply.send(Err(fail_response(&response, "callback request failed")));
            }
        }
        #[cfg(test)]
        OutboundOp::Raw { reply } => {
            let _ = reply.send(Ok(response));
        }
    }
}

fn handle_outbound_line_failure(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    status_tx: &watch::Sender<NetStatus>,
    request_id: OutboundRequestId,
    error: String,
) {
    if let Some(forward) = state.pending_forwards.remove(&request_id) {
        if forward.channel.is_open() {
            let _ = swarm.behaviour_mut().line.send_response(
                forward.channel,
                WireResponse::error(ERR_DELIVERY_FAILED, error),
            );
        }
        return;
    }

    let Some(op) = state.pending_outbound.remove(&request_id) else {
        return;
    };

    match op {
        OutboundOp::Register { peer: expected } => {
            let now = Instant::now();
            state
                .register_cooldown
                .insert(expected, now + REGISTER_COOLDOWN);
            if remove_active_line(swarm, state, config, expected, now) {
                state.emit_status(swarm, status_tx);
            }
        }
        other => fail_outbound_op(other, error),
    }
}
