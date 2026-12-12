use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use libp2p::multiaddr::Protocol;
use libp2p::swarm::Swarm;
use libp2p::swarm::dial_opts::{DialOpts, PeerCondition};
use libp2p::{Multiaddr, PeerId};
use owc_diary::Line;
use owc_membership::{AnnouncedHolder, Change, SignedAnnouncement};
use rand::RngExt;
use rand::rngs::StdRng;
use rand::seq::{IndexedRandom, SliceRandom};
use tokio::time::Instant;

use super::diary::peer_text;
use super::{
    Behaviour, LoopState, NetConfig, embedded_p2p, jittered_interval, send_state_request, strip_p2p,
};
use crate::identity::{owc_peer_id, wire_peer_id};
use crate::line::{RateWindow, parse_direct_quic_addr_raw};
use crate::membership::{PendingStateOp, STATE_REQUEST_TIMEOUT};
use crate::reach::Reach;
use crate::state_proto::{
    STATE_ERR_OVERLOADED, STATE_RESP_ACCEPTED, STATE_RESP_FULL, StateRequest, StateResponse,
    StateSummary,
};

#[cfg(test)]
mod random_run;

const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
const ANSWER_TIMEOUT: Duration = STATE_REQUEST_TIMEOUT.saturating_mul(2);
const FIRST_REST_IN_COOLDOWNS: u32 = 15;
const LONGEST_REST: Duration = Duration::from_secs(6 * 60 * 60);
const DIALS_PER_ADDRESS: usize = 8;
const DIAL_WINDOW: Duration = Duration::from_secs(60);
const PICK_FROM_ALL_BELOW: usize = 256;
const DRAWS_PER_PICK: usize = 8;
const SILENT_ROUNDS: u32 = 4;

pub(super) type Dialable = Arc<dyn Fn(IpAddr) -> bool + Send + Sync>;

pub(super) struct Neighbours {
    picked: BTreeSet<PeerId>,
    accepted: BTreeSet<PeerId>,
    heard: HashMap<PeerId, Instant>,
    asking: HashMap<PeerId, Asking>,
    resting: HashMap<PeerId, Instant>,
    next_swap: Option<Instant>,
    seeds_dialled_at: Option<Instant>,
    tried: HashMap<PeerId, Tried>,
    called: HashMap<PeerId, u64>,
    dials: HashMap<IpAddr, RateWindow>,
    dialable: Dialable,
    open: HashMap<PeerId, Vec<Multiaddr>>,
    pickable: Vec<PeerId>,
    place: HashMap<PeerId, usize>,
    waking: BTreeSet<(Instant, PeerId)>,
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
    Refused,
    Failed,
}

impl Answer {
    pub(super) fn of(response: &StateResponse) -> Answer {
        match response.kind {
            STATE_RESP_ACCEPTED => Answer::Accepted,
            STATE_RESP_FULL => Answer::Full,
            _ => Answer::Refused,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Reply {
    Accepted,
    Full,
    NotYet,
}

pub(super) enum Dialled {
    Started,
    UnderWay,
    Failed,
}

#[derive(Clone)]
pub(super) struct Limits {
    neighbours: usize,
    accepted: usize,
    swap_interval: Duration,
    dial_cooldown: Duration,
    seed_retry_interval: Duration,
    compare_interval: Duration,
}

impl Limits {
    fn of(config: &NetConfig) -> Limits {
        Limits {
            neighbours: config.neighbours,
            accepted: config.accepted_neighbours,
            swap_interval: config.swap_interval,
            dial_cooldown: config.dial_cooldown,
            seed_retry_interval: config.seed_retry_interval,
            compare_interval: config.compare_interval,
        }
    }
}

pub(super) trait Env {
    fn keeps_neighbours(&self) -> bool;
    fn reach(&self) -> Reach;
    fn picks_first(&self, peer: &PeerId) -> bool;
    fn connected(&self, peer: &PeerId) -> bool;
    fn authenticated(&self, peer: &PeerId) -> bool;
    fn number(&self, peer: &PeerId) -> Option<u64>;
    fn has_line_neighbour(&self) -> bool;
    fn seeds(&self) -> (Vec<PeerId>, Vec<Multiaddr>);
    fn rng(&mut self) -> &mut StdRng;
    fn ask(&mut self, peer: PeerId);
    fn let_go(&mut self, peer: PeerId, what: &str);
    fn picked(&mut self, peer: PeerId);
    fn write(&mut self, what: &str, peer: &PeerId);
    fn dial(&mut self, peer: PeerId, addrs: Vec<Multiaddr>) -> Dialled;
    fn dial_seeds(&mut self, seeds: &[Multiaddr]);
}

impl Neighbours {
    pub(super) fn new(dialable: Dialable) -> Neighbours {
        Neighbours {
            picked: BTreeSet::new(),
            accepted: BTreeSet::new(),
            heard: HashMap::new(),
            asking: HashMap::new(),
            resting: HashMap::new(),
            next_swap: None,
            seeds_dialled_at: None,
            tried: HashMap::new(),
            called: HashMap::new(),
            dials: HashMap::new(),
            dialable,
            open: HashMap::new(),
            pickable: Vec::new(),
            place: HashMap::new(),
            waking: BTreeSet::new(),
        }
    }

    fn make_pickable(&mut self, peer: PeerId) {
        if self.place.contains_key(&peer) || !self.open.contains_key(&peer) {
            return;
        }
        self.place.insert(peer, self.pickable.len());
        self.pickable.push(peer);
    }

    fn unpickable(&mut self, peer: &PeerId) {
        let Some(index) = self.place.remove(peer) else {
            return;
        };
        self.pickable.swap_remove(index);
        if let Some(moved) = self.pickable.get(index) {
            self.place.insert(*moved, index);
        }
    }

    fn forget_failures(&mut self, peer: &PeerId) {
        if let Some(tried) = self.tried.remove(peer) {
            self.waking.remove(&(tried.until, *peer));
        }
    }

    pub(super) fn is_resting_after_failure(&self, peer: &PeerId, now: Instant) -> bool {
        self.tried.get(peer).is_some_and(|tried| now < tried.until)
    }

    fn note(&mut self, peer: PeerId, open_at: Option<(u64, Vec<Multiaddr>)>, now: Instant) {
        let number = open_at.as_ref().map(|(number, _)| *number);
        if self
            .tried
            .get(&peer)
            .is_some_and(|tried| Some(tried.number) != number)
        {
            self.forget_failures(&peer);
        }
        let Some((_, addrs)) = open_at else {
            self.called.remove(&peer);
            self.open.remove(&peer);
            self.unpickable(&peer);
            return;
        };
        self.open.insert(peer, addrs);
        if self.is_resting_after_failure(&peer, now) {
            self.unpickable(&peer);
        } else {
            self.make_pickable(peer);
        }
    }

    fn wake(&mut self, now: Instant) {
        while let Some(&(until, peer)) = self.waking.first() {
            if until > now {
                break;
            }
            self.waking.pop_first();
            self.make_pickable(peer);
        }
    }

    pub(super) fn has_pickable(&self) -> bool {
        !self.pickable.is_empty()
    }

    fn pick(
        &self,
        rng: &mut impl rand::Rng,
        want: usize,
        fits: impl Fn(&PeerId) -> bool,
    ) -> Vec<(PeerId, Vec<Multiaddr>)> {
        let chosen: Vec<PeerId> = if self.pickable.len() < PICK_FROM_ALL_BELOW {
            let mut all: Vec<PeerId> = self.pickable.iter().copied().filter(&fits).collect();
            all.shuffle(rng);
            all.truncate(want);
            all
        } else {
            let mut chosen = Vec::with_capacity(want);
            for _ in 0..want * DRAWS_PER_PICK {
                if chosen.len() >= want {
                    break;
                }
                let Some(peer) = self.pickable.choose(rng) else {
                    break;
                };
                if !chosen.contains(peer) && fits(peer) {
                    chosen.push(*peer);
                }
            }
            chosen
        };
        chosen
            .into_iter()
            .filter_map(|peer| Some((peer, self.open.get(&peer)?.clone())))
            .collect()
    }

    pub(super) fn clear(&mut self) {
        self.picked.clear();
        self.accepted.clear();
        self.heard.clear();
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

    fn ties(&self) -> (BTreeSet<PeerId>, BTreeSet<PeerId>) {
        (self.picked.clone(), self.accepted.clone())
    }

    pub(super) fn is_tied(&self, peer: &PeerId) -> bool {
        self.picked.contains(peer) || self.accepted.contains(peer)
    }

    fn has_neighbour(&self, env: &impl Env) -> bool {
        self.picked
            .iter()
            .chain(self.accepted.iter())
            .any(|peer| env.connected(peer))
            || env.has_line_neighbour()
    }

    fn free_places(&self, limits: &Limits) -> usize {
        limits
            .neighbours
            .saturating_sub(self.picked.len() + self.asking.len())
    }

    fn untie(&mut self, env: &mut impl Env, peer: PeerId, what: &str, until: Instant) {
        self.picked.remove(&peer);
        self.accepted.remove(&peer);
        self.heard.remove(&peer);
        self.resting.insert(peer, until);
        env.let_go(peer, what);
    }

    pub(super) fn heard_from(&mut self, peer: PeerId, now: Instant) -> bool {
        if !self.is_tied(&peer) {
            return false;
        }
        self.heard.insert(peer, now);
        true
    }

    fn told(
        &mut self,
        env: &mut impl Env,
        limits: &Limits,
        peer: PeerId,
        counts: bool,
        now: Instant,
    ) {
        if counts {
            self.heard_from(peer, now);
        } else if self.is_tied(&peer) {
            self.untie(env, peer, "neighbour_lost", now + limits.swap_interval);
        }
    }

    fn end_silent_ties(&mut self, env: &mut impl Env, limits: &Limits, now: Instant) {
        self.heard
            .retain(|peer, _| self.picked.contains(peer) || self.accepted.contains(peer));
        let silence = limits.compare_interval.saturating_mul(SILENT_ROUNDS);
        let silent: Vec<PeerId> = self
            .heard
            .iter()
            .filter(|(_, heard)| now >= **heard + silence)
            .map(|(peer, _)| *peer)
            .collect();
        for peer in silent {
            self.untie(env, peer, "neighbour_lost", now + limits.swap_interval);
        }
    }

    fn tend(&mut self, env: &mut impl Env, limits: &Limits, now: Instant) {
        self.resting.retain(|_, until| now < *until);
        self.wake(now);
        if !env.keeps_neighbours() {
            return;
        }
        self.end_silent_ties(env, limits, now);
        let reach = env.reach();
        if reach.is_not_open() {
            let tied: Vec<PeerId> = self.picked.union(&self.accepted).copied().collect();
            self.picked.clear();
            self.accepted.clear();
            self.heard.clear();
            for peer in tied {
                env.let_go(peer, "neighbour_let_go");
            }
            self.asking.clear();
            return;
        }
        if reach != Reach::Open {
            return;
        }
        let expired: Vec<PeerId> = self
            .asking
            .iter()
            .filter(|(_, asking)| now >= asking.until)
            .map(|(peer, _)| *peer)
            .collect();
        for peer in expired {
            self.asking.remove(&peer);
            self.resting.insert(peer, now + limits.dial_cooldown);
        }

        let swap_due = self.next_swap.is_some_and(|at| now >= at);
        let free = self.free_places(limits);
        if swap_due || free > 0 {
            let candidates = self.pick(env.rng(), free.max(1), |peer| {
                !self.is_tied(peer)
                    && !self.asking.contains_key(peer)
                    && !self.resting.contains_key(peer)
            });
            if swap_due && free == 0 && !candidates.is_empty() {
                let picked: Vec<PeerId> = self.picked.iter().copied().collect();
                if let Some(&peer) = picked.choose(env.rng()) {
                    self.untie(env, peer, "neighbour_swapped", now + limits.swap_interval);
                }
            }
            for (peer, addrs) in candidates {
                if self.free_places(limits) == 0 {
                    break;
                }
                self.ask(env, limits, peer, addrs, now);
            }
        }
        if swap_due || self.next_swap.is_none() {
            self.next_swap = Some(now + jittered_interval(limits.swap_interval, env.rng()));
        }
        if limits.neighbours > 0 && !self.has_neighbour(env) {
            self.start_from_seeds(env, limits, now);
        }
    }

    fn start_from_seeds(&mut self, env: &mut impl Env, limits: &Limits, now: Instant) {
        let (connected, unreached) = env.seeds();
        for peer in connected {
            let free = !self.is_tied(&peer)
                && !self.asking.contains_key(&peer)
                && !self.resting.contains_key(&peer)
                && env.authenticated(&peer);
            let asked = self.asking.values().filter(|asking| asking.asked).count();
            if free && self.picked.len() + asked < limits.neighbours {
                self.ask(env, limits, peer, Vec::new(), now);
            }
        }
        if !unreached.is_empty()
            && self
                .seeds_dialled_at
                .is_none_or(|at| now >= at + limits.seed_retry_interval)
        {
            self.seeds_dialled_at = Some(now);
            env.dial_seeds(&unreached);
        }
    }

    fn ask(
        &mut self,
        env: &mut impl Env,
        limits: &Limits,
        peer: PeerId,
        addrs: Vec<Multiaddr>,
        now: Instant,
    ) {
        if env.authenticated(&peer) && env.connected(&peer) {
            self.asking.insert(
                peer,
                Asking {
                    until: now + ANSWER_TIMEOUT,
                    asked: true,
                },
            );
            env.ask(peer);
            return;
        }
        let addrs = self.may_dial(addrs, now);
        if addrs.is_empty() {
            return;
        }
        self.asking.insert(
            peer,
            Asking {
                until: now + DIAL_TIMEOUT,
                asked: false,
            },
        );
        let number = env.number(&peer);
        match env.dial(peer, addrs) {
            Dialled::Started => self.calling(peer, number),
            Dialled::UnderWay => {}
            Dialled::Failed => {
                self.calling(peer, number);
                self.dial_failed(limits, peer, number, now);
            }
        }
    }

    pub(super) fn calling(&mut self, peer: PeerId, number: Option<u64>) {
        match number {
            Some(number) if self.open.contains_key(&peer) => {
                self.called.insert(peer, number);
            }
            _ => {
                self.called.remove(&peer);
            }
        }
    }

    fn on_authenticated(&mut self, env: &mut impl Env, peer: PeerId, now: Instant) {
        self.called.remove(&peer);
        self.forget_failures(&peer);
        self.make_pickable(peer);
        let Some(asking) = self.asking.get_mut(&peer) else {
            return;
        };
        if asking.asked {
            return;
        }
        asking.asked = true;
        asking.until = now + ANSWER_TIMEOUT;
        env.ask(peer);
    }

    fn dial_failed(&mut self, limits: &Limits, peer: PeerId, held: Option<u64>, now: Instant) {
        if self.asking.get(&peer).is_some_and(|asking| !asking.asked) {
            self.asking.remove(&peer);
            self.resting.insert(peer, now + limits.dial_cooldown);
        }
        let called = self.called.remove(&peer);
        let Some(number) =
            called.filter(|called| held == Some(*called) && self.open.contains_key(&peer))
        else {
            return;
        };
        let failures = match self.tried.get(&peer) {
            Some(tried) if tried.number == number => tried.failures.saturating_add(1),
            _ => 1,
        };
        let until = now
            + limits
                .dial_cooldown
                .saturating_mul(FIRST_REST_IN_COOLDOWNS)
                .saturating_mul(1 << (failures - 1).min(16))
                .min(LONGEST_REST);
        self.forget_failures(&peer);
        self.tried.insert(
            peer,
            Tried {
                number,
                failures,
                until,
            },
        );
        self.waking.insert((until, peer));
        self.unpickable(&peer);
    }

    fn answered(
        &mut self,
        env: &mut impl Env,
        limits: &Limits,
        peer: PeerId,
        answer: Answer,
        now: Instant,
    ) {
        let connected = env.connected(&peer);
        if self.asking.remove(&peer).is_none() {
            if matches!(answer, Answer::Accepted | Answer::Failed)
                && connected
                && !self.picked.contains(&peer)
            {
                self.untie(env, peer, "neighbour_let_go", now + limits.swap_interval);
            }
            return;
        }
        match answer {
            Answer::Accepted if connected => {
                if self.accepted.contains(&peer) && !env.picks_first(&peer) {
                    return;
                }
                if self.picked.len() >= limits.neighbours {
                    self.untie(env, peer, "neighbour_let_go", now + limits.swap_interval);
                    return;
                }
                self.accepted.remove(&peer);
                self.picked.insert(peer);
                self.heard.insert(peer, now);
                env.picked(peer);
            }
            Answer::Full => {
                self.resting.insert(peer, now + limits.swap_interval);
                env.write("neighbour_refused", &peer);
                self.tend(env, limits, now);
            }
            Answer::Failed if connected => {
                let jitter = env
                    .rng()
                    .random_range(Duration::ZERO..=limits.dial_cooldown);
                let until = now + limits.dial_cooldown + jitter;
                self.untie(env, peer, "neighbour_let_go", until);
                self.tend(env, limits, now);
            }
            Answer::Accepted | Answer::Refused | Answer::Failed => {
                self.resting.insert(peer, now + limits.dial_cooldown);
                self.tend(env, limits, now);
            }
        }
    }

    fn asked_by(&mut self, reach: Reach, limits: &Limits, peer: PeerId, now: Instant) -> Reply {
        if reach.is_not_open() {
            return Reply::Full;
        }
        if reach != Reach::Open {
            return Reply::NotYet;
        }
        if self.heard_from(peer, now) {
            return Reply::Accepted;
        }
        if self.accepted.len() >= limits.accepted {
            return Reply::Full;
        }
        self.accepted.insert(peer);
        self.heard.insert(peer, now);
        Reply::Accepted
    }

    fn let_go_by(&mut self, env: &mut impl Env, limits: &Limits, peer: PeerId, now: Instant) {
        let was_accepted = self.accepted.remove(&peer);
        let was_picked = self.picked.remove(&peer);
        if was_accepted || was_picked {
            self.resting.insert(peer, now + limits.swap_interval);
        }
        if was_picked {
            env.write("neighbour_lost", &peer);
            self.tend(env, limits, now);
        }
    }

    fn on_disconnected(&mut self, env: &mut impl Env, limits: &Limits, peer: PeerId, now: Instant) {
        self.called.remove(&peer);
        self.accepted.remove(&peer);
        if self.asking.remove(&peer).is_some() {
            self.resting.insert(peer, now + limits.dial_cooldown);
        }
        if self.picked.remove(&peer) {
            env.write("neighbour_lost", &peer);
            self.tend(env, limits, now);
        }
    }
}

struct Real<'a> {
    swarm: &'a mut Swarm<Behaviour>,
    state: &'a mut LoopState,
    config: &'a NetConfig,
}

impl Env for Real<'_> {
    fn keeps_neighbours(&self) -> bool {
        self.state.membership.pass.is_some() && !self.state.membership.self_removed
    }

    fn reach(&self) -> Reach {
        self.state.reach
    }

    fn picks_first(&self, peer: &PeerId) -> bool {
        owc_peer_id(peer).is_some_and(|theirs| self.state.local_owc_id < theirs)
    }

    fn connected(&self, peer: &PeerId) -> bool {
        self.state.has_normal_connection(peer)
    }

    fn authenticated(&self, peer: &PeerId) -> bool {
        self.state.membership.authenticated_peers.contains_key(peer)
    }

    fn number(&self, peer: &PeerId) -> Option<u64> {
        number_of(self.state, peer)
    }

    fn has_line_neighbour(&self) -> bool {
        self.state
            .active_lines
            .keys()
            .chain(self.state.held_lines.keys())
            .any(|peer| self.state.has_normal_connection(peer))
    }

    fn seeds(&self) -> (Vec<PeerId>, Vec<Multiaddr>) {
        let mut connected = Vec::new();
        let mut unreached = Vec::new();
        for seed in &self.state.open_peer_candidates {
            let addr = strip_p2p(seed);
            let peer = embedded_p2p(seed)
                .filter(|peer| self.state.has_normal_connection(peer))
                .or_else(|| {
                    self.state
                        .peer_addrs
                        .iter()
                        .find(|(_, addrs)| addrs.values().any(|known| *known == addr))
                        .map(|(peer, _)| *peer)
                });
            match peer {
                Some(peer) => connected.push(peer),
                None => unreached.push(seed.clone()),
            }
        }
        (connected, unreached)
    }

    fn rng(&mut self) -> &mut StdRng {
        &mut self.state.rng
    }

    fn ask(&mut self, peer: PeerId) {
        send_state_request(
            self.swarm,
            self.state,
            peer,
            StateRequest::neighbour(),
            PendingStateOp::Neighbour { peer },
            0,
        );
    }

    fn let_go(&mut self, peer: PeerId, what: &str) {
        self.write(what, &peer);
        if self.state.has_normal_connection(&peer) {
            send_state_request(
                self.swarm,
                self.state,
                peer,
                StateRequest::let_go(),
                PendingStateOp::LetGo,
                0,
            );
        }
    }

    fn picked(&mut self, peer: PeerId) {
        self.write("neighbour_picked", &peer);
        compare_with(self.swarm, self.state, peer);
    }

    fn write(&mut self, what: &str, peer: &PeerId) {
        self.config
            .diary
            .write(Line::new(what).text("peer", peer_text(peer)));
    }

    fn dial(&mut self, peer: PeerId, addrs: Vec<Multiaddr>) -> Dialled {
        let opts = DialOpts::peer_id(peer)
            .addresses(addrs)
            .condition(PeerCondition::DisconnectedAndNotDialing)
            .build();
        match self.swarm.dial(opts) {
            Ok(()) => Dialled::Started,
            Err(libp2p::swarm::DialError::DialPeerConditionFalse(_)) => Dialled::UnderWay,
            Err(_) if self.state.has_normal_connection(&peer) => Dialled::UnderWay,
            Err(_) => Dialled::Failed,
        }
    }

    fn dial_seeds(&mut self, seeds: &[Multiaddr]) {
        super::dial_addrs_list(self.swarm, seeds);
    }
}

fn number_of(state: &LoopState, peer: &PeerId) -> Option<u64> {
    owc_peer_id(peer)
        .and_then(|id| state.membership.announcements.get(&id))
        .map(SignedAnnouncement::number)
}

fn with_real<R>(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    run: impl FnOnce(&mut Neighbours, &mut Real<'_>, &Limits) -> R,
) -> R {
    let empty = Neighbours::new(Arc::clone(&state.neighbours.dialable));
    let mut neighbours = std::mem::replace(&mut state.neighbours, empty);
    let limits = Limits::of(config);
    let result = run(
        &mut neighbours,
        &mut Real {
            swarm,
            state,
            config,
        },
        &limits,
    );
    state.neighbours = neighbours;
    result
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

    pub(super) fn chose(&self, peer: &PeerId) -> bool {
        self.has_normal_connection(peer)
            && (self.neighbours.picked.contains(peer) || self.active_lines.contains_key(peer))
    }

    pub(super) fn voices(&self) -> BTreeSet<PeerId> {
        self.neighbours
            .picked
            .iter()
            .chain(self.neighbours.accepted.iter())
            .chain(self.active_lines.keys())
            .filter(|peer| self.has_normal_connection(peer))
            .copied()
            .collect()
    }

    pub(super) fn compared_with(&self) -> Vec<PeerId> {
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

    pub(super) fn is_asking_something_of(&self, peer: &PeerId) -> bool {
        self.membership.pending_state_ops.values().any(|pending| {
            !matches!(
                pending.op,
                PendingStateOp::Numbers { .. } | PendingStateOp::Fetch { .. }
            ) && pending.op.peer() == Some(*peer)
        })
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

    pub(super) fn note_announcements(&mut self, changes: &[Change], now: Instant) {
        for change in changes {
            let peer_id = match change {
                Change::Kept { peer, .. } | Change::Forgot(peer) => *peer,
            };
            self.note_announcement(&peer_id, now);
        }
    }

    pub(super) fn note_all_announcements(&mut self, now: Instant) {
        let peers: Vec<[u8; 32]> = self
            .membership
            .announcements
            .iter()
            .map(SignedAnnouncement::peer_id)
            .collect();
        for peer_id in peers {
            self.note_announcement(&peer_id, now);
        }
    }

    fn note_announcement(&mut self, peer_id: &[u8; 32], now: Instant) {
        if *peer_id == self.local_owc_id {
            return;
        }
        let Ok(peer) = wire_peer_id(*peer_id) else {
            return;
        };
        let open_at = self
            .membership
            .announcements
            .get(peer_id)
            .and_then(|announcement| {
                let (_, addrs) = self.open_at(announcement)?;
                Some((announcement.number(), addrs))
            });
        self.neighbours.note(peer, open_at, now);
    }

    pub(super) fn line_candidates(&mut self) -> Vec<Multiaddr> {
        let seeds: Vec<Multiaddr> = self.open_peer_candidates.iter().map(strip_p2p).collect();
        let announced: Vec<Multiaddr> = self
            .neighbours
            .pick(&mut self.rng, PICK_FROM_ALL_BELOW, |_| true)
            .into_iter()
            .filter_map(|(peer, addrs)| {
                addrs
                    .into_iter()
                    .next()
                    .map(|addr| addr.with(Protocol::P2p(peer)))
            })
            .filter(|addr| !seeds.contains(&strip_p2p(addr)))
            .collect();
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

    pub(super) fn callable_holders(&self, holders: &[AnnouncedHolder]) -> Vec<Multiaddr> {
        holders
            .iter()
            .filter_map(|holder| {
                let peer = wire_peer_id(*holder.peer_id).ok()?;
                Some(
                    self.callable(peer, &holder.addrs)
                        .into_iter()
                        .map(move |addr| addr.with(Protocol::P2p(peer))),
                )
            })
            .flatten()
            .collect()
    }

    pub(super) fn may_call(&mut self, via: &Multiaddr, now: Instant) -> bool {
        embedded_p2p(via).is_some_and(|peer| self.has_normal_connection(&peer))
            || !self
                .neighbours
                .may_dial(vec![strip_p2p(via)], now)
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
) -> bool {
    with_real(swarm, state, config, |neighbours, real, limits| {
        let before = neighbours.ties();
        neighbours.tend(real, limits, now);
        neighbours.ties() != before
    })
}

pub(super) fn on_authenticated(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    peer: PeerId,
) {
    super::announce::catch_up(swarm, state, Some(peer));
    with_real(swarm, state, config, |neighbours, real, _| {
        neighbours.on_authenticated(real, peer, Instant::now());
    });
}

pub(super) fn calling(state: &mut LoopState, peer: PeerId) {
    let number = number_of(state, &peer);
    state.neighbours.calling(peer, number);
}

pub(super) fn dial_failed(state: &mut LoopState, config: &NetConfig, peer: PeerId, now: Instant) {
    let number = number_of(state, &peer);
    state
        .neighbours
        .dial_failed(&Limits::of(config), peer, number, now);
}

pub(super) fn answered(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    peer: PeerId,
    answer: Answer,
) {
    with_real(swarm, state, config, |neighbours, real, limits| {
        neighbours.answered(real, limits, peer, answer, Instant::now());
    });
}

pub(super) fn asked_by(state: &mut LoopState, config: &NetConfig, peer: PeerId) -> StateResponse {
    match state
        .neighbours
        .asked_by(state.reach, &Limits::of(config), peer, Instant::now())
    {
        Reply::Accepted => StateResponse::accepted(),
        Reply::Full => StateResponse::full(),
        Reply::NotYet => StateResponse::error(
            STATE_ERR_OVERLOADED,
            "this peer does not know yet whether it is open",
        ),
    }
}

pub(super) fn let_go_by(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    peer: PeerId,
) -> bool {
    with_real(swarm, state, config, |neighbours, real, limits| {
        let before = neighbours.ties();
        neighbours.let_go_by(real, limits, peer, Instant::now());
        neighbours.ties() != before
    })
}

pub(super) fn heard_from(state: &mut LoopState, peer: PeerId) -> bool {
    state.neighbours.heard_from(peer, Instant::now())
}

pub(super) fn told(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    peer: PeerId,
    counts: bool,
) -> bool {
    with_real(swarm, state, config, |neighbours, real, limits| {
        let tied = neighbours.is_tied(&peer);
        neighbours.told(real, limits, peer, counts, Instant::now());
        neighbours.is_tied(&peer) != tied
    })
}

pub(super) fn on_disconnected(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    peer: PeerId,
    now: Instant,
) {
    with_real(swarm, state, config, |neighbours, real, limits| {
        neighbours.on_disconnected(real, limits, peer, now);
    });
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
    let summary = state.summary();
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
    let ours = state.summary();
    let members_differ =
        state.membership.fetch_full_state && theirs.member_list_digest != ours.member_list_digest;
    let requests_differ = state.membership.requests_differ(theirs, &peer);
    let same = theirs.latest_record_version == ours.latest_record_version
        && theirs.latest_record_fingerprint == ours.latest_record_fingerprint
        && theirs.removed_list_digest == ours.removed_list_digest
        && theirs.announcement_fingerprint == ours.announcement_fingerprint
        && theirs.notes_fingerprint == ours.notes_fingerprint
        && theirs.list == ours.list
        && theirs.restart_fingerprint == ours.restart_fingerprint
        && theirs.fixed == ours.fixed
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
