use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use futures::StreamExt;
use libp2p::core::muxing::StreamMuxerBox;
use libp2p::core::transport::{ListenerId, PortUse};
use libp2p::core::{Endpoint, Multiaddr, Transport};
use libp2p::multiaddr::Protocol;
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

use crate::identity::keypair_from_secret;
use crate::igd::{IgdLease, MapFailure};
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

struct CandidateEmitter {
    queued: VecDeque<Multiaddr>,
}

impl CandidateEmitter {
    fn new() -> Self {
        Self {
            queued: VecDeque::new(),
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
        _: PeerId,
        _: &Multiaddr,
        _: &Multiaddr,
    ) -> Result<Self::ConnectionHandler, ConnectionDenied> {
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

    fn on_swarm_event(&mut self, _: FromSwarm) {}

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

    use libp2p::{autonat, identify, ping};

    use super::CandidateEmitter;

    #[derive(libp2p::swarm::NetworkBehaviour)]
    pub(super) struct Behaviour {
        pub(super) identify: identify::Behaviour,
        pub(super) ping: ping::Behaviour,
        pub(super) autonat_client: autonat::v2::client::Behaviour,
        pub(super) autonat_server: autonat::v2::server::Behaviour,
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
    Shutdown {
        reply: oneshot::Sender<Result<(), String>>,
    },
}

pub struct NetHandle {
    commands: mpsc::UnboundedSender<Command>,
    status: watch::Receiver<NetStatus>,
    #[cfg(test)]
    refused_dials: Arc<Mutex<Vec<Multiaddr>>>,
    task: JoinHandle<()>,
}

impl NetHandle {
    pub fn status(&self) -> NetStatus {
        self.status.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<NetStatus> {
        self.status.clone()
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
        self.commands
            .send(Command::Dial { addr, reply: tx })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before dial finished".to_owned())?
    }

    #[cfg(test)]
    pub(crate) async fn probe_candidate(&self, addr: Multiaddr) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::ProbeCandidate { addr, reply: tx })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before probe queued".to_owned())?
    }

    pub async fn shutdown(self) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        let result = if self.commands.send(Command::Shutdown { reply: tx }).is_ok() {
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
    let behaviour = Behaviour {
        identify,
        ping,
        autonat_client,
        autonat_server,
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
    };
    let (status_tx, status_rx) = watch::channel(initial_status);
    let (commands_tx, commands_rx) = mpsc::unbounded_channel();

    let task = tokio::spawn(run_loop(
        swarm,
        config,
        policy,
        listen_addrs,
        status_tx,
        commands_rx,
    ));

    Ok(NetHandle {
        commands: commands_tx,
        status: status_rx,
        #[cfg(test)]
        refused_dials,
        task,
    })
}

struct LoopState {
    listen_addrs: Vec<Multiaddr>,
    submitted_candidates: HashSet<Multiaddr>,
    verified_external: BTreeSet<Multiaddr>,
    failed_candidates: HashSet<Multiaddr>,
    igd_done: bool,
    igd_lease: Option<IgdLease>,
    port_map: PortMapState,
    autonat_servers: HashSet<PeerId>,
    pending_dials: HashMap<ConnectionId, oneshot::Sender<Result<PeerId, String>>>,
    reach: Reach,
}

impl LoopState {
    fn snapshot(&self, swarm: &Swarm<Behaviour>) -> NetStatus {
        let mut listen_addresses: Vec<String> =
            self.listen_addrs.iter().map(ToString::to_string).collect();
        listen_addresses.sort();
        let external_addresses: Vec<String> = self
            .verified_external
            .iter()
            .map(ToString::to_string)
            .collect();
        NetStatus {
            reach: self.reach,
            connected_peers: swarm.connected_peers().count() as u32,
            listen_addresses,
            external_addresses,
            mapped_port: self.igd_lease.as_ref().map(|lease| lease.external().port()),
            port_map: self.port_map.clone(),
        }
    }

    fn recompute_reach(&mut self, swarm: &Swarm<Behaviour>, status_tx: &watch::Sender<NetStatus>) {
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
        let _ = status_tx.send(self.snapshot(swarm));
    }
}

fn dial_seeds(swarm: &mut Swarm<Behaviour>, seeds: &[Multiaddr]) {
    for seed in seeds {
        let _ = swarm.dial(DialOpts::unknown_peer_id().address(seed.clone()).build());
    }
}

async fn run_loop<P: DialPolicy + Unpin>(
    mut swarm: Swarm<Behaviour>,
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

    let mut state = LoopState {
        listen_addrs: listen_addrs.clone(),
        submitted_candidates: HashSet::new(),
        verified_external: BTreeSet::new(),
        failed_candidates: HashSet::new(),
        igd_done: !should_map,
        igd_lease: None,
        port_map: PortMapState::NotAttempted,
        autonat_servers: HashSet::new(),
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
                state.recompute_reach(&swarm, &status_tx);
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
                        state.recompute_reach(&swarm, &status_tx);
                    }
                    Err(error) => {
                        state.port_map = PortMapState::RenewalFailed(error.to_string());
                        state.recompute_reach(&swarm, &status_tx);
                    }
                }
            }
            _ = seed_retry_tick.tick(), if state.igd_done && !config.seeds.is_empty() => {
                if swarm.connected_peers().count() == 0 {
                    dial_seeds(&mut swarm, &config.seeds);
                }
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
                    Some(Command::Shutdown { reply }) => {
                        shutdown_reply = Some(reply);
                        break;
                    }
                    None => break,
                }
            }
            event = swarm.select_next_some() => {
                handle_swarm_event(&mut swarm, &mut state, &policy, &status_tx, event);
            }
        }
    }

    for (_, reply) in state.pending_dials.drain() {
        let _ = reply.send(Err("network is stopping".to_owned()));
    }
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
                state.recompute_reach(swarm, status_tx);
            }
        }
        SwarmEvent::ExpiredListenAddr { address, .. } => {
            state.listen_addrs.retain(|item| item != &address);
            if state.verified_external.remove(&address) {
                swarm.remove_external_address(&address);
            }
            state.recompute_reach(swarm, status_tx);
        }
        SwarmEvent::ConnectionEstablished {
            peer_id,
            connection_id,
            ..
        } => {
            let _ = status_tx.send(state.snapshot(swarm));
            if let Some(reply) = state.pending_dials.remove(&connection_id) {
                let _ = reply.send(Ok(peer_id));
            }
        }
        SwarmEvent::OutgoingConnectionError {
            connection_id,
            error,
            ..
        } => {
            if let Some(reply) = state.pending_dials.remove(&connection_id) {
                let _ = reply.send(Err(error.to_string()));
            }
        }
        SwarmEvent::ConnectionClosed {
            peer_id,
            num_established,
            ..
        } => {
            if num_established == 0 {
                state.autonat_servers.remove(&peer_id);
            }
            let _ = status_tx.send(state.snapshot(swarm));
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
                state.recompute_reach(swarm, status_tx);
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
            state.recompute_reach(swarm, status_tx);
        }
        _ => {}
    }
}
