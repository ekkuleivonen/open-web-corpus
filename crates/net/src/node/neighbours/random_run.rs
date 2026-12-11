use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use libp2p::{Multiaddr, PeerId};
use rand::rngs::StdRng;
use rand::seq::IndexedRandom;
use rand::{RngExt, SeedableRng};
use tokio::time::Instant;

use super::{Answer, Dialled, Env, Limits, Neighbours, Reply};
use crate::membership::STATE_REQUEST_TIMEOUT;
use crate::reach::Reach;

const PEERS: usize = 7;
const RUNS: u64 = 60;
const BUSY_STEPS: usize = 2_500;
const QUIET_STEPS: usize = 300;
const LONG_STEPS: usize = 450;
const LONGEST_DELAY: Duration = Duration::from_secs(15);

#[derive(Clone, Copy)]
enum Body {
    Ask(u64),
    Answer(u64, Reply),
    LetGo,
    Compare(u64, bool),
    Told(u64, Option<bool>),
}

struct Message {
    at: Instant,
    order: u64,
    from: usize,
    to: usize,
    body: Body,
}

struct Request {
    from: usize,
    to: usize,
    until: Instant,
    compare: bool,
}

struct Call {
    at: Instant,
    from: usize,
    to: usize,
    works: bool,
}

struct World {
    now: Instant,
    ids: Vec<PeerId>,
    reach: Vec<Reach>,
    removed: Vec<bool>,
    own: Vec<(u64, bool)>,
    held: Vec<BTreeMap<usize, (u64, bool)>>,
    links: BTreeSet<(usize, usize)>,
    calls: Vec<Call>,
    messages: Vec<Message>,
    requests: BTreeMap<u64, Request>,
    next_compare: Vec<Instant>,
    split_since: BTreeMap<(usize, usize), Instant>,
    next: u64,
    rngs: Vec<StdRng>,
    rng: StdRng,
    seeds: Vec<Option<usize>>,
    busy: bool,
    trace: Vec<(usize, usize, String)>,
}

fn reply_name(reply: Reply) -> &'static str {
    match reply {
        Reply::Accepted => "accepted",
        Reply::Full => "full",
        Reply::NotYet => "not yet",
    }
}

fn pair(a: usize, b: usize) -> (usize, usize) {
    (a.min(b), a.max(b))
}

fn address(index: usize) -> Multiaddr {
    format!("/ip4/198.51.100.{}/udp/4001/quic-v1", index + 1)
        .parse()
        .unwrap()
}

impl World {
    fn index(&self, peer: &PeerId) -> usize {
        self.ids.iter().position(|id| id == peer).unwrap()
    }

    fn linked(&self, a: usize, b: usize) -> bool {
        self.links.contains(&pair(a, b))
    }

    fn log(&mut self, a: usize, b: usize, what: String) {
        let at = self.now;
        self.trace.push((a, b, format!("{at:?} {a}->{b} {what}")));
    }

    fn send(&mut self, from: usize, to: usize, body: Body) {
        let what = match body {
            Body::Ask(id) => format!("sends ask {id}"),
            Body::Answer(id, reply) => format!("sends answer {id} {}", reply_name(reply)),
            Body::LetGo => "sends let go".to_owned(),
            Body::Compare(id, tied) => format!("sends compare {id}, tied {tied}"),
            Body::Told(id, counts) => format!("sends told {id}, counts {counts:?}"),
        };
        self.log(from, to, what);
        let delay = if self.busy && self.rng.random_bool(0.1) {
            Duration::from_millis(
                self.rng
                    .random_range(5_000..LONGEST_DELAY.as_millis() as u64),
            )
        } else {
            Duration::from_millis(self.rng.random_range(0..2_000))
        };
        let at = self.now + delay;
        self.next += 1;
        self.messages.push(Message {
            at,
            order: self.next,
            from,
            to,
            body,
        });
    }

    fn request(&mut self, from: usize, to: usize, compare: bool) -> u64 {
        self.next += 1;
        let id = self.next;
        self.requests.insert(
            id,
            Request {
                from,
                to,
                until: self.now + STATE_REQUEST_TIMEOUT,
                compare,
            },
        );
        id
    }

    fn lost(&mut self) -> bool {
        self.busy && self.rng.random_bool(0.05)
    }

    fn call(&mut self, from: usize, to: usize) -> Dialled {
        if self.linked(from, to)
            || self
                .calls
                .iter()
                .any(|call| pair(call.from, call.to) == pair(from, to))
        {
            return Dialled::UnderWay;
        }
        if self.busy && self.rng.random_bool(0.05) {
            return Dialled::Failed;
        }
        let works =
            !self.removed[from] && !self.removed[to] && (!self.busy || self.rng.random_bool(0.75));
        let at = self.now + Duration::from_millis(self.rng.random_range(10..3_000));
        self.calls.push(Call {
            at,
            from,
            to,
            works,
        });
        Dialled::Started
    }
}

struct Sim<'a> {
    me: usize,
    world: &'a mut World,
}

impl Env for Sim<'_> {
    fn keeps_neighbours(&self) -> bool {
        !self.world.removed[self.me]
    }

    fn reach(&self) -> Reach {
        self.world.reach[self.me]
    }

    fn picks_first(&self, peer: &PeerId) -> bool {
        self.me < self.world.index(peer)
    }

    fn connected(&self, peer: &PeerId) -> bool {
        self.world.linked(self.me, self.world.index(peer))
    }

    fn authenticated(&self, peer: &PeerId) -> bool {
        self.connected(peer)
    }

    fn number(&self, peer: &PeerId) -> Option<u64> {
        let index = self.world.index(peer);
        self.world.held[self.me]
            .get(&index)
            .map(|(number, _)| *number)
    }

    fn has_line_neighbour(&self) -> bool {
        false
    }

    fn seeds(&self) -> (Vec<PeerId>, Vec<Multiaddr>) {
        match self.world.seeds[self.me] {
            Some(seed) if self.world.linked(self.me, seed) => {
                (vec![self.world.ids[seed]], Vec::new())
            }
            Some(seed) => (Vec::new(), vec![address(seed)]),
            None => (Vec::new(), Vec::new()),
        }
    }

    fn rng(&mut self) -> &mut StdRng {
        &mut self.world.rngs[self.me]
    }

    fn ask(&mut self, peer: PeerId) {
        let to = self.world.index(&peer);
        let id = self.world.request(self.me, to, false);
        self.world.send(self.me, to, Body::Ask(id));
    }

    fn let_go(&mut self, peer: PeerId, _what: &str) {
        let to = self.world.index(&peer);
        if !self.world.linked(self.me, to) {
            return;
        }
        if self.world.busy && self.world.rng.random_bool(0.1) {
            self.world.log(self.me, to, "let go lost".to_owned());
            return;
        }
        self.world.send(self.me, to, Body::LetGo);
    }

    fn picked(&mut self, _peer: PeerId) {}

    fn write(&mut self, _what: &str, _peer: &PeerId) {}

    fn dial(&mut self, peer: PeerId, _addrs: Vec<Multiaddr>) -> Dialled {
        let to = self.world.index(&peer);
        self.world.call(self.me, to)
    }

    fn dial_seeds(&mut self, seeds: &[Multiaddr]) {
        for seed in seeds {
            if let Some(to) = (0..PEERS).find(|index| address(*index) == *seed) {
                self.world.call(self.me, to);
            }
        }
    }
}

struct Run {
    world: World,
    peers: Vec<Neighbours>,
    limits: Limits,
    seed: u64,
    step: usize,
}

impl Run {
    fn new(seed: u64) -> Run {
        let mut rng = StdRng::seed_from_u64(seed);
        let limits = Limits {
            neighbours: rng.random_range(1..=3),
            accepted: rng.random_range(1..=4),
            swap_interval: Duration::from_secs(180),
            dial_cooldown: Duration::from_secs(2),
            seed_retry_interval: Duration::from_secs(2),
            compare_interval: Duration::from_secs(15),
        };
        let ids: Vec<PeerId> = (0..PEERS)
            .map(|index| {
                libp2p::identity::Keypair::ed25519_from_bytes([index as u8 + 1; 32])
                    .unwrap()
                    .public()
                    .to_peer_id()
            })
            .collect();
        let seeds = (0..PEERS)
            .map(|index| (index > 0).then(|| rng.random_range(0..index)))
            .collect();
        let now = Instant::now();
        let next_compare = (0..PEERS)
            .map(|_| now + Duration::from_millis(rng.random_range(0..15_000)))
            .collect();
        let world = World {
            now,
            ids,
            reach: vec![Reach::Unknown; PEERS],
            removed: vec![false; PEERS],
            own: vec![(0, false); PEERS],
            held: vec![BTreeMap::new(); PEERS],
            links: BTreeSet::new(),
            calls: Vec::new(),
            messages: Vec::new(),
            requests: BTreeMap::new(),
            next_compare,
            split_since: BTreeMap::new(),
            next: 0,
            rngs: (0..PEERS)
                .map(|index| StdRng::seed_from_u64(seed * 100 + index as u64))
                .collect(),
            rng,
            seeds,
            busy: true,
            trace: Vec::new(),
        };
        let peers = (0..PEERS)
            .map(|_| Neighbours::new(Arc::new(|_| true)))
            .collect();
        Run {
            world,
            peers,
            limits,
            seed,
            step: 0,
        }
    }

    fn with<R>(
        &mut self,
        me: usize,
        act: impl FnOnce(&mut Neighbours, &mut Sim, &Limits) -> R,
    ) -> R {
        act(
            &mut self.peers[me],
            &mut Sim {
                me,
                world: &mut self.world,
            },
            &self.limits,
        )
    }

    fn note(&mut self, holder: usize, target: usize) {
        let now = self.world.now;
        let open_at = self.world.held[holder]
            .get(&target)
            .filter(|(_, open)| *open)
            .map(|(number, _)| (*number, vec![address(target)]));
        self.peers[holder].note(self.world.ids[target], open_at, now);
    }

    fn connect(&mut self, a: usize, b: usize) {
        self.world.log(a, b, "connected".to_owned());
        self.world.links.insert(pair(a, b));
        let now = self.world.now;
        let (id_a, id_b) = (self.world.ids[a], self.world.ids[b]);
        self.with(a, |peer, sim, _| peer.on_authenticated(sim, id_b, now));
        self.with(b, |peer, sim, _| peer.on_authenticated(sim, id_a, now));
    }

    fn disconnect(&mut self, a: usize, b: usize) {
        if !self.world.links.remove(&pair(a, b)) {
            return;
        }
        self.world.log(a, b, "disconnected".to_owned());
        let now = self.world.now;
        self.world
            .messages
            .retain(|message| pair(message.from, message.to) != pair(a, b));
        let (id_a, id_b) = (self.world.ids[a], self.world.ids[b]);
        self.with(a, |peer, sim, limits| {
            peer.on_disconnected(sim, limits, id_b, now)
        });
        self.with(b, |peer, sim, limits| {
            peer.on_disconnected(sim, limits, id_a, now)
        });
        let failed: Vec<u64> = self
            .world
            .requests
            .iter()
            .filter(|(_, request)| pair(request.from, request.to) == pair(a, b))
            .map(|(id, _)| *id)
            .collect();
        for id in failed {
            self.fail(id);
        }
    }

    fn fail(&mut self, id: u64) {
        let Some(request) = self.world.requests.remove(&id) else {
            return;
        };
        self.world
            .log(request.from, request.to, format!("request {id} failed"));
        if request.compare {
            return;
        }
        let now = self.world.now;
        let to = self.world.ids[request.to];
        self.with(request.from, |peer, sim, limits| {
            peer.answered(sim, limits, to, Answer::Failed, now)
        });
    }

    fn deliver(&mut self) {
        let now = self.world.now;
        loop {
            let due = self
                .world
                .calls
                .iter()
                .enumerate()
                .filter(|(_, call)| call.at <= now)
                .min_by_key(|(_, call)| call.at)
                .map(|(index, _)| index);
            let Some(index) = due else {
                break;
            };
            let call = self.world.calls.remove(index);
            if call.works && !self.world.removed[call.from] && !self.world.removed[call.to] {
                if !self.world.linked(call.from, call.to) {
                    self.connect(call.from, call.to);
                }
            } else if !self.world.linked(call.from, call.to) {
                let to = self.world.ids[call.to];
                let number = self.world.held[call.from]
                    .get(&call.to)
                    .map(|(number, _)| *number);
                let limits = self.limits.clone();
                self.peers[call.from].dial_failed(&limits, to, number, now);
            }
        }
        loop {
            let due = self
                .world
                .messages
                .iter()
                .enumerate()
                .filter(|(_, message)| message.at <= now)
                .min_by_key(|(_, message)| (message.at, message.order))
                .map(|(index, _)| index);
            let Some(index) = due else {
                break;
            };
            let message = self.world.messages.remove(index);
            self.receive(message);
        }
        let timed_out: Vec<u64> = self
            .world
            .requests
            .iter()
            .filter(|(_, request)| request.until <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in timed_out {
            self.fail(id);
        }
    }

    fn receive(&mut self, message: Message) {
        let now = self.world.now;
        let from = self.world.ids[message.from];
        self.world
            .log(message.from, message.to, "delivered".to_owned());
        match message.body {
            Body::Ask(id) => {
                let reach = self.world.reach[message.to];
                let limits = self.limits.clone();
                let reply = self.peers[message.to].asked_by(reach, &limits, from, now);
                if !self.world.lost() {
                    self.world
                        .send(message.to, message.from, Body::Answer(id, reply));
                }
            }
            Body::Answer(id, reply) => {
                if self.world.requests.remove(&id).is_none() {
                    return;
                }
                let answer = match reply {
                    Reply::Accepted => Answer::Accepted,
                    Reply::Full => Answer::Full,
                    Reply::NotYet => Answer::Refused,
                };
                self.with(message.to, |peer, sim, limits| {
                    peer.answered(sim, limits, from, answer, now)
                });
            }
            Body::LetGo => {
                self.with(message.to, |peer, sim, limits| {
                    peer.let_go_by(sim, limits, from, now)
                });
            }
            Body::Compare(id, tied) => {
                let counts = tied.then(|| self.peers[message.to].heard_from(from, now));
                if !self.world.lost() {
                    self.world
                        .send(message.to, message.from, Body::Told(id, counts));
                }
            }
            Body::Told(id, counts) => {
                if self.world.requests.remove(&id).is_none() {
                    return;
                }
                if let Some(counts) = counts {
                    self.with(message.to, |peer, sim, limits| {
                        peer.told(sim, limits, from, counts, now)
                    });
                }
            }
        }
    }

    fn compare(&mut self) {
        let now = self.world.now;
        for me in 0..PEERS {
            if self.world.next_compare[me] > now {
                continue;
            }
            self.world.next_compare[me] += self.limits.compare_interval;
            if self.world.removed[me] {
                continue;
            }
            let picked: Vec<PeerId> = self.peers[me].picked.iter().copied().collect();
            for peer in picked {
                let to = self.world.index(&peer);
                if !self.world.linked(me, to) {
                    continue;
                }
                let tied = self.peers[me].is_tied(&peer);
                let id = self.world.request(me, to, true);
                if !self.world.lost() {
                    self.world.send(me, to, Body::Compare(id, tied));
                }
            }
        }
    }

    fn next_event(&self) -> Option<Instant> {
        let calls = self.world.calls.iter().map(|call| call.at);
        let messages = self.world.messages.iter().map(|message| message.at);
        let requests = self.world.requests.values().map(|request| request.until);
        let compares = self.world.next_compare.iter().copied();
        calls.chain(messages).chain(requests).chain(compares).min()
    }

    fn tend_all(&mut self) {
        let now = self.world.now;
        for me in 0..PEERS {
            self.with(me, |peer, sim, limits| peer.tend(sim, limits, now));
        }
    }

    fn living(&mut self) -> usize {
        loop {
            let index = self.world.rng.random_range(0..PEERS);
            if !self.world.removed[index] {
                return index;
            }
        }
    }

    fn other(&mut self, me: usize) -> usize {
        loop {
            let index = self.world.rng.random_range(0..PEERS);
            if index != me {
                return index;
            }
        }
    }

    fn happen(&mut self) {
        let what = self.world.rng.random_range(0..100);
        let me = self.living();
        let target = self.other(me);
        match what {
            0..15 => {
                let reach = *[
                    Reach::Open,
                    Reach::Open,
                    Reach::Closed,
                    Reach::Hard,
                    Reach::Unknown,
                ]
                .choose(&mut self.world.rng)
                .unwrap();
                self.world.reach[me] = reach;
                self.world.log(me, me, format!("reach {}", reach.as_str()));
                if reach != Reach::Unknown {
                    let (number, _) = self.world.own[me];
                    self.world.own[me] = (number + 1, reach == Reach::Open);
                }
            }
            15..50 => {
                if !self.world.removed[target] && self.world.own[target].0 > 0 {
                    let announced = self.world.own[target];
                    self.world.held[me].insert(target, announced);
                    self.note(me, target);
                }
            }
            50..55 => {
                self.world.held[me].remove(&target);
                self.note(me, target);
            }
            55..60 => {
                if let Some(&(number, _)) = self.world.held[me].get(&target) {
                    let open = self.world.rng.random_bool(0.7);
                    let lower = number.saturating_sub(self.world.rng.random_range(1..3));
                    self.world.held[me].insert(target, (lower, open));
                    self.note(me, target);
                }
            }
            60..70 => {
                let links: Vec<(usize, usize)> = self.world.links.iter().copied().collect();
                if let Some(&(a, b)) = links.choose(&mut self.world.rng) {
                    self.disconnect(a, b);
                }
            }
            70..80 => {
                self.world.call(me, target);
            }
            80..98 => {
                if let Some(&peer) = self.peers[me].pickable.choose(&mut self.world.rng) {
                    let to = self.world.index(&peer);
                    let number = self.world.held[me].get(&to).map(|(number, _)| *number);
                    match self.world.call(me, to) {
                        Dialled::Started => self.peers[me].calling(peer, number),
                        Dialled::UnderWay => {}
                        Dialled::Failed => {
                            self.peers[me].calling(peer, number);
                            let now = self.world.now;
                            let limits = self.limits.clone();
                            self.peers[me].dial_failed(&limits, peer, number, now);
                        }
                    }
                }
            }
            _ => {
                if self
                    .world
                    .removed
                    .iter()
                    .filter(|removed| **removed)
                    .count()
                    < 2
                {
                    self.remove(me);
                }
            }
        }
    }

    fn remove(&mut self, gone: usize) {
        self.world.removed[gone] = true;
        self.peers[gone].clear();
        for other in 0..PEERS {
            self.disconnect(gone, other);
        }
        for holder in 0..PEERS {
            if self.world.held[holder].remove(&gone).is_some() {
                self.note(holder, gone);
            }
        }
    }

    fn step(&mut self, longest: Duration) {
        self.step += 1;
        let pause = self
            .world
            .rng
            .random_range(Duration::from_millis(50)..longest);
        let until = self.world.now + pause;
        loop {
            let next = self.next_event().filter(|at| *at < until).unwrap_or(until);
            self.world.now = self.world.now.max(next);
            self.deliver();
            self.compare();
            if self.world.now >= until {
                break;
            }
            self.tend_all();
            self.check();
        }
        if self.world.busy && self.world.rng.random_bool(0.3) {
            self.happen();
        }
        self.tend_all();
        self.check();
    }

    fn fail_check(&self, what: String) -> ! {
        let trace: Vec<&str> = self
            .world
            .trace
            .iter()
            .map(|(_, _, line)| line.as_str())
            .collect();
        let start = trace.len().saturating_sub(60);
        panic!(
            "seed {} step {}: {what}\n{}",
            self.seed,
            self.step,
            trace[start..].join("\n")
        );
    }

    fn check(&mut self) {
        let now = self.world.now;
        for me in 0..PEERS {
            let peer = &self.peers[me];
            if self.world.removed[me] {
                if !peer.picked.is_empty() || !peer.accepted.is_empty() {
                    self.fail_check(format!("removed peer {me} still has neighbours"));
                }
                continue;
            }
            if peer.picked.len() > self.limits.neighbours
                || peer.accepted.len() > self.limits.accepted
                || !peer.picked.is_disjoint(&peer.accepted)
            {
                self.fail_check(format!(
                    "peer {me} has {} picked and {} accepted",
                    peer.picked.len(),
                    peer.accepted.len()
                ));
            }
            let open: BTreeSet<PeerId> = self.world.held[me]
                .iter()
                .filter(|(_, (_, open))| *open)
                .map(|(index, _)| self.world.ids[*index])
                .collect();
            let noted: BTreeSet<PeerId> = peer.open.keys().copied().collect();
            if noted != open {
                self.fail_check(format!("peer {me} notes {noted:?} open, holds {open:?}"));
            }
            for (target, tried) in &peer.tried {
                let held = self.world.held[me]
                    .get(&self.world.index(target))
                    .map(|(number, _)| *number);
                if held != Some(tried.number) || !open.contains(target) {
                    self.fail_check(format!(
                        "peer {me} counts failures of announcement {} of {target}, holds {held:?}",
                        tried.number
                    ));
                }
                if tried.until > now && !peer.waking.contains(&(tried.until, *target)) {
                    self.fail_check(format!("peer {me} has a rest of {target} that never ends"));
                }
            }
            for (until, target) in &peer.waking {
                if peer
                    .tried
                    .get(target)
                    .is_none_or(|tried| tried.until != *until)
                {
                    self.fail_check(format!("peer {me} wakes {target} for no rest"));
                }
            }
            let pickable: BTreeSet<PeerId> = peer.pickable.iter().copied().collect();
            let expected: BTreeSet<PeerId> = open
                .iter()
                .filter(|target| !peer.is_resting_after_failure(target, now))
                .copied()
                .collect();
            if pickable != expected || pickable.len() != peer.pickable.len() {
                self.fail_check(format!(
                    "peer {me} may pick {pickable:?}, should be {expected:?}"
                ));
            }
            for (index, target) in peer.pickable.iter().enumerate() {
                if peer.place.get(target) != Some(&index) {
                    self.fail_check(format!("peer {me} has {target} out of place"));
                }
            }
        }
        for a in 0..PEERS {
            for b in a + 1..PEERS {
                let (id_a, id_b) = (self.world.ids[a], self.world.ids[b]);
                let a_ties = self.peers[a].is_tied(&id_b);
                let b_ties = self.peers[b].is_tied(&id_a);
                if (a_ties || b_ties) && !self.world.linked(a, b) {
                    self.fail_check(format!("{a} and {b} are tied without a connection"));
                }
                if a_ties == b_ties {
                    self.world.split_since.remove(&(a, b));
                    continue;
                }
                let since = *self.world.split_since.entry((a, b)).or_insert(now);
                let bound = self
                    .limits
                    .compare_interval
                    .saturating_mul(super::SILENT_ROUNDS)
                    + LONGEST_DELAY
                    + Duration::from_secs(5);
                if now - since > bound {
                    self.fail_check(format!(
                        "{a} ties {b}: {a_ties}, {b} ties {a}: {b_ties}, since {since:?}"
                    ));
                }
            }
        }
    }
}

#[test]
fn neighbours_stay_tied_on_both_sides_or_neither_within_their_limits_and_every_rest_ends() {
    for seed in 0..RUNS {
        let mut run = Run::new(seed);
        for _ in 0..BUSY_STEPS {
            run.step(Duration::from_secs(1));
        }
        run.world.busy = false;
        for _ in 0..QUIET_STEPS {
            run.step(Duration::from_secs(1));
        }
        for _ in 0..LONG_STEPS {
            run.step(Duration::from_secs(60));
        }
    }
}

#[test]
fn an_ask_waits_for_a_call_already_under_way_instead_of_counting_it_failed() {
    let mut run = Run::new(0);
    run.world.busy = false;
    run.limits.neighbours = 1;
    run.world.reach[0] = Reach::Open;
    run.world.reach[1] = Reach::Open;
    run.world.held[0].insert(1, (1, true));
    run.note(0, 1);
    run.world.call(0, 1);
    let now = run.world.now;
    run.with(0, |peer, sim, limits| peer.tend(sim, limits, now));
    let id = run.world.ids[1];
    assert!(run.peers[0].asking.contains_key(&id));
    assert!(run.peers[0].tried.is_empty());
    while !run.world.linked(0, 1) {
        run.world.now += Duration::from_millis(100);
        run.deliver();
    }
    assert!(
        run.peers[0]
            .asking
            .get(&id)
            .is_some_and(|asking| asking.asked)
    );
}

#[test]
fn a_peer_told_yes_with_its_picked_places_full_ends_the_tie_on_both_sides() {
    let mut run = Run::new(0);
    run.world.busy = false;
    run.limits.neighbours = 1;
    run.world.reach[..3].fill(Reach::Open);
    run.world.links.insert(pair(0, 1));
    run.world.links.insert(pair(0, 2));
    let ids = run.world.ids.clone();
    run.peers[0].picked.insert(ids[2]);
    run.peers[2].accepted.insert(ids[0]);
    run.peers[0].accepted.insert(ids[1]);
    run.peers[1].accepted.insert(ids[0]);
    run.world.next += 1;
    let id = run.world.next;
    run.peers[0].asking.insert(
        ids[1],
        super::Asking {
            until: run.world.now + STATE_REQUEST_TIMEOUT,
            asked: true,
        },
    );
    run.world.requests.insert(
        id,
        Request {
            from: 0,
            to: 1,
            until: run.world.now + STATE_REQUEST_TIMEOUT,
            compare: false,
        },
    );
    run.world.send(1, 0, Body::Answer(id, Reply::Accepted));
    while !run.world.messages.is_empty() {
        run.world.now += Duration::from_millis(100);
        run.deliver();
    }
    assert!(!run.peers[0].is_tied(&ids[1]));
    assert!(!run.peers[1].is_tied(&ids[0]));
}

#[test]
fn a_failed_call_counts_against_the_announcement_it_was_made_for_only() {
    let mut run = Run::new(0);
    run.world.busy = false;
    run.world.reach[0] = Reach::Open;
    run.world.held[0].insert(1, (1, true));
    run.note(0, 1);
    let now = run.world.now;
    run.with(0, |peer, sim, limits| peer.tend(sim, limits, now));
    assert_eq!(run.world.calls.len(), 1);
    run.world.calls[0].works = false;
    run.world.held[0].insert(1, (2, true));
    run.note(0, 1);
    run.world.now = run.world.calls[0].at;
    run.deliver();
    let id = run.world.ids[1];
    assert!(run.peers[0].tried.is_empty());
    assert!(run.peers[0].pickable.contains(&id));
}

#[test]
fn a_call_whose_connection_closed_before_authentication_is_not_held_against_the_announcement_later()
{
    let mut run = Run::new(0);
    run.world.busy = false;
    run.world.reach[0] = Reach::Open;
    run.world.held[0].insert(1, (1, true));
    run.note(0, 1);
    let now = run.world.now;
    run.with(0, |peer, sim, limits| peer.tend(sim, limits, now));
    assert_eq!(run.world.calls.len(), 1);
    let id = run.world.ids[1];
    run.with(0, |peer, sim, limits| {
        peer.on_disconnected(sim, limits, id, now)
    });
    run.peers[0].dial_failed(&run.limits, id, Some(1), now);
    assert!(run.peers[0].tried.is_empty());
}

fn two_open_peers_that_hold_each_other() -> Run {
    let mut run = Run::new(0);
    run.world.busy = false;
    run.limits.neighbours = 1;
    run.world.reach[..2].fill(Reach::Open);
    run.world.held[0].insert(1, (1, true));
    run.world.held[1].insert(0, (1, true));
    run.note(0, 1);
    run.note(1, 0);
    run.connect(0, 1);
    run
}

fn tied_both_ways(run: &Run) -> bool {
    let ids = &run.world.ids;
    run.peers[0].is_tied(&ids[1]) && run.peers[1].is_tied(&ids[0])
}

fn crossing(run: &Run) -> bool {
    let asks = |from: usize| {
        run.world
            .requests
            .values()
            .any(|request| !request.compare && request.from == from)
    };
    asks(0) && asks(1)
}

#[test]
fn two_peers_whose_crossing_asks_lose_an_answer_are_neighbours_again_within_seconds() {
    let mut run = two_open_peers_that_hold_each_other();
    let started = run.world.now;
    run.tend_all();
    assert!(crossing(&run));
    while run.world.now < started + Duration::from_secs(30) {
        run.world.now += Duration::from_millis(100);
        if run.world.now < started + STATE_REQUEST_TIMEOUT {
            run.world
                .messages
                .retain(|message| !matches!(message.body, Body::Answer(..)) || message.to != 1);
        }
        run.deliver();
        run.compare();
        run.tend_all();
    }
    assert!(tied_both_ways(&run));
}

#[test]
fn two_peers_whose_crossing_asks_lose_every_answer_do_not_keep_asking_at_the_same_moment() {
    let mut run = two_open_peers_that_hold_each_other();
    let started = run.world.now;
    while run.world.now < started + Duration::from_secs(120) {
        run.world.now += Duration::from_millis(100);
        if crossing(&run) {
            run.world
                .messages
                .retain(|message| !matches!(message.body, Body::Answer(..)));
        }
        let now = run.world.now;
        for message in &mut run.world.messages {
            message.at = message.at.min(now);
        }
        run.deliver();
        run.compare();
        run.tend_all();
    }
    assert!(tied_both_ways(&run));
}
