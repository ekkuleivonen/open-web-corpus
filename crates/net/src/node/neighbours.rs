use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use libp2p::multiaddr::Protocol;
use libp2p::swarm::Swarm;
use libp2p::swarm::dial_opts::{DialOpts, PeerCondition};
use libp2p::{Multiaddr, PeerId};
use owc_diary::Line;
use owc_membership::SignedAnnouncement;
use rand::seq::{IndexedRandom, SliceRandom};
use tokio::time::Instant;

use super::diary::peer_text;
use super::{
    Behaviour, LoopState, NetConfig, embedded_p2p, jittered_interval, send_state_request, strip_p2p,
};
use crate::identity::{owc_peer_id, wire_peer_id};
use crate::line::{RateWindow, parse_direct_quic_addr_raw};
use crate::membership::PendingStateOp;
use crate::reach::Reach;
use crate::state_proto::{
    STATE_ERR_OVERLOADED, STATE_RESP_ACCEPTED, STATE_RESP_FULL, StateRequest, StateResponse,
    StateSummary,
};

const ASK_TIMEOUT: Duration = Duration::from_secs(10);
const FIRST_REST_IN_COOLDOWNS: u32 = 15;
const LONGEST_REST: Duration = Duration::from_secs(6 * 60 * 60);
const DIALS_PER_ADDRESS: usize = 8;
const DIAL_WINDOW: Duration = Duration::from_secs(60);

pub(super) type Dialable = Arc<dyn Fn(IpAddr) -> bool + Send + Sync>;

pub(super) struct Neighbours {
    picked: BTreeSet<PeerId>,
    accepted: BTreeSet<PeerId>,
    asking: HashMap<PeerId, Asking>,
    resting: HashMap<PeerId, Instant>,
    next_swap: Option<Instant>,
    seeds_dialled_at: Option<Instant>,
    tried: HashMap<PeerId, Tried>,
    dials: HashMap<IpAddr, RateWindow>,
    dialable: Dialable,
}

struct Asking {
    until: Instant,
    asked: bool,
}

struct Tried {
    number: u64,
    failures: u32,
    until: Instant,
}

pub(super) enum Answer {
    Accepted,
    Full,
    Failed,
}

impl Answer {
    pub(super) fn of(response: &StateResponse) -> Answer {
        match response.kind {
            STATE_RESP_ACCEPTED => Answer::Accepted,
            STATE_RESP_FULL => Answer::Full,
            _ => Answer::Failed,
        }
    }
}

impl Neighbours {
    pub(super) fn new(dialable: Dialable) -> Neighbours {
        Neighbours {
            picked: BTreeSet::new(),
            accepted: BTreeSet::new(),
            asking: HashMap::new(),
            resting: HashMap::new(),
            next_swap: None,
            seeds_dialled_at: None,
            tried: HashMap::new(),
            dials: HashMap::new(),
            dialable,
        }
    }

    pub(super) fn clear(&mut self) {
        self.picked.clear();
        self.accepted.clear();
        self.asking.clear();
    }

    fn may_dial(&mut self, addrs: Vec<Multiaddr>, now: Instant) -> Vec<Multiaddr> {
        self.dials.retain(|_, window| !window.is_empty(now));
        addrs
            .into_iter()
            .filter(|addr| {
                let Some(ip) = super::multiaddr_ip(addr) else {
                    return false;
                };
                self.dials
                    .entry(ip)
                    .or_insert_with(|| RateWindow::new(DIAL_WINDOW, DIALS_PER_ADDRESS))
                    .allow(now)
            })
            .collect()
    }
}

fn picks_first(state: &LoopState, peer: &PeerId) -> bool {
    owc_peer_id(peer).is_some_and(|theirs| state.local_owc_id < theirs)
}

impl LoopState {
    pub(super) fn neighbours(&self) -> BTreeSet<PeerId> {
        self.neighbours
            .picked
            .iter()
            .chain(self.neighbours.accepted.iter())
            .chain(self.active_lines.keys())
            .chain(self.held_lines.keys())
            .filter(|peer| self.has_normal_connection(peer))
            .copied()
            .collect()
    }

    pub(super) fn is_neighbour(&self, peer: &PeerId) -> bool {
        self.has_normal_connection(peer)
            && (self.neighbours.picked.contains(peer)
                || self.neighbours.accepted.contains(peer)
                || self.active_lines.contains_key(peer)
                || self.held_lines.contains_key(peer))
    }

    fn compared_with(&self) -> Vec<PeerId> {
        self.neighbours
            .picked
            .iter()
            .chain(self.active_lines.keys())
            .filter(|peer| self.has_normal_connection(peer))
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn is_asking_something_of(&self, peer: &PeerId) -> bool {
        super::announce::is_pulling(self, peer)
            || self
                .membership
                .pending_state_ops
                .values()
                .any(|pending| pending.op.peer() == Some(*peer))
    }

    pub(super) fn callable(&self, peer: PeerId, raws: &[String]) -> Vec<Multiaddr> {
        raws.iter()
            .filter_map(|raw| parse_direct_quic_addr_raw(raw, Some(peer)).ok())
            .filter(|(_, ip)| (self.neighbours.dialable)(*ip))
            .map(|(addr, _)| addr)
            .collect()
    }

    fn open_at(&self, announcement: &SignedAnnouncement) -> Option<(PeerId, Vec<Multiaddr>)> {
        if announcement.payload().reach != "open" {
            return None;
        }
        let peer = wire_peer_id(announcement.peer_id()).ok()?;
        let addrs = self.callable(peer, &announcement.payload().addrs);
        (!addrs.is_empty()).then_some((peer, addrs))
    }

    pub(super) fn announced_open(&self, target: &[u8; 32]) -> Vec<Multiaddr> {
        self.membership
            .announcements
            .get(target)
            .and_then(|announcement| self.open_at(announcement))
            .map(|(_, addrs)| addrs)
            .unwrap_or_default()
    }

    pub(super) fn open_announced(&self, now: Instant) -> Vec<(PeerId, Vec<Multiaddr>)> {
        self.membership
            .announcements
            .iter()
            .filter(|announcement| announcement.peer_id() != self.local_owc_id)
            .filter_map(|announcement| {
                let (peer, addrs) = self.open_at(announcement)?;
                let resting = self.neighbours.tried.get(&peer).is_some_and(|tried| {
                    tried.number >= announcement.number() && now < tried.until
                });
                (!resting).then_some((peer, addrs))
            })
            .collect()
    }

    pub(super) fn line_candidates(&mut self, now: Instant) -> Vec<Multiaddr> {
        let mut announced: Vec<Multiaddr> = self
            .open_announced(now)
            .into_iter()
            .filter_map(|(peer, addrs)| {
                addrs
                    .into_iter()
                    .next()
                    .map(|addr| addr.with(Protocol::P2p(peer)))
            })
            .filter(|addr| {
                let normalized = strip_p2p(addr);
                !self
                    .open_peer_candidates
                    .iter()
                    .any(|seed| strip_p2p(seed) == normalized)
            })
            .collect();
        announced.shuffle(&mut self.rng);
        let mut candidates = self.open_peer_candidates.clone();
        candidates.extend(announced);
        candidates
    }

    pub(super) fn may_dial_announced(&mut self, addr: &Multiaddr, now: Instant) -> bool {
        let is_seed = self
            .open_peer_candidates
            .iter()
            .any(|seed| strip_p2p(seed) == strip_p2p(addr));
        is_seed
            || !self
                .neighbours
                .may_dial(vec![strip_p2p(addr)], now)
                .is_empty()
    }

    pub(super) fn may_dial(&mut self, addrs: Vec<Multiaddr>, now: Instant) -> Vec<Multiaddr> {
        self.neighbours.may_dial(addrs, now)
    }
}

pub(super) fn tend(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    now: Instant,
) {
    if state.membership.pass.is_none() || state.membership.self_removed {
        return;
    }
    if state.reach.is_not_open() {
        let picked = std::mem::take(&mut state.neighbours.picked);
        let accepted = std::mem::take(&mut state.neighbours.accepted);
        for peer in picked.union(&accepted) {
            let_go(swarm, state, config, *peer, "neighbour_let_go");
        }
        state.neighbours.asking.clear();
        return;
    }
    if state.reach != Reach::Open {
        return;
    }
    state.neighbours.resting.retain(|_, until| now < *until);
    state.neighbours.tried.retain(|_, tried| now < tried.until);
    let expired: Vec<PeerId> = state
        .neighbours
        .asking
        .iter()
        .filter(|(_, asking)| now >= asking.until)
        .map(|(peer, _)| *peer)
        .collect();
    for peer in expired {
        state.neighbours.asking.remove(&peer);
        state
            .neighbours
            .resting
            .insert(peer, now + config.dial_cooldown);
    }

    let swap_due = state.neighbours.next_swap.is_some_and(|at| now >= at);
    let room = state.neighbours.picked.len() + state.neighbours.asking.len() < config.neighbours;
    if swap_due || room {
        let mut candidates = candidates(state, now);
        if swap_due && !room && !candidates.is_empty() {
            let picked: Vec<PeerId> = state.neighbours.picked.iter().copied().collect();
            if let Some(&peer) = picked.choose(&mut state.rng) {
                state.neighbours.picked.remove(&peer);
                state
                    .neighbours
                    .resting
                    .insert(peer, now + config.swap_interval);
                let_go(swarm, state, config, peer, "neighbour_swapped");
            }
        }
        candidates.shuffle(&mut state.rng);
        for (peer, addrs) in candidates {
            if state.neighbours.picked.len() + state.neighbours.asking.len() >= config.neighbours {
                break;
            }
            ask(swarm, state, config, peer, addrs, now);
        }
    }
    if swap_due || state.neighbours.next_swap.is_none() {
        state.neighbours.next_swap =
            Some(now + jittered_interval(config.swap_interval, &mut state.rng));
    }
    if config.neighbours > 0 && state.neighbours().is_empty() {
        start_from_seeds(swarm, state, config, now);
    }
}

fn candidates(state: &LoopState, now: Instant) -> Vec<(PeerId, Vec<Multiaddr>)> {
    state
        .open_announced(now)
        .into_iter()
        .filter(|(peer, _)| {
            !state.neighbours.picked.contains(peer)
                && !state.neighbours.accepted.contains(peer)
                && !state.neighbours.asking.contains_key(peer)
                && !state.neighbours.resting.contains_key(peer)
        })
        .collect()
}

fn start_from_seeds(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    now: Instant,
) {
    let mut unreached = Vec::new();
    for seed in state.open_peer_candidates.clone() {
        let addr = strip_p2p(&seed);
        let connected = embedded_p2p(&seed)
            .filter(|peer| state.has_normal_connection(peer))
            .or_else(|| {
                state
                    .peer_addrs
                    .iter()
                    .find(|(_, addrs)| addrs.values().any(|known| *known == addr))
                    .map(|(peer, _)| *peer)
            });
        match connected {
            Some(peer) => {
                let free = !state.neighbours.picked.contains(&peer)
                    && !state.neighbours.accepted.contains(&peer)
                    && !state.neighbours.asking.contains_key(&peer)
                    && !state.neighbours.resting.contains_key(&peer)
                    && state.membership.authenticated_peers.contains_key(&peer);
                let asked = state
                    .neighbours
                    .asking
                    .values()
                    .filter(|asking| asking.asked)
                    .count();
                if free && state.neighbours.picked.len() + asked < config.neighbours {
                    ask(swarm, state, config, peer, Vec::new(), now);
                }
            }
            None => unreached.push(seed),
        }
    }
    if !unreached.is_empty()
        && state
            .neighbours
            .seeds_dialled_at
            .is_none_or(|at| now >= at + config.seed_retry_interval)
    {
        state.neighbours.seeds_dialled_at = Some(now);
        super::dial_addrs_list(swarm, &unreached);
    }
}

fn ask(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    peer: PeerId,
    addrs: Vec<Multiaddr>,
    now: Instant,
) {
    let until = now + ASK_TIMEOUT;
    if state.membership.authenticated_peers.contains_key(&peer)
        && state.has_normal_connection(&peer)
    {
        state
            .neighbours
            .asking
            .insert(peer, Asking { until, asked: true });
        send_state_request(
            swarm,
            state,
            peer,
            StateRequest::neighbour(),
            PendingStateOp::Neighbour { peer },
            0,
        );
        return;
    }
    let addrs = state.neighbours.may_dial(addrs, now);
    if addrs.is_empty() {
        return;
    }
    let opts = DialOpts::peer_id(peer)
        .addresses(addrs)
        .condition(PeerCondition::DisconnectedAndNotDialing)
        .build();
    state.neighbours.asking.insert(
        peer,
        Asking {
            until,
            asked: false,
        },
    );
    if swarm.dial(opts).is_err() && !state.has_normal_connection(&peer) {
        dial_failed(state, config, peer, now);
    }
}

fn let_go(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    peer: PeerId,
    what: &str,
) {
    config
        .diary
        .write(Line::new(what).text("peer", peer_text(&peer)));
    if state.has_normal_connection(&peer) {
        send_state_request(
            swarm,
            state,
            peer,
            StateRequest::let_go(),
            PendingStateOp::LetGo,
            0,
        );
    }
}

pub(super) fn on_authenticated(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, peer: PeerId) {
    state.neighbours.tried.remove(&peer);
    super::announce::catch_up(swarm, state, Some(peer));
    let waiting = state
        .neighbours
        .asking
        .get(&peer)
        .is_some_and(|asking| !asking.asked);
    if waiting {
        if let Some(asking) = state.neighbours.asking.get_mut(&peer) {
            asking.asked = true;
        }
        send_state_request(
            swarm,
            state,
            peer,
            StateRequest::neighbour(),
            PendingStateOp::Neighbour { peer },
            0,
        );
    }
}

pub(super) fn dial_failed(state: &mut LoopState, config: &NetConfig, peer: PeerId, now: Instant) {
    let unasked = state
        .neighbours
        .asking
        .get(&peer)
        .is_some_and(|asking| !asking.asked);
    if unasked {
        state.neighbours.asking.remove(&peer);
        state
            .neighbours
            .resting
            .insert(peer, now + config.dial_cooldown);
    }
    let Some(number) = owc_peer_id(&peer)
        .and_then(|id| state.membership.announcements.get(&id))
        .map(SignedAnnouncement::number)
    else {
        return;
    };
    let failures = match state.neighbours.tried.get(&peer) {
        Some(tried) if tried.number == number => tried.failures.saturating_add(1),
        _ => 1,
    };
    let rest = config
        .dial_cooldown
        .saturating_mul(FIRST_REST_IN_COOLDOWNS)
        .saturating_mul(1 << (failures - 1).min(16))
        .min(LONGEST_REST);
    state.neighbours.tried.insert(
        peer,
        Tried {
            number,
            failures,
            until: now + rest,
        },
    );
}

pub(super) fn answered(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    peer: PeerId,
    answer: Answer,
) {
    if state.neighbours.asking.remove(&peer).is_none() {
        return;
    }
    let now = Instant::now();
    match answer {
        Answer::Accepted if state.has_normal_connection(&peer) => {
            if state.neighbours.accepted.contains(&peer) && !picks_first(state, &peer) {
                return;
            }
            if state.neighbours.picked.len() >= config.neighbours {
                state
                    .neighbours
                    .resting
                    .insert(peer, now + config.swap_interval);
                let_go(swarm, state, config, peer, "neighbour_let_go");
                return;
            }
            state.neighbours.accepted.remove(&peer);
            state.neighbours.picked.insert(peer);
            config
                .diary
                .write(Line::new("neighbour_picked").text("peer", peer_text(&peer)));
            compare_with(swarm, state, peer);
        }
        Answer::Full => {
            state
                .neighbours
                .resting
                .insert(peer, now + config.swap_interval);
            config
                .diary
                .write(Line::new("neighbour_refused").text("peer", peer_text(&peer)));
            tend(swarm, state, config, now);
        }
        Answer::Accepted | Answer::Failed => {
            state
                .neighbours
                .resting
                .insert(peer, now + config.dial_cooldown);
            tend(swarm, state, config, now);
        }
    }
}

pub(super) fn asked_by(state: &mut LoopState, config: &NetConfig, peer: PeerId) -> StateResponse {
    if state.reach.is_not_open() {
        return StateResponse::full();
    }
    if state.reach != Reach::Open {
        return StateResponse::error(
            STATE_ERR_OVERLOADED,
            "this peer does not know yet whether it is open",
        );
    }
    if state.neighbours.accepted.contains(&peer) {
        return StateResponse::accepted();
    }
    if state.neighbours.picked.contains(&peer) {
        return StateResponse::accepted();
    }
    if state.neighbours.accepted.len() >= config.accepted_neighbours {
        return StateResponse::full();
    }
    state.neighbours.accepted.insert(peer);
    StateResponse::accepted()
}

pub(super) fn let_go_by(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    peer: PeerId,
) {
    let now = Instant::now();
    let was_accepted = state.neighbours.accepted.remove(&peer);
    let was_picked = state.neighbours.picked.remove(&peer);
    if was_accepted || was_picked {
        state
            .neighbours
            .resting
            .insert(peer, now + config.swap_interval);
    }
    if was_picked {
        config
            .diary
            .write(Line::new("neighbour_lost").text("peer", peer_text(&peer)));
        tend(swarm, state, config, now);
    }
}

pub(super) fn on_disconnected(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    peer: PeerId,
    now: Instant,
) {
    state.neighbours.accepted.remove(&peer);
    if state.neighbours.asking.remove(&peer).is_some() {
        state
            .neighbours
            .resting
            .insert(peer, now + config.dial_cooldown);
    }
    if state.neighbours.picked.remove(&peer) {
        config
            .diary
            .write(Line::new("neighbour_lost").text("peer", peer_text(&peer)));
        tend(swarm, state, config, now);
    }
}

pub(super) fn compare(swarm: &mut Swarm<Behaviour>, state: &mut LoopState) {
    for peer in state.compared_with() {
        compare_with(swarm, state, peer);
    }
}

fn compare_with(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, peer: PeerId) {
    if state.is_asking_something_of(&peer) {
        return;
    }
    let summary = state.membership.summary();
    send_state_request(
        swarm,
        state,
        peer,
        StateRequest::compare(summary),
        PendingStateOp::Summary { peer },
        0,
    );
}

pub(super) fn compare_back(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer: PeerId,
    theirs: &StateSummary,
) {
    if !state.is_neighbour(&peer) || state.is_asking_something_of(&peer) {
        return;
    }
    let ours = state.membership.summary();
    let members_differ =
        state.membership.fetch_full_state && theirs.member_list_digest != ours.member_list_digest;
    let requests_differ =
        state.membership.is_local_admin() && theirs.request_count != ours.request_count;
    let same = theirs.latest_record_version == ours.latest_record_version
        && theirs.latest_record_fingerprint == ours.latest_record_fingerprint
        && theirs.removed_list_digest == ours.removed_list_digest
        && theirs.announcement_fingerprint == ours.announcement_fingerprint
        && !members_differ
        && !requests_differ;
    if same {
        return;
    }
    send_state_request(
        swarm,
        state,
        peer,
        StateRequest::summary(),
        PendingStateOp::Summary { peer },
        0,
    );
}
