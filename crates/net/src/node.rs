use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use libp2p::core::muxing::StreamMuxerBox;
use libp2p::core::transport::ListenerId;
use libp2p::core::{Multiaddr, Transport};
use libp2p::multiaddr::Protocol;
use libp2p::request_response::{
    self, Message, OutboundRequestId, ProtocolSupport, ResponseChannel,
};
use libp2p::swarm::dial_opts::{DialOpts, PeerCondition};
use libp2p::swarm::{ConnectionId, Swarm, SwarmEvent};
use libp2p::{PeerId, identify, ping, quic};
use rand::RngExt;
use rand::rngs::StdRng;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, interval_at, timeout};

use owc_diary::{Diary, Line};
use owc_membership::{
    AnnouncedOffer, AnnouncementLog, HowToReach, MemberRole, NetworkSettings, PassError, PeerPass,
    RecordChange, SignedAccessRequest, SignedAnnouncement, SignedEnvelope, SignedMemberApproval,
    SignedNetworkRecord, SignedRemovedMember, TrustAnchor, format_id,
};

mod announce;
mod diary;
mod neighbours;
mod reliable;
mod watching;
mod work;

pub use reliable::ListView;

use crate::auth::{
    MAX_HANDSHAKE_RECORDS, PASS_ERR_INVALID, PASS_ERR_NETWORK, PASS_ERR_OVERLOADED,
    PASS_ERR_PENDING, PASS_ERR_REMOVED, PASS_KIND_HANDSHAKE, PASS_KIND_JOIN, PASS_PROTOCOL,
    PASS_RESP_JOIN_STATUS, PASS_RESP_NEED_RECORDS, PASS_RESP_OK, PASS_RESP_REJECTED, PASS_VERSION,
    PassCodec, PassRequest, PassResponse,
};
use crate::identity::{
    format_peer_id, keypair_from_secret, owc_peer_id, public_key_bytes, wire_peer_id,
};
use crate::igd::{IgdApplied, IgdSlot};
use crate::line::{
    ERR_CANNOT_PUNCH, ERR_DELIVERY_FAILED, ERR_INVALID, ERR_NOT_HELD, ERR_NOT_OPEN, ERR_OVERLOADED,
    ERR_TIMED_OUT, ERR_TOO_LARGE, ERR_UNAUTHORIZED, LINE_PROTOCOL, LINE_VERSION, LineCodec,
    LineHolder, LineLookup, MAX_CALLBACK_ADDRS, MAX_CALLBACK_INPUT_ADDRS, MAX_SMALL_MESSAGE_BYTES,
    REQ_CALLBACK_NOTICE, REQ_DELIVER, REQ_DIRECT_MESSAGE, REQ_FIND_LINES, REQ_INCOMING_MESSAGE,
    REQ_LINE_CLOSED, REQ_PUNCH_NOTICE, REQ_REGISTER_LINE, REQ_REQUEST_CALLBACK, REQ_REQUEST_PUNCH,
    REQ_UNREGISTER_LINE, RESP_ACCEPTED, RESP_DELIVERED, RESP_ERROR, RESP_FORWARDED, RESP_LINES,
    RESP_PUNCH_READY, RESP_REGISTERED, RateWindow, SmallMessage, WireRequest, WireResponse,
    parse_direct_quic_addr, parse_direct_quic_addr_raw, validate_holders,
};
use crate::membership::{
    AUTH_TIMEOUT, AuthenticatedPeer, COMPARE_INTERVAL, JOIN_POLL_INTERVAL,
    MAX_CONCURRENT_PASS_STREAMS, MAX_CONCURRENT_STATE_STREAMS, MAX_JOIN_RECORD_PAGES,
    MAX_PASS_RETRIES, MembershipRuntime, NetMembershipConfig, PASS_REQUEST_TIMEOUT, PendingAuth,
    PendingPassOp, PendingStateOp, PendingStateRequest, PersistHandle, STATE_REQUEST_TIMEOUT,
};
use crate::policy::{DialPolicy, GatedTransport, PublicOnly, multiaddr_ip};
use crate::probe::{
    PROBE_INVALID, PROBE_OK, PROBE_OVERLOADED, PROBE_PATH_MISMATCH, PROBE_REQUEST_PROTOCOL,
    PROBE_UNREACHABLE, PROBE_VERSION, ProbeBehaviour, ProbeEvent, ProbeWireResponse,
};
use crate::reach::{
    CandidateSource, CandidateStatus, CandidateTable, FamilyReachStatus, IpFamily,
    ObservationGeneration, ObserverReport, Reach, classify_family_nat,
};
use crate::state_proto::{
    MAX_ITEMS_PAGE, MAX_PUSH_ITEMS, MAX_RECORDS_PAGE, News, STATE_ERR_INVALID,
    STATE_ERR_OVERLOADED, STATE_ERR_UNAUTHORIZED, STATE_PROTOCOL, STATE_REQ_ANNOUNCEMENT_NUMBERS,
    STATE_REQ_ANNOUNCEMENTS, STATE_REQ_BASE, STATE_REQ_LET_GO, STATE_REQ_MEMBERS,
    STATE_REQ_NEIGHBOUR, STATE_REQ_NOTE_IDS, STATE_REQ_NOTES, STATE_REQ_PUSH, STATE_REQ_RECORDS,
    STATE_REQ_REMOVALS, STATE_REQ_REQUESTS, STATE_REQ_RESTART, STATE_REQ_SUMMARY, STATE_REQ_THERE,
    STATE_RESP_BASE, STATE_RESP_ERROR, STATE_RESP_ITEMS, STATE_RESP_NOTE_IDS, STATE_RESP_NUMBERS,
    STATE_VERSION, StateCodec, StateRequest, StateResponse, StateSummary,
};
#[cfg(test)]
use crate::work::WorkRequestFrame;
use crate::work::{
    IncomingWork, MAX_CONCURRENT_WORK_STREAMS, WORK_PROTOCOL, WorkCodec, WorkError, WorkMessage,
};
use work::WorkReply;

const IDENTIFY_PROTOCOL: &str = "/owc/1.0.0";
const DEFAULT_IGD_SEARCH_TIMEOUT: Duration = Duration::from_secs(2);
const DEFAULT_IGD_LEASE_SECONDS: u32 = 3600;
const DEFAULT_UNMAP_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_IGD_REMAP_COOLDOWN: Duration = Duration::from_secs(5);
const DEFAULT_IGD_RETRY_INTERVAL: Duration = Duration::from_secs(60);
const DEFAULT_PROBE_TICK_INTERVAL: Duration = Duration::from_millis(250);
const DEFAULT_REACH_RECHECK_INTERVAL: Duration = Duration::from_secs(20);
const DEFAULT_FAILED_RECHECK_INTERVAL: Duration = Duration::from_secs(20);
const DEFAULT_RECHECK_RETRY_DELAY: Duration = Duration::from_secs(2);
const DEFAULT_INCONCLUSIVE_RETRY_DELAY: Duration = Duration::from_secs(2);
const DEFAULT_VERIFIER_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const DEFAULT_PROBE_REQUEST_TIMEOUT: Duration = Duration::from_secs(7);
const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_SEED_RETRY_INTERVAL: Duration = Duration::from_secs(2);
const DEFAULT_PING_INTERVAL: Duration = Duration::from_secs(15);
const DEFAULT_IDLE_CONNECTION_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_WORK_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_NEIGHBOURS: usize = 8;
const DEFAULT_ACCEPTED_NEIGHBOURS: usize = 32;
const DEFAULT_SWAP_INTERVAL: Duration = Duration::from_secs(3 * 60);
const REACH_DIAL_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_TARGET_OPEN_LINES: usize = 2;
const DEFAULT_LINE_RENEW_INTERVAL: Duration = Duration::from_secs(20);
const DEFAULT_LINE_EXPIRY: Duration = Duration::from_secs(75);
const DEFAULT_LINE_MAINTAIN_INTERVAL: Duration = Duration::from_secs(1);
const LINE_FALLBACK_DELAY: Duration = Duration::from_secs(5);
const DEFAULT_FORWARD_TIMEOUT: Duration = Duration::from_secs(4);
const LINE_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CALLBACK_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_PUNCH_TIMEOUT: Duration = Duration::from_secs(10);
const SWEEP_INTERVAL: Duration = Duration::from_millis(250);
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
const PUNCH_WINDOW: Duration = Duration::from_secs(10);
const DEFAULT_MAX_PUNCHES_PER_CALLER: usize = 8;
const MAX_GLOBAL_PUNCHES: usize = 64;
const DEFAULT_MAX_TARGET_PUNCH_DIALS: usize = 8;
const PROBE_RATE_WINDOW: Duration = Duration::from_secs(10);
const DEFAULT_MAX_PROBES_PER_CALLER: usize = 12;
const MAX_GLOBAL_PROBES: usize = 64;
const MAX_PENDING_PROBES: usize = 16;
const MAX_CONCURRENT_OUTBOUND_PROBES: usize = 4;
const DEFAULT_DIAL_COOLDOWN: Duration = Duration::from_secs(2);
const REGISTER_COOLDOWN: Duration = Duration::from_secs(5);
const DEFAULT_NON_OPEN_COOLDOWN: Duration = Duration::from_secs(30);
pub(crate) const WAN_CHANGE_COOLDOWN: Duration = Duration::from_secs(5);
const HEARD_ADDRESS_INTERVAL: Duration = Duration::from_secs(60);
const MAX_CONCURRENT_LINE_STREAMS: usize = 16;
const LISTEN_READY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectError {
    NotHeld(String),
    HolderUnavailable(String),
    Overloaded(String),
    CannotPunch(String),
    DirectFailed(String),
    Invalid(String),
    Unauthorized(String),
}

impl ConnectError {
    pub fn kind(&self) -> &'static str {
        match self {
            ConnectError::NotHeld(_) => "not_held",
            ConnectError::HolderUnavailable(_) => "holder_unavailable",
            ConnectError::Overloaded(_) => "overloaded",
            ConnectError::CannotPunch(_) => "cannot_punch",
            ConnectError::DirectFailed(_) => "direct_failed",
            ConnectError::Invalid(_) => "invalid",
            ConnectError::Unauthorized(_) => "unauthorized",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            ConnectError::NotHeld(message)
            | ConnectError::HolderUnavailable(message)
            | ConnectError::Overloaded(message)
            | ConnectError::CannotPunch(message)
            | ConnectError::DirectFailed(message)
            | ConnectError::Invalid(message)
            | ConnectError::Unauthorized(message) => message,
        }
    }
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind(), self.message())
    }
}

impl std::error::Error for ConnectError {}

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
    pub family_reach: FamilyReachStatus,
    pub connected_peers: u32,
    pub listen_addresses: Vec<String>,
    pub external_addresses: Vec<String>,
    pub mapped_port: Option<u16>,
    pub port_map: PortMapState,
    pub open_lines: Vec<String>,
    pub held_lines: u32,
    pub member_id: String,
    pub network_id: String,
    pub role: String,
    pub network_record_version: u64,
    pub peer_members: Vec<(String, String)>,
    pub neighbours: Vec<String>,
    pub announcements: u32,
    pub announcements_fingerprint: String,
}

#[derive(Clone, Debug)]
pub struct NetConfig {
    pub secret: [u8; 32],
    pub membership: NetMembershipConfig,
    pub listen: Vec<Multiaddr>,
    pub seeds: Vec<Multiaddr>,
    pub enable_igd: bool,
    pub diary: Diary,
    pub work_requests: Option<mpsc::Sender<IncomingWork>>,
    pub offer: AnnouncedOffer,
    pub(crate) igd_search_timeout: Duration,
    pub(crate) igd_lease_seconds: u32,
    pub(crate) unmap_timeout: Duration,
    pub(crate) igd_remap_cooldown: Duration,
    pub(crate) igd_retry_interval: Duration,
    pub(crate) probe_tick_interval: Duration,
    pub(crate) reach_recheck_interval: Duration,
    pub(crate) failed_recheck_interval: Duration,
    pub(crate) recheck_retry_delay: Duration,
    pub(crate) inconclusive_retry_delay: Duration,
    pub(crate) verifier_probe_timeout: Duration,
    pub(crate) probe_request_timeout: Duration,
    pub(crate) handshake_timeout: Duration,
    pub(crate) seed_retry_interval: Duration,
    pub(crate) ping_interval: Duration,
    pub(crate) idle_connection_timeout: Duration,
    pub(crate) work_request_timeout: Duration,
    pub(crate) target_open_lines: usize,
    pub(crate) line_renew_interval: Duration,
    pub(crate) line_expiry: Duration,
    pub(crate) line_maintain_interval: Duration,
    pub(crate) forward_timeout: Duration,
    pub(crate) max_inbox_messages: usize,
    pub(crate) max_inbox_per_sender: usize,
    pub(crate) max_callbacks_per_caller: usize,
    pub(crate) max_punches_per_caller: usize,
    pub(crate) max_target_punch_dials: usize,
    pub(crate) punch_timeout: Duration,
    pub(crate) max_probes_per_caller: usize,
    pub(crate) dial_cooldown: Duration,
    pub(crate) non_open_cooldown: Duration,
    pub(crate) auth_timeout: Duration,
    pub(crate) join_poll_interval: Duration,
    pub(crate) compare_interval: Duration,
    #[cfg(test)]
    pub(crate) shift_override: Option<Duration>,
    pub(crate) neighbours: usize,
    pub(crate) accepted_neighbours: usize,
    pub(crate) swap_interval: Duration,
    pub(crate) max_announcements: usize,
    #[cfg(test)]
    pub(crate) spoof_probe_ok: bool,
    #[cfg(test)]
    pub(crate) answer_numbers_out_of_order: bool,
    #[cfg(test)]
    pub(crate) hand_no_list: bool,
    #[cfg(test)]
    pub(crate) hand_no_list_for: Option<u64>,
    #[cfg(test)]
    pub(crate) hold_list_answers: bool,
    #[cfg(test)]
    pub(crate) delay_dialback_after_ok: bool,
    #[cfg(test)]
    pub(crate) dialback_on_existing: bool,
    #[cfg(test)]
    pub(crate) skip_auto_handshake: bool,
}

impl NetConfig {
    pub fn new(secret: [u8; 32], membership: NetMembershipConfig) -> NetConfig {
        NetConfig {
            secret,
            membership,
            listen: default_listen_addrs(),
            seeds: Vec::new(),
            enable_igd: true,
            diary: Diary::default(),
            work_requests: None,
            offer: AnnouncedOffer::default(),
            igd_search_timeout: DEFAULT_IGD_SEARCH_TIMEOUT,
            igd_lease_seconds: DEFAULT_IGD_LEASE_SECONDS,
            unmap_timeout: DEFAULT_UNMAP_TIMEOUT,
            igd_remap_cooldown: DEFAULT_IGD_REMAP_COOLDOWN,
            igd_retry_interval: DEFAULT_IGD_RETRY_INTERVAL,
            probe_tick_interval: DEFAULT_PROBE_TICK_INTERVAL,
            reach_recheck_interval: DEFAULT_REACH_RECHECK_INTERVAL,
            failed_recheck_interval: DEFAULT_FAILED_RECHECK_INTERVAL,
            recheck_retry_delay: DEFAULT_RECHECK_RETRY_DELAY,
            inconclusive_retry_delay: DEFAULT_INCONCLUSIVE_RETRY_DELAY,
            verifier_probe_timeout: DEFAULT_VERIFIER_PROBE_TIMEOUT,
            probe_request_timeout: DEFAULT_PROBE_REQUEST_TIMEOUT,
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            seed_retry_interval: DEFAULT_SEED_RETRY_INTERVAL,
            ping_interval: DEFAULT_PING_INTERVAL,
            idle_connection_timeout: DEFAULT_IDLE_CONNECTION_TIMEOUT,
            work_request_timeout: DEFAULT_WORK_REQUEST_TIMEOUT,
            target_open_lines: DEFAULT_TARGET_OPEN_LINES,
            line_renew_interval: DEFAULT_LINE_RENEW_INTERVAL,
            line_expiry: DEFAULT_LINE_EXPIRY,
            line_maintain_interval: DEFAULT_LINE_MAINTAIN_INTERVAL,
            forward_timeout: DEFAULT_FORWARD_TIMEOUT,
            max_inbox_messages: DEFAULT_MAX_INBOX_MESSAGES,
            max_inbox_per_sender: DEFAULT_MAX_INBOX_PER_SENDER,
            max_callbacks_per_caller: DEFAULT_MAX_CALLBACKS_PER_CALLER,
            max_punches_per_caller: DEFAULT_MAX_PUNCHES_PER_CALLER,
            max_target_punch_dials: DEFAULT_MAX_TARGET_PUNCH_DIALS,
            punch_timeout: DEFAULT_PUNCH_TIMEOUT,
            max_probes_per_caller: DEFAULT_MAX_PROBES_PER_CALLER,
            dial_cooldown: DEFAULT_DIAL_COOLDOWN,
            non_open_cooldown: DEFAULT_NON_OPEN_COOLDOWN,
            auth_timeout: AUTH_TIMEOUT,
            join_poll_interval: JOIN_POLL_INTERVAL,
            compare_interval: COMPARE_INTERVAL,
            #[cfg(test)]
            shift_override: None,
            neighbours: DEFAULT_NEIGHBOURS,
            accepted_neighbours: DEFAULT_ACCEPTED_NEIGHBOURS,
            swap_interval: DEFAULT_SWAP_INTERVAL,
            max_announcements: owc_membership::MAX_ANNOUNCEMENTS,
            #[cfg(test)]
            spoof_probe_ok: false,
            #[cfg(test)]
            answer_numbers_out_of_order: false,
            #[cfg(test)]
            hand_no_list: false,
            #[cfg(test)]
            hand_no_list_for: None,
            #[cfg(test)]
            hold_list_answers: false,
            #[cfg(test)]
            delay_dialback_after_ok: false,
            #[cfg(test)]
            dialback_on_existing: false,
            #[cfg(test)]
            skip_auto_handshake: false,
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

#[cfg(test)]
fn out_of_order_if_asked(config: &NetConfig, mut answer: StateResponse) -> StateResponse {
    if config.answer_numbers_out_of_order {
        answer.numbers.reverse();
    }
    answer
}

fn jittered_interval(base: Duration, rng: &mut StdRng) -> Duration {
    let max_jitter_ms = (base.as_millis() / 10) as u64;
    if max_jitter_ms == 0 {
        return base;
    }
    let extra = rng.random_range(0..=max_jitter_ms);
    base + Duration::from_millis(extra)
}

mod behaviour {
    #![allow(unreachable_code)]

    use libp2p::{identify, ping, request_response};

    use crate::auth::PassCodec;
    use crate::line::LineCodec;
    use crate::probe::ProbeBehaviour;
    use crate::state_proto::StateCodec;
    use crate::work::WorkCodec;

    #[derive(libp2p::swarm::NetworkBehaviour)]
    pub(super) struct Behaviour {
        pub(super) identify: identify::Behaviour,
        pub(super) ping: ping::Behaviour,
        pub(super) probe: ProbeBehaviour,
        pub(super) line: request_response::Behaviour<LineCodec>,
        pub(super) pass: request_response::Behaviour<PassCodec>,
        pub(super) state: request_response::Behaviour<StateCodec>,
        pub(super) work: request_response::Behaviour<WorkCodec>,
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
    DialFresh {
        peer_id: PeerId,
        addr: Multiaddr,
        reply: oneshot::Sender<Result<PeerId, String>>,
    },
    #[cfg(test)]
    ProbeCandidate {
        addr: Multiaddr,
        source: CandidateSource,
        reply: oneshot::Sender<Result<(), String>>,
    },
    #[cfg(test)]
    SendRawLine {
        via: Multiaddr,
        request: WireRequest,
        reply: oneshot::Sender<Result<WireResponse, String>>,
    },
    #[cfg(test)]
    SendRawProbe {
        via: Multiaddr,
        addr: String,
        nonce: [u8; 8],
        reply: oneshot::Sender<Result<ProbeWireResponse, String>>,
    },
    #[cfg(test)]
    IgdDebugState { reply: oneshot::Sender<(u64, bool)> },
    #[cfg(test)]
    TotalConnections { reply: oneshot::Sender<usize> },
    #[cfg(test)]
    RememberedReports {
        peer: PeerId,
        reply: oneshot::Sender<usize>,
    },
    #[cfg(test)]
    AnnouncementsHeard { reply: oneshot::Sender<usize> },
    #[cfg(test)]
    DisconnectPeer {
        peer: PeerId,
        reply: oneshot::Sender<()>,
    },
    #[cfg(test)]
    CloseAllListeners { reply: oneshot::Sender<()> },
    #[cfg(test)]
    ReportObserved {
        peer: PeerId,
        observed: Multiaddr,
        outbound: bool,
        reply: oneshot::Sender<(ObservationGeneration, bool)>,
    },
    #[cfg(test)]
    HoldRegisterResponses {
        hold: bool,
        reply: oneshot::Sender<()>,
    },
    #[cfg(test)]
    ReleaseHeldRegisterResponses { reply: oneshot::Sender<usize> },
    #[cfg(test)]
    ReleaseHeldListAnswers { reply: oneshot::Sender<usize> },
    #[cfg(test)]
    HeldListAnswers { reply: oneshot::Sender<usize> },
    #[cfg(test)]
    AskingSomethingOf {
        peer: PeerId,
        reply: oneshot::Sender<bool>,
    },
    FindLines {
        via: Multiaddr,
        target: [u8; 32],
        reply: oneshot::Sender<Result<LineLookup, String>>,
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
    RequestPunch {
        via: Multiaddr,
        target: [u8; 32],
        reply: oneshot::Sender<Result<(), ConnectError>>,
    },
    TakeMessages {
        reply: oneshot::Sender<Vec<SmallMessage>>,
    },
    NetworkRecord {
        reply: oneshot::Sender<Result<SignedNetworkRecord, String>>,
    },
    MemberList {
        reply: oneshot::Sender<Result<Vec<SignedMemberApproval>, String>>,
    },
    RemovedList {
        reply: oneshot::Sender<Result<Vec<SignedRemovedMember>, String>>,
    },
    AccessRequests {
        reply: oneshot::Sender<Result<Vec<SignedAccessRequest>, String>>,
    },
    ApproveMember {
        member_id: [u8; 32],
        approved_at: i64,
        reply: oneshot::Sender<Result<SignedMemberApproval, String>>,
    },
    RemoveMember {
        member_id: [u8; 32],
        removed_at: i64,
        reply: oneshot::Sender<Result<SignedRemovedMember, String>>,
    },
    ApplyRecordChange {
        change: RecordChange,
        reply: oneshot::Sender<Result<SignedNetworkRecord, String>>,
    },
    SyncState {
        reply: oneshot::Sender<Result<(), String>>,
    },
    ConnectedPeerMembers {
        reply: oneshot::Sender<Vec<([u8; 32], [u8; 32])>>,
    },
    SetOffer {
        offer: AnnouncedOffer,
        storage_used: u64,
    },
    LookUp {
        target: [u8; 32],
        reply: oneshot::Sender<LookedUp>,
    },
    DialPeer {
        target: [u8; 32],
        addrs: Vec<Multiaddr>,
        number: Option<u64>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    MayCall {
        via: Multiaddr,
        reply: oneshot::Sender<bool>,
    },
    WatchPlan {
        reply: oneshot::Sender<Option<reliable::WatchPlan>>,
    },
    AskThere {
        target: [u8; 32],
        reply: oneshot::Sender<reliable::There>,
    },
    PublishNote {
        shift: u64,
        list: [u8; 32],
        seen: Vec<owc_membership::Seen>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    ListView {
        shelf: String,
        reply: oneshot::Sender<Option<reliable::ListView>>,
    },
    RestartPeers {
        reply: oneshot::Sender<Result<Vec<[u8; 32]>, String>>,
    },
    SignRestart {
        answered: Vec<[u8; 32]>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    #[cfg(test)]
    SendRawLineUnauth {
        peer: PeerId,
        request: WireRequest,
        reply: oneshot::Sender<Result<WireResponse, String>>,
    },
    #[cfg(test)]
    SendRawState {
        peer: PeerId,
        request: Box<StateRequest>,
        reply: oneshot::Sender<Result<StateResponse, String>>,
    },
    AskWork {
        target: [u8; 32],
        message: WorkMessage,
        asker_waits: oneshot::Receiver<()>,
        reply: oneshot::Sender<Result<WorkMessage, WorkError>>,
    },
    #[cfg(test)]
    SendRawWork {
        peer: PeerId,
        frame: WorkRequestFrame,
        asker_waits: oneshot::Receiver<()>,
        reply: oneshot::Sender<Result<WorkMessage, WorkError>>,
    },
    Shutdown {
        reply: oneshot::Sender<Result<(), String>>,
    },
}

#[derive(Clone)]
pub struct NetClient {
    commands: mpsc::UnboundedSender<Command>,
    status: watch::Receiver<NetStatus>,
    diary: Diary,
}

impl NetClient {
    pub fn status(&self) -> NetStatus {
        self.status.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<NetStatus> {
        self.status.clone()
    }

    pub async fn find_lines(&self, via: Multiaddr, target: [u8; 32]) -> Result<LineLookup, String> {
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
        let started = Instant::now();
        let result = self.ask_callback(via.clone(), target).await;
        self.diary.write(diary::direct_try(
            "call_back",
            &target,
            &via,
            started.elapsed(),
            result.as_ref().err().cloned(),
        ));
        result
    }

    async fn ask_callback(&self, via: Multiaddr, target: [u8; 32]) -> Result<(), String> {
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

    pub async fn request_punch(
        &self,
        via: Multiaddr,
        target: [u8; 32],
    ) -> Result<(), ConnectError> {
        let started = Instant::now();
        let result = self.ask_punch(via.clone(), target).await;
        self.diary.write(diary::direct_try(
            "simultaneous_dial",
            &target,
            &via,
            started.elapsed(),
            result.as_ref().err().map(ToString::to_string),
        ));
        result
    }

    async fn ask_punch(&self, via: Multiaddr, target: [u8; 32]) -> Result<(), ConnectError> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::RequestPunch {
                via,
                target,
                reply: tx,
            })
            .map_err(|_| ConnectError::HolderUnavailable("network task is stopped".to_owned()))?;
        rx.await.map_err(|_| {
            ConnectError::HolderUnavailable(
                "network task stopped before simultaneous dial finished".to_owned(),
            )
        })?
    }

    pub async fn take_messages(&self) -> Result<Vec<SmallMessage>, String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::TakeMessages { reply: tx })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before reading inbox".to_owned())
    }

    pub async fn network_record(&self) -> Result<SignedNetworkRecord, String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::NetworkRecord { reply: tx })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before reading network record".to_owned())?
    }

    pub async fn member_list(&self) -> Result<Vec<SignedMemberApproval>, String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::MemberList { reply: tx })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before reading member list".to_owned())?
    }

    pub async fn removed_list(&self) -> Result<Vec<SignedRemovedMember>, String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::RemovedList { reply: tx })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before reading removed list".to_owned())?
    }

    pub async fn access_requests(&self) -> Result<Vec<SignedAccessRequest>, String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::AccessRequests { reply: tx })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before reading access requests".to_owned())?
    }

    pub async fn approve_member(
        &self,
        member_id: [u8; 32],
        approved_at: i64,
    ) -> Result<SignedMemberApproval, String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::ApproveMember {
                member_id,
                approved_at,
                reply: tx,
            })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before approving member".to_owned())?
    }

    pub async fn remove_member(
        &self,
        member_id: [u8; 32],
        removed_at: i64,
    ) -> Result<SignedRemovedMember, String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::RemoveMember {
                member_id,
                removed_at,
                reply: tx,
            })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before removing member".to_owned())?
    }

    pub async fn apply_record_change(
        &self,
        change: RecordChange,
    ) -> Result<SignedNetworkRecord, String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::ApplyRecordChange { change, reply: tx })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before updating network record".to_owned())?
    }

    pub async fn update_settings(
        &self,
        settings: NetworkSettings,
    ) -> Result<SignedNetworkRecord, String> {
        self.apply_record_change(RecordChange::Settings(settings))
            .await
    }

    pub async fn sync_state(&self) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::SyncState { reply: tx })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before state sync finished".to_owned())?
    }

    pub async fn ask_work(
        &self,
        target: [u8; 32],
        message: WorkMessage,
        limit: Duration,
    ) -> Result<WorkMessage, WorkError> {
        let started = Instant::now();
        if let Some(problem) = message.problem() {
            let result = Err(WorkError::Failed(problem));
            self.diary
                .write(diary::work_asked(&target, None, started.elapsed(), &result));
            return result;
        }
        let named = message.without_body();
        let asking = self.wait_for_work(|asker_waits, reply| Command::AskWork {
            target,
            message,
            asker_waits,
            reply,
        });
        let result = match timeout(limit, asking).await {
            Ok(result) => result,
            Err(_) => Err(WorkError::TimedOut),
        };
        self.diary.write(diary::work_asked(
            &target,
            Some(&named),
            started.elapsed(),
            &result,
        ));
        result
    }

    async fn wait_for_work(
        &self,
        command: impl FnOnce(oneshot::Receiver<()>, WorkReply) -> Command,
    ) -> Result<WorkMessage, WorkError> {
        let (_waiting, asker_waits) = oneshot::channel();
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(command(asker_waits, tx))
            .map_err(|_| WorkError::Failed("network task is stopped".to_owned()))?;
        rx.await.map_err(|_| {
            WorkError::Failed("network task stopped before the work was answered".to_owned())
        })?
    }

    pub fn set_offer(&self, offer: AnnouncedOffer, storage_used: u64) {
        let _ = self.commands.send(Command::SetOffer {
            offer,
            storage_used,
        });
    }

    pub async fn announced(&self, target: [u8; 32]) -> Result<Option<HowToReach>, String> {
        Ok(self.look_up(target).await?.how)
    }

    pub async fn announcement_number(&self, target: [u8; 32]) -> Result<Option<u64>, String> {
        Ok(self.look_up(target).await?.number)
    }

    pub(crate) async fn look_up(&self, target: [u8; 32]) -> Result<LookedUp, String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::LookUp { target, reply: tx })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before looking up the peer".to_owned())
    }

    pub async fn reach_peer(&self, target: [u8; 32]) -> Result<(), ConnectError> {
        let started = Instant::now();
        let result = self.reach_by_announcement(target).await;
        let line = Line::new("peer_reached").text("peer", format_peer_id(&target));
        self.diary.write(
            match &result {
                Ok(()) => line,
                Err(error) => line.text("problem", error),
            }
            .took(started.elapsed()),
        );
        result
    }

    pub(crate) async fn call_open(
        &self,
        target: [u8; 32],
        addrs: Vec<Multiaddr>,
        number: Option<u64>,
    ) -> Result<(), ConnectError> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::DialPeer {
                target,
                addrs,
                number,
                reply: tx,
            })
            .map_err(|_| ConnectError::HolderUnavailable("network task is stopped".to_owned()))?;
        match timeout(REACH_DIAL_TIMEOUT, rx).await {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(problem))) => Err(ConnectError::DirectFailed(problem)),
            Ok(Err(_)) => Err(ConnectError::HolderUnavailable(
                "network task stopped before the peer was reached".to_owned(),
            )),
            Err(_) => Err(ConnectError::DirectFailed(
                "the peer did not answer in time".to_owned(),
            )),
        }
    }

    async fn reach_by_announcement(&self, target: [u8; 32]) -> Result<(), ConnectError> {
        let looked = self
            .look_up(target)
            .await
            .map_err(ConnectError::HolderUnavailable)?;
        if looked.connected {
            return Ok(());
        }
        let how = looked.how.ok_or_else(|| {
            ConnectError::NotHeld("this peer holds no announcement of that peer".to_owned())
        })?;
        if how.reach == "open" {
            if looked.open_at.is_empty() {
                return Err(ConnectError::NotHeld(
                    "the announcement names no address this peer may call".to_owned(),
                ));
            }
            return self.call_open(target, looked.open_at, looked.number).await;
        }
        let mut last = if how.holders.is_empty() {
            ConnectError::NotHeld("the announcement names no open peer".to_owned())
        } else {
            ConnectError::NotHeld(
                "no open peer in the announcement is at an address this peer may call now"
                    .to_owned(),
            )
        };
        for via in looked.via {
            let (tx, rx) = oneshot::channel();
            self.commands
                .send(Command::MayCall {
                    via: via.clone(),
                    reply: tx,
                })
                .map_err(|_| {
                    ConnectError::HolderUnavailable("network task is stopped".to_owned())
                })?;
            if !rx.await.unwrap_or(false) {
                last = ConnectError::NotHeld(
                    "this peer called that open peer's address too often in the last minute"
                        .to_owned(),
                );
                continue;
            }
            let tried = if looked.open_here {
                self.request_callback(via, target)
                    .await
                    .map_err(ConnectError::HolderUnavailable)
            } else {
                self.request_punch(via, target).await
            };
            match tried {
                Ok(()) => return Ok(()),
                Err(error) => last = error,
            }
        }
        Err(last)
    }

    pub async fn connected_peer_members(&self) -> Result<Vec<([u8; 32], [u8; 32])>, String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::ConnectedPeerMembers { reply: tx })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before reading connected peers".to_owned())
    }
}

pub(crate) struct LookedUp {
    connected: bool,
    open_here: bool,
    how: Option<HowToReach>,
    pub(crate) open_at: Vec<Multiaddr>,
    via: Vec<Multiaddr>,
    pub(crate) number: Option<u64>,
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
    pub(crate) async fn dial_fresh(
        &self,
        peer_id: PeerId,
        addr: Multiaddr,
    ) -> Result<PeerId, String> {
        let (tx, rx) = oneshot::channel();
        self.client
            .commands
            .send(Command::DialFresh {
                peer_id,
                addr,
                reply: tx,
            })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before dial finished".to_owned())?
    }

    #[cfg(test)]
    pub(crate) async fn probe_candidate_with_source(
        &self,
        addr: Multiaddr,
        source: CandidateSource,
    ) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.client
            .commands
            .send(Command::ProbeCandidate {
                addr,
                source,
                reply: tx,
            })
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

    #[cfg(test)]
    pub(crate) async fn send_raw_probe(
        &self,
        via: Multiaddr,
        addr: String,
        nonce: [u8; 8],
    ) -> Result<ProbeWireResponse, String> {
        let (tx, rx) = oneshot::channel();
        self.client
            .commands
            .send(Command::SendRawProbe {
                via,
                addr,
                nonce,
                reply: tx,
            })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before raw probe finished".to_owned())?
    }

    #[cfg(test)]
    pub(crate) async fn igd_debug_state(&self) -> (u64, bool) {
        let (tx, rx) = oneshot::channel();
        self.client
            .commands
            .send(Command::IgdDebugState { reply: tx })
            .unwrap();
        rx.await.unwrap()
    }

    #[cfg(test)]
    pub(crate) async fn announcements_heard(&self) -> usize {
        let (tx, rx) = oneshot::channel();
        self.client
            .commands
            .send(Command::AnnouncementsHeard { reply: tx })
            .unwrap();
        rx.await.unwrap()
    }

    #[cfg(test)]
    pub(crate) async fn total_connections(&self) -> usize {
        let (tx, rx) = oneshot::channel();
        self.client
            .commands
            .send(Command::TotalConnections { reply: tx })
            .unwrap();
        rx.await.unwrap()
    }

    #[cfg(test)]
    pub(crate) async fn remembered_reports(&self, peer: PeerId) -> usize {
        let (tx, rx) = oneshot::channel();
        self.client
            .commands
            .send(Command::RememberedReports { peer, reply: tx })
            .unwrap();
        rx.await.unwrap()
    }

    #[cfg(test)]
    pub(crate) async fn disconnect_peer(&self, peer: PeerId) {
        let (tx, rx) = oneshot::channel();
        let _ = self
            .client
            .commands
            .send(Command::DisconnectPeer { peer, reply: tx });
        let _ = rx.await;
    }

    #[cfg(test)]
    pub(crate) async fn report_observed(
        &self,
        peer: PeerId,
        observed: Multiaddr,
    ) -> (ObservationGeneration, bool) {
        let (tx, rx) = oneshot::channel();
        let _ = self.client.commands.send(Command::ReportObserved {
            peer,
            observed,
            outbound: false,
            reply: tx,
        });
        rx.await.unwrap()
    }

    #[cfg(test)]
    pub(crate) async fn report_observed_outbound(&self, peer: PeerId, observed: Multiaddr) {
        let (tx, rx) = oneshot::channel();
        let _ = self.client.commands.send(Command::ReportObserved {
            peer,
            observed,
            outbound: true,
            reply: tx,
        });
        rx.await.unwrap();
    }

    #[cfg(test)]
    pub(crate) async fn close_all_listeners(&self) {
        let (tx, rx) = oneshot::channel();
        let _ = self
            .client
            .commands
            .send(Command::CloseAllListeners { reply: tx });
        let _ = rx.await;
    }

    #[cfg(test)]
    pub(crate) async fn hold_register_responses(&self, hold: bool) {
        let (tx, rx) = oneshot::channel();
        let _ = self
            .client
            .commands
            .send(Command::HoldRegisterResponses { hold, reply: tx });
        let _ = rx.await;
    }

    #[cfg(test)]
    pub(crate) async fn release_held_list_answers(&self) -> usize {
        let (tx, rx) = oneshot::channel();
        let _ = self
            .client
            .commands
            .send(Command::ReleaseHeldListAnswers { reply: tx });
        rx.await.unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) async fn held_list_answers(&self) -> usize {
        let (tx, rx) = oneshot::channel();
        let _ = self
            .client
            .commands
            .send(Command::HeldListAnswers { reply: tx });
        rx.await.unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) async fn asking_something_of(&self, peer: PeerId) -> bool {
        let (tx, rx) = oneshot::channel();
        let _ = self
            .client
            .commands
            .send(Command::AskingSomethingOf { peer, reply: tx });
        rx.await.unwrap_or(true)
    }

    #[cfg(test)]
    pub(crate) async fn release_held_register_responses(&self) -> usize {
        let (tx, rx) = oneshot::channel();
        let _ = self
            .client
            .commands
            .send(Command::ReleaseHeldRegisterResponses { reply: tx });
        rx.await.unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) async fn send_raw_line_unauth(
        &self,
        peer: PeerId,
        request: WireRequest,
    ) -> Result<WireResponse, String> {
        let (tx, rx) = oneshot::channel();
        self.client
            .commands
            .send(Command::SendRawLineUnauth {
                peer,
                request,
                reply: tx,
            })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before raw unauth line finished".to_owned())?
    }

    #[cfg(test)]
    pub(crate) async fn send_raw_state(
        &self,
        peer: PeerId,
        request: StateRequest,
    ) -> Result<StateResponse, String> {
        let (tx, rx) = oneshot::channel();
        self.client
            .commands
            .send(Command::SendRawState {
                peer,
                request: Box::new(request),
                reply: tx,
            })
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before raw state request finished".to_owned())?
    }

    #[cfg(test)]
    pub(crate) async fn send_raw_work(
        &self,
        peer: PeerId,
        frame: WorkRequestFrame,
    ) -> Result<WorkMessage, WorkError> {
        self.client
            .wait_for_work(|asker_waits, reply| Command::SendRawWork {
                peer,
                frame,
                asker_waits,
                reply,
            })
            .await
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
    let opened = open_announcement_log(&config).await;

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
    let probe = ProbeBehaviour::new();
    let line = request_response::Behaviour::with_codec(
        LineCodec,
        [(LINE_PROTOCOL, ProtocolSupport::Full)],
        request_response::Config::default()
            .with_request_timeout(LINE_REQUEST_TIMEOUT)
            .with_max_concurrent_streams(MAX_CONCURRENT_LINE_STREAMS),
    );
    let pass = request_response::Behaviour::with_codec(
        PassCodec,
        [(PASS_PROTOCOL, ProtocolSupport::Full)],
        request_response::Config::default()
            .with_request_timeout(PASS_REQUEST_TIMEOUT)
            .with_max_concurrent_streams(MAX_CONCURRENT_PASS_STREAMS),
    );
    let state_behaviour = request_response::Behaviour::with_codec(
        StateCodec,
        [(STATE_PROTOCOL, ProtocolSupport::Full)],
        request_response::Config::default()
            .with_request_timeout(STATE_REQUEST_TIMEOUT)
            .with_max_concurrent_streams(MAX_CONCURRENT_STATE_STREAMS),
    );
    let work = request_response::Behaviour::with_codec(
        WorkCodec::default(),
        [(WORK_PROTOCOL, ProtocolSupport::Full)],
        request_response::Config::default()
            .with_request_timeout(config.work_request_timeout)
            .with_max_concurrent_streams(MAX_CONCURRENT_WORK_STREAMS),
    );
    let behaviour = Behaviour {
        identify,
        ping,
        probe,
        line,
        pass,
        state: state_behaviour,
        work,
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
    let mut listeners_by_family: BTreeMap<IpFamily, HashSet<ListenerId>> = BTreeMap::new();
    let mut listener_addrs_by_id: HashMap<ListenerId, HashSet<Multiaddr>> = HashMap::new();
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
                        listen_addrs.push(address.clone());
                    }
                    if let Some(ip) = multiaddr_ip(&address) {
                        listeners_by_family
                            .entry(IpFamily::of(ip))
                            .or_default()
                            .insert(listener_id);
                    }
                    listener_addrs_by_id
                        .entry(listener_id)
                        .or_default()
                        .insert(address);
                }
                SwarmEvent::ListenerError { listener_id, .. }
                | SwarmEvent::ListenerClosed { listener_id, .. } => {
                    expected_listeners.remove(&listener_id);
                    listener_addrs_by_id.remove(&listener_id);
                    for set in listeners_by_family.values_mut() {
                        set.remove(&listener_id);
                    }
                }
                _ => {}
            }
        }
    })
    .await;

    if listen_addrs.is_empty() {
        return Err("failed to bind any QUIC listen socket".to_owned());
    }

    let initial_role = if config
        .membership
        .state
        .is_removed(&config.membership.member_key.public())
    {
        MemberRole::Removed
    } else if config.membership.pass.is_none() {
        MemberRole::Pending
    } else {
        let r = config
            .membership
            .state
            .role_of(&config.membership.member_key.public());
        if r == MemberRole::Pending {
            MemberRole::Member
        } else {
            r
        }
    };
    let initial_status = NetStatus {
        reach: Reach::Unknown,
        family_reach: FamilyReachStatus {
            v4: Reach::Unknown,
            v6: Reach::Unknown,
        },
        connected_peers: 0,
        listen_addresses: listen_addrs.iter().map(ToString::to_string).collect(),
        external_addresses: Vec::new(),
        mapped_port: None,
        port_map: PortMapState::NotAttempted,
        open_lines: Vec::new(),
        held_lines: 0,
        member_id: format_id(&config.membership.member_key.public()),
        network_id: format_id(&config.membership.state.network_id()),
        role: initial_role.as_str().to_owned(),
        network_record_version: config.membership.state.latest_version(),
        peer_members: Vec::new(),
        neighbours: Vec::new(),
        announcements: 0,
        announcements_fingerprint: String::new(),
    };
    let (status_tx, status_rx) = watch::channel(initial_status);
    let (commands_tx, commands_rx) = mpsc::unbounded_channel();
    let diary = config.diary.clone();

    let task = tokio::spawn(run_loop(
        swarm,
        local_owc_id,
        config,
        policy,
        listen_addrs,
        listeners_by_family,
        listener_addrs_by_id,
        status_tx,
        commands_rx,
        opened,
    ));

    let client = NetClient {
        commands: commands_tx,
        status: status_rx,
        diary,
    };
    tokio::spawn(watching::run(client.clone()));
    Ok(NetHandle {
        client,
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
    connection_id: ConnectionId,
    last_renewed: Instant,
    announced_holders: Vec<LineHolder>,
    reach: Reach,
}

enum ForwardKind {
    Deliver,
    Callback,
    Punch { target_addr: String },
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
    LineClosed,
    FindLines {
        reply: oneshot::Sender<Result<LineLookup, String>>,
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
    RequestPunch {
        target: PeerId,
        attempt_id: u64,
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

#[cfg(test)]
struct PendingRawProbeDial {
    addr: String,
    nonce: [u8; 8],
    reply: oneshot::Sender<Result<ProbeWireResponse, String>>,
    deadline: Instant,
}

struct PendingCallbackWait {
    reply: oneshot::Sender<Result<(), String>>,
    deadline: Instant,
}

struct PendingPunchWait {
    reply: oneshot::Sender<Result<(), ConnectError>>,
    deadline: Instant,
}

struct PendingPunch {
    attempt_id: u64,
    via: Multiaddr,
    connection_id: Option<ConnectionId>,
    waiters: Vec<PendingPunchWait>,
}

#[derive(Clone, Debug)]
struct OutboundConnInfo {
    peer_id: PeerId,
    remote_ip: IpAddr,
    family: IpFamily,
    connected_at: Instant,
}

#[derive(Clone, Debug)]
struct ProbeConnInfo {
    peer_id: PeerId,
    family: IpFamily,
    is_outbound: bool,
}

struct PendingProbe {
    verifier: PeerId,
    request_conn: ConnectionId,
    op_id: u64,
    nonce: [u8; 8],
    started_at: Instant,
    deadline: Instant,
    generation: u64,
    dialback_received: bool,
    request_ok: bool,
}

struct ActiveVerifierProbe {
    peer_id: PeerId,
    responder: Option<oneshot::Sender<ProbeWireResponse>>,
}

struct LoopState {
    local_owc_id: [u8; 32],
    rng: StdRng,
    listen_addrs: Vec<Multiaddr>,
    listeners_by_family: BTreeMap<IpFamily, HashSet<ListenerId>>,
    listener_addrs_by_id: HashMap<ListenerId, HashSet<Multiaddr>>,
    candidates: CandidateTable,
    non_public_observed: HashSet<IpFamily>,
    observation: BTreeMap<IpFamily, ObservationGeneration>,
    last_observed_ip_by_peer: HashMap<(IpFamily, PeerId), IpAddr>,
    address_heard_at: HashMap<PeerId, Instant>,
    last_wan_change_at: HashMap<IpFamily, Instant>,
    outbound_connections: HashMap<ConnectionId, OutboundConnInfo>,
    inbound_established_at: HashMap<ConnectionId, Instant>,
    observer_reports: BTreeMap<ConnectionId, ObserverReport>,
    probe_capable_conns: BTreeMap<ConnectionId, ProbeConnInfo>,
    pending_probes: HashMap<Multiaddr, PendingProbe>,
    active_verifier_probes: HashMap<ConnectionId, ActiveVerifierProbe>,
    caller_probe_rates: HashMap<PeerId, RateWindow>,
    global_probe_rate: RateWindow,
    port_map: PortMapState,
    igd_mapped_port: Option<u16>,
    igd_done: bool,
    connection_remote_ips: HashMap<ConnectionId, IpAddr>,
    connection_remote_addrs: HashMap<ConnectionId, SocketAddr>,
    connections_in_diary: HashMap<ConnectionId, Multiaddr>,
    peer_addrs: HashMap<PeerId, HashMap<ConnectionId, Multiaddr>>,
    open_peer_candidates: Vec<Multiaddr>,
    in_flight_line_dials: HashMap<ConnectionId, Multiaddr>,
    dial_cooldown: HashMap<Multiaddr, Instant>,
    register_cooldown: HashMap<PeerId, Instant>,
    non_open_until: HashMap<PeerId, Instant>,
    dirty_registrations: HashSet<PeerId>,
    active_lines: BTreeMap<PeerId, ActiveLine>,
    held_lines: HashMap<PeerId, HeldLine>,
    pending_forwards: HashMap<OutboundRequestId, PendingForward>,
    pending_outbound: HashMap<OutboundRequestId, OutboundOp>,
    pending_via_ops: HashMap<ConnectionId, PendingViaOp>,
    pending_callbacks: HashMap<PeerId, Vec<PendingCallbackWait>>,
    pending_punches: HashMap<PeerId, PendingPunch>,
    next_punch_attempt: u64,
    in_flight_listener_punches: HashMap<ConnectionId, (PeerId, Multiaddr)>,
    caller_callback_rates: HashMap<PeerId, RateWindow>,
    global_callback_rate: RateWindow,
    target_callback_rate: RateWindow,
    caller_punch_rates: HashMap<PeerId, RateWindow>,
    global_punch_rate: RateWindow,
    target_punch_rate: RateWindow,
    inbox: VecDeque<SmallMessage>,
    line_fallback_at: Instant,
    pending_dials: HashMap<ConnectionId, oneshot::Sender<Result<PeerId, String>>>,
    #[cfg(test)]
    pending_raw_probe_dials: HashMap<ConnectionId, PendingRawProbeDial>,
    #[cfg(test)]
    pending_raw_probe_ops: HashMap<u64, oneshot::Sender<Result<ProbeWireResponse, String>>>,
    #[cfg(test)]
    pending_raw_state_ops:
        HashMap<OutboundRequestId, oneshot::Sender<Result<StateResponse, String>>>,
    #[cfg(test)]
    hold_register_responses: bool,
    #[cfg(test)]
    announcements_heard: usize,
    #[cfg(test)]
    held_register_responses: Vec<(ResponseChannel<WireResponse>, WireResponse)>,
    #[cfg(test)]
    held_list_answers: Vec<(ResponseChannel<StateResponse>, StateResponse)>,
    membership: MembershipRuntime,
    work: work::WorkDesk,
    neighbours: neighbours::Neighbours,
    herald: announce::Herald,
    reliable: reliable::Keeper,
    peer_dials: HashMap<PeerId, Vec<oneshot::Sender<Result<(), String>>>>,
    family_reach: FamilyReachStatus,
    reach: Reach,
}

impl LoopState {
    fn observation(&self, family: IpFamily) -> ObservationGeneration {
        self.observation[&family]
    }

    fn start_observation(&mut self, family: IpFamily, now: Instant) {
        self.observation
            .insert(family, ObservationGeneration::new(now));
    }

    fn listener_count(&self, family: IpFamily) -> usize {
        self.listeners_by_family
            .get(&family)
            .map_or(0, HashSet::len)
    }

    fn has_normal_connection(&self, peer: &PeerId) -> bool {
        self.peer_addrs.contains_key(peer)
    }

    fn has_pending_probe_with(&self, verifier: PeerId) -> bool {
        self.pending_probes
            .values()
            .any(|probe| probe.verifier == verifier)
    }

    fn cancel_pending_probes_for_family(&mut self, family: IpFamily) {
        self.pending_probes.retain(|addr, _| {
            self.candidates
                .get(addr)
                .is_some_and(|entry| entry.family != family)
        });
    }

    fn verified_external_strings(&self) -> Vec<String> {
        self.candidates
            .verified_addrs()
            .into_iter()
            .map(|addr| addr.to_string())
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

    fn snapshot(&self) -> NetStatus {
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
        let mut peer_members: Vec<(String, String)> = self
            .membership
            .authenticated_peers
            .values()
            .map(|auth| {
                (
                    format_peer_id(&auth.owc_peer_id),
                    format_id(&auth.member_id),
                )
            })
            .collect();
        peer_members.sort();
        NetStatus {
            reach: self.reach,
            family_reach: self.family_reach.clone(),
            connected_peers: self.peer_addrs.len() as u32,
            listen_addresses,
            external_addresses,
            mapped_port: self.igd_mapped_port,
            port_map: self.port_map.clone(),
            open_lines,
            held_lines: self.held_lines.len() as u32,
            member_id: format_id(&self.membership.local_member_id()),
            network_id: format_id(&self.membership.state.network_id()),
            role: self.membership.local_role().as_str().to_owned(),
            network_record_version: self.membership.state.latest_version(),
            peer_members,
            neighbours: self.neighbours().iter().map(diary::peer_text).collect(),
            announcements: self.membership.announcements.len() as u32,
            announcements_fingerprint: format_id(&self.membership.announcements.fingerprint()),
        }
    }

    fn summary(&self) -> StateSummary {
        let mut summary = self.membership.summary();
        self.reliable.fill(&mut summary);
        summary
    }

    fn emit_status(&self, status_tx: &watch::Sender<NetStatus>) {
        let _ = status_tx.send(self.snapshot());
    }

    fn compute_family_reach(&self, family: IpFamily) -> Reach {
        if self.candidates.has_verified_for_family(family) {
            return Reach::Open;
        }
        let igd_pending = family == IpFamily::V4 && !self.igd_done;
        if igd_pending || self.candidates.has_untested_non_observed_for_family(family) {
            return Reach::Unknown;
        }
        if self.candidates.has_failed_for_family(family)
            || self.non_public_observed.contains(&family)
        {
            return classify_family_nat(
                &self.observer_reports,
                family,
                &self.observation(family),
                self.listener_count(family),
            )
            .unwrap_or(Reach::Closed);
        }
        Reach::Unknown
    }

    fn recompute_reach(
        &mut self,
        swarm: &mut Swarm<Behaviour>,
        config: &NetConfig,
        status_tx: &watch::Sender<NetStatus>,
        now: Instant,
    ) {
        let prev_reach = self.reach;
        self.family_reach = FamilyReachStatus {
            v4: self.compute_family_reach(IpFamily::V4),
            v6: self.compute_family_reach(IpFamily::V6),
        };
        self.reach = self.family_reach.overall();

        if self.reach == Reach::Open {
            let drained: Vec<PeerId> = self.active_lines.keys().copied().collect();
            self.active_lines.clear();
            self.dirty_registrations.clear();
            for holder in drained {
                if self.has_normal_connection(&holder) {
                    let id = swarm
                        .behaviour_mut()
                        .line
                        .send_request(&holder, WireRequest::unregister_line());
                    self.pending_outbound.insert(id, OutboundOp::Unregister);
                }
            }
        } else if prev_reach == Reach::Open {
            let children: Vec<PeerId> = self.held_lines.drain().map(|(peer, _)| peer).collect();
            for child in children {
                if self.has_normal_connection(&child) {
                    let id = swarm
                        .behaviour_mut()
                        .line
                        .send_request(&child, WireRequest::line_closed());
                    self.pending_outbound.insert(id, OutboundOp::LineClosed);
                }
            }
        }

        if self.reach != prev_reach && self.reach != Reach::Open && !self.active_lines.is_empty() {
            let holders: Vec<PeerId> = self.active_lines.keys().copied().collect();
            for holder in holders {
                if self.has_normal_connection(&holder) {
                    send_register_line(swarm, self, holder);
                }
            }
        }

        maintain_open_lines(swarm, self, config, now);
        self.emit_status(status_tx);
    }

    fn wants_open_lines(&self, now: Instant, config: &NetConfig) -> bool {
        if self.membership.self_removed
            || self.membership.pass.is_none()
            || config.target_open_lines == 0
            || (self.open_peer_candidates.is_empty() && !self.neighbours.has_pickable())
            || self.reach == Reach::Open
        {
            return false;
        }
        if self.reach.is_not_open() {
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

    fn connected_peer_for_addr(&self, addr: &Multiaddr) -> Option<PeerId> {
        if let Some(peer) = embedded_p2p(addr) {
            return self.has_normal_connection(&peer).then_some(peer);
        }
        let target = strip_p2p(addr);
        self.peer_addrs
            .iter()
            .find_map(|(peer, addrs)| addrs.values().any(|seen| *seen == target).then_some(*peer))
    }

    #[cfg(test)]
    fn normal_connection_for_addr(&self, addr: &Multiaddr) -> Option<(PeerId, ConnectionId)> {
        if let Some(peer) = embedded_p2p(addr) {
            return self
                .peer_addrs
                .get(&peer)
                .and_then(|conns| conns.keys().next().copied().map(|cid| (peer, cid)));
        }
        let target = strip_p2p(addr);
        self.peer_addrs.iter().find_map(|(peer, addrs)| {
            addrs
                .iter()
                .find_map(|(&cid, seen)| (*seen == target).then_some((*peer, cid)))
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

    fn has_single_listener_for_family(&self, is_ipv4: bool) -> bool {
        let family = if is_ipv4 { IpFamily::V4 } else { IpFamily::V6 };
        self.listener_count(family) == 1
    }

    fn select_target_remote_addr<P: DialPolicy>(
        &self,
        target: PeerId,
        preferred: ConnectionId,
        want_ipv4: bool,
        policy: &P,
    ) -> Option<SocketAddr> {
        if let Some(&addr) = self.connection_remote_addrs.get(&preferred)
            && addr.port() != 0
            && addr.is_ipv4() == want_ipv4
            && policy.allows(addr.ip())
        {
            return Some(addr);
        }
        let conns = self.peer_addrs.get(&target)?;
        for conn_id in conns.keys() {
            if let Some(&addr) = self.connection_remote_addrs.get(conn_id)
                && addr.port() != 0
                && addr.is_ipv4() == want_ipv4
                && policy.allows(addr.ip())
            {
                return Some(addr);
            }
        }
        None
    }
}

fn dial_addrs_list(swarm: &mut Swarm<Behaviour>, addrs: &[Multiaddr]) {
    for addr in addrs {
        let opts = match embedded_p2p(addr) {
            Some(peer) => DialOpts::peer_id(peer)
                .addresses(vec![strip_p2p(addr)])
                .build(),
            None => DialOpts::unknown_peer_id().address(addr.clone()).build(),
        };
        let _ = swarm.dial(opts);
    }
}

fn pick_observer_conn(
    swarm: &Swarm<Behaviour>,
    state: &LoopState,
    family: IpFamily,
    last_verifier: Option<PeerId>,
    kept_only: bool,
) -> Option<(PeerId, ConnectionId)> {
    let kept = state.neighbours();
    let mut matching: Vec<(ConnectionId, &ProbeConnInfo)> = state
        .probe_capable_conns
        .iter()
        .filter(|(cid, info)| {
            info.family == family && !swarm.behaviour().probe.is_probe_connection(cid)
        })
        .map(|(&cid, info)| (cid, info))
        .collect();
    if kept_only {
        matching.retain(|(_, info)| kept.contains(&info.peer_id));
    }
    matching.sort_by_key(|(cid, info)| {
        let same_as_last = last_verifier == Some(info.peer_id);
        (same_as_last, !info.is_outbound, *cid)
    });
    matching.first().map(|&(cid, info)| (info.peer_id, cid))
}

fn start_due_probes(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    now: Instant,
) {
    if state.pending_probes.len() >= MAX_CONCURRENT_OUTBOUND_PROBES {
        return;
    }
    let in_flight: HashSet<Multiaddr> = state.pending_probes.keys().cloned().collect();
    let due = state.candidates.due_candidates(now, &in_flight);
    for entry in due {
        if state.pending_probes.len() >= MAX_CONCURRENT_OUTBOUND_PROBES {
            break;
        }
        let kept_only = entry.status != CandidateStatus::Untested;
        let Some((verifier, conn_id)) =
            pick_observer_conn(swarm, state, entry.family, entry.last_verifier, kept_only)
        else {
            continue;
        };
        let mut nonce = [0u8; 8];
        state.rng.fill(&mut nonce);
        let op_id = swarm.behaviour_mut().probe.send_probe(
            verifier,
            conn_id,
            entry.addr.to_string(),
            nonce,
        );
        if let Some(slot) = state.candidates.get_mut(&entry.addr) {
            slot.last_verifier = Some(verifier);
        }
        state.pending_probes.insert(
            entry.addr,
            PendingProbe {
                verifier,
                request_conn: conn_id,
                op_id,
                nonce,
                started_at: now,
                deadline: now + config.probe_request_timeout,
                generation: entry.generation,
                dialback_received: false,
                request_ok: false,
            },
        );
    }
}

fn complete_probe_success(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    status_tx: &watch::Sender<NetStatus>,
    candidate: Multiaddr,
    now: Instant,
) {
    let next_at = now + jittered_interval(config.reach_recheck_interval, &mut state.rng);
    let Some(entry) = state.candidates.get_mut(&candidate) else {
        return;
    };
    entry.consecutive_failures = 0;
    entry.status = CandidateStatus::Verified;
    entry.next_probe_at = next_at;
    swarm.add_external_address(candidate);
    state.recompute_reach(swarm, config, status_tx, now);
}

fn complete_probe_unreachable(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    igd: &mut IgdSlot,
    status_tx: &watch::Sender<NetStatus>,
    candidate: Multiaddr,
    now: Instant,
) {
    let Some((status, failures, source)) = state
        .candidates
        .get(&candidate)
        .map(|entry| (entry.status, entry.consecutive_failures, entry.source))
    else {
        return;
    };
    let next_failures = failures.saturating_add(1);
    match status {
        CandidateStatus::Verified => {
            if next_failures < 2 {
                if let Some(entry) = state.candidates.get_mut(&candidate) {
                    entry.consecutive_failures = next_failures;
                    entry.next_probe_at = now + config.recheck_retry_delay;
                }
            } else {
                let new_gen = state.candidates.alloc_generation();
                if let Some(entry) = state.candidates.get_mut(&candidate) {
                    entry.consecutive_failures = next_failures;
                    entry.status = CandidateStatus::Failed;
                    entry.generation = new_gen;
                    entry.next_probe_at = now + config.failed_recheck_interval;
                }
                swarm.remove_external_address(&candidate);
                if source == CandidateSource::Igd && config.enable_igd {
                    igd.request_remap(now, config.igd_remap_cooldown);
                }
                state.recompute_reach(swarm, config, status_tx, now);
            }
        }
        CandidateStatus::Untested => {
            if let Some(entry) = state.candidates.get_mut(&candidate) {
                entry.consecutive_failures = next_failures;
                entry.status = CandidateStatus::Failed;
                entry.next_probe_at = now + config.failed_recheck_interval;
            }
            state.recompute_reach(swarm, config, status_tx, now);
        }
        CandidateStatus::Failed => {
            if let Some(entry) = state.candidates.get_mut(&candidate) {
                entry.consecutive_failures = next_failures;
                entry.next_probe_at = now + config.failed_recheck_interval;
            }
        }
    }
}

fn complete_probe_inconclusive(
    state: &mut LoopState,
    config: &NetConfig,
    candidate: &Multiaddr,
    now: Instant,
) {
    if let Some(entry) = state.candidates.get_mut(candidate) {
        entry.next_probe_at = now + config.inconclusive_retry_delay;
    }
}

fn send_register_line(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, peer: PeerId) {
    if state.is_registering(&peer) {
        state.dirty_registrations.insert(peer);
        return;
    }
    state.dirty_registrations.remove(&peer);
    let request = WireRequest::register_line(state.announced_holders(), state.reach);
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
        if state.has_normal_connection(&holder) {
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

    let connected: Vec<PeerId> = state.peer_addrs.keys().copied().collect();
    for peer in connected {
        if state.active_lines.len() + state.pending_registration_count() >= target {
            break;
        }
        if state.active_lines.contains_key(&peer) || state.is_registering(&peer) {
            continue;
        }
        if state
            .non_open_until
            .get(&peer)
            .is_some_and(|&until| now < until)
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
    let candidates = state.line_candidates();
    for candidate in candidates {
        if needed == 0 {
            break;
        }
        let normalized = strip_p2p(&candidate);
        if state.connected_peer_for_addr(&candidate).is_some() {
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
        if !state.may_dial_announced(&candidate, now) {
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
            if let Some(peer) = embedded_p2p(&candidate) {
                neighbours::calling(state, peer);
            }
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
    if let Some(peer) = state.connected_peer_for_addr(&via) {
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
        Err(error) => fail_outbound_op(&mut state.pending_punches, op, error.to_string()),
    }
}

fn resolve_pending_punch(
    pending_punches: &mut HashMap<PeerId, PendingPunch>,
    target: &PeerId,
    result: Result<(), ConnectError>,
) {
    if let Some(entry) = pending_punches.remove(target) {
        for waiter in entry.waiters {
            let _ = waiter.reply.send(result.clone());
        }
    }
}

fn resolve_pending_punch_attempt(
    pending_punches: &mut HashMap<PeerId, PendingPunch>,
    target: &PeerId,
    attempt_id: u64,
    result: Result<(), ConnectError>,
) {
    if pending_punches
        .get(target)
        .is_some_and(|entry| entry.attempt_id == attempt_id)
    {
        resolve_pending_punch(pending_punches, target, result);
    }
}

fn find_pending_punch_by_conn(
    pending_punches: &HashMap<PeerId, PendingPunch>,
    connection_id: ConnectionId,
) -> Option<PeerId> {
    pending_punches
        .iter()
        .find_map(|(&peer, entry)| (entry.connection_id == Some(connection_id)).then_some(peer))
}

fn connect_error_from_wire(response: &WireResponse, fallback: &str) -> ConnectError {
    let message = fail_response(response, fallback);
    if response.kind != RESP_ERROR {
        return ConnectError::HolderUnavailable(message);
    }
    match response.error_code {
        Some(ERR_NOT_HELD) => ConnectError::NotHeld(message),
        Some(ERR_OVERLOADED) => ConnectError::Overloaded(message),
        Some(ERR_CANNOT_PUNCH) => ConnectError::CannotPunch(message),
        Some(ERR_UNAUTHORIZED) => ConnectError::Unauthorized(message),
        Some(ERR_INVALID | ERR_TOO_LARGE) => ConnectError::Invalid(message),
        _ => ConnectError::HolderUnavailable(message),
    }
}

fn fail_outbound_op(
    pending_punches: &mut HashMap<PeerId, PendingPunch>,
    op: OutboundOp,
    message: String,
) {
    match op {
        OutboundOp::Register { .. } | OutboundOp::Unregister | OutboundOp::LineClosed => {}
        OutboundOp::FindLines { reply } => {
            let _ = reply.send(Err(message));
        }
        OutboundOp::Deliver { reply }
        | OutboundOp::DirectMessage { reply }
        | OutboundOp::RequestCallback { reply, .. } => {
            let _ = reply.send(Err(message));
        }
        OutboundOp::RequestPunch { target, attempt_id } => {
            resolve_pending_punch_attempt(
                pending_punches,
                &target,
                attempt_id,
                Err(ConnectError::HolderUnavailable(message)),
            );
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

    let expired_probes: Vec<Multiaddr> = state
        .pending_probes
        .iter()
        .filter(|(_, probe)| now >= probe.deadline)
        .map(|(addr, _)| addr.clone())
        .collect();
    for addr in expired_probes {
        if state.pending_probes.remove(&addr).is_some() {
            complete_probe_inconclusive(state, config, &addr, now);
        }
    }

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
            fail_outbound_op(
                &mut state.pending_punches,
                entry.op,
                "connecting to open peer timed out".to_owned(),
            );
        }
    }

    #[cfg(test)]
    {
        let expired_raw: Vec<ConnectionId> = state
            .pending_raw_probe_dials
            .iter()
            .filter(|(_, entry)| now >= entry.deadline)
            .map(|(&id, _)| id)
            .collect();
        for id in expired_raw {
            if let Some(entry) = state.pending_raw_probe_dials.remove(&id) {
                let _ = entry
                    .reply
                    .send(Err("connecting for probe timed out".to_owned()));
            }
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

    for entry in state.pending_punches.values_mut() {
        let dial_started = entry.connection_id.is_some();
        let mut remaining = Vec::new();
        for waiter in entry.waiters.drain(..) {
            if now >= waiter.deadline {
                let error = if dial_started {
                    ConnectError::DirectFailed("simultaneous dial timed out".to_owned())
                } else {
                    ConnectError::HolderUnavailable(
                        "simultaneous dial coordination timed out".to_owned(),
                    )
                };
                let _ = waiter.reply.send(Err(error));
            } else {
                remaining.push(waiter);
            }
        }
        entry.waiters = remaining;
    }
    state
        .pending_punches
        .retain(|_, entry| !entry.waiters.is_empty());

    state.dial_cooldown.retain(|_, &mut until| now < until);
    state.register_cooldown.retain(|_, &mut until| now < until);
    state.non_open_until.retain(|_, &mut until| now < until);
    state
        .caller_callback_rates
        .retain(|_, window| !window.is_empty(now));
    state
        .caller_punch_rates
        .retain(|_, window| !window.is_empty(now));
    state
        .caller_probe_rates
        .retain(|_, window| !window.is_empty(now));
    state
        .membership
        .join_ip_rates
        .retain(|_, window| !window.is_empty(now));
    state
        .membership
        .state_peer_rates
        .retain(|_, window| !window.is_empty(now));

    let expired_auth: Vec<PeerId> = state
        .membership
        .pending_auth
        .iter()
        .filter(|(_, entry)| now >= entry.deadline)
        .map(|(&peer, _)| peer)
        .collect();
    for peer in expired_auth {
        fail_peer_auth(
            swarm,
            state,
            peer,
            "membership authentication timed out".to_owned(),
        );
    }

    if held_changed {
        state.emit_status(status_tx);
    }
}

async fn open_announcement_log(
    config: &NetConfig,
) -> (Option<AnnouncementLog>, Vec<SignedAnnouncement>) {
    let Some(dir) = config.membership.dir.clone() else {
        return (None, Vec::new());
    };
    let opened = tokio::task::spawn_blocking(move || AnnouncementLog::open(&dir))
        .await
        .unwrap_or_else(|error| Err(format!("opening the announcements failed: {error}")));
    match opened {
        Ok((log, saved)) => (Some(log), saved),
        Err(problem) => {
            config
                .diary
                .write(Line::new("announcements_not_saved").text("problem", problem));
            (None, Vec::new())
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_loop<P: DialPolicy + Unpin>(
    mut swarm: Swarm<Behaviour>,
    local_owc_id: [u8; 32],
    config: NetConfig,
    policy: P,
    listen_addrs: Vec<Multiaddr>,
    listeners_by_family: BTreeMap<IpFamily, HashSet<ListenerId>>,
    listener_addrs_by_id: HashMap<ListenerId, HashSet<Multiaddr>>,
    status_tx: watch::Sender<NetStatus>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    (log, saved): (Option<AnnouncementLog>, Vec<SignedAnnouncement>),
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
    let mut igd = IgdSlot::new(should_map, now);
    let mut candidates = CandidateTable::new();
    for addr in &listen_addrs {
        if let Some(ip) = multiaddr_ip(addr)
            && policy.allows(ip)
        {
            candidates.upsert(addr.clone(), ip, CandidateSource::Listener, now);
        }
    }

    let persist = PersistHandle::start(config.membership.dir.clone(), config.diary.clone(), log);
    let (persist_commit_tx, mut persist_commit_rx) =
        mpsc::unbounded_channel::<LocalMutationCommit>();
    let membership =
        MembershipRuntime::new(config.membership.clone(), config.max_announcements, saved);
    let (work_desk, mut work_answers) = work::WorkDesk::new(config.work_requests.clone());
    let mut state = LoopState {
        local_owc_id,
        rng: rand::make_rng::<StdRng>(),
        listen_addrs,
        listeners_by_family,
        listener_addrs_by_id,
        candidates,
        non_public_observed: HashSet::new(),
        observation: BTreeMap::from([
            (IpFamily::V4, ObservationGeneration::new(now)),
            (IpFamily::V6, ObservationGeneration::new(now)),
        ]),
        last_observed_ip_by_peer: HashMap::new(),
        address_heard_at: HashMap::new(),
        last_wan_change_at: HashMap::new(),
        outbound_connections: HashMap::new(),
        inbound_established_at: HashMap::new(),
        observer_reports: BTreeMap::new(),
        probe_capable_conns: BTreeMap::new(),
        pending_probes: HashMap::new(),
        active_verifier_probes: HashMap::new(),
        caller_probe_rates: HashMap::new(),
        global_probe_rate: RateWindow::new(PROBE_RATE_WINDOW, MAX_GLOBAL_PROBES),
        port_map: PortMapState::NotAttempted,
        igd_mapped_port: None,
        igd_done: igd.initial_done(),
        connection_remote_ips: HashMap::new(),
        connection_remote_addrs: HashMap::new(),
        connections_in_diary: HashMap::new(),
        peer_addrs: HashMap::new(),
        open_peer_candidates,
        in_flight_line_dials: HashMap::new(),
        dial_cooldown: HashMap::new(),
        register_cooldown: HashMap::new(),
        non_open_until: HashMap::new(),
        dirty_registrations: HashSet::new(),
        active_lines: BTreeMap::new(),
        held_lines: HashMap::new(),
        pending_forwards: HashMap::new(),
        pending_outbound: HashMap::new(),
        pending_via_ops: HashMap::new(),
        pending_callbacks: HashMap::new(),
        pending_punches: HashMap::new(),
        next_punch_attempt: 1,
        in_flight_listener_punches: HashMap::new(),
        caller_callback_rates: HashMap::new(),
        global_callback_rate: RateWindow::new(CALLBACK_WINDOW, MAX_GLOBAL_CALLBACKS),
        target_callback_rate: RateWindow::new(CALLBACK_WINDOW, MAX_TARGET_CALLBACK_DIALS),
        caller_punch_rates: HashMap::new(),
        global_punch_rate: RateWindow::new(PUNCH_WINDOW, MAX_GLOBAL_PUNCHES),
        target_punch_rate: RateWindow::new(PUNCH_WINDOW, config.max_target_punch_dials),
        inbox: VecDeque::new(),
        line_fallback_at: now + LINE_FALLBACK_DELAY,
        pending_dials: HashMap::new(),
        #[cfg(test)]
        pending_raw_probe_dials: HashMap::new(),
        #[cfg(test)]
        pending_raw_probe_ops: HashMap::new(),
        #[cfg(test)]
        pending_raw_state_ops: HashMap::new(),
        #[cfg(test)]
        hold_register_responses: false,
        #[cfg(test)]
        announcements_heard: 0,
        #[cfg(test)]
        held_register_responses: Vec::new(),
        #[cfg(test)]
        held_list_answers: Vec::new(),
        membership,
        work: work_desk,
        neighbours: neighbours::Neighbours::new({
            let policy = policy.clone();
            Arc::new(move |ip| policy.allows(ip))
        }),
        herald: announce::Herald::new(config.secret, config.offer.clone()),
        reliable: reliable::Keeper::default(),
        peer_dials: HashMap::new(),
        family_reach: FamilyReachStatus {
            v4: Reach::Unknown,
            v6: Reach::Unknown,
        },
        reach: Reach::Unknown,
    };
    reliable::open(&mut state, &config);
    state.note_all_announcements(Instant::now());

    if !state.membership.self_removed {
        if should_map && let Some(port) = ipv4_port {
            igd.start_initial_map(
                port,
                policy.clone(),
                config.igd_search_timeout,
                config.igd_lease_seconds,
            );
        } else {
            dial_addrs_list(&mut swarm, &config.seeds);
        }
    }

    let (verifier_done_tx, mut verifier_done_rx) =
        mpsc::unbounded_channel::<(ConnectionId, Result<(), String>)>();

    let renew_period = Duration::from_secs(u64::from(config.igd_lease_seconds.max(60)) / 2);
    let mut renew_tick = interval_at(Instant::now() + renew_period, renew_period);
    let mut probe_tick = interval_at(
        Instant::now() + config.probe_tick_interval,
        config.probe_tick_interval,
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
    let mut join_poll_tick = interval_at(
        Instant::now() + config.join_poll_interval,
        config.join_poll_interval,
    );
    let mut compare_tick = interval_at(
        Instant::now() + config.compare_interval,
        config.compare_interval,
    );

    let mut shutdown_reply: Option<oneshot::Sender<Result<(), String>>> = None;
    let mut seen = diary::Seen::new();

    loop {
        seen.note(&state, &config.diary);
        let changes = state.membership.announcements.take_changes();
        state.note_announcements(&changes, Instant::now());
        persist.persist_announcements(changes);
        tokio::select! {
            joined = igd.wait_in_flight(), if igd.is_running() => {
                let was_initial = !state.igd_done;
                let now = Instant::now();
                let outcome = joined.map_err(|error| error.to_string());
                let applied = igd.apply_outcome(
                    outcome,
                    now,
                    config.igd_retry_interval,
                    config.igd_remap_cooldown,
                );
                state.igd_done = igd.initial_done();
                state.igd_mapped_port = igd.mapped_port();
                if was_initial {
                    state.line_fallback_at = now + LINE_FALLBACK_DELAY;
                }
                match applied {
                    IgdApplied::IgnoredStale => {}
                    IgdApplied::Mapped(external) => {
                        state.port_map = PortMapState::Mapped(external);
                        let removed = state
                            .candidates
                            .remove_by_source_and_family(CandidateSource::Igd, IpFamily::V4);
                        for old in removed {
                            state.pending_probes.remove(&old.addr);
                            if old.status == CandidateStatus::Verified {
                                swarm.remove_external_address(&old.addr);
                            }
                        }
                        let candidate = quic_multiaddr(external);
                        state.candidates.upsert(
                            candidate,
                            external.ip(),
                            CandidateSource::Igd,
                            now,
                        );
                    }
                    IgdApplied::MapFailed(port_map) => {
                        state.port_map = port_map;
                    }
                    IgdApplied::Renewed(external) => {
                        state.port_map = PortMapState::Mapped(external);
                    }
                    IgdApplied::RenewalFailed { old_external, reason } => {
                        if let Some(external) = old_external {
                            let expired = quic_multiaddr(external);
                            if let Some(removed) = state.candidates.remove(&expired) {
                                state.pending_probes.remove(&expired);
                                if removed.status == CandidateStatus::Verified {
                                    swarm.remove_external_address(&expired);
                                }
                            }
                        }
                        state.port_map = PortMapState::RenewalFailed(reason);
                    }
                }
                if was_initial {
                    dial_addrs_list(&mut swarm, &config.seeds);
                }
                start_due_probes(&mut swarm, &mut state, &config, now);
                state.recompute_reach(&mut swarm, &config, &status_tx, now);
            }
            _ = renew_tick.tick(), if igd.has_lease() && !igd.is_running() => {
                igd.maybe_start_renew(config.unmap_timeout);
            }
            _ = probe_tick.tick() => {
                let now = Instant::now();
                if config.enable_igd
                    && let Some(port) = ipv4_port
                    && let Some(removed) = igd.maybe_start_remap(
                        port,
                        policy.clone(),
                        config.igd_search_timeout,
                        config.igd_lease_seconds,
                        config.unmap_timeout,
                        now,
                    )
                {
                    state.igd_mapped_port = igd.mapped_port();
                    let old_addr = quic_multiaddr(removed);
                    if let Some(entry) = state.candidates.remove(&old_addr) {
                        state.pending_probes.remove(&old_addr);
                        if entry.status == CandidateStatus::Verified {
                            swarm.remove_external_address(&old_addr);
                            state.recompute_reach(&mut swarm, &config, &status_tx, now);
                        }
                    }
                }
                start_due_probes(&mut swarm, &mut state, &config, now);
            }
            Some((dialback_conn_id, outcome)) = verifier_done_rx.recv() => {
                if let Some(mut active) = state.active_verifier_probes.remove(&dialback_conn_id) {
                    match outcome {
                        Ok(()) => {
                            if let Some(responder) = active.responder.take() {
                                let _ = responder.send(ProbeWireResponse::ok());
                            }
                        }
                        Err(message) => {
                            swarm
                                .behaviour_mut()
                                .probe
                                .cancel_dialback(dialback_conn_id, active.peer_id);
                            if let Some(responder) = active.responder.take() {
                                let _ = responder.send(ProbeWireResponse::error(
                                    PROBE_UNREACHABLE,
                                    message,
                                ));
                            }
                        }
                    }
                }
            }
            _ = join_poll_tick.tick(), if state.membership.pass.is_none() && !state.membership.self_removed && !state.open_peer_candidates.is_empty() => {
                dial_addrs_list(&mut swarm, &state.open_peer_candidates);
            }
            _ = compare_tick.tick(), if state.membership.pass.is_some() && !state.membership.self_removed => {
                neighbours::compare(&mut swarm, &mut state);
                let kept = state.neighbours();
                swarm.behaviour_mut().identify.push(kept);
            }
            Some(answer) = work_answers.recv() => {
                work::answer(&mut swarm, &mut state, answer);
            }
            Some(commit) = persist_commit_rx.recv() => {
                apply_local_mutation_commit(
                    &mut swarm,
                    &mut state,
                    &config,
                    &mut igd,
                    &persist,
                    &status_tx,
                    commit,
                );
            }
            _ = line_maintain_tick.tick() => {
                let now = Instant::now();
                maintain_open_lines(&mut swarm, &mut state, &config, now);
                if state.igd_done && neighbours::tend(&mut swarm, &mut state, &config, now) {
                    state.emit_status(&status_tx);
                }
            }
            _ = line_renew_tick.tick(), if !state.active_lines.is_empty() => {
                let peers: Vec<PeerId> = state.active_lines.keys().copied().collect();
                for peer in peers {
                    if state.has_normal_connection(&peer) {
                        send_register_line(&mut swarm, &mut state, peer);
                    }
                }
            }
            _ = sweep_tick.tick() => {
                let now = Instant::now();
                sweep_expired(&mut swarm, &mut state, &config, &status_tx, now);
                if announce::refresh(&mut swarm, &mut state, &config, now) {
                    state.emit_status(&status_tx);
                }
                reliable::tick(&mut state, &config, &persist);
                announce::resume_pulls(&mut swarm, &mut state, now);
                state.peer_dials.retain(|_, replies| {
                    replies.retain(|reply| !reply.is_closed());
                    !replies.is_empty()
                });
            }
            command = commands.recv() => {
                match command {
                    #[cfg(test)]
                    Some(Command::Dial { addr, reply }) => {
                        let opts = match embedded_p2p(&addr) {
                            Some(peer) => DialOpts::peer_id(peer)
                                .addresses(vec![strip_p2p(&addr)])
                                .condition(PeerCondition::Always)
                                .build(),
                            None => DialOpts::unknown_peer_id().address(addr).build(),
                        };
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
                    Some(Command::DialFresh { peer_id, addr, reply }) => {
                        let opts = DialOpts::peer_id(peer_id)
                            .addresses(vec![strip_p2p(&addr)])
                            .condition(PeerCondition::Always)
                            .allocate_new_port()
                            .build();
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
                    Some(Command::ProbeCandidate { addr, source, reply }) => {
                        let now = Instant::now();
                        if let Some(ip) = multiaddr_ip(&addr) {
                            state.candidates.upsert(addr, ip, source, now);
                            start_due_probes(&mut swarm, &mut state, &config, now);
                            let _ = reply.send(Ok(()));
                        } else {
                            let _ = reply.send(Err("candidate has no ip".to_owned()));
                        }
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
                    #[cfg(test)]
                    Some(Command::SendRawProbe { via, addr, nonce, reply }) => {
                        if let Some((peer, conn_id)) = state.normal_connection_for_addr(&via) {
                            let op_id = swarm
                                .behaviour_mut()
                                .probe
                                .send_probe(peer, conn_id, addr, nonce);
                            state.pending_raw_probe_ops.insert(op_id, reply);
                        } else {
                            let opts = match embedded_p2p(&via) {
                                Some(peer) => DialOpts::peer_id(peer)
                                    .addresses(vec![strip_p2p(&via)])
                                    .build(),
                                None => DialOpts::unknown_peer_id().address(via).build(),
                            };
                            let connection_id = opts.connection_id();
                            match swarm.dial(opts) {
                                Ok(()) => {
                                    state.pending_raw_probe_dials.insert(
                                        connection_id,
                                        PendingRawProbeDial {
                                            addr,
                                            nonce,
                                            reply,
                                            deadline: Instant::now() + LINE_REQUEST_TIMEOUT,
                                        },
                                    );
                                }
                                Err(error) => {
                                    let _ = reply.send(Err(error.to_string()));
                                }
                            }
                        }
                    }
                    #[cfg(test)]
                    Some(Command::IgdDebugState { reply }) => {
                        let _ = reply.send((igd.generation(), igd.is_remap_pending()));
                    }
                    #[cfg(test)]
                    Some(Command::AnnouncementsHeard { reply }) => {
                        let _ = reply.send(state.announcements_heard);
                    }
                    #[cfg(test)]
                    Some(Command::TotalConnections { reply }) => {
                        let total: usize = state.peer_addrs.values().map(HashMap::len).sum();
                        let _ = reply.send(total);
                    }
                    #[cfg(test)]
                    Some(Command::RememberedReports { peer, reply }) => {
                        let observed = state
                            .last_observed_ip_by_peer
                            .keys()
                            .filter(|(_, reported)| *reported == peer)
                            .count();
                        let heard = usize::from(state.address_heard_at.contains_key(&peer));
                        let _ = reply.send(observed + heard);
                    }
                    #[cfg(test)]
                    Some(Command::ReportObserved { peer, observed, outbound, reply }) => {
                        let chosen = state.peer_addrs.get(&peer).and_then(|conns| {
                            conns
                                .keys()
                                .find(|id| state.outbound_connections.contains_key(id) == outbound)
                                .copied()
                        });
                        if let Some(connection_id) = chosen {
                            let info = identify::Info {
                                public_key: libp2p::identity::Keypair::generate_ed25519().public(),
                                protocol_version: String::new(),
                                agent_version: String::new(),
                                listen_addrs: Vec::new(),
                                protocols: Vec::new(),
                                observed_addr: observed.clone(),
                                signed_peer_record: None,
                            };
                            apply_identify_info(
                                &mut swarm, &mut state, &config, &policy, &mut igd, &status_tx,
                                connection_id, peer, info,
                            );
                        }
                        let _ = reply.send((
                            state.observation(IpFamily::V4),
                            state.candidates.get(&observed).is_some(),
                        ));
                    }
                    #[cfg(test)]
                    Some(Command::DisconnectPeer { peer, reply }) => {
                        let _ = swarm.disconnect_peer_id(peer);
                        let _ = reply.send(());
                    }
                    #[cfg(test)]
                    Some(Command::CloseAllListeners { reply }) => {
                        let ids: Vec<ListenerId> =
                            state.listener_addrs_by_id.keys().copied().collect();
                        for id in ids {
                            let _ = swarm.remove_listener(id);
                        }
                        let _ = reply.send(());
                    }
                    #[cfg(test)]
                    Some(Command::HoldRegisterResponses { hold, reply }) => {
                        state.hold_register_responses = hold;
                        let _ = reply.send(());
                    }
                    #[cfg(test)]
                    Some(Command::ReleaseHeldRegisterResponses { reply }) => {
                        let drained = std::mem::take(&mut state.held_register_responses);
                        let count = drained.len();
                        for (channel, response) in drained {
                            let _ = swarm.behaviour_mut().line.send_response(channel, response);
                        }
                        let _ = reply.send(count);
                    }
                    #[cfg(test)]
                    Some(Command::ReleaseHeldListAnswers { reply }) => {
                        let drained = std::mem::take(&mut state.held_list_answers);
                        let count = drained.len();
                        for (channel, response) in drained {
                            let _ = swarm.behaviour_mut().state.send_response(channel, response);
                        }
                        let _ = reply.send(count);
                    }
                    #[cfg(test)]
                    Some(Command::HeldListAnswers { reply }) => {
                        let _ = reply.send(state.held_list_answers.len());
                    }
                    #[cfg(test)]
                    Some(Command::AskingSomethingOf { peer, reply }) => {
                        let _ = reply.send(state.is_asking_something_of(&peer));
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
                            Ok(peer) if state.has_normal_connection(&peer) => {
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
                                Ok(target_peer) if state.has_normal_connection(&target_peer) => {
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
                    Some(Command::RequestPunch { via, target, reply }) => {
                        if target == state.local_owc_id {
                            let _ = reply.send(Err(ConnectError::Invalid(
                                "cannot simultaneous dial self".to_owned(),
                            )));
                        } else {
                            match wire_peer_id(target) {
                                Ok(target_peer) if state.has_normal_connection(&target_peer) => {
                                    let _ = reply.send(Ok(()));
                                }
                                Ok(target_peer) => {
                                    if let Some(via_ip) = multiaddr_ip(&via)
                                        && !state.has_single_listener_for_family(via_ip.is_ipv4())
                                    {
                                        let _ = reply.send(Err(ConnectError::CannotPunch(
                                            "simultaneous dial requires exactly one listener for this address family"
                                                .to_owned(),
                                        )));
                                    } else {
                                        let waiter = PendingPunchWait {
                                            reply,
                                            deadline: Instant::now() + config.punch_timeout,
                                        };
                                        let normalized_via = strip_p2p(&via);
                                        if let Some(existing) =
                                            state.pending_punches.get_mut(&target_peer)
                                        {
                                            if existing.via == normalized_via {
                                                existing.waiters.push(waiter);
                                            } else {
                                                let _ = waiter.reply.send(Err(
                                                    ConnectError::Overloaded(
                                                        "simultaneous dial already in progress for target"
                                                            .to_owned(),
                                                    ),
                                                ));
                                            }
                                        } else {
                                            let attempt_id = state.next_punch_attempt;
                                            state.next_punch_attempt =
                                                state.next_punch_attempt.wrapping_add(1);
                                            state.pending_punches.insert(
                                                target_peer,
                                                PendingPunch {
                                                    attempt_id,
                                                    via: normalized_via,
                                                    connection_id: None,
                                                    waiters: vec![waiter],
                                                },
                                            );
                                            send_via_addr(
                                                &mut swarm,
                                                &mut state,
                                                via,
                                                WireRequest::request_punch(target),
                                                OutboundOp::RequestPunch {
                                                    target: target_peer,
                                                    attempt_id,
                                                },
                                            );
                                        }
                                    }
                                }
                                Err(error) => {
                                    let _ = reply.send(Err(ConnectError::Invalid(
                                        error.to_string(),
                                    )));
                                }
                            }
                        }
                    }
                    Some(Command::TakeMessages { reply }) => {
                        let drained: Vec<SmallMessage> = state.inbox.drain(..).collect();
                        let _ = reply.send(drained);
                    }
                    Some(Command::NetworkRecord { reply }) => {
                        let result = state
                            .membership
                            .state
                            .latest_record()
                            .cloned()
                            .ok_or_else(|| "network record has not been fetched yet".to_owned());
                        let _ = reply.send(result);
                    }
                    Some(Command::MemberList { reply }) => {
                        let items = state
                            .membership
                            .state
                            .approvals()
                            .values()
                            .cloned()
                            .collect();
                        let _ = reply.send(Ok(items));
                    }
                    Some(Command::RemovedList { reply }) => {
                        let items = state
                            .membership
                            .state
                            .removals()
                            .values()
                            .cloned()
                            .collect();
                        let _ = reply.send(Ok(items));
                    }
                    Some(Command::AccessRequests { reply }) => {
                        let items = state
                            .membership
                            .state
                            .access_requests()
                            .values()
                            .cloned()
                            .collect();
                        let _ = reply.send(Ok(items));
                    }
                    Some(Command::ApproveMember {
                        member_id,
                        approved_at,
                        reply,
                    }) => {
                        let key = state.membership.member_key.clone();
                        let mut candidate = state.membership.state.clone();
                        match candidate.approve_member(member_id, approved_at, &key) {
                            Ok(approval) => {
                                if persist.has_dir() {
                                    let rx = persist.persist_shared_checked(&candidate, None);
                                    let tx = persist_commit_tx.clone();
                                    tokio::spawn(async move {
                                        let outcome = rx.await.unwrap_or_else(|_| {
                                            Err("persist worker stopped".to_owned())
                                        });
                                        let _ = tx.send(LocalMutationCommit::Approve {
                                            outcome,
                                            approval,
                                            reply,
                                        });
                                    });
                                } else {
                                    apply_local_mutation_commit(
                                        &mut swarm,
                                        &mut state,
                                        &config,
                                        &mut igd,
                                        &persist,
                                        &status_tx,
                                        LocalMutationCommit::Approve {
                                            outcome: Ok(()),
                                            approval,
                                            reply,
                                        },
                                    );
                                }
                            }
                            Err(error) => {
                                let _ = reply.send(Err(error.to_string()));
                            }
                        }
                    }
                    Some(Command::RemoveMember {
                        member_id,
                        removed_at,
                        reply,
                    }) => {
                        let key = state.membership.member_key.clone();
                        let mut candidate = state.membership.state.clone();
                        match candidate.remove_member(member_id, removed_at, &key) {
                            Ok(removal) => {
                                if persist.has_dir() {
                                    let rx = persist.persist_shared_checked(&candidate, None);
                                    let tx = persist_commit_tx.clone();
                                    tokio::spawn(async move {
                                        let outcome = rx.await.unwrap_or_else(|_| {
                                            Err("persist worker stopped".to_owned())
                                        });
                                        let _ = tx.send(LocalMutationCommit::Remove {
                                            outcome,
                                            removal,
                                            reply,
                                        });
                                    });
                                } else {
                                    apply_local_mutation_commit(
                                        &mut swarm,
                                        &mut state,
                                        &config,
                                        &mut igd,
                                        &persist,
                                        &status_tx,
                                        LocalMutationCommit::Remove {
                                            outcome: Ok(()),
                                            removal,
                                            reply,
                                        },
                                    );
                                }
                            }
                            Err(error) => {
                                let _ = reply.send(Err(error.to_string()));
                            }
                        }
                    }
                    Some(Command::ApplyRecordChange { change, reply }) => {
                        let key = state.membership.member_key.clone();
                        let mut candidate = state.membership.state.clone();
                        match candidate.build_next_record(change, &key) {
                            Ok(next) => {
                                match candidate.apply_record_chain(std::slice::from_ref(&next)) {
                                    Ok(_) => {
                                        if persist.has_dir() {
                                            let trust = TrustAnchor {
                                                network_id: minicbor::bytes::ByteArray::from(
                                                    candidate.network_id(),
                                                ),
                                                trusted_admins: candidate
                                                    .known_admins()
                                                    .into_iter()
                                                    .map(minicbor::bytes::ByteArray::from)
                                                    .collect(),
                                                seeds: state.membership.seeds.clone(),
                                                pending_request: state
                                                    .membership
                                                    .pending_request
                                                    .as_ref()
                                                    .map(|req| req.envelope().clone()),
                                            };
                                            let rx = persist
                                                .persist_shared_checked(&candidate, Some(&trust));
                                            let tx = persist_commit_tx.clone();
                                            tokio::spawn(async move {
                                                let outcome = rx.await.unwrap_or_else(|_| {
                                                    Err("persist worker stopped".to_owned())
                                                });
                                                let _ = tx.send(LocalMutationCommit::Record {
                                                    outcome,
                                                    record: next,
                                                    reply,
                                                });
                                            });
                                        } else {
                                            apply_local_mutation_commit(
                                                &mut swarm,
                                                &mut state,
                                                &config,
                                                &mut igd,
                                                &persist,
                                                &status_tx,
                                                LocalMutationCommit::Record {
                                                    outcome: Ok(()),
                                                    record: next,
                                                    reply,
                                                },
                                            );
                                        }
                                    }
                                    Err(error) => {
                                        let _ = reply.send(Err(error.to_string()));
                                    }
                                }
                            }
                            Err(error) => {
                                let _ = reply.send(Err(error.to_string()));
                            }
                        }
                    }
                    Some(Command::SetOffer { offer, storage_used }) => {
                        state.herald.set(offer, storage_used);
                        if announce::refresh(&mut swarm, &mut state, &config, Instant::now()) {
                            state.emit_status(&status_tx);
                        }
                    }
                    Some(Command::LookUp { target, reply }) => {
                        let connected = wire_peer_id(target)
                            .is_ok_and(|peer| state.membership.authenticated_peers.contains_key(&peer));
                        let held = state.membership.announcements.get(&target);
                        let how = held.map(|announcement| announcement.payload().how_to_reach());
                        let number = held.map(|announcement| announcement.number());
                        let via = how
                            .as_ref()
                            .map(|how| state.callable_holders(&how.holders))
                            .unwrap_or_default();
                        let _ = reply.send(LookedUp {
                            connected,
                            open_here: state.reach == Reach::Open,
                            how,
                            open_at: state.announced_open(&target),
                            via,
                            number,
                        });
                    }
                    Some(Command::DialPeer { target, addrs, number, reply }) => {
                        match wire_peer_id(target) {
                            Ok(peer) if state.membership.authenticated_peers.contains_key(&peer) => {
                                let _ = reply.send(Ok(()));
                            }
                            Ok(peer) if state.neighbours.is_resting_after_failure(&peer, Instant::now()) => {
                                let _ = reply.send(Err("the last call to that announcement failed, and it rests until a newer one arrives or its rest ends".to_owned()));
                            }
                            Ok(peer) => {
                                let addrs = state.may_dial(addrs, Instant::now());
                                if addrs.is_empty() {
                                    let _ = reply.send(Err("this peer called that address too often in the last minute".to_owned()));
                                } else {
                                    let opts = DialOpts::peer_id(peer)
                                        .addresses(addrs)
                                        .condition(PeerCondition::DisconnectedAndNotDialing)
                                        .build();
                                    match swarm.dial(opts) {
                                        Ok(()) => {
                                            state.neighbours.calling(peer, number);
                                            state.peer_dials.entry(peer).or_default().push(reply);
                                        }
                                        Err(libp2p::swarm::DialError::DialPeerConditionFalse(_)) => {
                                            state.peer_dials.entry(peer).or_default().push(reply);
                                        }
                                        Err(error) => {
                                            let _ = reply.send(Err(error.to_string()));
                                        }
                                    }
                                }
                            }
                            Err(error) => {
                                let _ = reply.send(Err(error.to_string()));
                            }
                        }
                    }
                    Some(Command::MayCall { via, reply }) => {
                        let _ = reply.send(state.may_call(&via, Instant::now()));
                    }
                    Some(Command::WatchPlan { reply }) => {
                        let _ = reply.send(reliable::plan(&state));
                    }
                    Some(Command::AskThere { target, reply }) => {
                        match wire_peer_id(target) {
                            Ok(peer) if state.membership.authenticated_peers.contains_key(&peer) => {
                                reliable::ask_there(&mut swarm, &mut state, peer, target, reply);
                            }
                            _ => {
                                let _ = reply.send(reliable::There::default());
                            }
                        }
                    }
                    Some(Command::PublishNote { shift, list, seen, reply }) => {
                        reliable::publish_note(
                            &mut state,
                            &persist,
                            &persist_commit_tx,
                            reliable::NoteToPublish { shift, list, seen },
                            reply,
                        );
                    }
                    Some(Command::ListView { shelf, reply }) => {
                        let _ = reply.send(reliable::view(&state, shelf));
                    }
                    Some(Command::RestartPeers { reply }) => {
                        let _ = reply.send(reliable::restart_peers(&state));
                    }
                    Some(Command::SignRestart { answered, reply }) => {
                        reliable::sign_restart(
                            &mut state,
                            &persist,
                            &persist_commit_tx,
                            &answered,
                            reply,
                        );
                    }
                    Some(Command::SyncState { reply }) => {
                        if state.peer_addrs.is_empty() {
                            let _ = reply.send(Err("no authenticated peers connected".to_owned()));
                        } else {
                            state.membership.sync_waiters.push(reply);
                            start_full_pull_all(&mut swarm, &mut state);
                        }
                    }
                    Some(Command::ConnectedPeerMembers { reply }) => {
                        let mut list: Vec<([u8; 32], [u8; 32])> = state
                            .membership
                            .authenticated_peers
                            .values()
                            .map(|auth| (auth.owc_peer_id, auth.member_id))
                            .collect();
                        list.sort();
                        let _ = reply.send(list);
                    }
                    #[cfg(test)]
                    Some(Command::SendRawLineUnauth { peer, request, reply }) => {
                        let id = swarm.behaviour_mut().line.send_request(&peer, request);
                        state
                            .pending_outbound
                            .insert(id, OutboundOp::Raw { reply });
                    }
                    #[cfg(test)]
                    Some(Command::SendRawState { peer, request, reply }) => {
                        let id = swarm.behaviour_mut().state.send_request(&peer, *request);
                        state.pending_raw_state_ops.insert(id, reply);
                    }
                    Some(Command::AskWork { target, message, asker_waits, reply }) => {
                        work::ask(&mut swarm, &mut state, target, message, asker_waits, reply);
                    }
                    #[cfg(test)]
                    Some(Command::SendRawWork { peer, frame, asker_waits, reply }) => {
                        work::send(&mut swarm, &mut state, peer, frame, asker_waits, reply);
                    }
                    Some(Command::Shutdown { reply }) => {
                        shutdown_reply = Some(reply);
                        break;
                    }
                    None => break,
                }
            }
            event = swarm.select_next_some() => {
                handle_swarm_event(
                    &mut swarm,
                    &mut state,
                    &config,
                    &policy,
                    &mut igd,
                    &persist,
                    &verifier_done_tx,
                    &status_tx,
                    event,
                );
            }
        }
    }

    for (_, reply) in state.pending_dials.drain() {
        let _ = reply.send(Err("network is stopping".to_owned()));
    }
    for (_, op) in state.pending_outbound.drain() {
        fail_outbound_op(
            &mut state.pending_punches,
            op,
            "network is stopping".to_owned(),
        );
    }
    for (_, pending) in state.pending_via_ops.drain() {
        fail_outbound_op(
            &mut state.pending_punches,
            pending.op,
            "network is stopping".to_owned(),
        );
    }
    #[cfg(test)]
    {
        for (_, pending) in state.pending_raw_probe_dials.drain() {
            let _ = pending.reply.send(Err("network is stopping".to_owned()));
        }
        for (_, reply) in state.pending_raw_probe_ops.drain() {
            let _ = reply.send(Err("network is stopping".to_owned()));
        }
        for (_, reply) in state.pending_raw_state_ops.drain() {
            let _ = reply.send(Err("network is stopping".to_owned()));
        }
    }
    for waiter in state.membership.sync_waiters.drain(..) {
        let _ = waiter.send(Err("network is stopping".to_owned()));
    }
    for (_, waiters) in state.pending_callbacks.drain() {
        for waiter in waiters {
            let _ = waiter.reply.send(Err("network is stopping".to_owned()));
        }
    }
    for (_, entry) in state.pending_punches.drain() {
        for waiter in entry.waiters {
            let _ = waiter.reply.send(Err(ConnectError::HolderUnavailable(
                "network is stopping".to_owned(),
            )));
        }
    }
    state.pending_forwards.clear();
    state.work.stop();
    state.active_verifier_probes.clear();
    drop(swarm);

    let unmap_result = igd.shutdown(config.unmap_timeout).await;
    persist.shutdown().await;

    if let Some(reply) = shutdown_reply {
        let _ = reply.send(unmap_result);
    }
}

fn expire_listen_addr(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, address: &Multiaddr) {
    let still_held = state
        .listener_addrs_by_id
        .values()
        .any(|addrs| addrs.contains(address));
    if still_held {
        return;
    }
    state.listen_addrs.retain(|item| item != address);
    if state
        .candidates
        .get(address)
        .is_some_and(|entry| entry.source == CandidateSource::Listener)
        && let Some(removed) = state.candidates.remove(address)
    {
        state.pending_probes.remove(address);
        if removed.status == CandidateStatus::Verified {
            swarm.remove_external_address(address);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_swarm_event<P: DialPolicy>(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    policy: &P,
    igd: &mut IgdSlot,
    persist: &PersistHandle,
    verifier_done_tx: &mpsc::UnboundedSender<(ConnectionId, Result<(), String>)>,
    status_tx: &watch::Sender<NetStatus>,
    event: SwarmEvent<BehaviourEvent>,
) {
    match event {
        SwarmEvent::NewListenAddr {
            listener_id,
            address,
        } => {
            let now = Instant::now();
            state
                .listener_addrs_by_id
                .entry(listener_id)
                .or_default()
                .insert(address.clone());
            if let Some(ip) = multiaddr_ip(&address) {
                let family = IpFamily::of(ip);
                let is_new_listener = state
                    .listeners_by_family
                    .entry(family)
                    .or_default()
                    .insert(listener_id);
                if is_new_listener {
                    state.start_observation(family, now);
                }
                if policy.allows(ip) {
                    state
                        .candidates
                        .upsert(address.clone(), ip, CandidateSource::Listener, now);
                }
            }
            if !state.listen_addrs.contains(&address) {
                state.listen_addrs.push(address);
            }
            start_due_probes(swarm, state, config, now);
            state.recompute_reach(swarm, config, status_tx, now);
        }
        SwarmEvent::ExpiredListenAddr {
            listener_id,
            address,
        } => {
            let now = Instant::now();
            if let Some(addrs) = state.listener_addrs_by_id.get_mut(&listener_id) {
                addrs.remove(&address);
            }
            expire_listen_addr(swarm, state, &address);
            state.recompute_reach(swarm, config, status_tx, now);
        }
        SwarmEvent::ListenerClosed {
            listener_id,
            addresses,
            ..
        } => {
            let now = Instant::now();
            let mut expired = state
                .listener_addrs_by_id
                .remove(&listener_id)
                .unwrap_or_default();
            expired.extend(addresses);
            for address in &expired {
                expire_listen_addr(swarm, state, address);
            }
            let mut changed_families = Vec::new();
            for (&family, ids) in state.listeners_by_family.iter_mut() {
                if ids.remove(&listener_id) {
                    changed_families.push(family);
                }
            }
            for family in changed_families {
                state.start_observation(family, now);
            }
            state.recompute_reach(swarm, config, status_tx, now);
        }
        SwarmEvent::ConnectionEstablished {
            peer_id,
            connection_id,
            endpoint,
            established_in,
            ..
        } => {
            if swarm.behaviour().probe.is_probe_connection(&connection_id) {
                return;
            }
            if state.membership.self_removed {
                let _ = swarm.close_connection(connection_id);
                return;
            }
            config.diary.write(
                Line::new("connected")
                    .text("peer", diary::peer_text(&peer_id))
                    .text("address", endpoint.get_remote_address())
                    .text(
                        "direction",
                        if endpoint.is_listener() { "in" } else { "out" },
                    )
                    .took(established_in),
            );
            state
                .connections_in_diary
                .insert(connection_id, endpoint.get_remote_address().clone());
            let now = Instant::now();
            let remote = endpoint.get_remote_address();
            let remote_ip = multiaddr_ip(remote);
            if let Some(ip) = remote_ip {
                state.connection_remote_ips.insert(connection_id, ip);
            }
            if let Some(addr) = quic_socket_addr(remote) {
                state.connection_remote_addrs.insert(connection_id, addr);
            }
            if endpoint.is_listener() {
                state.inbound_established_at.insert(connection_id, now);
            } else if let Some(ip) = remote_ip {
                state.outbound_connections.insert(
                    connection_id,
                    OutboundConnInfo {
                        peer_id,
                        remote_ip: ip,
                        family: IpFamily::of(ip),
                        connected_at: now,
                    },
                );
            }
            let normalized = strip_p2p(remote);
            if let Some(candidate) = state.in_flight_line_dials.remove(&connection_id) {
                state.dial_cooldown.remove(&strip_p2p(&candidate));
            }
            state.dial_cooldown.remove(&normalized);
            state.in_flight_listener_punches.remove(&connection_id);

            let already_authed = state
                .membership
                .authenticated_peers
                .get(&peer_id)
                .is_some_and(|auth| !state.membership.state.is_removed(&auth.member_id));

            if already_authed {
                state
                    .peer_addrs
                    .entry(peer_id)
                    .or_default()
                    .insert(connection_id, normalized);
                on_authenticated_connection_ready(
                    swarm,
                    state,
                    config,
                    status_tx,
                    peer_id,
                    connection_id,
                    endpoint.is_listener(),
                    now,
                );
                return;
            }

            state
                .membership
                .unauth_peer_conns
                .entry(peer_id)
                .or_default()
                .insert(connection_id, normalized);

            let skip_auto = {
                #[cfg(test)]
                {
                    config.skip_auto_handshake
                }
                #[cfg(not(test))]
                {
                    false
                }
            };

            let pending = state
                .membership
                .pending_auth
                .entry(peer_id)
                .or_insert_with(|| PendingAuth {
                    deadline: now + config.auth_timeout,
                    handshake_sent: false,
                    retries: 0,
                });
            if state.membership.pass.is_some() {
                if !endpoint.is_listener() && !skip_auto && !pending.handshake_sent {
                    pending.handshake_sent = true;
                    send_pass_handshake(swarm, state, peer_id, Vec::new(), 0);
                }
            } else if !endpoint.is_listener() && !skip_auto && !pending.handshake_sent {
                pending.handshake_sent = true;
                send_join_request(swarm, state, peer_id, 0);
            }
        }
        SwarmEvent::OutgoingConnectionError {
            connection_id,
            peer_id,
            error,
        } => {
            let line = Line::new("connect_failed").text("problem", &error);
            config.diary.write(match peer_id {
                Some(peer) => line.text("peer", diary::peer_text(&peer)),
                None => line,
            });
            state.in_flight_listener_punches.remove(&connection_id);
            if let Some(peer) = peer_id
                && !state.has_normal_connection(&peer)
            {
                neighbours::dial_failed(state, config, peer, Instant::now());
                for reply in state.peer_dials.remove(&peer).unwrap_or_default() {
                    let _ = reply.send(Err(error.to_string()));
                }
            }
            if let Some(candidate) = state.in_flight_line_dials.remove(&connection_id) {
                state
                    .dial_cooldown
                    .insert(strip_p2p(&candidate), Instant::now() + config.dial_cooldown);
            }
            if let Some(reply) = state.pending_dials.remove(&connection_id) {
                let _ = reply.send(Err(error.to_string()));
            }
            if let Some(via_op) = state.pending_via_ops.remove(&connection_id) {
                fail_outbound_op(&mut state.pending_punches, via_op.op, error.to_string());
            }
            if let Some(target) = find_pending_punch_by_conn(&state.pending_punches, connection_id)
            {
                resolve_pending_punch(
                    &mut state.pending_punches,
                    &target,
                    Err(ConnectError::DirectFailed(error.to_string())),
                );
            }
            #[cfg(test)]
            if let Some(raw_probe) = state.pending_raw_probe_dials.remove(&connection_id) {
                let _ = raw_probe.reply.send(Err(error.to_string()));
            }
        }
        SwarmEvent::ConnectionClosed {
            peer_id,
            connection_id,
            cause,
            ..
        } => {
            let now = Instant::now();
            state.inbound_established_at.remove(&connection_id);
            state.outbound_connections.remove(&connection_id);
            state.probe_capable_conns.remove(&connection_id);
            state.connection_remote_ips.remove(&connection_id);
            state.connection_remote_addrs.remove(&connection_id);
            if let Some(address) = state.connections_in_diary.remove(&connection_id) {
                let line = Line::new("disconnected")
                    .text("peer", diary::peer_text(&peer_id))
                    .text("address", address);
                config.diary.write(match cause {
                    Some(cause) => line.text("problem", cause),
                    None => line,
                });
            }
            state.membership.pending_identify.remove(&connection_id);
            let removed_observer = state.observer_reports.remove(&connection_id).is_some();
            if let Some(addrs) = state.peer_addrs.get_mut(&peer_id) {
                addrs.remove(&connection_id);
                if addrs.is_empty() {
                    state.peer_addrs.remove(&peer_id);
                }
            }
            if let Some(unauth) = state.membership.unauth_peer_conns.get_mut(&peer_id) {
                unauth.remove(&connection_id);
                if unauth.is_empty() {
                    state.membership.unauth_peer_conns.remove(&peer_id);
                }
            }
            let disconnected_probes: Vec<Multiaddr> = state
                .pending_probes
                .iter()
                .filter(|(_, probe)| probe.request_conn == connection_id)
                .map(|(addr, _)| addr.clone())
                .collect();
            for addr in disconnected_probes {
                if state.pending_probes.remove(&addr).is_some() {
                    complete_probe_inconclusive(state, config, &addr, now);
                }
            }
            if let Some(reply) = state.pending_dials.remove(&connection_id) {
                let _ = reply.send(Err("connection closed before authentication".to_owned()));
            }
            if let Some(via_op) = state.pending_via_ops.remove(&connection_id) {
                fail_outbound_op(
                    &mut state.pending_punches,
                    via_op.op,
                    "connection closed before authentication".to_owned(),
                );
            }
            #[cfg(test)]
            if let Some(raw_probe) = state.pending_raw_probe_dials.remove(&connection_id) {
                let _ = raw_probe
                    .reply
                    .send(Err("connection closed before authentication".to_owned()));
            }
            if !state.has_normal_connection(&peer_id) {
                state.address_heard_at.remove(&peer_id);
                state.membership.authenticated_peers.remove(&peer_id);
                state.membership.syncing_peers.remove(&peer_id);
                state.membership.resolve_sync_waiters();
                state.held_lines.remove(&peer_id);
                state.dirty_registrations.remove(&peer_id);
                remove_active_line(swarm, state, config, peer_id, now);
                neighbours::on_disconnected(swarm, state, config, peer_id, now);
                announce::on_disconnected(swarm, state, peer_id);
                reliable::forget(state, &peer_id);
            }
            if !state.has_normal_connection(&peer_id)
                && !state.membership.unauth_peer_conns.contains_key(&peer_id)
            {
                state.membership.pending_auth.remove(&peer_id);
            }
            start_due_probes(swarm, state, config, now);
            if removed_observer {
                state.recompute_reach(swarm, config, status_tx, now);
            } else {
                state.emit_status(status_tx);
            }
        }
        SwarmEvent::Behaviour(BehaviourEvent::Ping(ping::Event {
            peer,
            result: Err(_),
            ..
        })) => {
            if state.active_lines.contains_key(&peer) && state.has_normal_connection(&peer) {
                send_register_line(swarm, state, peer);
            }
        }
        SwarmEvent::Behaviour(BehaviourEvent::Identify(identify::Event::Received {
            connection_id,
            peer_id,
            info,
        })) => {
            if swarm.behaviour().probe.is_probe_connection(&connection_id)
                || !state.connection_remote_ips.contains_key(&connection_id)
            {
                return;
            }
            if !state.membership.authenticated_peers.contains_key(&peer_id) {
                if state.membership.pending_identify.len() < 256 {
                    state
                        .membership
                        .pending_identify
                        .insert(connection_id, (peer_id, info));
                }
                return;
            }
            apply_identify_info(
                swarm,
                state,
                config,
                policy,
                igd,
                status_tx,
                connection_id,
                peer_id,
                info,
            );
        }
        SwarmEvent::Behaviour(BehaviourEvent::Probe(event)) => {
            handle_probe_event(
                swarm,
                state,
                config,
                policy,
                igd,
                verifier_done_tx,
                status_tx,
                event,
            );
        }
        SwarmEvent::Behaviour(BehaviourEvent::Line(event)) => {
            handle_line_event(swarm, state, config, policy, status_tx, event);
        }
        SwarmEvent::Behaviour(BehaviourEvent::Pass(event)) => {
            handle_pass_event(swarm, state, config, policy, igd, persist, status_tx, event);
        }
        SwarmEvent::Behaviour(BehaviourEvent::State(event)) => {
            handle_state_event(swarm, state, config, igd, persist, status_tx, event);
        }
        SwarmEvent::Behaviour(BehaviourEvent::Work(event)) => {
            work::on_event(swarm, state, config, event);
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_probe_event<P: DialPolicy>(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    policy: &P,
    igd: &mut IgdSlot,
    verifier_done_tx: &mpsc::UnboundedSender<(ConnectionId, Result<(), String>)>,
    status_tx: &watch::Sender<NetStatus>,
    event: ProbeEvent,
) {
    let now = Instant::now();
    match event {
        ProbeEvent::IncomingRequest {
            peer_id,
            connection_id,
            request,
            responder,
        } => {
            if !state.membership.authenticated_peers.contains_key(&peer_id) {
                let _ = responder.send(ProbeWireResponse::error(
                    PROBE_INVALID,
                    "peer is not authenticated",
                ));
                return;
            }
            if request.version != PROBE_VERSION {
                let _ = responder.send(ProbeWireResponse::error(
                    PROBE_INVALID,
                    "unsupported probe version",
                ));
                return;
            }
            let (addr, addr_ip) = match parse_direct_quic_addr(&request.addr, Some(peer_id), policy)
            {
                Ok(parsed) => parsed,
                Err(reason) => {
                    let _ = responder.send(ProbeWireResponse::error(PROBE_INVALID, reason));
                    return;
                }
            };
            let Some(&caller_ip) = state.connection_remote_ips.get(&connection_id) else {
                let _ = responder.send(ProbeWireResponse::error(
                    PROBE_PATH_MISMATCH,
                    "caller remote ip unknown",
                ));
                return;
            };
            if addr_ip != caller_ip {
                let _ = responder.send(ProbeWireResponse::error(
                    PROBE_PATH_MISMATCH,
                    format!("probe address {addr_ip} does not match caller ip {caller_ip}"),
                ));
                return;
            }
            if state.active_verifier_probes.len() >= MAX_PENDING_PROBES {
                let _ = responder.send(ProbeWireResponse::error(
                    PROBE_OVERLOADED,
                    "too many pending probes",
                ));
                return;
            }
            let caller_window = state.caller_probe_rates.entry(peer_id).or_insert_with(|| {
                RateWindow::new(PROBE_RATE_WINDOW, config.max_probes_per_caller)
            });
            if !caller_window.allow(now) || !state.global_probe_rate.allow(now) {
                let _ = responder.send(ProbeWireResponse::error(
                    PROBE_OVERLOADED,
                    "probe rate limit exceeded",
                ));
                return;
            }

            #[cfg(test)]
            if config.spoof_probe_ok {
                let _ = responder.send(ProbeWireResponse::ok());
                return;
            }

            #[cfg(test)]
            if config.dialback_on_existing {
                let existing_conn = state
                    .outbound_connections
                    .iter()
                    .find_map(|(&cid, info)| (info.peer_id == peer_id).then_some(cid))
                    .unwrap_or(connection_id);
                let (db_tx, db_rx) = oneshot::channel();
                swarm.behaviour_mut().probe.send_dialback_on_existing(
                    peer_id,
                    existing_conn,
                    request.nonce,
                    db_tx,
                );
                let limit = config.verifier_probe_timeout;
                tokio::spawn(async move {
                    let reply = match timeout(limit, db_rx).await {
                        Ok(Ok(Ok(()))) => ProbeWireResponse::ok(),
                        Ok(Ok(Err(msg))) => ProbeWireResponse::error(PROBE_UNREACHABLE, msg),
                        _ => {
                            ProbeWireResponse::error(PROBE_UNREACHABLE, "existing dialback failed")
                        }
                    };
                    let _ = responder.send(reply);
                });
                return;
            }

            #[cfg(test)]
            if config.delay_dialback_after_ok {
                let _ = responder.send(ProbeWireResponse::ok());
                let opts = DialOpts::peer_id(peer_id)
                    .addresses(vec![addr])
                    .condition(PeerCondition::Always)
                    .allocate_new_port()
                    .build();
                let dialback_conn_id = opts.connection_id();
                let (db_tx, db_rx) = oneshot::channel();
                swarm.behaviour_mut().probe.register_dialback(
                    dialback_conn_id,
                    request.nonce,
                    db_tx,
                );
                if swarm.dial(opts).is_err() {
                    swarm
                        .behaviour_mut()
                        .probe
                        .clear_failed_dial(dialback_conn_id);
                    return;
                }
                state.active_verifier_probes.insert(
                    dialback_conn_id,
                    ActiveVerifierProbe {
                        peer_id,
                        responder: None,
                    },
                );
                let done_tx = verifier_done_tx.clone();
                let limit = config.verifier_probe_timeout;
                tokio::spawn(async move {
                    let outcome = match timeout(limit, db_rx).await {
                        Ok(Ok(result)) => result,
                        Ok(Err(_)) => Err("dialback channel closed".to_owned()),
                        Err(_) => Err("verifier dialback timed out".to_owned()),
                    };
                    let _ = done_tx.send((dialback_conn_id, outcome));
                });
                return;
            }

            let opts = DialOpts::peer_id(peer_id)
                .addresses(vec![addr])
                .condition(PeerCondition::Always)
                .allocate_new_port()
                .build();
            let dialback_conn_id = opts.connection_id();
            let (db_tx, db_rx) = oneshot::channel();
            swarm
                .behaviour_mut()
                .probe
                .register_dialback(dialback_conn_id, request.nonce, db_tx);
            if let Err(error) = swarm.dial(opts) {
                swarm
                    .behaviour_mut()
                    .probe
                    .clear_failed_dial(dialback_conn_id);
                let _ = responder.send(ProbeWireResponse::error(
                    PROBE_UNREACHABLE,
                    error.to_string(),
                ));
                return;
            }
            state.active_verifier_probes.insert(
                dialback_conn_id,
                ActiveVerifierProbe {
                    peer_id,
                    responder: Some(responder),
                },
            );
            let done_tx = verifier_done_tx.clone();
            let limit = config.verifier_probe_timeout;
            tokio::spawn(async move {
                let outcome = match timeout(limit, db_rx).await {
                    Ok(Ok(result)) => result,
                    Ok(Err(_)) => Err("dialback channel closed".to_owned()),
                    Err(_) => Err("verifier dialback timed out".to_owned()),
                };
                let _ = done_tx.send((dialback_conn_id, outcome));
            });
        }
        ProbeEvent::IncomingDialBack {
            peer_id,
            connection_id,
            nonce,
            responder,
        } => {
            state.connection_remote_ips.remove(&connection_id);
            state.connection_remote_addrs.remove(&connection_id);
            state.probe_capable_conns.remove(&connection_id);
            let mut peers_changed = false;
            if let Some(addrs) = state.peer_addrs.get_mut(&peer_id)
                && addrs.remove(&connection_id).is_some()
                && addrs.is_empty()
            {
                state.peer_addrs.remove(&peer_id);
                peers_changed = true;
            }
            let established_at = state.inbound_established_at.get(&connection_id).copied();
            let matched_candidate = state.pending_probes.iter().find_map(|(addr, probe)| {
                let generation_matches = state
                    .candidates
                    .get(addr)
                    .is_some_and(|entry| entry.generation == probe.generation);
                let is_fresh = established_at.is_some_and(|t| t >= probe.started_at);
                if probe.verifier == peer_id
                    && probe.nonce == nonce
                    && !probe.dialback_received
                    && generation_matches
                    && is_fresh
                {
                    Some(addr.clone())
                } else {
                    None
                }
            });
            let Some(candidate) = matched_candidate else {
                let _ = responder.send(false);
                if peers_changed {
                    state.emit_status(status_tx);
                }
                return;
            };
            let _ = responder.send(true);
            let both_done = if let Some(probe) = state.pending_probes.get_mut(&candidate) {
                probe.dialback_received = true;
                probe.request_ok
            } else {
                false
            };
            if both_done {
                state.pending_probes.remove(&candidate);
                complete_probe_success(swarm, state, config, status_tx, candidate, now);
            } else if peers_changed {
                state.emit_status(status_tx);
            }
        }
        ProbeEvent::OutboundResult {
            op_id,
            peer_id,
            connection_id,
            result,
        } => {
            #[cfg(test)]
            if let Some(reply) = state.pending_raw_probe_ops.remove(&op_id) {
                let _ = reply.send(result);
                return;
            }

            let matched_candidate = state.pending_probes.iter().find_map(|(addr, probe)| {
                (probe.op_id == op_id
                    && probe.verifier == peer_id
                    && probe.request_conn == connection_id)
                    .then(|| addr.clone())
            });
            let Some(candidate) = matched_candidate else {
                return;
            };
            let generation_matches = state.pending_probes.get(&candidate).is_some_and(|probe| {
                state
                    .candidates
                    .get(&candidate)
                    .is_some_and(|entry| entry.generation == probe.generation)
            });
            if !generation_matches {
                state.pending_probes.remove(&candidate);
                return;
            }
            match result {
                Ok(resp) if resp.version == PROBE_VERSION && resp.status == PROBE_OK => {
                    let both_done = if let Some(probe) = state.pending_probes.get_mut(&candidate) {
                        probe.request_ok = true;
                        probe.dialback_received
                    } else {
                        false
                    };
                    if both_done {
                        state.pending_probes.remove(&candidate);
                        complete_probe_success(swarm, state, config, status_tx, candidate, now);
                    }
                }
                Ok(resp) if resp.version == PROBE_VERSION && resp.status == PROBE_UNREACHABLE => {
                    state.pending_probes.remove(&candidate);
                    complete_probe_unreachable(
                        swarm, state, config, igd, status_tx, candidate, now,
                    );
                }
                Ok(_) | Err(_) => {
                    state.pending_probes.remove(&candidate);
                    complete_probe_inconclusive(state, config, &candidate, now);
                }
            }
            start_due_probes(swarm, state, config, now);
        }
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
    if swarm.behaviour().probe.is_probe_connection(&connection_id)
        || !state.membership.authenticated_peers.contains_key(&peer)
    {
        let _ = swarm.behaviour_mut().line.send_response(
            channel,
            WireResponse::error(ERR_UNAUTHORIZED, "peer is not authenticated"),
        );
        return;
    }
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
            let reach = Reach::from_wire_conservative(request.reach);
            state.held_lines.insert(
                peer,
                HeldLine {
                    connection_id,
                    last_renewed: Instant::now(),
                    announced_holders: announced,
                    reach,
                },
            );
            let holder_addrs: Vec<String> = state
                .verified_external_strings()
                .into_iter()
                .take(MAX_CALLBACK_ADDRS)
                .collect();
            let response = WireResponse::registered(holder_addrs);
            #[cfg(test)]
            if state.hold_register_responses {
                state.held_register_responses.push((channel, response));
                state.emit_status(status_tx);
                return;
            }
            let _ = swarm.behaviour_mut().line.send_response(channel, response);
            state.emit_status(status_tx);
        }
        REQ_UNREGISTER_LINE => {
            if state.held_lines.remove(&peer).is_some() {
                state.emit_status(status_tx);
            }
            let _ = swarm
                .behaviour_mut()
                .line
                .send_response(channel, WireResponse::accepted());
        }
        REQ_LINE_CLOSED => {
            let now = Instant::now();
            let _ = swarm
                .behaviour_mut()
                .line
                .send_response(channel, WireResponse::accepted());
            state.dirty_registrations.remove(&peer);
            state
                .pending_outbound
                .retain(|_, op| !matches!(op, OutboundOp::Register { peer: p } if *p == peer));
            state
                .non_open_until
                .insert(peer, now + config.non_open_cooldown);
            if remove_active_line(swarm, state, config, peer, now) {
                state.emit_status(status_tx);
            }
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
            let mut reach = Reach::Unknown;
            if let Some(held) = state.held_lines.get(&target_wire) {
                reach = held.reach;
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
                .send_response(channel, WireResponse::lines(reach, holders));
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
            if !state.held_lines.contains_key(&target_wire)
                || !state.has_normal_connection(&target_wire)
            {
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
            if !state.held_lines.contains_key(&target_wire)
                || !state.has_normal_connection(&target_wire)
            {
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
            if !state.has_normal_connection(&from_wire) {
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
        REQ_REQUEST_PUNCH => {
            let now = Instant::now();
            if state.reach != Reach::Open {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_NOT_OPEN, "peer is not open"),
                );
                return;
            }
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
            if target_wire == peer {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "cannot simultaneous dial self"),
                );
                return;
            }
            let Some(held) = state.held_lines.get(&target_wire) else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_NOT_HELD, "no open line held for target peer"),
                );
                return;
            };
            if !state.has_normal_connection(&target_wire) {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_NOT_HELD, "no open line held for target peer"),
                );
                return;
            }
            let Some(&caller_addr) = state.connection_remote_addrs.get(&connection_id) else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_CANNOT_PUNCH, "caller remote address is unknown"),
                );
                return;
            };
            if caller_addr.port() == 0 || !policy.allows(caller_addr.ip()) {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(
                        ERR_CANNOT_PUNCH,
                        format!(
                            "caller address {caller_addr} cannot be used for simultaneous dial"
                        ),
                    ),
                );
                return;
            }
            let Some(target_addr) = state.select_target_remote_addr(
                target_wire,
                held.connection_id,
                caller_addr.is_ipv4(),
                policy,
            ) else {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(
                        ERR_CANNOT_PUNCH,
                        "no matching address family for simultaneous dial",
                    ),
                );
                return;
            };
            let caller_window = state
                .caller_punch_rates
                .entry(peer)
                .or_insert_with(|| RateWindow::new(PUNCH_WINDOW, config.max_punches_per_caller));
            if !caller_window.allow(now) || !state.global_punch_rate.allow(now) {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_OVERLOADED, "simultaneous dial rate limit exceeded"),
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
            let caller_addr_str = quic_multiaddr(caller_addr).to_string();
            let target_addr_str = quic_multiaddr(target_addr).to_string();
            let outbound_id = swarm.behaviour_mut().line.send_request(
                &target_wire,
                WireRequest::punch_notice(sender_owc_id, caller_addr_str),
            );
            state.pending_forwards.insert(
                outbound_id,
                PendingForward {
                    caller: peer,
                    target: target_wire,
                    kind: ForwardKind::Punch {
                        target_addr: target_addr_str,
                    },
                    channel,
                    deadline: now + config.forward_timeout,
                },
            );
        }
        REQ_PUNCH_NOTICE => {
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
            if from_owc == state.local_owc_id {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_INVALID, "cannot simultaneous dial self"),
                );
                return;
            }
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
                    WireResponse::error(ERR_INVALID, "missing simultaneous dial address"),
                );
                return;
            };
            if raw_addrs.len() != 1 {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(
                        ERR_INVALID,
                        "simultaneous dial requires exactly 1 address",
                    ),
                );
                return;
            }
            let (caller_addr, caller_ip) =
                match parse_direct_quic_addr(&raw_addrs[0], Some(from_wire), policy) {
                    Ok(parsed) => parsed,
                    Err(reason) => {
                        let _ = swarm
                            .behaviour_mut()
                            .line
                            .send_response(channel, WireResponse::error(ERR_INVALID, reason));
                        return;
                    }
                };
            if !state.has_single_listener_for_family(caller_ip.is_ipv4()) {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(
                        ERR_CANNOT_PUNCH,
                        "target does not have a single listener for this address family",
                    ),
                );
                return;
            }
            if state.has_normal_connection(&from_wire)
                || state
                    .in_flight_listener_punches
                    .values()
                    .any(|(p, addr)| *p == from_wire && *addr == caller_addr)
            {
                let _ = swarm
                    .behaviour_mut()
                    .line
                    .send_response(channel, WireResponse::accepted());
                return;
            }
            if !state.target_punch_rate.allow(Instant::now()) {
                let _ = swarm.behaviour_mut().line.send_response(
                    channel,
                    WireResponse::error(ERR_OVERLOADED, "simultaneous dial rate limit exceeded"),
                );
                return;
            }
            let opts = DialOpts::peer_id(from_wire)
                .addresses(vec![caller_addr.clone()])
                .condition(PeerCondition::Always)
                .override_role()
                .allocate_new_port()
                .build();
            let dial_conn_id = opts.connection_id();
            match swarm.dial(opts) {
                Ok(()) => {
                    state
                        .in_flight_listener_punches
                        .insert(dial_conn_id, (from_wire, caller_addr));
                    let _ = swarm
                        .behaviour_mut()
                        .line
                        .send_response(channel, WireResponse::accepted());
                }
                Err(error) => {
                    let _ = swarm.behaviour_mut().line.send_response(
                        channel,
                        WireResponse::error(ERR_CANNOT_PUNCH, error.to_string()),
                    );
                }
            }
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
                    ForwardKind::Punch { target_addr } => WireResponse::punch_ready(target_addr),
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
                state.dirty_registrations.remove(&expected);
                state
                    .register_cooldown
                    .insert(expected, now + REGISTER_COOLDOWN);
                if remove_active_line(swarm, state, config, expected, now) {
                    state.emit_status(status_tx);
                }
            }
            OutboundOp::Unregister | OutboundOp::LineClosed => {}
            other => fail_outbound_op(
                &mut state.pending_punches,
                other,
                "unsupported line protocol version".to_owned(),
            ),
        }
        return;
    }

    match op {
        OutboundOp::Unregister | OutboundOp::LineClosed => {}
        OutboundOp::Register { peer: expected } => {
            let now = Instant::now();
            if state.reach == Reach::Open
                || state
                    .non_open_until
                    .get(&expected)
                    .is_some_and(|&until| now < until)
            {
                state.dirty_registrations.remove(&expected);
                if response.kind == RESP_REGISTERED && state.has_normal_connection(&expected) {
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
                            if state.has_normal_connection(&holder) {
                                send_register_line(swarm, state, holder);
                            }
                        }
                    } else if state.dirty_registrations.remove(&expected)
                        && state.has_normal_connection(&expected)
                    {
                        send_register_line(swarm, state, expected);
                    }
                    state.emit_status(status_tx);
                }
            } else {
                let now = Instant::now();
                state.dirty_registrations.remove(&expected);
                if response.kind == RESP_ERROR && response.error_code == Some(ERR_NOT_OPEN) {
                    state
                        .non_open_until
                        .insert(expected, now + config.non_open_cooldown);
                } else {
                    state
                        .register_cooldown
                        .insert(expected, now + REGISTER_COOLDOWN);
                }
                if remove_active_line(swarm, state, config, expected, now) {
                    state.emit_status(status_tx);
                }
            }
        }
        OutboundOp::FindLines { reply } => {
            if response.kind == RESP_LINES {
                let holders = response.holders.unwrap_or_default();
                let reach = Reach::from_lookup_wire(response.reach, !holders.is_empty());
                let _ = reply.send(Ok(LineLookup { reach, holders }));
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
                if state.has_normal_connection(&target) {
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
        OutboundOp::RequestPunch { target, attempt_id } => {
            if !state
                .pending_punches
                .get(&target)
                .is_some_and(|entry| entry.attempt_id == attempt_id)
            {
                return;
            }
            if response.kind != RESP_PUNCH_READY {
                let error = connect_error_from_wire(&response, "simultaneous dial request failed");
                resolve_pending_punch_attempt(
                    &mut state.pending_punches,
                    &target,
                    attempt_id,
                    Err(error),
                );
                return;
            }
            let Some(raw_addrs) = response.addrs.as_deref() else {
                resolve_pending_punch_attempt(
                    &mut state.pending_punches,
                    &target,
                    attempt_id,
                    Err(ConnectError::Invalid(
                        "missing target address in punch_ready response".to_owned(),
                    )),
                );
                return;
            };
            if raw_addrs.len() != 1 {
                resolve_pending_punch_attempt(
                    &mut state.pending_punches,
                    &target,
                    attempt_id,
                    Err(ConnectError::Invalid(
                        "punch_ready requires exactly 1 target address".to_owned(),
                    )),
                );
                return;
            }
            let (target_addr, target_ip) =
                match parse_direct_quic_addr(&raw_addrs[0], Some(target), policy) {
                    Ok(parsed) => parsed,
                    Err(reason) => {
                        resolve_pending_punch_attempt(
                            &mut state.pending_punches,
                            &target,
                            attempt_id,
                            Err(ConnectError::Invalid(reason)),
                        );
                        return;
                    }
                };
            if !state.has_single_listener_for_family(target_ip.is_ipv4()) {
                resolve_pending_punch_attempt(
                    &mut state.pending_punches,
                    &target,
                    attempt_id,
                    Err(ConnectError::CannotPunch(
                        "simultaneous dial requires exactly one listener for this address family"
                            .to_owned(),
                    )),
                );
                return;
            }
            let opts = DialOpts::peer_id(target)
                .addresses(vec![target_addr])
                .condition(PeerCondition::Always)
                .build();
            let dial_conn_id = opts.connection_id();
            match swarm.dial(opts) {
                Ok(()) => {
                    if let Some(entry) = state.pending_punches.get_mut(&target)
                        && entry.attempt_id == attempt_id
                    {
                        entry.connection_id = Some(dial_conn_id);
                    }
                }
                Err(error) => {
                    resolve_pending_punch_attempt(
                        &mut state.pending_punches,
                        &target,
                        attempt_id,
                        Err(ConnectError::DirectFailed(error.to_string())),
                    );
                }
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
        OutboundOp::Register { peer } => {
            let now = Instant::now();
            state.dirty_registrations.remove(&peer);
            state
                .register_cooldown
                .insert(peer, now + REGISTER_COOLDOWN);
            if remove_active_line(swarm, state, config, peer, now) {
                state.emit_status(status_tx);
            }
        }
        OutboundOp::Unregister | OutboundOp::LineClosed => {}
        other => fail_outbound_op(&mut state.pending_punches, other, error),
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_identify_info<P: DialPolicy>(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    policy: &P,
    igd: &mut IgdSlot,
    status_tx: &watch::Sender<NetStatus>,
    connection_id: ConnectionId,
    peer_id: PeerId,
    info: identify::Info,
) {
    if swarm.behaviour().probe.is_probe_connection(&connection_id)
        || !state.connection_remote_ips.contains_key(&connection_id)
    {
        return;
    }
    let now = Instant::now();
    let mut changed = false;
    if info.protocols.contains(&PROBE_REQUEST_PROTOCOL)
        && let Some(&remote_ip) = state.connection_remote_ips.get(&connection_id)
    {
        let is_outbound = state.outbound_connections.contains_key(&connection_id);
        state.probe_capable_conns.insert(
            connection_id,
            ProbeConnInfo {
                peer_id,
                family: IpFamily::of(remote_ip),
                is_outbound,
            },
        );
    }
    if let Some(conn) = state.outbound_connections.get(&connection_id).cloned()
        && conn.peer_id == peer_id
    {
        let raw_observed = info.observed_addr.to_string();
        match parse_direct_quic_addr(&raw_observed, None, policy) {
            Ok((clean_addr, obs_ip)) if IpFamily::of(obs_ip) == conn.family => {
                if let Some(socket_addr) = quic_socket_addr(&clean_addr) {
                    let previous_ip = state
                        .last_observed_ip_by_peer
                        .insert((conn.family, peer_id), obs_ip);
                    outside_ip_seen(
                        state,
                        config,
                        igd,
                        conn.family,
                        previous_ip,
                        conn.connected_at,
                        obs_ip,
                        now,
                    );
                    state.observer_reports.insert(
                        connection_id,
                        ObserverReport {
                            peer_id,
                            observer_ip: conn.remote_ip,
                            observed: socket_addr,
                            family: conn.family,
                            connected_at: conn.connected_at,
                        },
                    );
                    state
                        .candidates
                        .upsert(clean_addr, obs_ip, CandidateSource::Observed, now);
                    changed = true;
                }
            }
            Ok(_) => {}
            Err(_) => {
                if let Ok((_, obs_ip)) = parse_direct_quic_addr_raw(&raw_observed, None)
                    && IpFamily::of(obs_ip) == conn.family
                    && !policy.allows(obs_ip)
                {
                    state.non_public_observed.insert(conn.family);
                    changed = true;
                }
            }
        }
    } else if let Some(&remote_ip) = state.connection_remote_ips.get(&connection_id)
        && let Ok((clean_addr, obs_ip)) =
            parse_direct_quic_addr(&info.observed_addr.to_string(), None, policy)
        && IpFamily::of(obs_ip) == IpFamily::of(remote_ip)
    {
        let family = IpFamily::of(remote_ip);
        if state.chose(&peer_id) {
            let previous_ip = state
                .last_observed_ip_by_peer
                .insert((family, peer_id), obs_ip);
            let connected_at = state
                .inbound_established_at
                .get(&connection_id)
                .copied()
                .unwrap_or(now);
            outside_ip_seen(
                state,
                config,
                igd,
                family,
                previous_ip,
                connected_at,
                obs_ip,
                now,
            );
            state
                .candidates
                .upsert(clean_addr, obs_ip, CandidateSource::Observed, now);
            changed = true;
        } else if state.is_neighbour(&peer_id)
            && state.candidates.get(&clean_addr).is_none()
            && state
                .address_heard_at
                .get(&peer_id)
                .is_none_or(|&at| now >= at + HEARD_ADDRESS_INTERVAL)
        {
            state.address_heard_at.insert(peer_id, now);
            changed |= state.candidates.offer(clean_addr, obs_ip, now);
        }
    }
    start_due_probes(swarm, state, config, now);
    if changed {
        state.recompute_reach(swarm, config, status_tx, now);
    }
}

#[allow(clippy::too_many_arguments)]
fn outside_ip_seen(
    state: &mut LoopState,
    config: &NetConfig,
    igd: &mut IgdSlot,
    family: IpFamily,
    previous_ip: Option<IpAddr>,
    connected_at: Instant,
    observed_ip: IpAddr,
    now: Instant,
) {
    let mut generation = state.observation(family);
    if !generation.observe(previous_ip, connected_at, observed_ip) {
        return;
    }
    state.observation.insert(family, generation);
    let rested = state
        .last_wan_change_at
        .get(&family)
        .is_none_or(|&at| now.saturating_duration_since(at) >= WAN_CHANGE_COOLDOWN);
    if !rested {
        return;
    }
    state.last_wan_change_at.insert(family, now);
    state.candidates.schedule_immediate_recheck(family, now);
    state.cancel_pending_probes_for_family(family);
    if family == IpFamily::V4 && config.enable_igd {
        igd.request_remap(now, config.igd_remap_cooldown);
    }
}

#[allow(clippy::too_many_arguments)]
fn on_authenticated_connection_ready(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    status_tx: &watch::Sender<NetStatus>,
    peer_id: PeerId,
    connection_id: ConnectionId,
    is_listener: bool,
    now: Instant,
) {
    if let Some(reply) = state.pending_dials.remove(&connection_id) {
        let _ = reply.send(Ok(peer_id));
    }
    if !(is_listener && state.has_pending_probe_with(peer_id)) {
        state
            .in_flight_listener_punches
            .retain(|_, (peer, _)| *peer != peer_id);
        if let Some(waiters) = state.pending_callbacks.remove(&peer_id) {
            for waiter in waiters {
                let _ = waiter.reply.send(Ok(()));
            }
        }
        resolve_pending_punch(&mut state.pending_punches, &peer_id, Ok(()));
    }
    if let Some(via_op) = state.pending_via_ops.remove(&connection_id) {
        let id = swarm
            .behaviour_mut()
            .line
            .send_request(&peer_id, via_op.request);
        state.pending_outbound.insert(id, via_op.op);
    }
    #[cfg(test)]
    if let Some(raw_probe) = state.pending_raw_probe_dials.remove(&connection_id) {
        let op_id = swarm.behaviour_mut().probe.send_probe(
            peer_id,
            connection_id,
            raw_probe.addr,
            raw_probe.nonce,
        );
        state.pending_raw_probe_ops.insert(op_id, raw_probe.reply);
    }
    maintain_open_lines(swarm, state, config, now);
    state.emit_status(status_tx);
}

#[allow(clippy::too_many_arguments)]
fn on_peer_authenticated<P: DialPolicy>(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    policy: &P,
    igd: &mut IgdSlot,
    status_tx: &watch::Sender<NetStatus>,
    peer_id: PeerId,
    auth: AuthenticatedPeer,
) {
    let now = Instant::now();
    state.membership.pending_auth.remove(&peer_id);
    for reply in state.peer_dials.remove(&peer_id).unwrap_or_default() {
        let _ = reply.send(Ok(()));
    }
    let remote_version = auth.latest_record_version;
    let remote_fingerprint = auth.latest_record_fingerprint;
    let remote_removed_digest = auth.removed_list_digest;
    state.membership.authenticated_peers.insert(peer_id, auth);

    let moved: Vec<(ConnectionId, Multiaddr)> = state
        .membership
        .unauth_peer_conns
        .remove(&peer_id)
        .map(|conns| conns.into_iter().collect())
        .unwrap_or_default();

    for (conn_id, addr) in &moved {
        state
            .peer_addrs
            .entry(peer_id)
            .or_default()
            .insert(*conn_id, addr.clone());
    }

    for (conn_id, _) in &moved {
        let is_listener = state.inbound_established_at.contains_key(conn_id);
        on_authenticated_connection_ready(
            swarm,
            state,
            config,
            status_tx,
            peer_id,
            *conn_id,
            is_listener,
            now,
        );
    }

    let buffered_identify: Vec<(ConnectionId, identify::Info)> = state
        .membership
        .pending_identify
        .iter()
        .filter(|(_, (pid, _))| *pid == peer_id)
        .map(|(&cid, _)| cid)
        .collect::<Vec<_>>()
        .into_iter()
        .filter_map(|cid| {
            state
                .membership
                .pending_identify
                .remove(&cid)
                .map(|(_, info)| (cid, info))
        })
        .collect();
    for (conn_id, info) in buffered_identify {
        apply_identify_info(
            swarm, state, config, policy, igd, status_tx, conn_id, peer_id, info,
        );
    }

    let local_version = state.membership.state.latest_version();
    let local_fingerprint = state.membership.latest_record_fingerprint();
    let local_removed_digest = state.membership.state.removed_list_digest();
    let records_differ = remote_version != local_version
        || (remote_fingerprint.is_some() && remote_fingerprint != local_fingerprint);
    if records_differ && remote_version > 0 {
        let (from, fallback) = if remote_version > local_version && local_version > 0 {
            (local_version.saturating_add(1), true)
        } else {
            (1, false)
        };
        send_state_request(
            swarm,
            state,
            peer_id,
            StateRequest::records(from, MAX_RECORDS_PAGE as u32),
            PendingStateOp::Records {
                peer: peer_id,
                from_version: from,
                fallback_from_one: fallback,
            },
            0,
        );
    }
    if remote_removed_digest != local_removed_digest && state.membership.state.latest_version() > 0
    {
        send_state_request(
            swarm,
            state,
            peer_id,
            StateRequest::removals(None, MAX_ITEMS_PAGE as u32),
            PendingStateOp::Removals { peer: peer_id },
            0,
        );
    }
    if state.membership.fetch_full_state {
        send_state_request(
            swarm,
            state,
            peer_id,
            StateRequest::summary(),
            PendingStateOp::Summary { peer: peer_id },
            0,
        );
    }
    neighbours::on_authenticated(swarm, state, config, peer_id);
    state.emit_status(status_tx);
}

enum LocalMutationCommit {
    Approve {
        outcome: Result<(), String>,
        approval: SignedMemberApproval,
        reply: oneshot::Sender<Result<SignedMemberApproval, String>>,
    },
    Remove {
        outcome: Result<(), String>,
        removal: SignedRemovedMember,
        reply: oneshot::Sender<Result<SignedRemovedMember, String>>,
    },
    Record {
        outcome: Result<(), String>,
        record: SignedNetworkRecord,
        reply: oneshot::Sender<Result<SignedNetworkRecord, String>>,
    },
    List {
        outcome: Result<(), String>,
        own: reliable::Own,
        reply: oneshot::Sender<Result<(), String>>,
    },
}

fn apply_local_mutation_commit(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    igd: &mut IgdSlot,
    persist: &PersistHandle,
    status_tx: &watch::Sender<NetStatus>,
    commit: LocalMutationCommit,
) {
    match commit {
        LocalMutationCommit::List {
            outcome,
            own,
            reply,
        } => reliable::saved(swarm, state, config, outcome, own, reply),
        LocalMutationCommit::Approve {
            outcome,
            approval,
            reply,
        } => {
            if let Err(error) = outcome {
                let _ = reply.send(Err(format!("saving membership state failed: {error}")));
                return;
            }
            if let Err(error) = state.membership.state.add_approval(approval.clone()) {
                let _ = reply.send(Err(error.to_string()));
                return;
            }
            if persist.has_dir() {
                persist.persist_shared(&state.membership.state);
            }
            push_state_to_peers(
                swarm,
                state,
                None,
                News {
                    approvals: vec![approval.envelope().clone()],
                    ..News::default()
                },
            );
            state.emit_status(status_tx);
            let _ = reply.send(Ok(approval));
        }
        LocalMutationCommit::Remove {
            outcome,
            removal,
            reply,
        } => {
            if let Err(error) = outcome {
                let _ = reply.send(Err(format!("saving membership state failed: {error}")));
                return;
            }
            let member_id = removal.member_id();
            if let Err(error) = state.membership.state.add_removal(removal.clone()) {
                let _ = reply.send(Err(error.to_string()));
                return;
            }
            state.membership.announcements.forget_member(&member_id);
            if persist.has_dir() {
                persist.persist_shared(&state.membership.state);
            }
            push_state_to_peers(
                swarm,
                state,
                None,
                News {
                    removals: vec![removal.envelope().clone()],
                    ..News::default()
                },
            );
            evict_member(swarm, state, config, status_tx, member_id, Instant::now());
            state.emit_status(status_tx);
            let _ = reply.send(Ok(removal));
        }
        LocalMutationCommit::Record {
            outcome,
            record,
            reply,
        } => {
            if let Err(error) = outcome {
                let _ = reply.send(Err(format!("saving membership state failed: {error}")));
                return;
            }
            if let Err(error) = state
                .membership
                .state
                .apply_record_chain(std::slice::from_ref(&record))
            {
                let _ = reply.send(Err(error.to_string()));
                return;
            }
            if persist.has_dir() {
                persist.persist_shared(&state.membership.state);
                persist.persist_trust(&state.membership.trust_anchor());
            }
            revalidate_after_chain_change(swarm, state, igd, config, persist, status_tx);
            push_state_to_peers(
                swarm,
                state,
                None,
                News {
                    records: vec![record.envelope().clone()],
                    ..News::default()
                },
            );
            state.emit_status(status_tx);
            let _ = reply.send(Ok(record));
        }
    }
}

fn revalidate_after_chain_change(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    igd: &mut IgdSlot,
    config: &NetConfig,
    persist: &PersistHandle,
    status_tx: &watch::Sender<NetStatus>,
) {
    state.membership.fetch_full_state = state.membership.is_local_admin();
    let local_member = state.membership.local_member_id();
    if state.membership.state.is_removed(&local_member) {
        handle_self_removed(swarm, state, igd, config, persist, status_tx);
        return;
    }
    state
        .membership
        .announcements
        .forget_without_pass(&state.membership.state);
    let known_admins = state.membership.state.known_admins();
    if let Some(pass) = state.membership.pass.as_ref()
        && let Ok(parts) =
            pass.verify_binding(&state.membership.state.network_id(), &state.local_owc_id)
        && !known_admins.contains(&parts.approved_by)
    {
        state.membership.pass = None;
        let peers: Vec<PeerId> = state.peer_addrs.keys().copied().collect();
        for peer in peers {
            let _ = swarm.disconnect_peer_id(peer);
        }
        state.peer_addrs.clear();
        state.membership.authenticated_peers.clear();
        state.active_lines.clear();
        state.held_lines.clear();
        state.dirty_registrations.clear();
        state.neighbours.clear();
        state
            .work
            .forget(|_| true, "this peer's pass is no longer valid");
        state.emit_status(status_tx);
        return;
    }
    let invalid_members: Vec<[u8; 32]> = state
        .membership
        .authenticated_peers
        .values()
        .filter(|auth| {
            state.membership.state.is_removed(&auth.member_id)
                || !known_admins.contains(&auth.approved_by)
        })
        .map(|auth| auth.member_id)
        .collect();
    let now = Instant::now();
    for member_id in invalid_members {
        evict_member(swarm, state, config, status_tx, member_id, now);
    }
}

fn fail_peer_auth(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer_id: PeerId,
    reason: String,
) {
    state.membership.pending_auth.remove(&peer_id);
    state.membership.authenticated_peers.remove(&peer_id);
    state
        .work
        .forget(|peer| *peer == peer_id, "peer is not authenticated");
    let conns: Vec<ConnectionId> = state
        .membership
        .unauth_peer_conns
        .remove(&peer_id)
        .map(|map| map.into_keys().collect())
        .unwrap_or_default();
    for conn_id in conns {
        state.membership.pending_identify.remove(&conn_id);
        if let Some(reply) = state.pending_dials.remove(&conn_id) {
            let _ = reply.send(Err(reason.clone()));
        }
        if let Some(via_op) = state.pending_via_ops.remove(&conn_id) {
            fail_outbound_op(&mut state.pending_punches, via_op.op, reason.clone());
        }
        #[cfg(test)]
        if let Some(raw_probe) = state.pending_raw_probe_dials.remove(&conn_id) {
            let _ = raw_probe.reply.send(Err(reason.clone()));
        }
    }
    if let Some(waiters) = state.pending_callbacks.remove(&peer_id) {
        for waiter in waiters {
            let _ = waiter.reply.send(Err(reason.clone()));
        }
    }
    for reply in state.peer_dials.remove(&peer_id).unwrap_or_default() {
        let _ = reply.send(Err(reason.clone()));
    }
    resolve_pending_punch(
        &mut state.pending_punches,
        &peer_id,
        Err(ConnectError::Unauthorized(reason)),
    );
    let _ = swarm.disconnect_peer_id(peer_id);
}

fn evict_member(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    status_tx: &watch::Sender<NetStatus>,
    member_id: [u8; 32],
    now: Instant,
) {
    let evicted: Vec<(PeerId, [u8; 32])> = state
        .membership
        .authenticated_peers
        .iter()
        .filter(|(_, auth)| auth.member_id == member_id)
        .map(|(&peer, auth)| (peer, auth.owc_peer_id))
        .collect();
    for (peer_id, owc_id) in evicted {
        state.membership.authenticated_peers.remove(&peer_id);
        state
            .work
            .forget(|peer| *peer == peer_id, "the asking member was removed");
        state.membership.pending_auth.remove(&peer_id);
        state.membership.unauth_peer_conns.remove(&peer_id);
        state.membership.syncing_peers.remove(&peer_id);
        state.peer_addrs.remove(&peer_id);
        state.held_lines.remove(&peer_id);
        state.dirty_registrations.remove(&peer_id);
        state
            .probe_capable_conns
            .retain(|_, info| info.peer_id != peer_id);
        state
            .observer_reports
            .retain(|_, report| report.peer_id != peer_id);
        state.inbox.retain(|msg| msg.from != owc_id);
        if let Some(waiters) = state.pending_callbacks.remove(&peer_id) {
            for waiter in waiters {
                let _ = waiter.reply.send(Err("member was removed".to_owned()));
            }
        }
        resolve_pending_punch(
            &mut state.pending_punches,
            &peer_id,
            Err(ConnectError::Unauthorized("member was removed".to_owned())),
        );
        let doomed_forwards: Vec<OutboundRequestId> = state
            .pending_forwards
            .iter()
            .filter(|(_, fwd)| fwd.caller == peer_id || fwd.target == peer_id)
            .map(|(&id, _)| id)
            .collect();
        for id in doomed_forwards {
            if let Some(fwd) = state.pending_forwards.remove(&id)
                && fwd.channel.is_open()
            {
                let _ = swarm.behaviour_mut().line.send_response(
                    fwd.channel,
                    WireResponse::error(ERR_UNAUTHORIZED, "member was removed"),
                );
            }
        }
        remove_active_line(swarm, state, config, peer_id, now);
        let _ = swarm.disconnect_peer_id(peer_id);
    }
    state.membership.resolve_sync_waiters();
    state.emit_status(status_tx);
}

fn handle_self_removed(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    igd: &mut IgdSlot,
    config: &NetConfig,
    persist: &PersistHandle,
    status_tx: &watch::Sender<NetStatus>,
) {
    if state.membership.self_removed {
        return;
    }
    state.membership.self_removed = true;
    persist.persist_shared(&state.membership.state);
    let peers: Vec<PeerId> = state
        .peer_addrs
        .keys()
        .chain(state.membership.unauth_peer_conns.keys())
        .copied()
        .collect();
    for peer in peers {
        let _ = swarm.disconnect_peer_id(peer);
    }
    state.membership.authenticated_peers.clear();
    state
        .work
        .forget(|_| true, "this peer's member was removed");
    state.membership.unauth_peer_conns.clear();
    state.membership.pending_auth.clear();
    state.peer_addrs.clear();
    state.active_lines.clear();
    state.held_lines.clear();
    state.dirty_registrations.clear();
    state.neighbours.clear();
    let _ = igd.maybe_start_remap(
        0,
        PublicOnly,
        config.igd_search_timeout,
        0,
        config.unmap_timeout,
        Instant::now(),
    );
    state.emit_status(status_tx);
}

fn send_pass_handshake(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer_id: PeerId,
    records: Vec<SignedEnvelope>,
    record_pages_sent: u32,
) {
    let Some(pass) = state.membership.pass.clone() else {
        return;
    };
    let request = PassRequest::handshake(
        state.membership.state.network_id(),
        pass,
        state.membership.state.latest_version(),
        state.membership.latest_record_fingerprint(),
        state.membership.state.removed_list_digest(),
        records,
    );
    let id = swarm.behaviour_mut().pass.send_request(&peer_id, request);
    state.membership.pending_pass_ops.insert(
        id,
        PendingPassOp::Handshake {
            peer: peer_id,
            record_pages_sent,
        },
    );
}

fn send_join_request(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer_id: PeerId,
    pages_fetched: u32,
) {
    let req_env = state
        .membership
        .pending_request
        .as_ref()
        .map(|req| req.envelope().clone());
    let from_version = state.membership.state.latest_version().saturating_add(1);
    let request = PassRequest::join(
        state.membership.state.network_id(),
        state.membership.local_member_id(),
        req_env,
        from_version,
    );
    let id = swarm.behaviour_mut().pass.send_request(&peer_id, request);
    state.membership.pending_pass_ops.insert(
        id,
        PendingPassOp::Join {
            peer: peer_id,
            pages_fetched,
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn handle_pass_event<P: DialPolicy>(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    policy: &P,
    igd: &mut IgdSlot,
    persist: &PersistHandle,
    status_tx: &watch::Sender<NetStatus>,
    event: request_response::Event<PassRequest, PassResponse>,
) {
    match event {
        request_response::Event::Message {
            peer,
            connection_id,
            message,
        } => match message {
            Message::Request {
                request, channel, ..
            } => handle_inbound_pass_request(
                swarm,
                state,
                config,
                policy,
                igd,
                persist,
                status_tx,
                peer,
                connection_id,
                request,
                channel,
            ),
            Message::Response {
                request_id,
                response,
            } => handle_outbound_pass_response(
                swarm, state, config, policy, igd, persist, status_tx, request_id, response,
            ),
        },
        request_response::Event::OutboundFailure {
            request_id, error, ..
        } => {
            let Some(op) = state.membership.pending_pass_ops.remove(&request_id) else {
                return;
            };
            match op {
                PendingPassOp::Handshake { peer, .. } => {
                    if state.membership.authenticated_peers.contains_key(&peer) {
                        return;
                    }
                    let has_unauth = state.membership.unauth_peer_conns.contains_key(&peer);
                    if has_unauth
                        && let Some(pending) = state.membership.pending_auth.get_mut(&peer)
                        && pending.retries < MAX_PASS_RETRIES
                    {
                        pending.retries += 1;
                        send_pass_handshake(swarm, state, peer, Vec::new(), 0);
                        return;
                    }
                    fail_peer_auth(swarm, state, peer, format!("handshake failed: {error}"));
                }
                PendingPassOp::Join { peer, .. } => {
                    let _ = swarm.disconnect_peer_id(peer);
                }
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_inbound_pass_request<P: DialPolicy>(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    policy: &P,
    igd: &mut IgdSlot,
    persist: &PersistHandle,
    status_tx: &watch::Sender<NetStatus>,
    peer: PeerId,
    connection_id: ConnectionId,
    request: PassRequest,
    channel: ResponseChannel<PassResponse>,
) {
    if request.version != PASS_VERSION {
        let _ = swarm.behaviour_mut().pass.send_response(
            channel,
            PassResponse::rejected(
                PASS_ERR_INVALID,
                "unsupported membership protocol version",
                None,
                Vec::new(),
            ),
        );
        fail_peer_auth(swarm, state, peer, "unsupported pass version".to_owned());
        return;
    }
    if state.membership.self_removed {
        let _ = swarm.behaviour_mut().pass.send_response(
            channel,
            PassResponse::rejected(PASS_ERR_REMOVED, "peer is removed", None, Vec::new()),
        );
        return;
    }
    if request.network_id[..] != state.membership.state.network_id() {
        let _ = swarm.behaviour_mut().pass.send_response(
            channel,
            PassResponse::rejected(PASS_ERR_NETWORK, "wrong network id", None, Vec::new()),
        );
        fail_peer_auth(swarm, state, peer, "wrong network id".to_owned());
        return;
    }

    match request.kind {
        PASS_KIND_HANDSHAKE => {
            let Some(local_pass) = state.membership.pass.clone() else {
                let _ = swarm.behaviour_mut().pass.send_response(
                    channel,
                    PassResponse::rejected(
                        PASS_ERR_PENDING,
                        "peer is waiting for approval",
                        None,
                        Vec::new(),
                    ),
                );
                return;
            };
            let Some(remote_owc_id) = owc_peer_id(&peer) else {
                let _ = swarm.behaviour_mut().pass.send_response(
                    channel,
                    PassResponse::rejected(
                        PASS_ERR_INVALID,
                        "peer id is not ed25519",
                        None,
                        Vec::new(),
                    ),
                );
                fail_peer_auth(swarm, state, peer, "non-ed25519 peer".to_owned());
                return;
            };
            if request.records.len() > MAX_HANDSHAKE_RECORDS {
                let _ = swarm.behaviour_mut().pass.send_response(
                    channel,
                    PassResponse::rejected(
                        PASS_ERR_INVALID,
                        "too many records in handshake",
                        None,
                        Vec::new(),
                    ),
                );
                fail_peer_auth(swarm, state, peer, "too many handshake records".to_owned());
                return;
            }
            let Some(remote_pass) = request.pass else {
                let _ = swarm.behaviour_mut().pass.send_response(
                    channel,
                    PassResponse::rejected(
                        PASS_ERR_INVALID,
                        "missing membership pass",
                        None,
                        Vec::new(),
                    ),
                );
                fail_peer_auth(swarm, state, peer, "missing membership pass".to_owned());
                return;
            };
            if let Err(error) =
                remote_pass.verify_binding(&state.membership.state.network_id(), &remote_owc_id)
            {
                let msg = error.to_string();
                let _ = swarm.behaviour_mut().pass.send_response(
                    channel,
                    PassResponse::rejected(PASS_ERR_INVALID, msg.clone(), None, Vec::new()),
                );
                fail_peer_auth(swarm, state, peer, msg);
                return;
            }
            if !request.records.is_empty() {
                let remote_ip = state.connection_remote_ips.get(&connection_id).copied();
                if !state
                    .membership
                    .allow_pass_records(remote_ip, Instant::now())
                {
                    let _ = swarm.behaviour_mut().pass.send_response(
                        channel,
                        PassResponse::rejected(
                            PASS_ERR_OVERLOADED,
                            "too many handshake record updates",
                            None,
                            Vec::new(),
                        ),
                    );
                    return;
                }
                match state.membership.apply_record_envelopes(&request.records) {
                    Ok(true) => {
                        persist.persist_shared(&state.membership.state);
                        persist.persist_trust(&state.membership.trust_anchor());
                        revalidate_after_chain_change(
                            swarm, state, igd, config, persist, status_tx,
                        );
                    }
                    Ok(false) => {}
                    Err(error) => {
                        let _ = swarm.behaviour_mut().pass.send_response(
                            channel,
                            PassResponse::rejected(
                                PASS_ERR_INVALID,
                                error.clone(),
                                None,
                                Vec::new(),
                            ),
                        );
                        fail_peer_auth(swarm, state, peer, error);
                        return;
                    }
                }
            }
            match state
                .membership
                .state
                .verify_peer_pass(&remote_pass, &remote_owc_id)
            {
                Ok(parts) => {
                    let local_version = state.membership.state.latest_version();
                    let local_fp = state.membership.latest_record_fingerprint();
                    let remote_fp = request.latest_record_fingerprint.map(|fp| *fp);
                    let reply_records = if local_version > request.latest_record_version {
                        state
                            .membership
                            .handshake_records_from(request.latest_record_version.saturating_add(1))
                            .0
                    } else if local_version > 0 && remote_fp.is_some() && remote_fp != local_fp {
                        state.membership.handshake_records_from(1).0
                    } else {
                        Vec::new()
                    };
                    let _ = swarm.behaviour_mut().pass.send_response(
                        channel,
                        PassResponse::ok(
                            local_pass,
                            local_version,
                            local_fp,
                            state.membership.state.removed_list_digest(),
                            reply_records,
                        ),
                    );
                    let auth = AuthenticatedPeer {
                        owc_peer_id: remote_owc_id,
                        member_id: parts.member_id,
                        approved_by: parts.approved_by,
                        latest_record_version: request.latest_record_version,
                        latest_record_fingerprint: remote_fp,
                        removed_list_digest: request
                            .removed_list_digest
                            .map(|d| *d)
                            .unwrap_or([0u8; 32]),
                    };
                    on_peer_authenticated(swarm, state, config, policy, igd, status_tx, peer, auth);
                }
                Err(PassError::UnknownAdmin(_))
                    if request.latest_record_version > state.membership.state.latest_version()
                        || (request.latest_record_version > 0
                            && request.latest_record_fingerprint.map(|fp| *fp)
                                != state.membership.latest_record_fingerprint()) =>
                {
                    let from = if request.latest_record_version
                        > state.membership.state.latest_version()
                        && state.membership.state.latest_version() > 0
                    {
                        state.membership.state.latest_version().saturating_add(1)
                    } else {
                        1
                    };
                    let _ = swarm
                        .behaviour_mut()
                        .pass
                        .send_response(channel, PassResponse::need_records(from));
                }
                Err(PassError::RemovedMember(member_id)) => {
                    let removal = state
                        .membership
                        .state
                        .removal(&member_id)
                        .map(|r| r.envelope().clone());
                    let records = state.membership.handshake_records_from(1).0;
                    let _ = swarm.behaviour_mut().pass.send_response(
                        channel,
                        PassResponse::rejected(
                            PASS_ERR_REMOVED,
                            "member is on the removed list",
                            removal,
                            records,
                        ),
                    );
                    state.membership.pending_auth.insert(
                        peer,
                        PendingAuth {
                            deadline: Instant::now() + Duration::from_millis(200),
                            handshake_sent: true,
                            retries: MAX_PASS_RETRIES,
                        },
                    );
                }
                Err(error) => {
                    let msg = error.to_string();
                    let _ = swarm.behaviour_mut().pass.send_response(
                        channel,
                        PassResponse::rejected(PASS_ERR_INVALID, msg.clone(), None, Vec::new()),
                    );
                    fail_peer_auth(swarm, state, peer, msg);
                }
            }
        }
        PASS_KIND_JOIN => {
            if state.membership.pass.is_none() {
                let _ = swarm.behaviour_mut().pass.send_response(
                    channel,
                    PassResponse::rejected(
                        PASS_ERR_PENDING,
                        "peer is waiting for approval",
                        None,
                        Vec::new(),
                    ),
                );
                return;
            }
            let now = Instant::now();
            let remote_ip = state.connection_remote_ips.get(&connection_id).copied();
            if !state.membership.allow_join(remote_ip, now) {
                let _ = swarm.behaviour_mut().pass.send_response(
                    channel,
                    PassResponse::rejected(
                        PASS_ERR_OVERLOADED,
                        "too many access requests",
                        None,
                        Vec::new(),
                    ),
                );
                return;
            }
            let Some(req_env) = request.access_request else {
                let _ = swarm.behaviour_mut().pass.send_response(
                    channel,
                    PassResponse::rejected(
                        PASS_ERR_INVALID,
                        "join check requires a signed access request",
                        None,
                        Vec::new(),
                    ),
                );
                return;
            };
            let signed_req = match SignedAccessRequest::from_envelope(req_env) {
                Ok(signed_req)
                    if signed_req.network_id() == state.membership.state.network_id() =>
                {
                    signed_req
                }
                _ => {
                    let _ = swarm.behaviour_mut().pass.send_response(
                        channel,
                        PassResponse::rejected(
                            PASS_ERR_INVALID,
                            "invalid access request",
                            None,
                            Vec::new(),
                        ),
                    );
                    return;
                }
            };
            let member_id = signed_req.member_id();
            if request.member_id.is_some_and(|id| id[..] != member_id) {
                let _ = swarm.behaviour_mut().pass.send_response(
                    channel,
                    PassResponse::rejected(
                        PASS_ERR_INVALID,
                        "access request member id mismatch",
                        None,
                        Vec::new(),
                    ),
                );
                return;
            }
            let from_version = request.from_version.unwrap_or(1).max(1);
            if let Some(removal) = state.membership.state.removal(&member_id) {
                let (records, has_more) = state.membership.handshake_records_from(from_version);
                let _ = swarm.behaviour_mut().pass.send_response(
                    channel,
                    PassResponse::join_status(
                        None,
                        Some(removal.envelope().clone()),
                        records,
                        has_more,
                        false,
                    ),
                );
                return;
            }
            if let Some(approval) = state.membership.state.approval(&member_id) {
                let (records, has_more) = state.membership.handshake_records_from(from_version);
                let _ = swarm.behaviour_mut().pass.send_response(
                    channel,
                    PassResponse::join_status(
                        Some(approval.envelope().clone()),
                        None,
                        records,
                        has_more,
                        false,
                    ),
                );
                return;
            }
            if state.membership.is_local_admin() {
                match state
                    .membership
                    .state
                    .add_access_request(signed_req.clone())
                {
                    Ok(true) => {
                        persist.persist_shared(&state.membership.state);
                        push_state_to_peers(
                            swarm,
                            state,
                            None,
                            News {
                                access_requests: vec![signed_req.envelope().clone()],
                                ..News::default()
                            },
                        );
                    }
                    Ok(false) => {}
                    Err(error) => {
                        let _ = swarm.behaviour_mut().pass.send_response(
                            channel,
                            PassResponse::rejected(
                                PASS_ERR_OVERLOADED,
                                error.to_string(),
                                None,
                                Vec::new(),
                            ),
                        );
                        return;
                    }
                }
            } else {
                push_state_to_peers(
                    swarm,
                    state,
                    None,
                    News {
                        access_requests: vec![signed_req.envelope().clone()],
                        ..News::default()
                    },
                );
            }
            let _ = swarm.behaviour_mut().pass.send_response(
                channel,
                PassResponse::join_status(None, None, Vec::new(), false, true),
            );
        }
        _ => {
            let _ = swarm.behaviour_mut().pass.send_response(
                channel,
                PassResponse::rejected(
                    PASS_ERR_INVALID,
                    "unknown membership request kind",
                    None,
                    Vec::new(),
                ),
            );
            fail_peer_auth(swarm, state, peer, "unknown pass kind".to_owned());
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_outbound_pass_response<P: DialPolicy>(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    policy: &P,
    igd: &mut IgdSlot,
    persist: &PersistHandle,
    status_tx: &watch::Sender<NetStatus>,
    request_id: OutboundRequestId,
    response: PassResponse,
) {
    let Some(op) = state.membership.pending_pass_ops.remove(&request_id) else {
        return;
    };
    if response.version != PASS_VERSION {
        if let PendingPassOp::Handshake { peer, .. } = op {
            fail_peer_auth(
                swarm,
                state,
                peer,
                "unsupported pass response version".to_owned(),
            );
        }
        return;
    }
    match op {
        PendingPassOp::Handshake {
            peer,
            record_pages_sent,
        } => match response.kind {
            PASS_RESP_OK => {
                let Some(remote_owc_id) = owc_peer_id(&peer) else {
                    fail_peer_auth(swarm, state, peer, "non-ed25519 peer".to_owned());
                    return;
                };
                if response.records.len() > MAX_HANDSHAKE_RECORDS {
                    fail_peer_auth(swarm, state, peer, "too many handshake records".to_owned());
                    return;
                }
                let Some(remote_pass) = response.pass else {
                    fail_peer_auth(
                        swarm,
                        state,
                        peer,
                        "missing remote membership pass".to_owned(),
                    );
                    return;
                };
                if let Err(error) =
                    remote_pass.verify_binding(&state.membership.state.network_id(), &remote_owc_id)
                {
                    fail_peer_auth(swarm, state, peer, error.to_string());
                    return;
                }
                if !response.records.is_empty() {
                    match state.membership.apply_record_envelopes(&response.records) {
                        Ok(true) => {
                            persist.persist_shared(&state.membership.state);
                            persist.persist_trust(&state.membership.trust_anchor());
                            revalidate_after_chain_change(
                                swarm, state, igd, config, persist, status_tx,
                            );
                        }
                        Ok(false) => {}
                        Err(error) => {
                            fail_peer_auth(swarm, state, peer, error);
                            return;
                        }
                    }
                }
                match state
                    .membership
                    .state
                    .verify_peer_pass(&remote_pass, &remote_owc_id)
                {
                    Ok(parts) => {
                        let auth = AuthenticatedPeer {
                            owc_peer_id: remote_owc_id,
                            member_id: parts.member_id,
                            approved_by: parts.approved_by,
                            latest_record_version: response.latest_record_version,
                            latest_record_fingerprint: response
                                .latest_record_fingerprint
                                .map(|fp| *fp),
                            removed_list_digest: response
                                .removed_list_digest
                                .map(|d| *d)
                                .unwrap_or([0u8; 32]),
                        };
                        on_peer_authenticated(
                            swarm, state, config, policy, igd, status_tx, peer, auth,
                        );
                    }
                    Err(error) => {
                        fail_peer_auth(swarm, state, peer, error.to_string());
                    }
                }
            }
            PASS_RESP_NEED_RECORDS => {
                if record_pages_sent >= MAX_JOIN_RECORD_PAGES {
                    fail_peer_auth(
                        swarm,
                        state,
                        peer,
                        "peer exceeded handshake record recovery page limit".to_owned(),
                    );
                    return;
                }
                let from = response.need_from_version.unwrap_or(1).max(1);
                let (records, _) = state.membership.handshake_records_from(from);
                if records.is_empty() {
                    fail_peer_auth(
                        swarm,
                        state,
                        peer,
                        "cannot supply requested network records".to_owned(),
                    );
                    return;
                }
                send_pass_handshake(swarm, state, peer, records, record_pages_sent + 1);
            }
            PASS_RESP_REJECTED => {
                if response.error_code == Some(PASS_ERR_REMOVED)
                    && !response.records.is_empty()
                    && response.records.len() <= MAX_HANDSHAKE_RECORDS
                    && state
                        .membership
                        .apply_record_envelopes(&response.records)
                        .is_ok()
                    && let Some(removal_env) = response.removal
                    && let Ok(removal) = SignedRemovedMember::from_envelope(removal_env)
                    && state.membership.state.add_removal(removal).is_ok()
                    && state
                        .membership
                        .state
                        .is_removed(&state.membership.local_member_id())
                {
                    handle_self_removed(swarm, state, igd, config, persist, status_tx);
                    return;
                }
                let msg = response
                    .error_message
                    .unwrap_or_else(|| "membership pass rejected".to_owned());
                fail_peer_auth(swarm, state, peer, msg);
            }
            _ => {
                fail_peer_auth(swarm, state, peer, "unexpected pass response".to_owned());
            }
        },
        PendingPassOp::Join {
            peer,
            pages_fetched,
        } => {
            if response.kind == PASS_RESP_JOIN_STATUS
                && !response.records.is_empty()
                && response.records.len() <= MAX_HANDSHAKE_RECORDS
                && state
                    .membership
                    .apply_record_envelopes(&response.records)
                    .is_ok()
            {
                persist.persist_shared(&state.membership.state);
                persist.persist_trust(&state.membership.trust_anchor());
                if let Some(removal_env) = response.removal
                    && let Ok(removal) = SignedRemovedMember::from_envelope(removal_env)
                    && state.membership.state.add_removal(removal).is_ok()
                    && state
                        .membership
                        .state
                        .is_removed(&state.membership.local_member_id())
                {
                    handle_self_removed(swarm, state, igd, config, persist, status_tx);
                    return;
                }
                if let Some(approval_env) = response.approval
                    && let Ok(approval) = SignedMemberApproval::from_envelope(approval_env)
                    && approval.member_id() == state.membership.local_member_id()
                    && state
                        .membership
                        .state
                        .add_approval(approval.clone())
                        .is_ok()
                    && let Ok(pass) =
                        PeerPass::sign(&approval, state.local_owc_id, &state.membership.member_key)
                {
                    state.membership.pass = Some(pass.clone());
                    state.membership.pending_request = None;
                    let trust = state.membership.trust_anchor();
                    persist.persist_pass_and_trust(&pass, &trust, &state.membership.state);
                    state.emit_status(status_tx);
                    state.membership.pending_auth.insert(
                        peer,
                        PendingAuth {
                            deadline: Instant::now() + config.auth_timeout,
                            handshake_sent: true,
                            retries: 0,
                        },
                    );
                    send_pass_handshake(swarm, state, peer, Vec::new(), 0);
                    return;
                }
                if response.has_more_records == Some(true)
                    && pages_fetched + 1 < MAX_JOIN_RECORD_PAGES
                {
                    state.membership.pending_auth.insert(
                        peer,
                        PendingAuth {
                            deadline: Instant::now() + config.auth_timeout,
                            handshake_sent: true,
                            retries: 0,
                        },
                    );
                    send_join_request(swarm, state, peer, pages_fetched + 1);
                    return;
                }
            }
            let _ = swarm.disconnect_peer_id(peer);
        }
    }
}

fn send_state_request(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer: PeerId,
    request: StateRequest,
    op: PendingStateOp,
    retries: u8,
) {
    let sent = StateRequest {
        neighbour: state.neighbours.is_tied(&peer),
        ..request.clone()
    };
    let id = swarm.behaviour_mut().state.send_request(&peer, sent);
    state.membership.pending_state_ops.insert(
        id,
        PendingStateRequest {
            sent: Instant::now(),
            op,
            request,
            retries,
        },
    );
}

fn push_state_to_peers(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    exclude: Option<PeerId>,
    news: News,
) {
    if news.is_empty() {
        return;
    }
    let neighbours = state.neighbours();
    let admins: BTreeSet<PeerId> = if news.access_requests.is_empty() {
        BTreeSet::new()
    } else {
        state
            .peer_addrs
            .keys()
            .filter(|peer| {
                state
                    .membership
                    .authenticated_peers
                    .get(peer)
                    .is_some_and(|auth| state.membership.is_member_admin(&auth.member_id))
            })
            .copied()
            .collect()
    };
    let shared = News {
        access_requests: Vec::new(),
        ..news.clone()
    };
    let peers: BTreeSet<PeerId> = neighbours.union(&admins).copied().collect();
    for peer in peers {
        if exclude == Some(peer) {
            continue;
        }
        let mut to_peer = if neighbours.contains(&peer) {
            shared.clone()
        } else {
            News::default()
        };
        if admins.contains(&peer) {
            to_peer.access_requests = news.access_requests.clone();
        }
        if to_peer.is_empty() {
            continue;
        }
        send_state_request(
            swarm,
            state,
            peer,
            StateRequest::push(to_peer),
            PendingStateOp::Push,
            0,
        );
    }
}

fn start_full_pull_all(swarm: &mut Swarm<Behaviour>, state: &mut LoopState) {
    let neighbours = state.neighbours();
    let peers: Vec<PeerId> = if neighbours.is_empty() {
        state.peer_addrs.keys().copied().collect()
    } else {
        neighbours.into_iter().collect()
    };
    for peer in peers {
        state.membership.syncing_peers.insert(peer);
        send_state_request(
            swarm,
            state,
            peer,
            StateRequest::summary(),
            PendingStateOp::Summary { peer },
            0,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_state_event(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    igd: &mut IgdSlot,
    persist: &PersistHandle,
    status_tx: &watch::Sender<NetStatus>,
    event: request_response::Event<StateRequest, StateResponse>,
) {
    match event {
        request_response::Event::Message {
            peer,
            connection_id,
            message,
        } => match message {
            Message::Request {
                request, channel, ..
            } => handle_inbound_state_request(
                swarm,
                state,
                config,
                igd,
                persist,
                status_tx,
                peer,
                connection_id,
                request,
                channel,
            ),
            Message::Response {
                request_id,
                response,
            } => handle_outbound_state_response(
                swarm, state, config, igd, persist, status_tx, request_id, response,
            ),
        },
        request_response::Event::OutboundFailure {
            request_id, error, ..
        } => {
            #[cfg(test)]
            if let Some(reply) = state.pending_raw_state_ops.remove(&request_id) {
                let _ = reply.send(Err(error.to_string()));
                return;
            }
            if let Some(pending) = state.membership.pending_state_ops.remove(&request_id) {
                if pending.op.is_the_lists() {
                    if let PendingStateOp::There { waiter } = pending.op {
                        reliable::failed_there(state, waiter);
                    }
                    reliable::ask_failed(swarm, state, &pending.op);
                    if let Some((part, peer)) = diary::state_part(&pending.op) {
                        config.diary.write(diary::state_answer(
                            &peer,
                            part,
                            pending.sent.elapsed(),
                            Some(error.to_string()),
                        ));
                    }
                    return;
                }
                if let PendingStateOp::Neighbour { peer } = pending.op {
                    neighbours::answered(swarm, state, config, peer, neighbours::Answer::Failed);
                    return;
                }
                if let PendingStateOp::Numbers { peer, .. } | PendingStateOp::Fetch { peer, .. } =
                    pending.op
                {
                    announce::pull_failed(swarm, state, peer);
                }
                let peer = match &pending.op {
                    PendingStateOp::Numbers { .. } | PendingStateOp::Fetch { .. } => None,
                    op => op.peer(),
                };
                if let Some((part, peer)) = diary::state_part(&pending.op) {
                    config.diary.write(diary::state_answer(
                        &peer,
                        part,
                        pending.sent.elapsed(),
                        Some(error.to_string()),
                    ));
                }
                if let Some(peer) = peer {
                    if pending.retries < 2 && state.has_normal_connection(&peer) {
                        send_state_request(
                            swarm,
                            state,
                            peer,
                            pending.request,
                            pending.op,
                            pending.retries + 1,
                        );
                        return;
                    }
                    state.membership.syncing_peers.remove(&peer);
                    state
                        .membership
                        .fail_sync_waiters(format!("state sync failed: {error}"));
                }
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_inbound_state_request(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    igd: &mut IgdSlot,
    persist: &PersistHandle,
    status_tx: &watch::Sender<NetStatus>,
    peer: PeerId,
    connection_id: ConnectionId,
    request: StateRequest,
    channel: ResponseChannel<StateResponse>,
) {
    if swarm.behaviour().probe.is_probe_connection(&connection_id)
        || !state.membership.authenticated_peers.contains_key(&peer)
    {
        let _ = swarm.behaviour_mut().state.send_response(
            channel,
            StateResponse::error(STATE_ERR_UNAUTHORIZED, "peer is not authenticated"),
        );
        return;
    }
    if request.version != STATE_VERSION {
        let _ = swarm.behaviour_mut().state.send_response(
            channel,
            StateResponse::error(STATE_ERR_INVALID, "unsupported state protocol version"),
        );
        return;
    }
    if request.kind == STATE_REQ_LET_GO {
        let changed = neighbours::let_go_by(swarm, state, config, peer);
        let _ = swarm
            .behaviour_mut()
            .state
            .send_response(channel, StateResponse::accepted());
        if changed {
            state.emit_status(status_tx);
        }
        return;
    }
    let counts = request
        .neighbour
        .then(|| neighbours::heard_from(state, peer));
    if !state.membership.allow_state_request(peer, Instant::now()) {
        answer_state(
            swarm,
            channel,
            counts,
            StateResponse::error(STATE_ERR_OVERLOADED, "state request rate limit exceeded"),
        );
        return;
    }

    match request.kind {
        STATE_REQ_SUMMARY => {
            answer_state(
                swarm,
                channel,
                counts,
                StateResponse::summary(state.summary()),
            );
            if let Some(asker) = request.asker {
                reliable::hear(state, peer, &asker);
                neighbours::compare_back(swarm, state, peer, &asker);
            }
        }
        STATE_REQ_NEIGHBOUR => {
            let answer = neighbours::asked_by(state, config, peer);
            let _ = swarm.behaviour_mut().state.send_response(channel, answer);
            state.emit_status(status_tx);
        }
        STATE_REQ_NOTE_IDS => {
            answer_state(swarm, channel, counts, reliable::answer_note_ids(state));
        }
        STATE_REQ_NOTES => {
            if request.wanted_notes.len() > MAX_PUSH_ITEMS {
                answer_state(
                    swarm,
                    channel,
                    counts,
                    StateResponse::error(STATE_ERR_INVALID, "asked for too many notes"),
                );
                return;
            }
            let answer = reliable::answer_notes(state, &request.wanted_notes);
            answer_state(swarm, channel, counts, answer);
        }
        STATE_REQ_RESTART => {
            answer_state(swarm, channel, counts, reliable::answer_restart(state));
        }
        STATE_REQ_BASE => {
            let answer = reliable::answer_base(state, request.list.as_ref());
            #[cfg(test)]
            let answer = if config.hand_no_list
                || request
                    .list
                    .is_some_and(|mark| config.hand_no_list_for == Some(mark.shift))
            {
                reliable::answer_base(state, None)
            } else {
                answer
            };
            #[cfg(test)]
            if config.hold_list_answers {
                state.held_list_answers.push((
                    channel,
                    StateResponse {
                        neighbour: counts,
                        ..answer
                    },
                ));
                return;
            }
            answer_state(swarm, channel, counts, answer);
        }
        STATE_REQ_THERE => {
            answer_state(swarm, channel, counts, StateResponse::accepted());
        }
        STATE_REQ_ANNOUNCEMENT_NUMBERS => {
            let after = request.after_member.map(|id| *id);
            let answer = announce::numbers_answer(state, after);
            #[cfg(test)]
            let answer = out_of_order_if_asked(config, answer);
            answer_state(swarm, channel, counts, answer);
        }
        STATE_REQ_ANNOUNCEMENTS => {
            if request.peers.len() > MAX_PUSH_ITEMS {
                answer_state(
                    swarm,
                    channel,
                    counts,
                    StateResponse::error(STATE_ERR_INVALID, "asked for too many announcements"),
                );
                return;
            }
            let answer = announce::fetch_answer(state, &request.peers);
            answer_state(swarm, channel, counts, answer);
        }
        STATE_REQ_RECORDS => {
            let from = request.from_version.unwrap_or(1).max(1);
            let limit = request.limit.unwrap_or(MAX_RECORDS_PAGE as u32);
            let (items, has_more) = state.membership.page_records(from, limit);
            answer_state(
                swarm,
                channel,
                counts,
                StateResponse::items(items, has_more),
            );
        }
        STATE_REQ_REMOVALS => {
            let after = request.after_member.map(|id| *id);
            let limit = request.limit.unwrap_or(MAX_ITEMS_PAGE as u32);
            let (items, has_more) =
                MembershipRuntime::page_map(state.membership.state.removals(), after, limit, |r| {
                    r.envelope().clone()
                });
            answer_state(
                swarm,
                channel,
                counts,
                StateResponse::items(items, has_more),
            );
        }
        STATE_REQ_MEMBERS => {
            let after = request.after_member.map(|id| *id);
            let limit = request.limit.unwrap_or(MAX_ITEMS_PAGE as u32);
            let (items, has_more) = MembershipRuntime::page_map(
                state.membership.state.approvals(),
                after,
                limit,
                |a| a.envelope().clone(),
            );
            answer_state(
                swarm,
                channel,
                counts,
                StateResponse::items(items, has_more),
            );
        }
        STATE_REQ_REQUESTS => {
            let caller_is_admin = state
                .membership
                .authenticated_peers
                .get(&peer)
                .is_some_and(|auth| state.membership.is_member_admin(&auth.member_id));
            if !caller_is_admin {
                answer_state(
                    swarm,
                    channel,
                    counts,
                    StateResponse::error(
                        STATE_ERR_UNAUTHORIZED,
                        "only admins may fetch access requests",
                    ),
                );
                return;
            }
            let after = request.after_member.map(|id| *id);
            let limit = request.limit.unwrap_or(MAX_ITEMS_PAGE as u32);
            let (items, has_more) = MembershipRuntime::page_map(
                state.membership.state.access_requests(),
                after,
                limit,
                |r| r.envelope().clone(),
            );
            answer_state(
                swarm,
                channel,
                counts,
                StateResponse::items(items, has_more),
            );
        }
        STATE_REQ_PUSH => {
            if request.records.len() > MAX_PUSH_ITEMS
                || request.removals.len() > MAX_PUSH_ITEMS
                || request.approvals.len() > MAX_PUSH_ITEMS
                || request.access_requests.len() > MAX_PUSH_ITEMS
                || request.announcements.len() > MAX_PUSH_ITEMS
                || request.notes.len() > MAX_PUSH_ITEMS
                || request.restarts.len() > MAX_PUSH_ITEMS
            {
                answer_state(
                    swarm,
                    channel,
                    counts,
                    StateResponse::error(STATE_ERR_INVALID, "push batch exceeds limit"),
                );
                return;
            }
            let caller_is_admin = state
                .membership
                .authenticated_peers
                .get(&peer)
                .is_some_and(|auth| state.membership.is_member_admin(&auth.member_id));
            let mut changed = false;
            let mut gossip_records = Vec::new();
            if !request.records.is_empty()
                && state
                    .membership
                    .apply_record_envelopes(&request.records)
                    .unwrap_or(false)
            {
                changed = true;
                gossip_records = request.records.clone();
                persist.persist_trust(&state.membership.trust_anchor());
                revalidate_after_chain_change(swarm, state, igd, config, persist, status_tx);
            }
            let (added_approvals, _) = state
                .membership
                .apply_approval_envelopes(&request.approvals);
            if !added_approvals.is_empty() {
                changed = true;
            }
            let (added_removals, _) = state.membership.apply_removal_envelopes(&request.removals);
            let takes_requests = !request.access_requests.is_empty()
                && state.membership.is_local_admin()
                && (caller_is_admin
                    || (request.access_requests.len() <= 1
                        && state.membership.allow_request_forward(peer, Instant::now())));
            let added_requests = if takes_requests {
                state
                    .membership
                    .apply_request_envelopes(&request.access_requests)
                    .0
            } else {
                Vec::new()
            };
            let already_approved: Vec<SignedEnvelope> = if takes_requests {
                request
                    .access_requests
                    .iter()
                    .filter_map(|envelope| {
                        SignedAccessRequest::from_envelope(envelope.clone()).ok()
                    })
                    .filter_map(|asked| state.membership.state.approval_answering(&asked).cloned())
                    .map(|approval| approval.envelope().clone())
                    .collect()
            } else {
                Vec::new()
            };
            if !already_approved.is_empty() {
                send_state_request(
                    swarm,
                    state,
                    peer,
                    StateRequest::push(News {
                        approvals: already_approved,
                        ..News::default()
                    }),
                    PendingStateOp::Push,
                    0,
                );
            }
            if !added_requests.is_empty() {
                changed = true;
            }
            answer_state(swarm, channel, counts, StateResponse::accepted());
            if !added_removals.is_empty() {
                changed = true;
                let now = Instant::now();
                for removal in &added_removals {
                    if removal.member_id() == state.membership.local_member_id() {
                        handle_self_removed(swarm, state, igd, config, persist, status_tx);
                        return;
                    }
                    evict_member(swarm, state, config, status_tx, removal.member_id(), now);
                }
            }
            if changed {
                persist.persist_shared(&state.membership.state);
                push_state_to_peers(
                    swarm,
                    state,
                    Some(peer),
                    News {
                        records: gossip_records,
                        removals: added_removals
                            .iter()
                            .map(|r| r.envelope().clone())
                            .collect(),
                        approvals: added_approvals
                            .iter()
                            .map(|a| a.envelope().clone())
                            .collect(),
                        access_requests: added_requests
                            .iter()
                            .map(|r| r.envelope().clone())
                            .collect(),
                        announcements: Vec::new(),
                        notes: Vec::new(),
                        restarts: Vec::new(),
                    },
                );
            }
            if !request.notes.is_empty() || !request.restarts.is_empty() {
                reliable::take_in(swarm, state, Some(peer), &request.notes, &request.restarts);
            }
            #[cfg(test)]
            {
                state.announcements_heard += request.announcements.len();
            }
            if !request.announcements.is_empty() {
                announce::take_in(swarm, state, peer, &request.announcements);
            }
            state.emit_status(status_tx);
        }
        _ => {
            answer_state(
                swarm,
                channel,
                counts,
                StateResponse::error(STATE_ERR_INVALID, "unknown state request kind"),
            );
        }
    }
}

fn on_the_lists_answer(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    op: PendingStateOp,
    response: StateResponse,
    answered: impl Fn(Option<String>),
) {
    if let PendingStateOp::There { waiter } = op {
        reliable::answered_there(state, waiter);
        return;
    }
    if response.version != STATE_VERSION || response.kind == STATE_RESP_ERROR {
        answered(Some(
            response
                .error_message
                .unwrap_or_else(|| "state request rejected".to_owned()),
        ));
        reliable::ask_failed(swarm, state, &op);
        return;
    }
    match op {
        PendingStateOp::NoteIds { peer } => {
            if response.kind != STATE_RESP_NOTE_IDS {
                answered(Some("the answer was not the kind asked for".to_owned()));
                return;
            }
            answered(None);
            reliable::on_note_ids(swarm, state, peer, &response.note_ids);
        }
        PendingStateOp::Notes { peer, rest } => {
            if response.kind != STATE_RESP_ITEMS {
                answered(Some("the answer was not the kind asked for".to_owned()));
                return;
            }
            let items: Vec<_> = response.items.into_iter().take(MAX_PUSH_ITEMS).collect();
            let refused = reliable::on_notes(swarm, state, peer, &items, rest);
            answered(diary::items_problem(response.kind, refused));
        }
        PendingStateOp::Restart { peer } => {
            if response.kind != STATE_RESP_ITEMS {
                answered(Some("the answer was not the kind asked for".to_owned()));
                return;
            }
            let items: Vec<_> = response.items.into_iter().take(1).collect();
            let refused = reliable::take_in(swarm, state, Some(peer), &[], &items);
            answered(diary::items_problem(response.kind, refused));
        }
        PendingStateOp::Base { peer, mark } => {
            if response.kind != STATE_RESP_BASE {
                answered(Some("the answer was not the kind asked for".to_owned()));
                reliable::ask_failed(swarm, state, &op);
                return;
            }
            answered(reliable::on_base(
                swarm,
                state,
                config,
                peer,
                mark,
                response.base,
            ));
        }
        PendingStateOp::Fixed { peer, mark } => {
            if response.kind != STATE_RESP_BASE {
                answered(Some("the answer was not the kind asked for".to_owned()));
                reliable::ask_failed(swarm, state, &op);
                return;
            }
            answered(reliable::on_fixed(swarm, state, peer, mark, response.base));
        }
        _ => {}
    }
}

fn answer_state(
    swarm: &mut Swarm<Behaviour>,
    channel: ResponseChannel<StateResponse>,
    counts: Option<bool>,
    response: StateResponse,
) {
    let _ = swarm.behaviour_mut().state.send_response(
        channel,
        StateResponse {
            neighbour: counts,
            ..response
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn handle_outbound_state_response(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    igd: &mut IgdSlot,
    persist: &PersistHandle,
    status_tx: &watch::Sender<NetStatus>,
    request_id: OutboundRequestId,
    response: StateResponse,
) {
    #[cfg(test)]
    if let Some(reply) = state.pending_raw_state_ops.remove(&request_id) {
        let _ = reply.send(Ok(response));
        return;
    }
    let Some(pending) = state.membership.pending_state_ops.remove(&request_id) else {
        return;
    };
    let part = diary::state_part(&pending.op);
    let took = pending.sent.elapsed();
    let answered = |problem: Option<String>| {
        if let Some((part, peer)) = part {
            config
                .diary
                .write(diary::state_answer(&peer, part, took, problem));
        }
    };
    let op = pending.op;
    if let PendingStateOp::Neighbour { peer } = op {
        let answer = if response.version == STATE_VERSION {
            neighbours::Answer::of(&response)
        } else {
            neighbours::Answer::Failed
        };
        neighbours::answered(swarm, state, config, peer, answer);
        state.emit_status(status_tx);
        return;
    }
    if let (Some(peer), Some(counts)) = (op.peer(), response.neighbour)
        && neighbours::told(swarm, state, config, peer, counts)
    {
        state.emit_status(status_tx);
    }
    if op.is_the_lists() {
        on_the_lists_answer(swarm, state, config, op, response, answered);
        return;
    }
    if response.version != STATE_VERSION || response.kind == STATE_RESP_ERROR {
        if let PendingStateOp::Numbers { peer, .. } | PendingStateOp::Fetch { peer, .. } = op {
            if response.version == STATE_VERSION
                && response.error_code == Some(STATE_ERR_OVERLOADED)
                && announce::pause_pull(state, peer, pending.request, op, Instant::now())
            {
                answered(Some(
                    "asked too often, so asking again in a second".to_owned(),
                ));
                return;
            }
            answered(Some(
                response
                    .error_message
                    .unwrap_or_else(|| "state request rejected".to_owned()),
            ));
            announce::pull_failed(swarm, state, peer);
            return;
        }
        if let Some(peer) = op.peer() {
            let msg = response
                .error_message
                .unwrap_or_else(|| "state request rejected".to_owned());
            answered(Some(msg.clone()));
            state.membership.syncing_peers.remove(&peer);
            state.membership.fail_sync_waiters(msg);
        }
        return;
    }

    match op {
        PendingStateOp::Push
        | PendingStateOp::LetGo
        | PendingStateOp::Neighbour { .. }
        | PendingStateOp::NoteIds { .. }
        | PendingStateOp::Notes { .. }
        | PendingStateOp::Restart { .. }
        | PendingStateOp::Base { .. }
        | PendingStateOp::Fixed { .. }
        | PendingStateOp::There { .. } => {}
        PendingStateOp::Numbers { peer, pages } => {
            if response.kind == STATE_RESP_NUMBERS {
                answered(None);
                let after = announce::after_of(&pending.request);
                announce::on_numbers(swarm, state, peer, pages, after, &response);
            } else {
                answered(Some("the answer was not the kind asked for".to_owned()));
                announce::pull_failed(swarm, state, peer);
            }
        }
        PendingStateOp::Fetch {
            peer,
            rest,
            next,
            pages,
        } => {
            if response.kind == STATE_RESP_ITEMS {
                let items: Vec<_> = response.items.into_iter().take(MAX_PUSH_ITEMS).collect();
                announce::went_on(state, &peer);
                let refused = announce::take_in(swarm, state, peer, &items);
                answered(diary::items_problem(STATE_RESP_ITEMS, refused));
                state.emit_status(status_tx);
                announce::fetch_next(swarm, state, peer, rest, next, pages);
            } else {
                answered(diary::items_problem(response.kind, 0));
                announce::pull_failed(swarm, state, peer);
            }
        }
        PendingStateOp::Summary { peer } => {
            let Some(summary) = response.summary else {
                answered(Some("the answer had no summary".to_owned()));
                state.membership.syncing_peers.remove(&peer);
                state.membership.resolve_sync_waiters();
                return;
            };
            if summary.announcement_fingerprint[..] != state.membership.announcements.fingerprint()
            {
                announce::start_pull(swarm, state, peer);
            }
            reliable::on_summary(swarm, state, peer, &summary);
            let local_version = state.membership.state.latest_version();
            let local_fp = state.membership.latest_record_fingerprint();
            let remote_fp = summary.latest_record_fingerprint.map(|fp| *fp);
            let records_differ = summary.latest_record_version != local_version
                || (remote_fp.is_some() && remote_fp != local_fp);
            let explicit_sync = state.membership.syncing_peers.contains(&peer);
            if records_differ && summary.latest_record_version > 0 {
                let (from, fallback) =
                    if summary.latest_record_version > local_version && local_version > 0 {
                        (local_version.saturating_add(1), true)
                    } else {
                        (1, false)
                    };
                send_state_request(
                    swarm,
                    state,
                    peer,
                    StateRequest::records(from, MAX_RECORDS_PAGE as u32),
                    PendingStateOp::Records {
                        peer,
                        from_version: from,
                        fallback_from_one: fallback,
                    },
                    0,
                );
            } else {
                let mut started_followup = false;
                if explicit_sync
                    || summary.removed_list_digest[..]
                        != state.membership.state.removed_list_digest()
                {
                    started_followup = true;
                    send_state_request(
                        swarm,
                        state,
                        peer,
                        StateRequest::removals(None, MAX_ITEMS_PAGE as u32),
                        PendingStateOp::Removals { peer },
                        0,
                    );
                }
                if !explicit_sync {
                    if state.membership.fetch_full_state
                        && summary.member_list_digest[..]
                            != state.membership.state.member_list_digest()
                    {
                        send_state_request(
                            swarm,
                            state,
                            peer,
                            StateRequest::members(None, MAX_ITEMS_PAGE as u32),
                            PendingStateOp::Members { peer },
                            0,
                        );
                    }
                    if state.membership.requests_differ(&summary, &peer) {
                        send_state_request(
                            swarm,
                            state,
                            peer,
                            StateRequest::access_requests(None, MAX_ITEMS_PAGE as u32),
                            PendingStateOp::Requests { peer },
                            0,
                        );
                    }
                }
                if !started_followup {
                    state.membership.syncing_peers.remove(&peer);
                    state.membership.resolve_sync_waiters();
                }
            }
        }
        PendingStateOp::Records {
            peer,
            from_version,
            fallback_from_one,
        } => {
            if response.kind != STATE_RESP_ITEMS {
                answered(diary::items_problem(response.kind, 0));
                state.membership.syncing_peers.remove(&peer);
                state.membership.resolve_sync_waiters();
                return;
            }
            let last_version = response
                .items
                .last()
                .and_then(|env| SignedNetworkRecord::from_envelope(env.clone()).ok())
                .map(|r| r.version());
            let applied = if response.items.is_empty() {
                Ok(false)
            } else {
                state.membership.apply_record_envelopes(&response.items)
            };
            answered(applied.as_ref().err().cloned());
            match applied {
                Ok(true) => {
                    persist.persist_shared(&state.membership.state);
                    persist.persist_trust(&state.membership.trust_anchor());
                    revalidate_after_chain_change(swarm, state, igd, config, persist, status_tx);
                    state.emit_status(status_tx);
                }
                Ok(false) => {}
                Err(_) if fallback_from_one && from_version > 1 => {
                    send_state_request(
                        swarm,
                        state,
                        peer,
                        StateRequest::records(1, MAX_RECORDS_PAGE as u32),
                        PendingStateOp::Records {
                            peer,
                            from_version: 1,
                            fallback_from_one: false,
                        },
                        0,
                    );
                    return;
                }
                Err(_) => {
                    state.membership.syncing_peers.remove(&peer);
                    state.membership.resolve_sync_waiters();
                    return;
                }
            }
            if response.has_more
                && let Some(last) = last_version
            {
                let next_from = last.saturating_add(1);
                send_state_request(
                    swarm,
                    state,
                    peer,
                    StateRequest::records(next_from, MAX_RECORDS_PAGE as u32),
                    PendingStateOp::Records {
                        peer,
                        from_version: next_from,
                        fallback_from_one: false,
                    },
                    0,
                );
            } else {
                send_state_request(
                    swarm,
                    state,
                    peer,
                    StateRequest::removals(None, MAX_ITEMS_PAGE as u32),
                    PendingStateOp::Removals { peer },
                    0,
                );
            }
        }
        PendingStateOp::Removals { peer } => {
            if response.kind != STATE_RESP_ITEMS || response.items.is_empty() {
                answered(diary::items_problem(response.kind, 0));
            }
            if response.kind == STATE_RESP_ITEMS && !response.items.is_empty() {
                let last_member = response
                    .items
                    .last()
                    .and_then(|env| SignedRemovedMember::from_envelope(env.clone()).ok())
                    .map(|r| r.member_id());
                let (added, rejected) = state.membership.apply_removal_envelopes(&response.items);
                answered(diary::items_problem(response.kind, rejected));
                if !added.is_empty() {
                    persist.persist_shared(&state.membership.state);
                    let now = Instant::now();
                    for removal in &added {
                        if removal.member_id() == state.membership.local_member_id() {
                            handle_self_removed(swarm, state, igd, config, persist, status_tx);
                            return;
                        }
                        evict_member(swarm, state, config, status_tx, removal.member_id(), now);
                    }
                }
                if response.has_more
                    && let Some(after) = last_member
                {
                    send_state_request(
                        swarm,
                        state,
                        peer,
                        StateRequest::removals(Some(after), MAX_ITEMS_PAGE as u32),
                        PendingStateOp::Removals { peer },
                        0,
                    );
                    return;
                }
            }
            if state.membership.fetch_full_state || state.membership.syncing_peers.contains(&peer) {
                send_state_request(
                    swarm,
                    state,
                    peer,
                    StateRequest::members(None, MAX_ITEMS_PAGE as u32),
                    PendingStateOp::Members { peer },
                    0,
                );
            }
        }
        PendingStateOp::Members { peer } => {
            if response.kind != STATE_RESP_ITEMS || response.items.is_empty() {
                answered(diary::items_problem(response.kind, 0));
            }
            if response.kind == STATE_RESP_ITEMS && !response.items.is_empty() {
                let last_member = response
                    .items
                    .last()
                    .and_then(|env| SignedMemberApproval::from_envelope(env.clone()).ok())
                    .map(|a| a.member_id());
                let (added, rejected) = state.membership.apply_approval_envelopes(&response.items);
                answered(diary::items_problem(response.kind, rejected));
                if !added.is_empty() {
                    persist.persist_shared(&state.membership.state);
                    state.emit_status(status_tx);
                }
                if response.has_more
                    && let Some(after) = last_member
                {
                    send_state_request(
                        swarm,
                        state,
                        peer,
                        StateRequest::members(Some(after), MAX_ITEMS_PAGE as u32),
                        PendingStateOp::Members { peer },
                        0,
                    );
                    return;
                }
            }
            if state.membership.is_local_admin() {
                send_state_request(
                    swarm,
                    state,
                    peer,
                    StateRequest::access_requests(None, MAX_ITEMS_PAGE as u32),
                    PendingStateOp::Requests { peer },
                    0,
                );
            } else {
                state.membership.syncing_peers.remove(&peer);
                state.membership.resolve_sync_waiters();
            }
        }
        PendingStateOp::Requests { peer } => {
            if response.kind != STATE_RESP_ITEMS || response.items.is_empty() {
                answered(diary::items_problem(response.kind, 0));
            }
            if response.kind == STATE_RESP_ITEMS && !response.items.is_empty() {
                let last_member = response
                    .items
                    .last()
                    .and_then(|env| SignedAccessRequest::from_envelope(env.clone()).ok())
                    .map(|r| r.member_id());
                let (added, rejected) = state.membership.apply_request_envelopes(&response.items);
                answered(diary::items_problem(response.kind, rejected));
                if !added.is_empty() {
                    persist.persist_shared(&state.membership.state);
                }
                if response.has_more
                    && let Some(after) = last_member
                {
                    send_state_request(
                        swarm,
                        state,
                        peer,
                        StateRequest::access_requests(Some(after), MAX_ITEMS_PAGE as u32),
                        PendingStateOp::Requests { peer },
                        0,
                    );
                    return;
                }
            }
            state.membership.syncing_peers.remove(&peer);
            state.membership.resolve_sync_waiters();
        }
    }
}
