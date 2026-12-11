use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use minicbor::bytes::ByteVec;
use prost::Message as _;
use raft::eraftpb::{Message, MessageType};

use crate::catalogue::{Catalogue, How, ItemState};
use crate::dice::Dice;
use crate::disk::{Disk, PretendDisk};
use crate::librarian::{Librarian, Shelf};
use crate::rules::{Picker, pick};
use crate::types::{
    Answer, Ask, CrawlRequest, GiveBack, Input, LeaseGiven, LeaseId, Out, Outcome, Pace, PeerId,
    Posting, Settings, Talk, Time, Watch, Why,
};

pub const MEMBER: PeerId = [3; 32];
const STRANGER: PeerId = [9; 32];

pub struct PretendSite {
    pub name: String,
    links: Vec<Vec<String>>,
}

pub fn address_of(site: &str, page: u64) -> String {
    if page == 0 {
        format!("https://{site}/")
    } else {
        format!("https://{site}/p/{page}")
    }
}

pub fn path_of(address: &str) -> String {
    address
        .split_once("://")
        .map(|(_, rest)| rest.to_owned())
        .unwrap_or_else(|| address.to_owned())
}

impl PretendSite {
    pub fn new(name: &str, seed: u64, pages: u64) -> PretendSite {
        let mut dice = Dice::new(seed.wrapping_mul(31).wrapping_add(7));
        let mut links: Vec<Vec<String>> = vec![Vec::new(); pages as usize];
        for page in 1..pages {
            let parent = dice.below(page);
            links[parent as usize].push(address_of(name, page));
        }
        for page in 0..pages {
            for _ in 0..dice.below(4) {
                let target = dice.below(pages);
                let written = match dice.below(10) {
                    0 => address_of(name, target).replacen("https://", "http://", 1),
                    1 => format!("{}?utm_source=mail", address_of(name, target)),
                    2 => format!("{}#part", address_of(name, target)),
                    _ => address_of(name, target),
                };
                links[page as usize].push(written);
            }
            if dice.chance(200) {
                links[page as usize].push("https://other.test/elsewhere".to_owned());
            }
        }
        PretendSite {
            name: name.to_owned(),
            links,
        }
    }

    pub fn pages(&self) -> u64 {
        self.links.len() as u64
    }

    pub fn all_pages(&self) -> BTreeSet<String> {
        (0..self.pages())
            .map(|page| path_of(&address_of(&self.name, page)))
            .collect()
    }

    fn page_of(&self, address: &str) -> Option<u64> {
        let rest = address
            .strip_prefix("https://")
            .or_else(|| address.strip_prefix("http://"))?
            .strip_prefix(self.name.as_str())?;
        if rest == "/" {
            return Some(0);
        }
        rest.strip_prefix("/p/")?.parse().ok()
    }

    pub fn fetch(&self, address: &str) -> Outcome {
        let links = self
            .page_of(address)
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
    pub sites: Vec<(String, u64)>,
    pub peers: usize,
    pub librarians: usize,
    pub settings: Settings,
    pub delay: (Time, Time),
    pub drop_per_mille: u64,
    pub twice_per_mille: u64,
    pub broken_per_mille: u64,
    pub clock_spread_per_mille: u64,
    pub crash_keeps_some: bool,
    pub tick: Time,
    pub answer_wait: Time,
    pub stop_early: Time,
    pub deadline: Time,
    pub max_steps: u64,
}

impl Setup {
    pub fn new(seed: u64, pages: u64, peers: usize) -> Setup {
        Setup::sites(seed, &[pages], peers)
    }

    pub fn sites(seed: u64, pages: &[u64], peers: usize) -> Setup {
        let sites = if pages.len() == 1 {
            vec![("site.test".to_owned(), pages[0])]
        } else {
            pages
                .iter()
                .enumerate()
                .map(|(index, pages)| (format!("s{index}.test"), *pages))
                .collect()
        };
        Setup {
            seed,
            sites,
            peers,
            librarians: 3,
            settings: Settings {
                ask_wait: 5_000,
                watch_wait: 5_000,
                ..Settings::default()
            },
            delay: (5, 50),
            drop_per_mille: 0,
            twice_per_mille: 0,
            broken_per_mille: 0,
            clock_spread_per_mille: 0,
            crash_keeps_some: true,
            tick: 100,
            answer_wait: 8_000,
            stop_early: 2_000,
            deadline: 3_600_000 * 4,
            max_steps: 20_000_000,
        }
    }

    pub fn harsh(mut self) -> Setup {
        self.drop_per_mille = 30;
        self.twice_per_mille = 30;
        self.broken_per_mille = 20;
        self.clock_spread_per_mille = 5;
        self.delay = (5, 300);
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Who {
    Librarian(usize),
    Peer(usize),
    Member,
    Stranger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    KillLibrarian(usize),
    CrashLibrarian(usize),
    ReviveLibrarian(usize),
    FailFlush(usize),
    BreakDisk(usize),
    Cut(Vec<u8>),
    Heal,
    Block(Who, Who),
    Unblock,
    CutPeersFrom(Vec<usize>),
    KillPeer(usize),
    RevivePeer(usize),
    FreezePeer(usize, Time),
    SetRate(String, Pace),
    Stick(usize),
    StepBack(usize),
}

enum Event {
    Talk {
        to: usize,
        from: Who,
        identity: PeerId,
        bytes: Vec<u8>,
    },
    Input {
        to: usize,
        from: Who,
        identity: PeerId,
        bytes: Vec<u8>,
    },
    Answer {
        to: PeerId,
        from: usize,
        answer: Answer,
    },
    Tick(usize),
    PeerWake {
        peer: usize,
        alarm: u64,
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

#[derive(Clone, Copy, Debug)]
struct Clock {
    offset: Time,
    speed: u64,
}

impl Clock {
    fn local(&self, real: Time) -> Time {
        self.offset + real * self.speed / 1000
    }

    fn real_wait(&self, local: Time) -> Time {
        (local * 1000).div_ceil(self.speed.max(1))
    }
}

struct PretendLibrarian {
    running: Option<Librarian<PretendDisk>>,
    disk: Option<PretendDisk>,
    clock: Clock,
    stuck: bool,
    starts: u64,
}

enum PeerState {
    Idle,
    Watching,
    Asking {
        site: String,
    },
    Fetching {
        lease: LeaseGiven,
        done: Vec<Outcome>,
        stop: Time,
    },
    Returning {
        back: GiveBack,
    },
}

struct PretendPeer {
    id: PeerId,
    member: PeerId,
    alive: bool,
    clock: Clock,
    frozen_until: Time,
    guess: usize,
    state: PeerState,
    alarm: u64,
    board: u64,
    working: BTreeSet<String>,
    number: u64,
    asks: BTreeMap<u64, (Time, Time)>,
    none_from: Option<PeerId>,
}

struct Running {
    peer: usize,
    site: String,
    pace: u64,
    addresses: BTreeSet<String>,
    until: Time,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub finished: bool,
    pub took: Time,
    pub expected: BTreeMap<String, u64>,
    pub pages: BTreeMap<String, BTreeSet<String>>,
    pub leases: u64,
    pub ran_out: u64,
    pub refused_late: u64,
    pub fetches: u64,
    pub fetched_twice: u64,
    pub two_captures: u64,
    pub lost_acted: u64,
    pub most_pace: BTreeMap<String, u64>,
    pub over_rate: u64,
    pub over_lowered_rate: u64,
    pub leased_twice: u64,
    pub unanswered_leases: u64,
    pub two_acting: u64,
    pub disagreements: u64,
    pub unbacked: u64,
    pub stopped: Vec<String>,
    pub talks: u64,
    pub steps: u64,
    pub terms: u64,
    pub refused: BTreeMap<String, u64>,
    pub stuck_calls: u64,
    pub stuck_questions: u64,
    pub disk_failures: u64,
    pub old_pace_lasted: Time,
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
            format!("{} pages captured twice in one crawl", self.two_captures),
        );
        check(
            self.lost_acted > 0,
            format!(
                "{} acts that the final catalogue does not hold",
                self.lost_acted
            ),
        );
        check(
            self.over_rate > 0,
            format!(
                "{} times the leases hitting a site were over its rate",
                self.over_rate
            ),
        );
        check(
            self.leased_twice > 0,
            format!(
                "{} addresses held by two running leases",
                self.leased_twice
            ),
        );
        check(
            self.unanswered_leases > 0,
            format!("{} leases nobody was told of", self.unanswered_leases),
        );
        check(
            self.two_acting > 0,
            format!("{} terms with two librarians acting", self.two_acting),
        );
        check(
            self.disagreements > 0,
            format!(
                "{} committed entries that differ between librarians",
                self.disagreements
            ),
        );
        check(
            self.unbacked > 0,
            format!(
                "{} messages sent before what they promise was on disk",
                self.unbacked
            ),
        );
        check(
            !self.stopped.is_empty(),
            format!("groups stopped: {:?}", self.stopped),
        );
        problems
    }

    pub fn all_pages(&self) -> BTreeSet<String> {
        self.pages.values().flatten().cloned().collect()
    }
}

pub struct World {
    pub setup: Setup,
    dice: Dice,
    pub now: Time,
    queue: BinaryHeap<Reverse<Scheduled>>,
    seq: u64,
    line: Vec<PeerId>,
    librarians: Vec<PretendLibrarian>,
    peers: Vec<PretendPeer>,
    sites: BTreeMap<String, PretendSite>,
    rates: BTreeMap<String, Vec<(Time, u64)>>,
    wanted_rates: BTreeMap<String, Pace>,
    groups: Option<Vec<u8>>,
    blocked: BTreeSet<(Who, Who)>,
    cut_peers_from: BTreeSet<usize>,
    requests: Vec<CrawlRequest>,
    receipts: BTreeSet<String>,
    running: BTreeMap<LeaseId, (Running, Time)>,
    acted: Vec<Answer>,
    acting: BTreeMap<u64, BTreeSet<usize>>,
    told: BTreeSet<LeaseId>,
    lost_with_librarian: BTreeSet<LeaseId>,
    committed: BTreeMap<u64, (u64, Option<crate::types::Entry>)>,
    fetch_log: BTreeMap<(String, String), u64>,
    report: Report,
    finished_at: Option<Time>,
    pub steps: u64,
}

pub fn librarian_id(index: usize) -> PeerId {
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

impl World {
    pub fn new(setup: Setup) -> World {
        let mut dice = Dice::new(setup.seed);
        let sites = setup
            .sites
            .iter()
            .enumerate()
            .map(|(index, (name, pages))| {
                (
                    name.clone(),
                    PretendSite::new(name, setup.seed + index as u64, *pages),
                )
            })
            .collect();
        let clock = |dice: &mut Dice| Clock {
            offset: dice.below(1_000_000_000),
            speed: dice.between(
                1000 - setup.clock_spread_per_mille,
                1000 + setup.clock_spread_per_mille,
            ),
        };
        let line: Vec<PeerId> = (0..setup.librarians).map(librarian_id).collect();
        let mut librarians = Vec::new();
        for _ in 0..setup.librarians {
            librarians.push(PretendLibrarian {
                running: None,
                disk: Some(PretendDisk::new()),
                clock: clock(&mut dice),
                stuck: false,
                starts: 0,
            });
        }
        let mut peers = Vec::new();
        for index in 0..setup.peers {
            let mut member = [0; 32];
            member[0] = 20;
            member[1..9].copy_from_slice(&(index as u64).to_be_bytes());
            peers.push(PretendPeer {
                id: peer_id(index),
                member,
                alive: true,
                clock: clock(&mut dice),
                frozen_until: 0,
                guess: index % setup.librarians.max(1),
                state: PeerState::Idle,
                alarm: 0,
                board: 0,
                working: BTreeSet::new(),
                number: 0,
                asks: BTreeMap::new(),
                none_from: None,
            });
        }
        let rates = setup
            .sites
            .iter()
            .map(|(name, _)| {
                (
                    name.clone(),
                    vec![(0, setup.settings.site_pace.thousandths())],
                )
            })
            .collect();
        let mut world = World {
            dice,
            now: 0,
            queue: BinaryHeap::new(),
            seq: 0,
            line,
            librarians,
            peers,
            sites,
            rates,
            wanted_rates: BTreeMap::new(),
            groups: None,
            blocked: BTreeSet::new(),
            cut_peers_from: BTreeSet::new(),
            requests: Vec::new(),
            receipts: BTreeSet::new(),
            running: BTreeMap::new(),
            acted: Vec::new(),
            acting: BTreeMap::new(),
            told: BTreeSet::new(),
            lost_with_librarian: BTreeSet::new(),
            committed: BTreeMap::new(),
            fetch_log: BTreeMap::new(),
            report: Report::default(),
            finished_at: None,
            steps: 0,
            setup,
        };
        for index in 0..world.librarians.len() {
            world.start_librarian(index);
            let offset = world.dice.below(world.setup.tick);
            world.schedule(offset, Event::Tick(index));
        }
        for index in 0..world.peers.len() {
            let offset = world.dice.below(1_000);
            world.schedule(
                offset,
                Event::PeerWake {
                    peer: index,
                    alarm: 0,
                },
            );
        }
        world
    }

    fn start_librarian(&mut self, index: usize) {
        let place = &mut self.librarians[index];
        let Some(disk) = place.disk.take() else {
            return;
        };
        place.starts += 1;
        let now = place.clock.local(self.now);
        let seed = self.setup.seed ^ ((index as u64) << 32) ^ place.starts;
        let mut kept = disk.clone();
        let started = Librarian::start(
            librarian_id(index),
            &self.line,
            Shelf::whole_row(),
            self.setup.settings.clone(),
            disk,
            seed,
            now,
        );
        match started {
            Ok(librarian) => place.running = Some(librarian),
            Err(stopped) => {
                if stopped.0 == "the disk failed" {
                    self.report.disk_failures += 1;
                } else {
                    self.report
                        .stopped
                        .push(format!("librarian {index}: {}", stopped.0));
                }
                kept.crash(0);
                self.librarians[index].disk = Some(kept);
                self.fault(self.now + 5_000, Fault::ReviveLibrarian(index));
            }
        }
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

    pub fn request_every_site(&mut self, at: Time) {
        let names: Vec<String> = self.sites.keys().cloned().collect();
        for name in names {
            self.request(at, &format!("{name}/*"), None, None);
        }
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

    pub fn site(&self, name: &str) -> &PretendSite {
        &self.sites[name]
    }

    pub fn librarian(&self, index: usize) -> Option<&Librarian<PretendDisk>> {
        self.librarians[index].running.as_ref()
    }

    pub fn active(&self) -> Option<usize> {
        (0..self.librarians.len())
            .filter(|index| self.librarian(*index).is_some_and(Librarian::is_active))
            .max_by_key(|index| self.librarian(*index).map_or(0, Librarian::term))
    }

    pub fn best(&self) -> Option<&Catalogue> {
        (0..self.librarians.len())
            .filter_map(|index| self.librarian(index))
            .max_by_key(|librarian| (librarian.is_active(), librarian.applied()))
            .map(Librarian::catalogue)
    }

    pub fn holds_lease(&self, peer: usize) -> bool {
        self.peers[peer].alive && matches!(self.peers[peer].state, PeerState::Fetching { .. })
    }

    pub fn acted(&self) -> &[Answer] {
        &self.acted
    }

    pub fn acting(&self) -> &BTreeMap<u64, BTreeSet<usize>> {
        &self.acting
    }

    pub fn run_to(&mut self, time: Time) {
        while self.now < time && self.step() {}
    }

    fn cut(&self, from: Who, to: Who) -> bool {
        if self.blocked.contains(&(from, to)) {
            return true;
        }
        match (from, to) {
            (Who::Librarian(a), Who::Librarian(b)) => self
                .groups
                .as_ref()
                .is_some_and(|groups| groups.get(a) != groups.get(b)),
            (Who::Peer(_), Who::Librarian(l)) | (Who::Librarian(l), Who::Peer(_)) => {
                self.cut_peers_from.contains(&l)
            }
            _ => false,
        }
    }

    fn who_is(&self, id: &PeerId) -> Who {
        if let Some(index) = self.line.iter().position(|known| known == id) {
            Who::Librarian(index)
        } else if let Some(index) = self.peers.iter().position(|peer| peer.id == *id) {
            Who::Peer(index)
        } else if *id == MEMBER {
            Who::Member
        } else {
            Who::Stranger
        }
    }

    fn send_talk(&mut self, from: usize, to: PeerId, bytes: Vec<u8>) {
        let Who::Librarian(to) = self.who_is(&to) else {
            return;
        };
        if self.dice.chance(self.setup.drop_per_mille) {
            return;
        }
        let copies = if self.dice.chance(self.setup.twice_per_mille) {
            2
        } else {
            1
        };
        for _ in 0..copies {
            let at = self.now + self.delay();
            self.schedule(
                at,
                Event::Talk {
                    to,
                    from: Who::Librarian(from),
                    identity: librarian_id(from),
                    bytes: bytes.clone(),
                },
            );
        }
        if self.dice.chance(self.setup.broken_per_mille) {
            let (identity, from, broken) = self.broken(from, to, &bytes);
            let at = self.now + self.delay();
            self.schedule(
                at,
                Event::Talk {
                    to,
                    from,
                    identity,
                    bytes: broken,
                },
            );
        }
    }

    fn broken(&mut self, from: usize, to: usize, bytes: &[u8]) -> (PeerId, Who, Vec<u8>) {
        let real = librarian_id(from);
        match self.dice.below(5) {
            0 => {
                let cut = self.dice.below(bytes.len() as u64) as usize;
                (real, Who::Librarian(from), bytes[..cut].to_vec())
            }
            1 => (STRANGER, Who::Stranger, bytes.to_vec()),
            2 => {
                let other = (0..self.line.len()).find(|index| *index != from && *index != to);
                let mut talk: Talk = minicbor::decode(bytes).expect("our own talk decodes");
                if let Some(other) = other {
                    talk.from = librarian_id(other).into();
                }
                (
                    real,
                    Who::Librarian(from),
                    minicbor::to_vec(&talk).expect("encodes"),
                )
            }
            _ => {
                let mut talk: Talk = minicbor::decode(bytes).expect("our own talk decodes");
                let Ok(mut message) = Message::decode(talk.message.as_slice()) else {
                    return (
                        real,
                        Who::Librarian(from),
                        bytes[..bytes.len() / 2].to_vec(),
                    );
                };
                if self.dice.chance(500) {
                    message.term = u64::MAX - self.dice.below(3);
                } else {
                    message.set_msg_type(MessageType::MsgHeartbeat);
                    message.commit = 1_000_000_000 + self.dice.below(1_000);
                    message.entries.clear();
                    message.snapshot = None;
                }
                talk.message = ByteVec::from(message.encode_to_vec());
                (
                    real,
                    Who::Librarian(from),
                    minicbor::to_vec(&talk).expect("encodes"),
                )
            }
        }
    }

    fn send_input(&mut self, from: Who, identity: PeerId, to: usize, input: &Input) {
        if self.dice.chance(self.setup.drop_per_mille) {
            return;
        }
        let bytes = minicbor::to_vec(input).expect("an input encodes");
        let copies = if self.dice.chance(self.setup.twice_per_mille) {
            2
        } else {
            1
        };
        for _ in 0..copies {
            let at = self.now + self.delay();
            self.schedule(
                at,
                Event::Input {
                    to,
                    from,
                    identity,
                    bytes: bytes.clone(),
                },
            );
        }
        if self.dice.chance(self.setup.broken_per_mille) {
            let cut = self.dice.below(bytes.len() as u64) as usize;
            let at = self.now + self.delay();
            let broken = if self.dice.chance(500) {
                bytes[..cut].to_vec()
            } else {
                bytes.clone()
            };
            let liar = if self.dice.chance(500) {
                STRANGER
            } else {
                identity
            };
            self.schedule(
                at,
                Event::Input {
                    to,
                    from: Who::Stranger,
                    identity: liar,
                    bytes: broken,
                },
            );
        }
    }

    fn dispatch(&mut self, from: usize, outs: Vec<Out>) {
        self.observe(from, &outs);
        for out in outs {
            match out {
                Out::Talk { to, bytes } => self.send_talk(from, to, bytes),
                Out::Answer { to, answer } => {
                    if self.dice.chance(self.setup.drop_per_mille) {
                        continue;
                    }
                    let at = self.now + self.delay();
                    self.schedule(at, Event::Answer { to, from, answer });
                }
            }
        }
    }

    fn observe(&mut self, from: usize, outs: &[Out]) {
        let Some(librarian) = self.librarians[from].running.as_mut() else {
            return;
        };
        for done in librarian.take_applied() {
            match self.committed.get(&done.index) {
                Some(seen) if *seen != (done.term, done.entry.clone()) => {
                    self.report.disagreements += 1
                }
                Some(_) => {}
                None => {
                    if let Some(crate::types::Entry {
                        change: crate::types::Change::RateSet { site, pace },
                        ..
                    }) = &done.entry
                    {
                        let now = self.now;
                        let old_pace_until = self
                            .running
                            .values()
                            .filter(|(running, _)| running.site == *site && running.until > now)
                            .map(|(running, _)| running.until)
                            .max()
                            .unwrap_or(now);
                        self.report.old_pace_lasted =
                            self.report.old_pace_lasted.max(old_pace_until - now);
                        self.rates
                            .entry(site.clone())
                            .or_default()
                            .push((now, pace.thousandths()));
                    }
                    self.committed
                        .insert(done.index, (done.term, done.entry.clone()));
                }
            }
        }
        for (term, answer) in librarian.take_acted() {
            self.acting.entry(term).or_default().insert(from);
            self.acted.push(answer);
        }
        let saved = librarian.disk().load();
        for out in outs {
            match out {
                Out::Talk { bytes, .. } => {
                    let Ok(talk) = minicbor::decode::<Talk>(bytes) else {
                        continue;
                    };
                    let Ok(message) = Message::decode(talk.message.as_slice()) else {
                        continue;
                    };
                    let kind = message.msg_type;
                    let backed =
                        if kind == MessageType::MsgRequestVoteResponse as i32 && !message.reject {
                            saved.hard.term >= message.term && saved.hard.vote == message.to
                        } else if kind == MessageType::MsgAppendResponse as i32 && !message.reject {
                            saved.last_index() >= message.index
                        } else {
                            true
                        };
                    if !backed {
                        self.report.unbacked += 1;
                    }
                }
                Out::Answer { answer, .. } => match answer {
                    Answer::Lease(given) => {
                        self.told.insert(given.lease);
                    }
                    Answer::Refused { work, .. } => {
                        if let Some(lease) = work.lease {
                            self.told.insert(lease);
                        }
                    }
                    _ => {}
                },
            }
        }
        if let Some(stopped) = librarian.stopped() {
            if stopped.0 == "the disk failed" {
                self.report.disk_failures += 1;
            } else {
                self.report
                    .stopped
                    .push(format!("librarian {from}: {}", stopped.0));
            }
            self.kill_librarian(from);
            self.fault(self.now + 5_000, Fault::ReviveLibrarian(from));
        }
    }

    fn finished(&self) -> bool {
        let Some(active) = self.active().and_then(|index| self.librarian(index)) else {
            return false;
        };
        !self.requests.is_empty()
            && self.requests.iter().all(|request| {
                active
                    .catalogue()
                    .crawl_of_request(&request.id)
                    .is_some_and(|(_, crawl)| !crawl.is_running())
            })
            && active.applied() == active.last_index()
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
                let now = self.librarians[index].clock.local(self.now);
                if let Some(librarian) = self.librarians[index].running.as_mut() {
                    let outs = librarian.tick(now);
                    self.dispatch(index, outs);
                }
                self.ask_for_rates(index);
            }
            Event::Talk {
                to,
                from,
                identity,
                bytes,
            } => {
                if !self.cut(from, Who::Librarian(to)) {
                    let now = self.librarians[to].clock.local(self.now);
                    if let Some(librarian) = self.librarians[to].running.as_mut() {
                        let outs = librarian.talk(now, identity, &bytes);
                        self.dispatch(to, outs);
                    }
                }
            }
            Event::Input {
                to,
                from,
                identity,
                bytes,
            } => {
                let place = &self.librarians[to];
                if !self.cut(from, Who::Librarian(to)) && !place.stuck {
                    let now = place.clock.local(self.now);
                    if let Some(librarian) = self.librarians[to].running.as_mut() {
                        let outs = librarian.input(now, identity, &bytes);
                        self.dispatch(to, outs);
                    }
                }
            }
            Event::Answer { to, from, answer } => {
                let place = self.who_is(&to);
                if !self.cut(Who::Librarian(from), place) {
                    match place {
                        Who::Member => {
                            if let Answer::Receipt { crawl_request, .. } = answer {
                                self.receipts.insert(crawl_request);
                            }
                        }
                        Who::Peer(peer) => self.peer_answer(peer, from, answer),
                        _ => {}
                    }
                }
            }
            Event::PeerWake { peer, alarm } => {
                if self.peers[peer].alarm == alarm {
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
                        for to in 0..self.librarians.len() {
                            self.send_input(
                                Who::Member,
                                MEMBER,
                                to,
                                &Input::Request(request.clone()),
                            );
                        }
                    }
                    let at = self.now + 2_000;
                    self.schedule(at, Event::Member);
                }
            }
            Event::Fault(fault) => self.apply_fault(fault),
        }
        if self.finished_at.is_none() && self.finished() {
            self.finished_at = Some(self.now);
        }
        true
    }

    fn ask_for_rates(&mut self, index: usize) {
        let now = self.librarians[index].clock.local(self.now);
        let Some(librarian) = self.librarians[index].running.as_mut() else {
            return;
        };
        if !librarian.is_active() {
            return;
        }
        let differ: Vec<(String, Pace)> = self
            .wanted_rates
            .iter()
            .filter(|(site, pace)| {
                librarian
                    .catalogue()
                    .site(site)
                    .is_none_or(|known| known.rate != **pace)
            })
            .map(|(site, pace)| (site.clone(), *pace))
            .collect();
        let mut outs = Vec::new();
        for (site, pace) in differ {
            outs.extend(librarian.set_rate(now, &site, pace));
        }
        self.dispatch(index, outs);
    }

    pub fn crash_librarian(&mut self, index: usize) {
        self.kill_librarian(index);
        let from = Who::Librarian(index);
        self.queue
            .retain(|Reverse(scheduled)| !matches!(scheduled.event, Event::Talk { from: sender, .. } if sender == from));
    }

    pub fn kill_librarian(&mut self, index: usize) {
        let Some(librarian) = self.librarians[index].running.take() else {
            return;
        };
        for lease in librarian.pending_leases() {
            self.lost_with_librarian.insert(lease);
        }
        let mut disk = librarian.into_disk();
        let unflushed = disk.unflushed() as u64;
        let kept = if self.setup.crash_keeps_some {
            self.dice.below(unflushed + 1) as usize
        } else {
            0
        };
        disk.crash(kept);
        self.librarians[index].disk = Some(disk);
    }

    fn apply_fault(&mut self, fault: Fault) {
        match fault {
            Fault::KillLibrarian(index) => self.kill_librarian(index),
            Fault::CrashLibrarian(index) => self.crash_librarian(index),
            Fault::ReviveLibrarian(index) => {
                if self.librarians[index].running.is_none() {
                    self.librarians[index].stuck = false;
                    self.start_librarian(index);
                }
            }
            Fault::FailFlush(index) => {
                if let Some(librarian) = self.librarians[index].running.as_mut() {
                    librarian.disk_mut().fail_next_flush();
                }
            }
            Fault::BreakDisk(index) => {
                if let Some(librarian) = self.librarians[index].running.as_mut() {
                    librarian.disk_mut().break_next_flush();
                }
            }
            Fault::Cut(groups) => self.groups = Some(groups),
            Fault::Heal => {
                self.groups = None;
                self.cut_peers_from.clear();
            }
            Fault::Block(from, to) => {
                self.blocked.insert((from, to));
            }
            Fault::Unblock => self.blocked.clear(),
            Fault::CutPeersFrom(librarians) => {
                self.cut_peers_from = librarians.into_iter().collect()
            }
            Fault::KillPeer(index) => {
                let peer = &mut self.peers[index];
                peer.alive = false;
                peer.alarm += 1;
                peer.state = PeerState::Idle;
                peer.working.clear();
                self.running.retain(|_, (running, _)| running.peer != index);
            }
            Fault::RevivePeer(index) => {
                if !self.peers[index].alive {
                    self.peers[index].alive = true;
                    self.wake_peer(index, self.now);
                }
            }
            Fault::FreezePeer(index, until) => self.peers[index].frozen_until = until,
            Fault::SetRate(site, pace) => {
                self.wanted_rates.insert(site, pace);
            }
            Fault::Stick(index) => self.librarians[index].stuck = true,
            Fault::StepBack(index) => {
                let now = self.librarians[index].clock.local(self.now);
                if let Some(librarian) = self.librarians[index].running.as_mut() {
                    let outs = librarian.step_back(now);
                    self.dispatch(index, outs);
                }
            }
        }
    }

    fn wake_peer(&mut self, index: usize, at: Time) {
        let peer = &mut self.peers[index];
        peer.alarm += 1;
        let alarm = peer.alarm;
        self.schedule(at, Event::PeerWake { peer: index, alarm });
    }

    fn wake_peer_after(&mut self, index: usize, local: Time) {
        let at = self.now + self.peers[index].clock.real_wait(local);
        self.wake_peer(index, at);
    }

    fn peer_send(&mut self, index: usize, input: Input) {
        let peer = &self.peers[index];
        let (to, identity) = (peer.guess, peer.id);
        self.send_input(Who::Peer(index), identity, to, &input);
        let wait = match input {
            Input::Watch(_) => self.setup.settings.watch_wait + self.setup.answer_wait,
            _ => self.setup.answer_wait,
        };
        self.wake_peer_after(index, wait);
    }

    fn watch_from(&mut self, index: usize) {
        let peer = &mut self.peers[index];
        peer.state = PeerState::Watching;
        let watch = Watch {
            peer: peer.id.into(),
            version: peer.board,
            none_from: peer.none_from.map(Into::into),
        };
        self.peer_send(index, Input::Watch(watch));
    }

    fn ask_from(&mut self, index: usize, site: String, again: bool) {
        let local = self.peers[index].clock.local(self.now);
        let peer = &mut self.peers[index];
        if !again {
            peer.number += 1;
            peer.asks.insert(peer.number, (local, self.now));
            while peer.asks.len() > 8 {
                peer.asks.pop_first();
            }
        }
        let ask = Ask {
            peer: peer.id.into(),
            member: peer.member.into(),
            minimum: 0,
            most_pace: self.setup.settings.peer_pace,
            site: site.clone(),
            number: peer.number,
            none_from: peer.none_from.map(Into::into),
        };
        peer.state = PeerState::Asking { site };
        self.peer_send(index, Input::Ask(ask));
    }

    fn next_guess(&mut self, index: usize) {
        let count = self.librarians.len();
        let peer = &mut self.peers[index];
        peer.none_from = Some(librarian_id(peer.guess));
        peer.guess = (peer.guess + 1) % count;
    }

    fn stop_running(&mut self, lease: LeaseId) {
        self.running.remove(&lease);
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
        let local = self.peers[index].clock.local(self.now);
        match &mut self.peers[index].state {
            PeerState::Idle => self.watch_from(index),
            PeerState::Watching => {
                self.next_guess(index);
                self.watch_from(index);
            }
            PeerState::Asking { site } => {
                let site = site.clone();
                self.next_guess(index);
                self.ask_from(index, site, true);
            }
            PeerState::Fetching { lease, done, stop } => {
                if done.len() < lease.fetches.len() && local < *stop {
                    let fetch = &lease.fetches[done.len()];
                    let outcome = self.sites[&lease.site].fetch(&fetch.address);
                    let key = (
                        format!("{}/{}", lease.site, lease.crawl),
                        path_of(&fetch.address),
                    );
                    let gap = lease.pace.gap();
                    done.push(outcome);
                    self.report.fetches += 1;
                    *self.fetch_log.entry(key).or_default() += 1;
                    self.wake_peer_after(index, gap);
                } else {
                    let mut outcomes = std::mem::take(done);
                    outcomes.resize(lease.fetches.len(), Outcome::NotFetched);
                    let back = GiveBack {
                        site: lease.site.clone(),
                        crawl: lease.crawl.clone(),
                        lease: lease.lease,
                        outcomes,
                    };
                    let id = lease.lease;
                    self.stop_running(id);
                    self.peers[index].state = PeerState::Returning { back: back.clone() };
                    self.peer_send(index, Input::GiveBack(back));
                }
            }
            PeerState::Returning { back } => {
                let back = back.clone();
                self.next_guess(index);
                self.peer_send(index, Input::GiveBack(back));
            }
        }
    }

    fn receive_lease(&mut self, index: usize, given: LeaseGiven) {
        self.peers[index].none_from = None;
        let Some((asked, asked_real)) = self.peers[index].asks.get(&given.ask).copied() else {
            return;
        };
        let stop = (asked + given.lasts).saturating_sub(self.setup.stop_early);
        let local = self.peers[index].clock.local(self.now);
        let until = self.now
            + self.peers[index]
                .clock
                .real_wait(stop.saturating_sub(local));
        let addresses: BTreeSet<String> = given
            .fetches
            .iter()
            .map(|fetch| path_of(&fetch.address))
            .collect();
        let now = self.now;
        self.running.retain(|_, (running, _)| running.until > now);
        for (other, (running, _)) in &self.running {
            if *other != given.lease
                && running.site == given.site
                && !running.addresses.is_disjoint(&addresses)
            {
                self.report.leased_twice += 1;
            }
        }
        self.running.insert(
            given.lease,
            (
                Running {
                    peer: index,
                    site: given.site.clone(),
                    pace: given.pace.thousandths(),
                    addresses,
                    until,
                },
                asked_real,
            ),
        );
        self.check_pace(&given.site);
        let peer = &mut self.peers[index];
        peer.working.insert(given.site.clone());
        peer.state = PeerState::Fetching {
            lease: given,
            done: Vec::new(),
            stop,
        };
        self.wake_peer(index, self.now);
    }

    fn check_pace(&mut self, site: &str) {
        let running: Vec<(u64, Time)> = self
            .running
            .values()
            .filter(|(running, _)| running.site == site)
            .map(|(running, at)| (running.pace, *at))
            .collect();
        let out: u64 = running.iter().map(|(pace, _)| pace).sum();
        let oldest = running.iter().map(|(_, at)| *at).min().unwrap_or(self.now);
        let history = &self.rates[site];
        let rate_now = history.last().map_or(0, |(_, rate)| *rate);
        let since_oldest = history
            .iter()
            .enumerate()
            .filter(|(position, (at, _))| {
                *at >= oldest
                    || history
                        .get(position + 1)
                        .is_none_or(|(next, _)| *next > oldest)
            })
            .map(|(_, (_, rate))| *rate)
            .max()
            .unwrap_or(rate_now);
        let most = self.report.most_pace.entry(site.to_owned()).or_default();
        *most = (*most).max(out);
        if out > since_oldest {
            self.report.over_rate += 1;
        }
        if out > rate_now {
            self.report.over_lowered_rate += 1;
        }
    }

    fn peer_answer(&mut self, index: usize, from: usize, answer: Answer) {
        if !self.peers[index].alive {
            return;
        }
        let pause = 1_000;
        match (&self.peers[index].state, answer) {
            (PeerState::Watching, Answer::Board { version, postings }) => {
                self.peers[index].board = version;
                self.peers[index].none_from = None;
                self.peers[index].guess = from;
                self.choose_site(index, &postings);
            }
            (PeerState::Asking { site }, Answer::Lease(given)) if *site == given.site => {
                self.receive_lease(index, given)
            }
            (PeerState::Watching | PeerState::Asking { .. }, Answer::Refused { why, work }) => {
                match why {
                    Why::NotActive { active } => {
                        match active
                            .and_then(|active| self.line.iter().position(|id| *id == *active))
                        {
                            Some(guess) => self.peers[index].guess = guess,
                            None => self.next_guess(index),
                        }
                        self.retry(index, if active.is_some() { 0 } else { pause });
                    }
                    Why::AskedAgain => {}
                    _ => {
                        if work.ask.is_some_and(|ask| ask != self.peers[index].number) {
                            return;
                        }
                        let peer = &mut self.peers[index];
                        if let PeerState::Asking { site } = &peer.state {
                            peer.working.remove(site);
                        }
                        peer.state = PeerState::Idle;
                        self.wake_peer_after(index, pause);
                    }
                }
            }
            (PeerState::Returning { back }, Answer::Accepted { lease, .. })
                if back.lease == lease =>
            {
                let site = back.site.clone();
                self.peers[index].guess = from;
                self.ask_from(index, site, false);
            }
            (PeerState::Returning { back }, Answer::RefusedLate { lease, .. })
                if back.lease == lease =>
            {
                self.report.refused_late += 1;
                let site = back.site.clone();
                self.ask_from(index, site, false);
            }
            (PeerState::Returning { back }, Answer::Refused { work, why })
                if work.lease == Some(back.lease) =>
            {
                let back = back.clone();
                match why {
                    Why::NotActive { active } => {
                        match active
                            .and_then(|active| self.line.iter().position(|id| *id == *active))
                        {
                            Some(guess) => self.peers[index].guess = guess,
                            None => self.next_guess(index),
                        }
                        if active.is_some() {
                            self.peer_send(index, Input::GiveBack(back));
                        } else {
                            self.wake_peer_after(index, pause);
                        }
                    }
                    _ => {
                        self.peers[index].state = PeerState::Idle;
                        self.wake_peer_after(index, pause);
                    }
                }
            }
            _ => {}
        }
    }

    fn retry(&mut self, index: usize, after: Time) {
        if after == 0 {
            match &self.peers[index].state {
                PeerState::Watching => self.watch_from(index),
                PeerState::Asking { site } => {
                    let site = site.clone();
                    self.ask_from(index, site, true);
                }
                _ => {}
            }
        } else {
            self.wake_peer_after(index, after);
        }
    }

    fn choose_site(&mut self, index: usize, postings: &[Posting]) {
        let peer = &self.peers[index];
        let own = BTreeSet::new();
        let working = peer.working.clone();
        let picker = Picker {
            own_sites: &own,
            working: &working,
            minimum: 0,
        };
        match pick(postings, &picker) {
            Some(posting) => {
                let site = posting.site.clone();
                self.ask_from(index, site, false);
            }
            None => {
                self.peers[index].working.clear();
                self.watch_from(index);
            }
        }
    }

    pub fn run_until(&mut self, steps: u64) {
        while self.steps < steps && self.now < self.setup.deadline && self.finished_at.is_none() {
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

    pub fn idle_talks(&mut self, length: Time) -> u64 {
        let before = self.talks();
        let until = self.now + length;
        while self.now < until && self.step() {}
        self.talks() - before
    }

    fn talks(&self) -> u64 {
        self.librarians
            .iter()
            .filter_map(|place| place.running.as_ref())
            .map(|librarian| librarian.counts().talks_sent)
            .sum::<u64>()
            + self.report.talks
    }

    pub fn report(&self) -> Report {
        let mut report = self.report.clone();
        report.steps = self.steps;
        report.finished = self.finished_at.is_some();
        report.took = self.finished_at.unwrap_or(self.now);
        report.talks = self.talks();
        report.expected = self
            .sites
            .iter()
            .map(|(name, site)| (name.clone(), site.pages()))
            .collect();
        for place in &self.librarians {
            if let Some(librarian) = &place.running {
                report.terms = report.terms.max(librarian.term());
                report.stuck_calls += librarian.counts().stuck_calls;
                report.stuck_questions += librarian.counts().stuck_questions;
                for (why, count) in &librarian.counts().refused {
                    *report.refused.entry(why.clone()).or_default() += count;
                }
            }
        }
        report.two_acting = self
            .acting
            .values()
            .filter(|acting| acting.len() > 1)
            .count() as u64;
        let Some(catalogue) = self.best() else {
            return report;
        };
        let mut captures: BTreeMap<(String, String), u64> = BTreeMap::new();
        for (name, site) in &catalogue.sites {
            let pages = report.pages.entry(name.clone()).or_default();
            for crawl in &site.crawls {
                for item in &crawl.items {
                    if item.keep && item.state == ItemState::Done {
                        pages.insert(path_of(&item.address));
                    }
                }
            }
            for (id, lease) in site.out.iter().chain(&site.ended) {
                report.leases += 1;
                if matches!(
                    lease.ended.map(|end| end.how),
                    Some(How::RanOut) | Some(How::RefusedLate)
                ) {
                    report.ran_out += 1;
                }
                if !self.told.contains(id) && !self.lost_with_librarian.contains(id) {
                    report.unanswered_leases += 1;
                }
                if lease.ended.map(|end| end.how) == Some(How::Returned)
                    && let Some(crawl) = site.crawl(&lease.crawl)
                {
                    for index in &lease.captured {
                        let item = &crawl.items[*index as usize];
                        *captures
                            .entry((crawl.id.clone(), path_of(&item.address)))
                            .or_default() += 1;
                    }
                }
            }
        }
        report.two_captures = captures.values().filter(|count| **count > 1).count() as u64;
        report.fetched_twice = self.fetch_log.values().filter(|count| **count > 1).count() as u64;
        report.lost_acted = self
            .acted
            .iter()
            .filter(|answer| !holds(catalogue, answer))
            .count() as u64;
        report
    }

    pub fn chaos(&mut self, until: Time, faults: u64) {
        let librarians = self.librarians.len();
        let peers = self.peers.len();
        let names: Vec<String> = self.sites.keys().cloned().collect();
        for _ in 0..faults {
            let at = self.dice.below(until);
            let length = self.dice.between(1_000, 30_000);
            let back = (at + length).min(until);
            match self.dice.below(9) {
                0 if librarians > 0 => {
                    let index = self.dice.below(librarians as u64) as usize;
                    let kill = if self.dice.chance(500) {
                        Fault::KillLibrarian(index)
                    } else {
                        Fault::CrashLibrarian(index)
                    };
                    self.fault(at, kill);
                    self.fault(back, Fault::ReviveLibrarian(index));
                }
                1 if librarians > 0 => {
                    let index = self.dice.below(librarians as u64) as usize;
                    self.fault(at, Fault::FailFlush(index));
                    self.fault(back, Fault::ReviveLibrarian(index));
                }
                2 if librarians > 1 => {
                    let groups = (0..librarians).map(|_| self.dice.below(3) as u8).collect();
                    self.fault(at, Fault::Cut(groups));
                    self.fault(back, Fault::Heal);
                }
                3 if librarians > 1 => {
                    let from = self.dice.below(librarians as u64) as usize;
                    let to = self.dice.below(librarians as u64) as usize;
                    self.fault(at, Fault::Block(Who::Librarian(from), Who::Librarian(to)));
                    self.fault(back, Fault::Unblock);
                }
                4 if librarians > 0 => {
                    let cut = (0..librarians).filter(|_| self.dice.chance(500)).collect();
                    self.fault(at, Fault::CutPeersFrom(cut));
                    self.fault(back, Fault::Heal);
                }
                5 if peers > 0 => {
                    let index = self.dice.below(peers as u64) as usize;
                    self.fault(at, Fault::KillPeer(index));
                    self.fault(back, Fault::RevivePeer(index));
                }
                6 if peers > 0 => {
                    let index = self.dice.below(peers as u64) as usize;
                    let until_then = at + self.dice.between(30_000, 90_000);
                    self.fault(at, Fault::FreezePeer(index, until_then));
                }
                7 if !names.is_empty() => {
                    let site = names[self.dice.below(names.len() as u64) as usize].clone();
                    let pace = Pace(self.dice.between(500, 5_000));
                    self.fault(at, Fault::SetRate(site, pace));
                }
                _ if librarians > 1 => {
                    let index = self.dice.below(librarians as u64) as usize;
                    self.fault(at, Fault::StepBack(index));
                }
                _ => {}
            }
        }
        for index in 0..librarians {
            self.fault(until, Fault::ReviveLibrarian(index));
        }
        self.fault(until, Fault::Heal);
        self.fault(until, Fault::Unblock);
        for index in 0..peers {
            self.fault(until, Fault::RevivePeer(index));
        }
    }
}

fn holds(catalogue: &Catalogue, answer: &Answer) -> bool {
    let lease = |site: &str, id: LeaseId| catalogue.site(site).and_then(|site| site.lease(id));
    match answer {
        Answer::Lease(given) => lease(&given.site, given.lease).is_some(),
        Answer::Accepted { lease: id, .. } => catalogue.sites.values().any(|site| {
            site.lease(*id)
                .is_some_and(|lease| lease.ended.map(|end| end.how) == Some(How::Returned))
        }),
        Answer::Receipt { crawl_request, .. } => {
            catalogue.crawl_of_request(crawl_request).is_some()
        }
        _ => true,
    }
}
