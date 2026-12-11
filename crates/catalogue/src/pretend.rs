use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use minicbor::{Decode, Encode};

use crate::catalogue::{Catalogue, How, ItemState};
use crate::librarian::Librarian;
use crate::types::{
    Answer, Ask, CrawlRequest, GiveBack, LeaseGiven, LeaseId, Out, Outcome, Pace, PeerId, Settings,
    Talk, Time, Why,
};

pub const SITE: &str = "site.test";

pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Dice {
        Dice(seed ^ 0x9e37_79b9_7f4a_7c15)
    }

    pub fn roll(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, bound: u64) -> u64 {
        if bound == 0 { 0 } else { self.roll() % bound }
    }

    pub fn between(&mut self, low: u64, high: u64) -> u64 {
        low + self.below(high.saturating_sub(low) + 1)
    }

    pub fn chance(&mut self, per_mille: u64) -> bool {
        self.below(1000) < per_mille
    }
}

pub struct PretendSite {
    links: Vec<Vec<String>>,
}

pub fn address_of(page: u64) -> String {
    if page == 0 {
        format!("https://{SITE}/")
    } else {
        format!("https://{SITE}/p/{page}")
    }
}

fn page_of(address: &str) -> Option<u64> {
    let rest = address
        .strip_prefix("https://")
        .or_else(|| address.strip_prefix("http://"))?
        .strip_prefix(SITE)?;
    if rest == "/" {
        return Some(0);
    }
    rest.strip_prefix("/p/")?.parse().ok()
}

pub fn path_of(address: &str) -> String {
    address
        .split_once("://")
        .map(|(_, rest)| rest.to_owned())
        .unwrap_or_else(|| address.to_owned())
}

impl PretendSite {
    pub fn new(seed: u64, pages: u64) -> PretendSite {
        let mut dice = Dice::new(seed.wrapping_mul(31).wrapping_add(7));
        let mut links: Vec<Vec<String>> = vec![Vec::new(); pages as usize];
        for page in 1..pages {
            let parent = dice.below(page);
            links[parent as usize].push(address_of(page));
        }
        for page in 0..pages {
            for _ in 0..dice.below(4) {
                let target = dice.below(pages);
                let written = match dice.below(10) {
                    0 => address_of(target).replacen("https://", "http://", 1),
                    1 => format!("{}?utm_source=mail", address_of(target)),
                    2 => format!("{}#part", address_of(target)),
                    _ => address_of(target),
                };
                links[page as usize].push(written);
            }
            if dice.chance(200) {
                links[page as usize].push("https://other.test/elsewhere".to_owned());
            }
        }
        PretendSite { links }
    }

    pub fn pages(&self) -> u64 {
        self.links.len() as u64
    }

    pub fn fetch(&self, address: &str) -> Outcome {
        let links = page_of(address)
            .and_then(|page| self.links.get(page as usize))
            .cloned()
            .unwrap_or_default();
        Outcome::Fetched {
            flagged: false,
            capture: None,
            links,
            jumps: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Setup {
    pub seed: u64,
    pub pages: u64,
    pub peers: usize,
    pub librarians: usize,
    pub spares: usize,
    pub rate: Pace,
    pub settings: Settings,
    pub drop_per_mille: u64,
    pub delay: (Time, Time),
    pub limit: Option<u64>,
    pub tick: Time,
    pub answer_wait: Time,
    pub margin: Time,
    pub deadline: Time,
    pub max_steps: u64,
}

impl Setup {
    pub fn new(seed: u64, pages: u64, peers: usize) -> Setup {
        Setup {
            seed,
            pages,
            peers,
            librarians: 3,
            spares: 1,
            rate: Pace::per_second(5),
            settings: Settings {
                beat: 500,
                silence: 2_000,
                ask_wait: 5_000,
                ..Settings::default()
            },
            drop_per_mille: 0,
            delay: (5, 50),
            limit: None,
            tick: 250,
            answer_wait: 8_000,
            margin: 5_000,
            deadline: 3_600_000 * 4,
            max_steps: 20_000_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    KillLibrarian(usize),
    ReviveLibrarian(usize),
    Cut(Vec<u8>),
    Heal,
    KillPeer(usize),
    RevivePeer(usize),
    FreezePeer(usize, Time),
    SetRate(Pace),
    Stick(usize),
    Block(usize, usize),
    StepBack(usize),
}

#[derive(Clone, Debug, Encode, Decode)]
enum Input {
    #[n(0)]
    Ask(#[n(0)] Ask),
    #[n(1)]
    GiveBack(#[n(0)] GiveBack),
    #[n(2)]
    Request(#[n(0)] CrawlRequest),
}

enum Event {
    Talk {
        to: usize,
        from: PeerId,
        bytes: Vec<u8>,
    },
    Input {
        to: usize,
        from: PeerId,
        bytes: Vec<u8>,
    },
    Answer {
        to: PeerId,
        from: usize,
        bytes: Vec<u8>,
    },
    Tick(usize),
    PeerWake {
        peer: usize,
        epoch: u64,
    },
    Member,
    Fault(Fault),
}

struct Scheduled {
    at: Time,
    seq: u64,
    event: Event,
}

impl PartialEq for Scheduled {
    fn eq(&self, other: &Scheduled) -> bool {
        (self.at, self.seq) == (other.at, other.seq)
    }
}

impl Eq for Scheduled {}

impl PartialOrd for Scheduled {
    fn partial_cmp(&self, other: &Scheduled) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Scheduled {
    fn cmp(&self, other: &Scheduled) -> Ordering {
        (self.at, self.seq).cmp(&(other.at, other.seq))
    }
}

struct LibrarianNode {
    librarian: Librarian,
    alive: bool,
    stuck: bool,
}

enum PeerState {
    Idle,
    Asking,
    Fetching {
        lease: LeaseGiven,
        done: Vec<Outcome>,
    },
    Returning {
        back: GiveBack,
    },
}

struct PeerNode {
    id: PeerId,
    member: PeerId,
    alive: bool,
    frozen_until: Time,
    guess: usize,
    state: PeerState,
    epoch: u64,
}

struct Live {
    peer: usize,
    pace: u64,
    due_at: Time,
    addresses: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub finished: bool,
    pub took: Time,
    pub expected: u64,
    pub captured: u64,
    pub pages: BTreeSet<String>,
    pub leases: u64,
    pub ran_out: u64,
    pub refused_late: u64,
    pub fetches: u64,
    pub fetched_twice: u64,
    pub two_captures: u64,
    pub lost_accepted: u64,
    pub most_pace: u64,
    pub rate_exceeded: bool,
    pub leased_twice: u64,
    pub fetched_after_due: u64,
    pub unconfirmed_leases: u64,
    pub steps: u64,
    pub takeovers: u64,
}

impl Report {
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let mut check = |bad: bool, what: String| {
            if bad {
                problems.push(what);
            }
        };
        check(
            self.two_captures > 0,
            format!("{} pages captured twice", self.two_captures),
        );
        check(
            self.lost_accepted > 0,
            format!("{} accepted returns lost", self.lost_accepted),
        );
        check(
            self.rate_exceeded,
            format!("the site's rate was exceeded: {}", Pace(self.most_pace)),
        );
        check(
            self.leased_twice > 0,
            format!("{} addresses held by two live leases", self.leased_twice),
        );
        check(
            self.fetched_after_due > 0,
            format!("{} fetches after a lease ran out", self.fetched_after_due),
        );
        check(
            self.unconfirmed_leases > 0,
            format!(
                "{} leases handed out that the final catalogue does not hold",
                self.unconfirmed_leases
            ),
        );
        problems
    }
}

pub struct World {
    pub setup: Setup,
    dice: Dice,
    pub now: Time,
    queue: BinaryHeap<Reverse<Scheduled>>,
    seq: u64,
    librarians: Vec<LibrarianNode>,
    peers: Vec<PeerNode>,
    site: PretendSite,
    groups: Option<Vec<u8>>,
    blocked: BTreeSet<(usize, usize)>,
    requests: Vec<CrawlRequest>,
    receipts: BTreeSet<String>,
    live: BTreeMap<LeaseId, Live>,
    handed: Vec<(Time, usize, LeaseId)>,
    accepted: Vec<LeaseId>,
    fetch_log: BTreeMap<(String, String), u64>,
    report: Report,
    pub steps: u64,
}

fn librarian_id(index: usize) -> PeerId {
    let mut id = [0; 32];
    id[0] = 1;
    id[1] = index as u8;
    id
}

fn peer_id(index: usize) -> PeerId {
    let mut id = [0; 32];
    id[0] = 2;
    id[1..9].copy_from_slice(&(index as u64).to_be_bytes());
    id
}

const MEMBER: PeerId = [3; 32];

impl World {
    pub fn new(setup: Setup) -> World {
        let site = PretendSite::new(setup.seed, setup.pages);
        let mut world = World {
            dice: Dice::new(setup.seed),
            now: 0,
            queue: BinaryHeap::new(),
            seq: 0,
            librarians: Vec::new(),
            peers: Vec::new(),
            site,
            groups: None,
            blocked: BTreeSet::new(),
            requests: Vec::new(),
            receipts: BTreeSet::new(),
            live: BTreeMap::new(),
            handed: Vec::new(),
            accepted: Vec::new(),
            fetch_log: BTreeMap::new(),
            report: Report::default(),
            steps: 0,
            setup,
        };
        let count = world.setup.librarians + world.setup.spares;
        let ranking: Vec<(PeerId, PeerId)> = (0..count)
            .map(|index| {
                let mut member = [0; 32];
                member[0] = 10 + index as u8;
                (librarian_id(index), member)
            })
            .collect();
        for index in 0..count {
            let librarian = Librarian::new(
                librarian_id(index),
                SITE,
                ranking.clone(),
                world.setup.librarians,
                world.setup.settings.clone(),
                world.setup.rate,
                0,
            );
            world.librarians.push(LibrarianNode {
                librarian,
                alive: true,
                stuck: false,
            });
            let offset = world.dice.below(world.setup.tick);
            world.schedule(offset, Event::Tick(index));
        }
        for index in 0..world.setup.peers {
            let mut member = [0; 32];
            member[0] = 20;
            member[1..9].copy_from_slice(&(index as u64).to_be_bytes());
            world.peers.push(PeerNode {
                id: peer_id(index),
                member,
                alive: true,
                frozen_until: 0,
                guess: index % world.setup.librarians.max(1),
                state: PeerState::Idle,
                epoch: 0,
            });
            let offset = world.dice.below(1_000);
            world.schedule(
                offset,
                Event::PeerWake {
                    peer: index,
                    epoch: 0,
                },
            );
        }
        world
    }

    pub fn request(&mut self, at: Time, pattern: &str, from: Option<&str>, limit: Option<u64>) {
        let id = format!("request-{}", self.requests.len() + 1);
        self.requests.push(CrawlRequest {
            id,
            pattern: pattern.to_owned(),
            from: from.map(str::to_owned),
            limit,
            member: MEMBER.into(),
            requested_at: at,
        });
        self.schedule(at, Event::Member);
    }

    pub fn fault(&mut self, at: Time, fault: Fault) {
        self.schedule(at, Event::Fault(fault));
    }

    fn schedule(&mut self, at: Time, event: Event) {
        self.seq += 1;
        self.queue.push(Reverse(Scheduled {
            at,
            seq: self.seq,
            event,
        }));
    }

    fn delay(&mut self) -> Time {
        let (low, high) = self.setup.delay;
        self.dice.between(low, high)
    }

    fn librarian_index(&self, id: &PeerId) -> Option<usize> {
        (0..self.librarians.len()).find(|index| librarian_id(*index) == *id)
    }

    fn peer_index(&self, id: &PeerId) -> Option<usize> {
        self.peers.iter().position(|peer| peer.id == *id)
    }

    fn cut_between(&self, a: usize, b: usize) -> bool {
        if self.blocked.contains(&(a.min(b), a.max(b))) {
            return true;
        }
        match &self.groups {
            Some(groups) => groups.get(a) != groups.get(b),
            None => false,
        }
    }

    fn send_outs(&mut self, from: usize, outs: Vec<Out>) {
        for out in outs {
            if self.dice.chance(self.setup.drop_per_mille) {
                continue;
            }
            let at = self.now + self.delay();
            match out {
                Out::Talk { to, talk } => {
                    let Some(to) = self.librarian_index(&to) else {
                        continue;
                    };
                    let bytes = minicbor::to_vec(&talk).expect("talk encodes");
                    self.schedule(
                        at,
                        Event::Talk {
                            to,
                            from: librarian_id(from),
                            bytes,
                        },
                    );
                }
                Out::Answer { to, answer } => {
                    if let Answer::Lease(given) = &answer {
                        self.handed.push((self.now, from, given.lease));
                    }
                    let bytes = minicbor::to_vec(&answer).expect("answer encodes");
                    self.schedule(at, Event::Answer { to, from, bytes });
                }
            }
        }
    }

    fn send_input(&mut self, to: usize, from: PeerId, input: Input) {
        if self.dice.chance(self.setup.drop_per_mille) {
            return;
        }
        let at = self.now + self.delay();
        let bytes = minicbor::to_vec(&input).expect("input encodes");
        self.schedule(at, Event::Input { to, from, bytes });
    }

    pub fn active(&self) -> Option<usize> {
        (0..self.librarians.len())
            .filter(|index| {
                self.librarians[*index].alive && self.librarians[*index].librarian.is_active()
            })
            .max_by_key(|index| self.librarians[*index].librarian.turn())
    }

    pub fn librarian(&self, index: usize) -> &Librarian {
        &self.librarians[index].librarian
    }

    pub fn best(&self) -> &Catalogue {
        let index = (0..self.librarians.len())
            .filter(|index| self.librarians[*index].alive)
            .max_by_key(|index| {
                let librarian = &self.librarians[*index].librarian;
                (librarian.is_active(), librarian.last())
            })
            .unwrap_or(0);
        self.librarians[index].librarian.catalogue()
    }

    pub fn holds_lease(&self, peer: usize) -> bool {
        self.peers[peer].alive && matches!(self.peers[peer].state, PeerState::Fetching { .. })
    }

    pub fn alive(&self, librarian: usize) -> bool {
        self.librarians[librarian].alive
    }

    pub fn site(&self) -> &PretendSite {
        &self.site
    }

    pub fn handed(&self) -> &[(Time, usize, LeaseId)] {
        &self.handed
    }

    fn finished(&self) -> bool {
        let Some(active) = self.active() else {
            return false;
        };
        let librarian = &self.librarians[active].librarian;
        let catalogue = librarian.catalogue();
        !self.requests.is_empty()
            && self.requests.iter().all(|request| {
                catalogue
                    .crawl_of_request(&request.id)
                    .is_some_and(|crawl| !crawl.is_running())
            })
            && librarian.acted() == Some(librarian.last().number)
    }

    pub fn step(&mut self) -> bool {
        let Some(Reverse(next)) = self.queue.pop() else {
            return false;
        };
        self.now = next.at;
        self.steps += 1;
        match next.event {
            Event::Tick(index) => {
                let at = self.now + self.setup.tick;
                self.schedule(at, Event::Tick(index));
                if self.librarians[index].alive {
                    let now = self.now;
                    let outs = self.librarians[index].librarian.tick(now);
                    self.send_outs(index, outs);
                }
            }
            Event::Talk { to, from, bytes } => {
                let sender = self.librarian_index(&from).unwrap_or(usize::MAX);
                if self.librarians[to].alive
                    && self.librarians.get(sender).is_some_and(|node| node.alive)
                    && !self.cut_between(to, sender)
                {
                    let talk: Talk = minicbor::decode(&bytes).expect("talk decodes");
                    let now = self.now;
                    let outs = self.librarians[to].librarian.talk(now, from, talk);
                    self.send_outs(to, outs);
                }
            }
            Event::Input { to, from, bytes } => {
                if self.librarians[to].alive && !self.librarians[to].stuck {
                    let input: Input = minicbor::decode(&bytes).expect("input decodes");
                    let now = self.now;
                    let librarian = &mut self.librarians[to].librarian;
                    let outs = match input {
                        Input::Ask(ask) => librarian.ask(now, ask),
                        Input::GiveBack(back) => librarian.give_back(now, from, back),
                        Input::Request(request) => librarian.take_request(now, from, request),
                    };
                    self.send_outs(to, outs);
                }
            }
            Event::Answer { to, from, bytes } => {
                let answer: Answer = minicbor::decode(&bytes).expect("answer decodes");
                if to == MEMBER {
                    if let Answer::Receipt { crawl_request, .. } = answer {
                        self.receipts.insert(crawl_request);
                    }
                } else if let Some(peer) = self.peer_index(&to) {
                    self.peer_answer(peer, from, answer);
                }
            }
            Event::PeerWake { peer, epoch } => {
                if self.peers[peer].epoch == epoch {
                    self.peer_wake(peer);
                }
            }
            Event::Member => {
                let waiting: Vec<CrawlRequest> = self
                    .requests
                    .iter()
                    .filter(|request| {
                        request.requested_at <= self.now && !self.receipts.contains(&request.id)
                    })
                    .cloned()
                    .collect();
                if !waiting.is_empty() {
                    for request in waiting {
                        for to in 0..self.setup.librarians + self.setup.spares {
                            self.send_input(to, MEMBER, Input::Request(request.clone()));
                        }
                    }
                    let at = self.now + 2_000;
                    self.schedule(at, Event::Member);
                }
            }
            Event::Fault(fault) => self.apply_fault(fault),
        }
        true
    }

    fn apply_fault(&mut self, fault: Fault) {
        let now = self.now;
        match fault {
            Fault::KillLibrarian(index) => self.librarians[index].alive = false,
            Fault::ReviveLibrarian(index) => {
                if !self.librarians[index].alive {
                    self.librarians[index].alive = true;
                    let outs = self.librarians[index].librarian.restart(now);
                    self.send_outs(index, outs);
                }
            }
            Fault::Cut(groups) => self.groups = Some(groups),
            Fault::Heal => self.groups = None,
            Fault::KillPeer(index) => {
                let peer = &mut self.peers[index];
                peer.alive = false;
                peer.epoch += 1;
                peer.state = PeerState::Idle;
                self.live.retain(|_, live| live.peer != index);
            }
            Fault::RevivePeer(index) => {
                if !self.peers[index].alive {
                    self.peers[index].alive = true;
                    self.wake_peer(index, now);
                }
            }
            Fault::FreezePeer(index, until) => {
                self.peers[index].frozen_until = until;
            }
            Fault::Block(a, b) => {
                self.blocked.insert((a.min(b), a.max(b)));
            }
            Fault::Stick(index) => self.librarians[index].stuck = true,
            Fault::StepBack(index) => {
                let outs = self.librarians[index].librarian.step_back(now);
                self.send_outs(index, outs);
            }
            Fault::SetRate(rate) => {
                self.setup.rate = rate;
                for node in &mut self.librarians {
                    node.librarian.set_rate(rate);
                }
            }
        }
    }

    fn wake_peer(&mut self, index: usize, at: Time) {
        let peer = &mut self.peers[index];
        peer.epoch += 1;
        let epoch = peer.epoch;
        self.schedule(at, Event::PeerWake { peer: index, epoch });
    }

    fn ask_from(&mut self, index: usize) {
        let peer = &self.peers[index];
        let ask = Ask {
            peer: peer.id.into(),
            member: peer.member.into(),
            minimum: 0,
            most_pace: Pace::per_second(1000),
        };
        let to = peer.guess;
        self.peers[index].state = PeerState::Asking;
        self.send_input(to, self.peers[index].id, Input::Ask(ask));
        let at = self.now + self.setup.answer_wait;
        self.wake_peer(index, at);
    }

    fn give_back_from(&mut self, index: usize) {
        let PeerState::Returning { back } = &self.peers[index].state else {
            return;
        };
        let back = back.clone();
        let to = self.peers[index].guess;
        self.send_input(to, self.peers[index].id, Input::GiveBack(back));
        let at = self.now + self.setup.answer_wait;
        self.wake_peer(index, at);
    }

    fn next_guess(&mut self, index: usize) {
        let count = self.setup.librarians + self.setup.spares;
        let peer = &mut self.peers[index];
        peer.guess = (peer.guess + 1) % count;
    }

    fn peer_wake(&mut self, index: usize) {
        if !self.peers[index].alive {
            return;
        }
        if self.now < self.peers[index].frozen_until {
            let at = self.peers[index].frozen_until;
            self.wake_peer(index, at);
            return;
        }
        match &mut self.peers[index].state {
            PeerState::Idle => self.ask_from(index),
            PeerState::Asking => {
                self.next_guess(index);
                self.ask_from(index);
            }
            PeerState::Fetching { lease, done } => {
                let time_left = self.now + self.setup.margin < lease.due_at;
                if done.len() < lease.fetches.len() && time_left {
                    let fetch = &lease.fetches[done.len()];
                    let outcome = self.site.fetch(&fetch.address);
                    let (crawl, address, due_at, gap) = (
                        lease.crawl.clone(),
                        fetch.address.clone(),
                        lease.due_at,
                        lease.pace.gap(),
                    );
                    done.push(outcome);
                    if self.now >= due_at {
                        self.report.fetched_after_due += 1;
                    }
                    self.report.fetches += 1;
                    *self
                        .fetch_log
                        .entry((crawl, path_of(&address)))
                        .or_default() += 1;
                    let at = self.now + gap;
                    self.wake_peer(index, at);
                } else {
                    let mut outcomes = std::mem::take(done);
                    outcomes.resize(lease.fetches.len(), Outcome::NotFetched);
                    let back = GiveBack {
                        crawl: lease.crawl.clone(),
                        lease: lease.lease,
                        outcomes,
                    };
                    self.live.remove(&back.lease);
                    self.peers[index].state = PeerState::Returning { back };
                    self.give_back_from(index);
                }
            }
            PeerState::Returning { .. } => {
                self.next_guess(index);
                self.give_back_from(index);
            }
        }
    }

    fn receive_lease(&mut self, index: usize, given: LeaseGiven) {
        let now = self.now;
        self.live.retain(|_, live| live.due_at > now);
        let addresses: Vec<String> = given
            .fetches
            .iter()
            .map(|fetch| path_of(&fetch.address))
            .collect();
        for live in self.live.values() {
            if live.addresses.iter().any(|held| addresses.contains(held)) {
                self.report.leased_twice += 1;
            }
        }
        self.live.insert(
            given.lease,
            Live {
                peer: index,
                pace: given.pace.thousandths(),
                due_at: given.due_at,
                addresses,
            },
        );
        let out: u64 = self.live.values().map(|live| live.pace).sum();
        self.report.most_pace = self.report.most_pace.max(out);
        if out > self.setup.rate.thousandths() {
            self.report.rate_exceeded = true;
        }
        self.peers[index].state = PeerState::Fetching {
            lease: given,
            done: Vec::new(),
        };
        self.wake_peer(index, now);
    }

    fn peer_answer(&mut self, index: usize, from: usize, answer: Answer) {
        if !self.peers[index].alive {
            return;
        }
        let pause = 1_000;
        match (&self.peers[index].state, answer) {
            (PeerState::Asking, Answer::Lease(given)) => self.receive_lease(index, given),
            (PeerState::Asking, Answer::Refused { why, .. }) => match why {
                Why::NotActive {
                    active: Some(active),
                } => {
                    if let Some(guess) = self.librarian_index(&active) {
                        self.peers[index].guess = guess;
                    }
                    let now = self.now;
                    self.peers[index].state = PeerState::Idle;
                    self.wake_peer(index, now);
                }
                Why::NotActive { active: None } => {
                    self.next_guess(index);
                    self.peers[index].state = PeerState::Idle;
                    let at = self.now + pause;
                    self.wake_peer(index, at);
                }
                _ => {
                    self.peers[index].guess = from;
                    self.peers[index].state = PeerState::Idle;
                    let at = self.now + pause;
                    self.wake_peer(index, at);
                }
            },
            (PeerState::Returning { back }, Answer::Accepted { lease, .. })
                if back.lease == lease =>
            {
                self.accepted.push(lease);
                self.peers[index].state = PeerState::Idle;
                let now = self.now;
                self.wake_peer(index, now);
            }
            (PeerState::Returning { back }, Answer::RefusedLate { lease, .. })
                if back.lease == lease =>
            {
                self.report.refused_late += 1;
                self.peers[index].state = PeerState::Idle;
                let now = self.now;
                self.wake_peer(index, now);
            }
            (PeerState::Returning { back }, Answer::Refused { work, why })
                if work.lease == Some(back.lease) =>
            {
                if let Why::NotActive {
                    active: Some(active),
                } = why
                {
                    if let Some(guess) = self.librarian_index(&active) {
                        self.peers[index].guess = guess;
                    }
                    self.give_back_from(index);
                } else if let Why::NotActive { active: None } = why {
                    self.next_guess(index);
                    let at = self.now + pause;
                    self.wake_peer(index, at);
                } else {
                    self.peers[index].state = PeerState::Idle;
                    let at = self.now + pause;
                    self.wake_peer(index, at);
                }
            }
            _ => {}
        }
    }

    pub fn run_until(&mut self, steps: u64) {
        while self.steps < steps && self.now < self.setup.deadline && !self.finished() {
            if !self.step() {
                break;
            }
        }
    }

    pub fn run(&mut self) -> Report {
        let cap = self.setup.max_steps;
        self.run_until(cap);
        self.report()
    }

    pub fn report(&self) -> Report {
        let mut report = self.report.clone();
        report.steps = self.steps;
        report.expected = self.site.pages();
        report.finished = self.finished();
        let catalogue = self.best();
        if let Some(request) = self.requests.first()
            && let Some(crawl) = catalogue.crawl_of_request(&request.id)
            && let Some((_, ended)) = crawl.ended
        {
            report.took = ended.saturating_sub(request.requested_at);
        }
        let mut captures: BTreeMap<(String, String), u64> = BTreeMap::new();
        for lease in catalogue.leases.values() {
            report.leases += 1;
            match lease.ended.map(|end| end.how) {
                Some(How::RanOut) | Some(How::RefusedLate) => report.ran_out += 1,
                _ => {}
            }
        }
        for crawl in &catalogue.crawls {
            for item in &crawl.items {
                if item.keep && item.state == ItemState::Done {
                    report.pages.insert(path_of(&item.address));
                }
            }
            for lease in catalogue.leases.values() {
                if lease.crawl != crawl.id || lease.ended.map(|end| end.how) != Some(How::Returned)
                {
                    continue;
                }
                for index in &lease.captured {
                    let item = &crawl.items[*index as usize];
                    *captures
                        .entry((crawl.id.clone(), path_of(&item.address)))
                        .or_default() += 1;
                }
            }
        }
        report.captured = report.pages.len() as u64;
        report.two_captures = captures.values().filter(|count| **count > 1).count() as u64;
        report.fetched_twice = self.fetch_log.values().filter(|count| **count > 1).count() as u64;
        report.lost_accepted = self
            .accepted
            .iter()
            .filter(|lease| {
                catalogue
                    .leases
                    .get(lease)
                    .is_none_or(|held| held.ended.map(|end| end.how) != Some(How::Returned))
            })
            .count() as u64;
        report.unconfirmed_leases = self
            .handed
            .iter()
            .filter(|(_, _, lease)| !catalogue.leases.contains_key(lease))
            .count() as u64;
        report.takeovers = self
            .librarians
            .iter()
            .map(|node| node.librarian.turn())
            .max()
            .unwrap_or(0);
        report
    }

    pub fn chaos(&mut self, until: Time, faults: u64) {
        let librarians = self.setup.librarians;
        let peers = self.setup.peers;
        for _ in 0..faults {
            let at = self.dice.below(until);
            let length = self.dice.between(1_000, 30_000);
            let back = (at + length).min(until);
            match self.dice.below(4) {
                0 if librarians > 0 => {
                    let index = self.dice.below(librarians as u64) as usize;
                    self.fault(at, Fault::KillLibrarian(index));
                    self.fault(back, Fault::ReviveLibrarian(index));
                }
                1 if librarians > 1 => {
                    let groups = (0..librarians + self.setup.spares)
                        .map(|_| self.dice.below(3) as u8)
                        .collect();
                    self.fault(at, Fault::Cut(groups));
                    self.fault(back, Fault::Heal);
                }
                2 if peers > 0 => {
                    let index = self.dice.below(peers as u64) as usize;
                    self.fault(at, Fault::KillPeer(index));
                    self.fault(back, Fault::RevivePeer(index));
                }
                _ if peers > 0 => {
                    let index = self.dice.below(peers as u64) as usize;
                    let until_then = at + self.dice.between(30_000, 90_000);
                    self.fault(at, Fault::FreezePeer(index, until_then));
                }
                _ => {}
            }
        }
        for index in 0..librarians {
            self.fault(until, Fault::ReviveLibrarian(index));
        }
        self.fault(until, Fault::Heal);
        for index in 0..peers {
            self.fault(until, Fault::RevivePeer(index));
        }
    }
}
