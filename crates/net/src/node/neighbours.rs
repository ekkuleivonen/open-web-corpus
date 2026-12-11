use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use libp2p::multiaddr::Protocol;
use libp2p::swarm::Swarm;
use libp2p::swarm::dial_opts::{DialOpts, PeerCondition};
use libp2p::{Multiaddr, PeerId};
use owc_diary::Line;
use rand::seq::{IndexedRandom, SliceRandom};
use tokio::time::Instant;

use super::diary::peer_text;
use super::{
    Behaviour, LoopState, NetConfig, dial_addrs_list, jittered_interval, send_state_request,
    strip_p2p,
};
use crate::identity::wire_peer_id;
use crate::membership::PendingStateOp;
use crate::reach::Reach;
use crate::state_proto::{STATE_RESP_ACCEPTED, STATE_RESP_FULL, StateRequest, StateResponse};

const ASK_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) struct Neighbours {
    picked: BTreeSet<PeerId>,
    accepted: BTreeSet<PeerId>,
    asking: HashMap<PeerId, Asking>,
    resting: HashMap<PeerId, Instant>,
    next_swap: Option<Instant>,
    seeds_dialled_at: Option<Instant>,
    caught_up: bool,
}

struct Asking {
    until: Instant,
    asked: bool,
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
    pub(super) fn new() -> Neighbours {
        Neighbours {
            picked: BTreeSet::new(),
            accepted: BTreeSet::new(),
            asking: HashMap::new(),
            resting: HashMap::new(),
            next_swap: None,
            seeds_dialled_at: None,
            caught_up: false,
        }
    }

    pub(super) fn clear(&mut self) {
        self.picked.clear();
        self.accepted.clear();
        self.asking.clear();
    }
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
        self.membership
            .pending_state_ops
            .values()
            .any(|pending| pending.op.peer() == Some(*peer))
    }

    pub(super) fn open_announced(&self) -> Vec<(PeerId, Vec<Multiaddr>)> {
        self.membership
            .announcements
            .iter()
            .filter(|announcement| {
                announcement.peer_id() != self.local_owc_id
                    && announcement.payload().reach == "open"
            })
            .filter_map(|announcement| {
                let peer = wire_peer_id(announcement.peer_id()).ok()?;
                let addrs: Vec<Multiaddr> = announcement
                    .payload()
                    .addrs
                    .iter()
                    .filter_map(|addr| addr.parse().ok())
                    .collect();
                (!addrs.is_empty()).then_some((peer, addrs))
            })
            .collect()
    }

    pub(super) fn line_candidates(&mut self) -> Vec<Multiaddr> {
        let mut announced: Vec<Multiaddr> = self
            .open_announced()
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

    let candidates = candidates(state);
    let swap_due = state.neighbours.next_swap.is_some_and(|at| now >= at);
    if swap_due && !candidates.is_empty() {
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
    if swap_due || state.neighbours.next_swap.is_none() {
        state.neighbours.next_swap =
            Some(now + jittered_interval(config.swap_interval, &mut state.rng));
    }

    let mut candidates = candidates;
    candidates.shuffle(&mut state.rng);
    for (peer, addrs) in candidates {
        if state.neighbours.picked.len() + state.neighbours.asking.len() >= config.neighbours {
            break;
        }
        if state.neighbours.resting.contains_key(&peer) {
            continue;
        }
        ask(swarm, state, peer, addrs, now);
    }
    if state.neighbours.picked.is_empty() && state.neighbours.asking.is_empty() {
        start_from_seeds(swarm, state, config, now);
    }
}

fn candidates(state: &LoopState) -> Vec<(PeerId, Vec<Multiaddr>)> {
    state
        .open_announced()
        .into_iter()
        .filter(|(peer, _)| {
            !state.neighbours.picked.contains(peer)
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
    let seeds: Vec<Multiaddr> = state.open_peer_candidates.iter().map(strip_p2p).collect();
    if seeds.is_empty() {
        return;
    }
    let connected_seeds: Vec<PeerId> = state
        .peer_addrs
        .iter()
        .filter(|(peer, addrs)| {
            state.membership.authenticated_peers.contains_key(peer)
                && addrs.values().any(|addr| seeds.contains(addr))
        })
        .map(|(peer, _)| *peer)
        .collect();
    let mut asked = false;
    for peer in connected_seeds {
        if state.neighbours.picked.len() + state.neighbours.asking.len() >= config.neighbours {
            break;
        }
        if state.neighbours.resting.contains_key(&peer) {
            continue;
        }
        ask(swarm, state, peer, Vec::new(), now);
        asked = true;
    }
    if !asked
        && state
            .neighbours
            .seeds_dialled_at
            .is_none_or(|at| now >= at + config.seed_retry_interval)
    {
        state.neighbours.seeds_dialled_at = Some(now);
        let seeds = state.open_peer_candidates.clone();
        dial_addrs_list(swarm, &seeds);
    }
}

fn ask(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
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
    let opts = DialOpts::peer_id(peer)
        .addresses(addrs)
        .condition(PeerCondition::DisconnectedAndNotDialing)
        .build();
    let _ = swarm.dial(opts);
    state.neighbours.asking.insert(
        peer,
        Asking {
            until,
            asked: false,
        },
    );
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
    if !state.neighbours.caught_up && state.membership.pass.is_some() {
        state.neighbours.caught_up = true;
        super::announce::start_pull(swarm, state, peer);
    }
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

pub(super) fn dial_failed(state: &mut LoopState, config: &NetConfig, peer: PeerId) {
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
            .insert(peer, Instant::now() + config.dial_cooldown);
    }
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
    if state.neighbours.accepted.contains(&peer) {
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
    state.neighbours.accepted.remove(&peer);
    if state.neighbours.picked.remove(&peer) {
        config
            .diary
            .write(Line::new("neighbour_lost").text("peer", peer_text(&peer)));
        tend(swarm, state, config, Instant::now());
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
    theirs: &crate::state_proto::StateSummary,
) {
    if !state.is_neighbour(&peer) || state.is_asking_something_of(&peer) {
        return;
    }
    let ours = state.membership.summary();
    let same = theirs.latest_record_version == ours.latest_record_version
        && theirs.latest_record_fingerprint == ours.latest_record_fingerprint
        && theirs.removed_list_digest == ours.removed_list_digest
        && theirs.announcement_fingerprint == ours.announcement_fingerprint;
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
