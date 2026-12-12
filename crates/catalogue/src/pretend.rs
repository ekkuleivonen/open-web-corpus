use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use minicbor::bytes::ByteVec;
use prost::Message as _;
use raft::eraftpb::{Message, MessageType};

use crate::catalogue::{Catalogue, How};
use crate::dice::Dice;
use crate::disk::{Disk, PretendDisk};
use crate::librarian::{Librarian, Lists, Shelf, quorum};
use crate::message::{self, Answer as MessageAnswer, Body, Held, ShelfLists};
use crate::rules::{Picker, pick};
use crate::types::{
    Answer, Ask, Change, CopyKey, CrawlRequest, Entry, FixedList, GiveBack, Input, LeaseGiven,
    LeaseId, ListName, Out, Outcome, Pace, PeerId, Posting, Settings, Talk, Time, Watch, Why,
};

pub const MEMBER: PeerId = [3; 32];
pub const CLOCK_SLACK: u64 = 10;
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
    pub pool: usize,
    pub settings: Settings,
    pub delay: (Time, Time),
    pub drop_per_mille: u64,
    pub twice_per_mille: u64,
    pub broken_per_mille: u64,
    pub librarian_speeds: (u64, u64),
    pub peer_speeds: (u64, u64),
    pub crash_keeps_some: bool,
    pub librarians_rate: Option<Pace>,
    pub tick: Time,
    pub answer_wait: Time,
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
            pool: 3,
            settings: Settings {
                ask_wait: 5_000,
                watch_wait: 5_000,
                ..Settings::default()
            },
            delay: (5, 50),
            drop_per_mille: 0,
            twice_per_mille: 0,
            broken_per_mille: 0,
            librarian_speeds: (1000, 1000),
            peer_speeds: (1000, 1000),
            crash_keeps_some: true,
            librarians_rate: None,
            tick: 100,
            answer_wait: 8_000,
            deadline: 3_600_000 * 4,
            max_steps: 20_000_000,
        }
    }

    pub fn harsh(mut self) -> Setup {
        self.drop_per_mille = 30;
        self.twice_per_mille = 30;
        self.broken_per_mille = 20;
        self.librarian_speeds = (1000 - CLOCK_SLACK, 1000 + CLOCK_SLACK);
        self.peer_speeds = (1000 - CLOCK_SLACK, 1000 + CLOCK_SLACK);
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
    KillLibrarianUntil(usize, Time),
    CrashLibrarian(usize),
    ReviveLibrarian(usize),
    FailSave(usize, u64),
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
    Unstick(usize),
    StepBack(usize),
    ReturnAtOnce(usize),
    Fixed(ListName),
    Learn(usize, ListName),
    Forget(usize, Vec<ListName>),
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
        under: Option<ListName>,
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
    down_until: Time,
    held: BTreeSet<ListName>,
    fingerprints: BTreeMap<ListName, [u8; 32]>,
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
    asked: Option<(u64, Time, Time)>,
    none_from: Option<PeerId>,
    returns_at_once: bool,
}

struct Running {
    peer: usize,
    site: String,
    crawl: String,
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
    pub leases_done_twice: u64,
    pub two_captures: u64,
    pub lost_acted: u64,
    pub most_pace: BTreeMap<String, u64>,
    pub requests_too_close: u64,
    pub ended_early: u64,
    pub paces_over_rate: u64,
    pub over_whole_crawl: u64,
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
    pub copies_differ: u64,
    pub copies_behind: u64,
    pub miscounted: u64,
    pub whole_copies_too_large: u64,
    pub went_on_without: u64,
    pub set_back: u64,
    pub two_catalogues: u64,
    pub two_first_changes: u64,
    pub lost_unexcused: u64,
    pub copies_taken: u64,
    pub stops: u64,
    pub lists: u64,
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
            self.lost_unexcused > 0,
            format!(
                "{} catalogues started without a change committed before, while a quorum of its old librarians was still named",
                self.lost_unexcused
            ),
        );
        check(
            self.two_first_changes > 0,
            format!(
                "{} lists under which two first changes were committed",
                self.two_first_changes
            ),
        );
        check(
            self.two_catalogues > 0,
            format!(
                "{} leases handed out by a catalogue after a later one had acted",
                self.two_catalogues
            ),
        );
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
            self.requests_too_close > 0,
            format!(
                "{} requests of a lease closer than its gap",
                self.requests_too_close
            ),
        );
        check(
            self.ended_early > 0,
            format!(
                "{} leases fetched outside their time or ended less than a gap after their last request",
                self.ended_early
            ),
        );
        check(
            self.paces_over_rate > 0,
            format!(
                "{} leases handed out that took the paces out over a site's rate",
                self.paces_over_rate
            ),
        );
        check(
            self.over_whole_crawl > 0,
            format!(
                "{} sites sent more than their rate over the whole crawl",
                self.over_whole_crawl
            ),
        );
        check(
            self.fetched_twice > 0,
            format!(
                "{} pages fetched twice, not counting fetches under leases that ran out",
                self.fetched_twice
            ),
        );
        check(
            self.leases_done_twice > 0,
            format!("{} leases carried out twice", self.leases_done_twice),
        );
        check(
            self.leased_twice > 0,
            format!("{} addresses held by two running leases", self.leased_twice),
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
            format!("librarians stopped: {:?}", self.stopped),
        );
        check(
            self.copies_differ > 0,
            format!(
                "{} librarians whose catalogue differs at the same entry",
                self.copies_differ
            ),
        );
        check(
            self.miscounted > 0,
            format!(
                "{} returned leases whose captures the catalogue counts wrong",
                self.miscounted
            ),
        );
        check(
            self.copies_behind > 0,
            "the librarians never came to hold the same entries".to_owned(),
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
    events: BinaryHeap<Reverse<Scheduled>>,
    seq: u64,
    pool: Vec<PeerId>,
    fixed: BTreeMap<ListName, FixedList>,
    planned: BTreeMap<ListName, FixedList>,
    never_learned: BTreeSet<(usize, ListName)>,
    next_shift: u64,
    librarians: Vec<PretendLibrarian>,
    peers: Vec<PretendPeer>,
    sites: BTreeMap<String, PretendSite>,
    site_requests: BTreeMap<String, Vec<Time>>,
    lease_requests: BTreeMap<LeaseId, (Pace, Vec<Time>)>,
    returns_sent: BTreeMap<LeaseId, Time>,
    outcomes_sent: BTreeMap<LeaseId, Vec<Outcome>>,
    committed_at: BTreeMap<(ListName, u64), Time>,
    starts: BTreeMap<ListName, Catalogue>,
    lease_acts: Vec<(Time, ListName, LeaseId)>,
    fetches_told: BTreeMap<LeaseId, (String, Vec<(String, bool)>)>,
    troubled: BTreeSet<usize>,
    wanted_rates: BTreeMap<String, Pace>,
    sides: Option<Vec<u8>>,
    blocked: BTreeSet<(Who, Who)>,
    cut_peers_from: BTreeSet<usize>,
    requests: Vec<CrawlRequest>,
    receipts: BTreeMap<String, ListName>,
    running: BTreeMap<LeaseId, (Running, Time)>,
    acted: Vec<Answer>,
    acted_under: Vec<ListName>,
    set_back: BTreeMap<ListName, Time>,
    acting: BTreeMap<(ListName, u64), BTreeSet<usize>>,
    told: BTreeSet<LeaseId>,
    lost_with_librarian: BTreeSet<LeaseId>,
    committed: BTreeMap<(ListName, u64), (u64, Option<crate::types::Entry>)>,
    fetch_log: BTreeMap<(String, String, String), Vec<LeaseId>>,
    started: BTreeMap<LeaseId, u64>,
    report: Report,
    gone_counts: crate::running::Counts,
    finished_at: Option<Time>,
    pub steps: u64,
}

pub fn complete_from(
    fixed: impl DoubleEndedIterator<Item = ListName>,
    held: &BTreeSet<ListName>,
) -> Option<ListName> {
    let last = held.last()?;
    let mut from = None;
    for name in fixed.rev().filter(|name| name <= last) {
        if !held.contains(&name) {
            break;
        }
        from = Some(name);
    }
    from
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
        let clock = |dice: &mut Dice, (low, high): (u64, u64)| Clock {
            offset: dice.below(1_000_000_000),
            speed: dice.between(low, high),
        };
        let pool_size = setup.pool.max(setup.librarians);
        let pool: Vec<PeerId> = (0..pool_size).map(librarian_id).collect();
        let first = FixedList {
            fingerprint: [0; 32],
            name: ListName::default(),
            librarians: pool[..setup.librarians].to_vec(),
            reliable: pool.iter().copied().collect(),
        };
        let mut librarians = Vec::new();
        for index in 0..pool_size {
            let held = if index < setup.librarians {
                BTreeSet::from([first.name])
            } else {
                BTreeSet::new()
            };
            librarians.push(PretendLibrarian {
                running: None,
                disk: Some(PretendDisk::new()),
                clock: clock(&mut dice, setup.librarian_speeds),
                stuck: false,
                starts: 0,
                down_until: 0,
                held,
                fingerprints: BTreeMap::new(),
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
                clock: clock(&mut dice, setup.peer_speeds),
                frozen_until: 0,
                guess: index % setup.librarians.max(1),
                state: PeerState::Idle,
                alarm: 0,
                board: 0,
                working: BTreeSet::new(),
                number: 0,
                asked: None,
                none_from: None,
                returns_at_once: false,
            });
        }
        let mut world = World {
            dice,
            now: 0,
            events: BinaryHeap::new(),
            seq: 0,
            pool,
            fixed: BTreeMap::from([(first.name, first)]),
            planned: BTreeMap::new(),
            never_learned: BTreeSet::new(),
            next_shift: 1,
            librarians,
            peers,
            sites,
            site_requests: BTreeMap::new(),
            lease_requests: BTreeMap::new(),
            returns_sent: BTreeMap::new(),
            outcomes_sent: BTreeMap::new(),
            committed_at: BTreeMap::new(),
            starts: BTreeMap::new(),
            lease_acts: Vec::new(),
            fetches_told: BTreeMap::new(),
            troubled: BTreeSet::new(),
            wanted_rates: BTreeMap::new(),
            sides: None,
            blocked: BTreeSet::new(),
            cut_peers_from: BTreeSet::new(),
            requests: Vec::new(),
            receipts: BTreeMap::new(),
            running: BTreeMap::new(),
            acted: Vec::new(),
            acted_under: Vec::new(),
            set_back: BTreeMap::new(),
            acting: BTreeMap::new(),
            told: BTreeSet::new(),
            lost_with_librarian: BTreeSet::new(),
            committed: BTreeMap::new(),
            fetch_log: BTreeMap::new(),
            started: BTreeMap::new(),
            report: Report::default(),
            gone_counts: crate::running::Counts::default(),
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
        let settings = self.librarian_settings();
        let (pace, ceiling) = (settings.site_pace, settings.ceiling);
        let place = &mut self.librarians[index];
        let Some(disk) = place.disk.take() else {
            return;
        };
        place.starts += 1;
        let now = place.clock.local(self.now);
        let seed = self.setup.seed ^ ((index as u64) << 32) ^ place.starts;
        let lists = place
            .held
            .iter()
            .filter_map(|name| self.fixed.get(name).cloned())
            .collect();
        let complete = complete_from(self.fixed.keys().copied(), &place.held);
        let started = Librarian::start(
            librarian_id(index),
            Shelf::whole_row(),
            settings,
            disk,
            seed,
            now,
            Lists {
                fixed: lists,
                complete_from: complete,
                kept_from: ListName::default(),
            },
        );
        match started {
            Ok(librarian) => {
                let applied = librarian.applied();
                let saved = librarian.disk().load();
                let list = saved.under.as_ref().map(|list| list.name);
                let held = saved.copy.clone();
                let started_from = |copy: Option<CopyKey>| match copy {
                    None => Some(Catalogue::new(pace, ceiling)),
                    Some(key) => held
                        .as_ref()
                        .filter(|held| held.key == key)
                        .and_then(|held| Catalogue::from_bytes(&held.bytes))
                        .map(|mut catalogue| {
                            catalogue.started = true;
                            catalogue
                        }),
                };
                let replayed: Vec<_> = saved
                    .entries
                    .into_iter()
                    .filter(|entry| entry.index <= applied)
                    .map(|entry| {
                        let decoded = (!entry.data.is_empty())
                            .then(|| crate::types::Entry::decode_sound(&entry.data))
                            .flatten();
                        let start = match decoded.as_ref().map(|entry| &entry.change) {
                            Some(Change::Started { copy }) => started_from(*copy),
                            _ => None,
                        };
                        (entry.index, entry.term, decoded, start)
                    })
                    .collect();
                place.running = Some(librarian);
                if let Some(list) = list {
                    for (index, term, entry, start) in replayed {
                        self.note_committed(list, index, term, entry, start);
                    }
                }
            }
            Err((stopped, mut disk)) => {
                self.note_stop(index, &stopped.0);
                disk.crash(false);
                self.librarians[index].disk = Some(disk);
                self.fault(self.now + 5_000, Fault::ReviveLibrarian(index));
            }
        }
    }

    fn librarian_settings(&self) -> Settings {
        let mut settings = self.setup.settings.clone();
        if let Some(rate) = self.setup.librarians_rate {
            settings.site_pace = rate;
        }
        settings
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

    pub fn fix_list(
        &mut self,
        at: Time,
        librarians: &[usize],
        left_out: &[usize],
        spread: Time,
    ) -> ListName {
        let learn: Vec<(usize, Time)> = (0..self.pool.len())
            .map(|index| (index, at + self.dice.below(spread.max(1))))
            .collect();
        self.fix_list_learned(at, librarians, left_out, &learn)
    }

    pub fn fix_list_learned(
        &mut self,
        at: Time,
        librarians: &[usize],
        left_out: &[usize],
        learn: &[(usize, Time)],
    ) -> ListName {
        let name = ListName {
            restarts: 0,
            shift: self.next_shift,
        };
        self.next_shift += 1;
        let list = FixedList {
            fingerprint: [0; 32],
            name,
            librarians: librarians.iter().map(|index| self.pool[*index]).collect(),
            reliable: (0..self.pool.len())
                .filter(|index| !left_out.contains(index))
                .map(|index| self.pool[index])
                .collect(),
        };
        self.planned.insert(name, list);
        for index in 0..self.pool.len() {
            if !learn.iter().any(|(learner, _)| *learner == index) {
                self.never_learned.insert((index, name));
            }
        }
        self.fault(at, Fault::Fixed(name));
        for (index, when) in learn {
            self.fault((*when).max(at), Fault::Learn(*index, name));
        }
        name
    }

    pub fn pool(&self) -> usize {
        self.pool.len()
    }

    pub fn newest_catalogue(&self) -> Option<ListName> {
        self.librarians
            .iter()
            .filter_map(|place| place.running.as_ref())
            .filter(|librarian| librarian.holds_first())
            .filter_map(Librarian::name)
            .max()
    }

    pub fn holding_first(&self, name: ListName) -> usize {
        self.librarians
            .iter()
            .filter_map(|place| place.running.as_ref())
            .filter(|librarian| librarian.name() == Some(name) && librarian.holds_first())
            .count()
    }

    pub fn latest(&self) -> &FixedList {
        self.fixed
            .values()
            .next_back()
            .expect("the first list is fixed")
    }

    fn latest_line(&self) -> Vec<usize> {
        self.latest()
            .librarians
            .iter()
            .filter_map(|id| self.pool.iter().position(|known| known == id))
            .collect()
    }

    fn learn(&mut self, index: usize, name: ListName) {
        let Some(list) = self.fixed.get(&name).cloned() else {
            return;
        };
        if self.librarians[index].held.insert(name) {
            let complete = complete_from(self.fixed.keys().copied(), &self.librarians[index].held);
            let now = self.librarians[index].clock.local(self.now);
            if let Some(librarian) = self.librarians[index].running.as_mut() {
                let outs = librarian.learn(now, list, complete);
                self.dispatch(index, outs);
            }
        }
        let late: Vec<ListName> = self
            .fixed
            .range(..name)
            .map(|(known, _)| *known)
            .filter(|known| {
                !(self.librarians[index].held.contains(known)
                    || self.never_learned.contains(&(index, *known)))
            })
            .collect();
        for earlier in late {
            let at = self.now + self.dice.between(200, 4_000);
            self.fault(at, Fault::Learn(index, earlier));
        }
    }

    fn swap_lists(&mut self, from: usize, to: usize) {
        let last = |world: &World, index: usize| world.librarians[index].held.last().copied();
        let (theirs, mine) = (last(self, from), last(self, to));
        if theirs > mine
            && let Some(name) = theirs
        {
            self.learn(to, name);
        } else if mine > theirs
            && let Some(name) = mine
        {
            self.learn(from, name);
        }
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
        self.events.push(Reverse(Scheduled {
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
            .max_by_key(|index| {
                self.librarian(*index)
                    .map(|librarian| (librarian.name(), librarian.term()))
            })
    }

    pub fn best(&self) -> Option<&Catalogue> {
        (0..self.librarians.len())
            .filter_map(|index| self.librarian(index))
            .filter(|librarian| librarian.catalogue().is_some())
            .max_by_key(|librarian| (librarian.name(), librarian.is_active(), librarian.applied()))
            .and_then(Librarian::catalogue)
    }

    fn note_stop(&mut self, index: usize, why: &str) {
        if why == crate::raft::DISK_FAILED || why == "the disk broke" {
            self.report.disk_failures += 1;
        } else {
            self.report
                .stopped
                .push(format!("librarian {index}: {why}"));
        }
    }

    fn era(&self, lease: LeaseId) -> usize {
        self.set_back
            .keys()
            .filter(|set_back| **set_back <= lease.list)
            .count()
    }

    fn covers(&self, copy: Option<CopyKey>, older: ListName, index: u64) -> bool {
        let Some(key) = copy else {
            return false;
        };
        let named = key.order.list;
        if named == older {
            return index <= key.order.index;
        }
        if named < older {
            return false;
        }
        let started = self
            .committed
            .range((named, 0)..(named, u64::MAX))
            .find_map(
                |((_, at), (_, entry))| match entry.as_ref().map(|entry| &entry.change) {
                    Some(Change::Started { copy }) => Some((*at, *copy)),
                    _ => None,
                },
            );
        started.is_some_and(|(at, from)| {
            at <= key.order.index
                && from.is_none_or(|from| from.order.list < named)
                && self.covers(from, older, index)
        })
    }

    fn lacking(&self, list: ListName, copy: Option<CopyKey>) -> BTreeSet<ListName> {
        self.committed
            .range(..(list, 0))
            .filter(|((older, index), (_, entry))| {
                match entry.as_ref().map(|entry| &entry.change) {
                    None => false,
                    Some(Change::Started { copy: started }) => started
                        .is_some_and(|from| !self.covers(copy, from.order.list, from.order.index)),
                    Some(_) => !self.covers(copy, *older, *index),
                }
            })
            .map(|((older, _), _)| *older)
            .collect()
    }

    fn left_out_by(&self, list: ListName, older: ListName) -> bool {
        let (Some(old), Some(new)) = (self.fixed.get(&older), self.fixed.get(&list)) else {
            return false;
        };
        self.fixed
            .range(list..)
            .take_while(|(_, later)| later.same_librarians(&new.librarians))
            .any(|(_, later)| {
                let named = old
                    .librarians
                    .iter()
                    .filter(|peer| later.reliable.contains(*peer))
                    .count();
                named < quorum(old.librarians.len())
            })
    }

    fn lost_by_a_set_back(&self, older: ListName, later: ListName) -> bool {
        self.set_back
            .range((std::ops::Bound::Excluded(older), std::ops::Bound::Unbounded))
            .any(|(set_back, _)| *set_back <= later)
    }

    pub fn holds_lease(&self, peer: usize) -> bool {
        self.peers[peer].alive && matches!(self.peers[peer].state, PeerState::Fetching { .. })
    }

    pub fn acted(&self) -> &[Answer] {
        &self.acted
    }

    pub fn acting(&self) -> &BTreeMap<(ListName, u64), BTreeSet<usize>> {
        &self.acting
    }

    pub fn run_to(&mut self, time: Time) {
        while self.now < time && self.step() {}
    }

    pub fn run_to_active(&mut self) -> Time {
        while self.active().is_none() && self.now < self.setup.deadline && self.step() {}
        self.now
    }

    fn cut(&self, from: Who, to: Who) -> bool {
        if self.blocked.contains(&(from, to)) {
            return true;
        }
        match (from, to) {
            (Who::Librarian(a), Who::Librarian(b)) => self
                .sides
                .as_ref()
                .is_some_and(|sides| sides.get(a) != sides.get(b)),
            (Who::Peer(_), Who::Librarian(l)) | (Who::Librarian(l), Who::Peer(_)) => {
                self.cut_peers_from.contains(&l)
            }
            _ => false,
        }
    }

    fn who_is(&self, id: &PeerId) -> Who {
        if let Some(index) = self.pool.iter().position(|known| known == id) {
            Who::Librarian(index)
        } else if let Some(index) = self.peers.iter().position(|peer| peer.id == *id) {
            Who::Peer(index)
        } else if *id == MEMBER {
            Who::Member
        } else {
            Who::Stranger
        }
    }

    fn shelf_lists(&self, index: usize) -> ShelfLists<'_> {
        let place = &self.librarians[index];
        let running = place.running.as_ref().and_then(Librarian::name);
        let lists = place
            .held
            .iter()
            .copied()
            .chain(running)
            .filter_map(|name| self.fixed.get(&name))
            .map(|list| {
                (
                    list.name,
                    pretend_list(list, place.fingerprints.get(&list.name).copied()),
                )
            })
            .collect();
        ShelfLists {
            lists,
            kept_from: ListName::default(),
            running,
            has_librarian: place.running.is_some(),
        }
    }

    fn receive_talk(&mut self, to: usize, identity: PeerId, bytes: &[u8]) -> MessageAnswer {
        let checked = message::check(
            librarian_id(to),
            identity,
            bytes,
            &self.setup.settings,
            |shelf| shelf.is_empty().then(|| self.shelf_lists(to)),
        );
        let talk = match checked {
            Ok(talk) => talk,
            Err(answer) => {
                let why = match answer {
                    MessageAnswer::Unreadable => "unreadable",
                    MessageAnswer::WrongSender | MessageAnswer::WrongPeer => "stranger",
                    MessageAnswer::ListNotHeld(_) => "unknown list",
                    MessageAnswer::UnknownShelf => "unknown shelf",
                    MessageAnswer::NoLibrarian => "no librarian",
                    MessageAnswer::TooLarge => "too large",
                    MessageAnswer::Taken => unreachable!(),
                };
                *self.gone_counts.refused.entry(why.to_owned()).or_default() += 1;
                return answer;
            }
        };
        let place = &mut self.librarians[to];
        let now = place.clock.local(self.now);
        let librarian = place.running.as_mut().expect("the peer is up");
        let outs = librarian.talk(now, talk.from, talk.bytes);
        self.dispatch(to, outs);
        MessageAnswer::Taken
    }

    fn send_talk(&mut self, from: usize, to: PeerId, bytes: Vec<u8>) {
        let Who::Librarian(to) = self.who_is(&to) else {
            return;
        };
        if self.librarians[from].stuck && carries_entries(&bytes) {
            return;
        }
        if self.dice.chance(self.setup.drop_per_mille) {
            return;
        }
        let body = self
            .shelf_lists(from)
            .wrap("", &bytes)
            .expect("the sender holds the list");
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
                    bytes: body.clone(),
                },
            );
        }
        if self.dice.chance(self.setup.broken_per_mille) {
            let (identity, from, broken) = self.broken(from, to, &bytes);
            let original: Body = minicbor::decode(&body).expect("our own body decodes");
            let broken = minicbor::to_vec(Body {
                talk: broken.as_slice().into(),
                ..original
            })
            .expect("encodes");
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
                let other = (0..self.pool.len()).find(|index| *index != from && *index != to);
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
        let under = self.librarian(from).and_then(Librarian::name);
        self.observe(from, &outs);
        for out in outs {
            match out {
                Out::Talk { to, bytes } => self.send_talk(from, to, bytes),
                Out::Answer { to, answer } => {
                    if self.dice.chance(self.setup.drop_per_mille) {
                        continue;
                    }
                    let at = self.now + self.delay();
                    self.schedule(
                        at,
                        Event::Answer {
                            to,
                            from,
                            under,
                            answer,
                        },
                    );
                }
            }
        }
    }

    fn observe(&mut self, from: usize, outs: &[Out]) {
        let Some(librarian) = self.librarians[from].running.as_mut() else {
            return;
        };
        let applied = librarian.take_applied();
        let acted = librarian.take_acted();
        let dropped = librarian.take_dropped();
        self.lost_with_librarian.extend(dropped);
        for done in applied {
            self.note_committed(
                done.list,
                done.index,
                done.term,
                done.entry,
                done.started_from.map(|catalogue| *catalogue),
            );
        }
        for (list, term, answer) in acted {
            self.acting.entry((list, term)).or_default().insert(from);
            if let Answer::Lease(given) = &answer {
                self.lease_acts.push((self.now, list, given.lease));
            }
            self.acted.push(answer);
            self.acted_under.push(list);
        }
        let Some(librarian) = self.librarians[from].running.as_ref() else {
            return;
        };
        let saved = librarian.disk().load();
        for out in outs {
            match out {
                Out::Talk { bytes, .. } => {
                    let Ok(talk) = minicbor::decode::<Talk>(bytes) else {
                        continue;
                    };
                    if !carries_raft(&talk) {
                        continue;
                    }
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
                Out::Answer {
                    answer: Answer::Lease(given),
                    ..
                } => {
                    self.told.insert(given.lease);
                    let fetches = given
                        .fetches
                        .iter()
                        .map(|fetch| (path_of(&fetch.address), fetch.keep))
                        .collect();
                    self.fetches_told
                        .entry(given.lease)
                        .or_insert((given.crawl.clone(), fetches));
                }
                Out::Answer { .. } => {}
            }
        }
        self.report.whole_copies_too_large = self
            .report
            .whole_copies_too_large
            .max(librarian.counts().whole_copies_too_large);
        if let Some(stopped) = librarian.stopped().cloned() {
            self.note_stop(from, &stopped.0);
            self.kill_librarian(from);
            self.fault(self.now + 5_000, Fault::ReviveLibrarian(from));
        }
    }

    fn note_committed(
        &mut self,
        list: ListName,
        index: u64,
        term: u64,
        entry: Option<crate::types::Entry>,
        started_from: Option<Catalogue>,
    ) {
        if let Some(catalogue) = started_from {
            self.starts.entry(list).or_insert(catalogue);
        }
        let index = (list, index);
        match self.committed.get(&index) {
            Some(seen) if *seen != (term, entry.clone()) => self.report.disagreements += 1,
            Some(_) => {}
            None => {
                if let Some(crate::types::Entry {
                    change: Change::Started { copy },
                    ..
                }) = &entry
                {
                    let lacking = self.lacking(list, *copy);
                    if lacking.iter().all(|older| self.left_out_by(list, *older)) {
                        if !lacking.is_empty() {
                            self.set_back.entry(list).or_insert(self.now);
                            let at = self.now + 2_000;
                            self.schedule(at, Event::Member);
                        }
                    } else {
                        self.report.lost_unexcused += 1;
                    }
                }
                if let Some(crate::types::Entry {
                    change: crate::types::Change::RateSet { site, .. },
                    ..
                }) = &entry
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
                }
                self.committed.insert(index, (term, entry));
                self.committed_at.insert(index, self.now);
            }
        }
    }

    fn finished(&self) -> bool {
        let Some(active) = self.active().and_then(|index| self.librarian(index)) else {
            return false;
        };
        let latest = self.latest();
        let under_latest = active.name().is_some_and(|name| {
            self.fixed
                .range(name..)
                .all(|(_, later)| later.same_librarians(&latest.librarians))
        });
        under_latest
            && self.planned.is_empty()
            && !self.requests.is_empty()
            && self.requests.iter().all(|request| {
                active
                    .catalogue()
                    .and_then(|catalogue| catalogue.crawl_of_request(&request.id))
                    .is_some_and(|(_, crawl)| !crawl.is_running())
            })
            && active.applied() == active.last_index()
    }

    pub fn step(&mut self) -> bool {
        let Some(Reverse(next)) = self.events.pop() else {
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
                if !self.cut(from, Who::Librarian(to)) && self.librarians[to].running.is_some() {
                    let answer = self.receive_talk(to, identity, &bytes);
                    if let Who::Librarian(sender) = from
                        && self.librarians[sender].running.is_some()
                        && matches!(answer, MessageAnswer::Taken | MessageAnswer::ListNotHeld(_))
                    {
                        self.swap_lists(sender, to);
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
            Event::Answer {
                to,
                from,
                under,
                answer,
            } => {
                let who = self.who_is(&to);
                if !self.cut(Who::Librarian(from), who) {
                    match who {
                        Who::Member => {
                            if let Answer::Receipt { crawl_request, .. } = answer
                                && let Some(list) = under
                            {
                                let held = self.receipts.entry(crawl_request).or_insert(list);
                                *held = (*held).max(list);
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
                let active = self
                    .active()
                    .and_then(|index| self.librarian(index))
                    .and_then(Librarian::catalogue);
                let waiting: Vec<CrawlRequest> = self
                    .requests
                    .iter()
                    .filter(|request| {
                        let receipt = self.receipts.get(&request.id);
                        let set_back_since = receipt.is_some_and(|list| {
                            self.set_back.keys().any(|set_back| set_back > list)
                        });
                        let lost = set_back_since
                            && active.is_some_and(|catalogue| {
                                catalogue.crawl_of_request(&request.id).is_none()
                            });
                        request.requested_at <= self.now && (lost || receipt.is_none())
                    })
                    .cloned()
                    .collect();
                let set_back_waits = !self.set_back.is_empty() && self.finished_at.is_none();
                if !waiting.is_empty() || set_back_waits {
                    let at = self.now + 2_000;
                    self.schedule(at, Event::Member);
                }
                if !waiting.is_empty() {
                    let line = self.latest_line();
                    for request in waiting {
                        for to in line.iter().copied() {
                            self.send_input(
                                Who::Member,
                                MEMBER,
                                to,
                                &Input::Request(request.clone()),
                            );
                        }
                    }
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
                    .and_then(|catalogue| catalogue.site(site))
                    .is_none_or(|known| known.rate != **pace)
            })
            .map(|(site, pace)| (site.clone(), *pace))
            .collect();
        for (site, pace) in differ {
            let Some(librarian) = self.librarians[index].running.as_mut() else {
                return;
            };
            let outs = librarian.set_rate(now, &site, pace);
            self.dispatch(index, outs);
        }
    }

    pub fn crash_librarian(&mut self, index: usize) {
        self.kill_librarian(index);
        let from = Who::Librarian(index);
        self.events
            .retain(|Reverse(scheduled)| !matches!(scheduled.event, Event::Talk { from: sender, .. } if sender == from));
    }

    pub fn kill_librarian(&mut self, index: usize) {
        let Some(librarian) = self.librarians[index].running.take() else {
            return;
        };
        for lease in librarian.pending_leases() {
            self.lost_with_librarian.insert(lease);
        }
        self.gone_counts.add(&librarian.counts());
        let mut disk = librarian.into_disk();
        let keep = self.setup.crash_keeps_some && self.dice.chance(500);
        if keep && disk.unsynced() > 0 && self.dice.chance(500) {
            disk.crash_after(self.dice.below(disk.unsynced() as u64) as usize);
        } else {
            disk.crash(keep);
        }
        self.librarians[index].disk = Some(disk);
    }

    fn apply_fault(&mut self, fault: Fault) {
        match fault {
            Fault::KillLibrarian(index) => self.kill_librarian(index),
            Fault::KillLibrarianUntil(index, until) => {
                self.kill_librarian(index);
                let place = &mut self.librarians[index];
                place.down_until = place.down_until.max(until);
                self.fault(until, Fault::ReviveLibrarian(index));
            }
            Fault::CrashLibrarian(index) => self.crash_librarian(index),
            Fault::ReviveLibrarian(index) => {
                if self.librarians[index].running.is_none()
                    && self.librarians[index].down_until <= self.now
                {
                    self.librarians[index].stuck = false;
                    self.start_librarian(index);
                }
            }
            Fault::FailSave(index, after) => {
                if let Some(librarian) = self.librarians[index].running.as_mut() {
                    librarian.disk_mut().fail_after(after);
                }
            }
            Fault::BreakDisk(index) => {
                if let Some(librarian) = self.librarians[index].running.as_mut() {
                    librarian.disk_mut().break_next_save();
                }
            }
            Fault::Cut(sides) => self.sides = Some(sides),
            Fault::Heal => {
                self.sides = None;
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
                self.troubled.insert(index);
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
            Fault::FreezePeer(index, until) => {
                self.troubled.insert(index);
                self.peers[index].frozen_until = until;
            }
            Fault::SetRate(site, pace) => {
                self.wanted_rates.insert(site, pace);
            }
            Fault::Stick(index) => self.librarians[index].stuck = true,
            Fault::Unstick(index) => self.librarians[index].stuck = false,
            Fault::ReturnAtOnce(index) => self.peers[index].returns_at_once = true,
            Fault::StepBack(index) => {
                let now = self.librarians[index].clock.local(self.now);
                if let Some(librarian) = self.librarians[index].running.as_mut() {
                    let outs = librarian.step_back(now);
                    self.dispatch(index, outs);
                }
            }
            Fault::Fixed(name) => {
                if let Some(list) = self.planned.remove(&name) {
                    self.fixed.insert(name, list);
                    self.report.lists += 1;
                }
            }
            Fault::Learn(index, name) => self.learn(index, name),
            Fault::Forget(index, keep) => {
                self.librarians[index].held = keep.into_iter().collect();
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
            peer.asked = Some((peer.number, local, self.now));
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

    fn give_back_from(&mut self, index: usize, mut back: GiveBack) {
        self.returns_sent.entry(back.lease).or_insert(self.now);
        self.outcomes_sent
            .entry(back.lease)
            .or_insert_with(|| back.outcomes.clone());
        back.none_from = self.peers[index].none_from.map(Into::into);
        self.peers[index].state = PeerState::Returning { back: back.clone() };
        self.peer_send(index, Input::GiveBack(back));
    }

    fn next_guess(&mut self, index: usize) {
        let line = self.latest_line();
        let peer = &mut self.peers[index];
        peer.none_from = Some(librarian_id(peer.guess));
        let at = line.iter().position(|known| *known == peer.guess);
        peer.guess = match at {
            Some(at) => line[(at + 1) % line.len()],
            None => line[index % line.len()],
        };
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
                let gap = lease.pace.gap();
                if done.len() < lease.fetches.len() && local + gap <= *stop {
                    let fetch = &lease.fetches[done.len()];
                    let outcome = self.sites[&lease.site].fetch(&fetch.address);
                    let key = (
                        lease.site.clone(),
                        lease.crawl.clone(),
                        path_of(&fetch.address),
                    );
                    let (id, site) = (lease.lease, lease.site.clone());
                    done.push(outcome);
                    self.report.fetches += 1;
                    self.fetch_log.entry(key).or_default().push(id);
                    let (now, pace, last) =
                        (self.now, lease.pace, done.len() == lease.fetches.len());
                    self.site_requests.entry(site).or_default().push(now);
                    self.lease_requests
                        .entry(id)
                        .or_insert((pace, Vec::new()))
                        .1
                        .push(now);
                    if last && self.peers[index].returns_at_once {
                        self.wake_peer(index, now);
                    } else {
                        self.wake_peer_after(index, gap);
                    }
                } else {
                    let mut outcomes = std::mem::take(done);
                    outcomes.resize(lease.fetches.len(), Outcome::NotFetched);
                    let back = GiveBack {
                        site: lease.site.clone(),
                        crawl: lease.crawl.clone(),
                        lease: lease.lease,
                        outcomes,
                        none_from: None,
                    };
                    let id = lease.lease;
                    self.stop_running(id);
                    self.give_back_from(index, back);
                }
            }
            PeerState::Returning { back } => {
                let back = back.clone();
                self.next_guess(index);
                self.give_back_from(index, back);
            }
        }
    }

    fn receive_lease(&mut self, index: usize, given: LeaseGiven) {
        let Some((_, asked, asked_real)) = self.peers[index]
            .asked
            .take_if(|(number, ..)| *number == given.ask)
        else {
            return;
        };
        self.peers[index].none_from = None;
        let stop = asked + given.lasts;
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
        *self.started.entry(given.lease).or_default() += 1;
        let now = self.now;
        self.running.retain(|_, (running, _)| running.until > now);
        for (other, (running, _)) in &self.running {
            if until > now
                && self.era(*other) == self.era(given.lease)
                && *other != given.lease
                && running.site == given.site
                && running.crawl == given.crawl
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
                    crawl: given.crawl.clone(),
                    addresses,
                    until,
                },
                asked_real,
            ),
        );
        let peer = &mut self.peers[index];
        peer.working.insert(given.site.clone());
        peer.state = PeerState::Fetching {
            lease: given,
            done: Vec::new(),
            stop,
        };
        self.wake_peer(index, self.now);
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
                let why = match why {
                    Why::Stopped => Why::NotActive { active: None },
                    why => why,
                };
                match why {
                    Why::NotActive { active } => {
                        match active
                            .and_then(|active| self.pool.iter().position(|id| *id == *active))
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
                self.peers[index].none_from = None;
                self.ask_from(index, site, false);
            }
            (PeerState::Returning { back }, Answer::RefusedLate { lease, .. })
                if back.lease == lease =>
            {
                self.report.refused_late += 1;
                let site = back.site.clone();
                self.peers[index].guess = from;
                self.peers[index].none_from = None;
                self.ask_from(index, site, false);
            }
            (PeerState::Returning { back }, Answer::Refused { work, why })
                if work.lease == Some(back.lease) =>
            {
                let back = back.clone();
                let why = match why {
                    Why::Stopped => Why::NotActive { active: None },
                    why => why,
                };
                match why {
                    Why::NotActive { active } => {
                        match active
                            .and_then(|active| self.pool.iter().position(|id| *id == *active))
                        {
                            Some(guess) => self.peers[index].guess = guess,
                            None => self.next_guess(index),
                        }
                        if active.is_some() {
                            self.give_back_from(index, back);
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
        if self.finished_at.is_some() {
            self.settle_copies();
        }
        self.report()
    }

    fn settle_copies(&mut self) {
        self.events.retain(|Reverse(scheduled)| {
            !matches!(
                scheduled.event,
                Event::Fault(Fault::Fixed(_) | Fault::Learn(..))
            )
        });
        let until = self.now + 300_000;
        loop {
            let newest = self
                .librarians
                .iter()
                .filter_map(|place| place.running.as_ref())
                .filter_map(Librarian::name)
                .max();
            let running: Vec<&Librarian<PretendDisk>> = self
                .librarians
                .iter()
                .filter_map(|place| place.running.as_ref())
                .filter(|librarian| librarian.name() == newest)
                .collect();
            let index = running.first().map(|librarian| librarian.applied());
            let level = running.iter().all(|librarian| {
                Some(librarian.applied()) == index && librarian.last_index() == librarian.applied()
            });
            if level {
                let first = running[0].catalogue();
                self.report.copies_differ += running[1..]
                    .iter()
                    .filter(|librarian| librarian.catalogue() != first)
                    .count() as u64;
                return;
            }
            if self.now >= until || !self.step() {
                self.report.copies_behind += 1;
                return;
            }
        }
    }

    fn far_enough(after: Time, before: Time, pace: Pace) -> bool {
        u128::from(after.saturating_sub(before)) * 1000
            >= u128::from(pace.gap()) * u128::from(1000 - CLOCK_SLACK)
            && after >= before
    }

    fn check_rates(&self, report: &mut Report) -> BTreeSet<LeaseId> {
        let settings = self.librarian_settings();
        let mut catalogue = Catalogue::not_started(settings.site_pace, settings.ceiling);
        let mut list = None;
        let mut rates: BTreeMap<String, u64> = BTreeMap::new();
        let mut highest: BTreeMap<String, u64> = BTreeMap::new();
        let mut handed: BTreeMap<LeaseId, Time> = BTreeMap::new();
        let mut ended: BTreeMap<LeaseId, Time> = BTreeMap::new();
        let mut ended_late = BTreeSet::new();
        let first_rate = self.setup.settings.site_pace.thousandths();
        for (key, (_, entry)) in &self.committed {
            let Some(entry) = entry else {
                continue;
            };
            let (name, index) = *key;
            if list != Some(name) {
                list = Some(name);
                catalogue = Catalogue::not_started(settings.site_pace, settings.ceiling);
            }
            let at = self.committed_at.get(key).copied().unwrap_or(0);
            if let Change::Started { .. } = &entry.change {
                if let Some(started) = self.starts.get(&name) {
                    catalogue = started.clone();
                    rates.clear();
                    for (site, known) in &catalogue.sites {
                        let rate = known.rate.thousandths();
                        rates.insert(site.clone(), rate);
                        let most = highest.entry(site.clone()).or_insert(first_rate);
                        *most = (*most).max(rate);
                    }
                    for site in catalogue.sites.values() {
                        for id in site.out.keys() {
                            handed.entry(*id).or_insert(at);
                        }
                    }
                }
                continue;
            }
            if let Change::RateSet { site, pace } = &entry.change {
                rates.insert(site.clone(), pace.thousandths());
                let most = highest.entry(site.clone()).or_insert(first_rate);
                *most = (*most).max(pace.thousandths());
            }
            let out_before: BTreeSet<LeaseId> = match &entry.change {
                Change::LeaseReturned { site, .. }
                | Change::LeaseRanOut { site, .. }
                | Change::LeaseRefusedLate { site, .. } => catalogue
                    .site(site)
                    .map(|known| known.out.keys().copied().collect())
                    .unwrap_or_default(),
                _ => BTreeSet::new(),
            };
            let id = LeaseId {
                list: name,
                number: index,
            };
            if !catalogue.apply(id, entry) {
                continue;
            }
            match &entry.change {
                Change::LeaseHanded { site, .. } => {
                    handed.insert(id, at);
                    let rate = rates.get(site).copied().unwrap_or(first_rate);
                    let out: u64 = catalogue
                        .site(site)
                        .map(|known| {
                            known
                                .out
                                .values()
                                .map(|lease| lease.pace.thousandths())
                                .sum()
                        })
                        .unwrap_or(0);
                    if out > rate {
                        report.paces_over_rate += 1;
                    }
                }
                Change::LeaseReturned { site, lease, .. }
                | Change::LeaseRanOut { site, lease }
                | Change::LeaseRefusedLate { site, lease } => {
                    let still_out = catalogue
                        .site(site)
                        .is_some_and(|known| known.out.contains_key(lease));
                    if out_before.contains(lease) && !still_out {
                        ended.insert(*lease, at);
                        if !matches!(entry.change, Change::LeaseReturned { .. }) {
                            ended_late.insert(*lease);
                        }
                    }
                }
                _ => {}
            }
        }
        for (id, (pace, requests)) in &self.lease_requests {
            for pair in requests.windows(2) {
                if !World::far_enough(pair[1], pair[0], *pace) {
                    report.requests_too_close += 1;
                }
            }
            let (Some(first), Some(last)) = (requests.first(), requests.last()) else {
                continue;
            };
            let early_return = self
                .returns_sent
                .get(id)
                .is_some_and(|sent| !World::far_enough(*sent, *last, *pace));
            let before_handed = handed.get(id).is_none_or(|from| first < from);
            let early_end = ended
                .get(id)
                .is_some_and(|end| !World::far_enough(*end, *last, *pace));
            if early_return || before_handed || early_end {
                report.ended_early += 1;
            }
        }
        let peers = self.peers.len() as u128;
        let left_running = self.set_back.len() as u128 * peers * u128::from(settings.lease_pages);
        for (site, requests) in &self.site_requests {
            let rate = highest.get(site).copied().unwrap_or(first_rate);
            let allowed =
                u128::from(rate) * u128::from(1000 + CLOCK_SLACK) * u128::from(report.took)
                    / 1_000_000_000
                    + peers
                    + left_running;
            if requests.len() as u128 > allowed {
                report.over_whole_crawl += 1;
            }
            let window = 60_000;
            let mut first = 0;
            let mut most = 0;
            for (last, at) in requests.iter().enumerate() {
                while requests[first] + window <= *at {
                    first += 1;
                }
                most = most.max(last + 1 - first);
            }
            report
                .most_pace
                .insert(site.clone(), most as u64 * 1_000_000 / window);
        }
        ended_late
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
        let asked = self
            .requests
            .iter()
            .map(|request| request.requested_at)
            .min()
            .unwrap_or(0);
        report.took = self.finished_at.unwrap_or(self.now).saturating_sub(asked);
        report.talks = self.talks();
        report.expected = self
            .sites
            .iter()
            .map(|(name, site)| (name.clone(), site.pages()))
            .collect();
        let mut counts = self.gone_counts.clone();
        for place in &self.librarians {
            if let Some(librarian) = &place.running {
                report.terms = report.terms.max(librarian.term());
                counts.add(&librarian.counts());
            }
        }
        report.stuck_calls = counts.stuck_calls;
        report.stuck_questions = counts.stuck_questions;
        report.refused = counts.refused.clone();
        report.went_on_without = counts.went_on_without;
        report.set_back = self.set_back.len() as u64;
        report.copies_taken = counts.copies_taken;
        report.stops = counts.stops;
        let first_acts: BTreeMap<ListName, Time> =
            self.lease_acts
                .iter()
                .fold(BTreeMap::new(), |mut first, (at, list, _)| {
                    first.entry(*list).or_insert(*at);
                    first
                });
        report.two_catalogues = self
            .lease_acts
            .iter()
            .filter(|(_, list, lease)| {
                let committed = self
                    .committed_at
                    .get(&(lease.list, lease.number))
                    .copied()
                    .unwrap_or(0);
                lease.list == *list
                    && first_acts
                        .range((std::ops::Bound::Excluded(*list), std::ops::Bound::Unbounded))
                        .any(|(later, first)| {
                            *first < committed && !self.lost_by_a_set_back(*list, *later)
                        })
            })
            .count() as u64;
        let mut firsts: BTreeMap<ListName, u64> = BTreeMap::new();
        for ((list, _), (_, entry)) in &self.committed {
            if let Some(Entry {
                change: Change::Started { .. },
                ..
            }) = entry
            {
                *firsts.entry(*list).or_default() += 1;
            }
        }
        report.two_first_changes = firsts.values().filter(|count| **count > 1).count() as u64;
        report.two_acting = self
            .acting
            .values()
            .filter(|acting| acting.len() > 1)
            .count() as u64;
        let Some(catalogue) = self.best() else {
            return report;
        };
        let ended_late = self.check_rates(&mut report);
        let mut captures: BTreeMap<(String, String), u64> = BTreeMap::new();
        let returned = &self.outcomes_sent;
        for (name, site) in &catalogue.sites {
            let pages = report.pages.entry(name.clone()).or_default();
            for (id, lease) in site.out.iter().chain(&site.ended) {
                report.leases += 1;
                if matches!(
                    lease.ended.map(|end| end.how),
                    Some(How::RanOut) | Some(How::RefusedLate)
                ) {
                    report.ran_out += 1;
                }
                let troubled = matches!(self.who_is(&lease.peer), Who::Peer(peer) if self.troubled.contains(&peer));
                if !self.told.contains(id) && !self.lost_with_librarian.contains(id) && !troubled {
                    report.unanswered_leases += 1;
                }
                if lease.ended.map(|end| end.how) != Some(How::Returned) {
                    continue;
                }
                let (Some((crawl, fetches)), Some(outcomes)) =
                    (self.fetches_told.get(id), returned.get(id))
                else {
                    report.miscounted += 1;
                    continue;
                };
                let mut captured = 0;
                for ((path, keep), outcome) in fetches.iter().zip(outcomes.iter()) {
                    if *keep && matches!(outcome, Outcome::Fetched { .. }) {
                        captured += 1;
                        pages.insert(path.clone());
                        *captures.entry((crawl.clone(), path.clone())).or_default() += 1;
                    }
                }
                if captured != lease.captured {
                    report.miscounted += 1;
                }
            }
        }
        report.two_captures = captures.values().filter(|count| **count > 1).count() as u64;
        let ran_out = |site: &str, id: LeaseId| {
            ended_late.contains(&id)
                || catalogue
                    .site(site)
                    .and_then(|known| known.lease(id))
                    .and_then(|lease| lease.ended)
                    .is_some_and(|end| matches!(end.how, How::RanOut | How::RefusedLate))
        };
        report.fetched_twice = self
            .fetch_log
            .iter()
            .filter(|((site, ..), leases)| {
                let mut eras: BTreeMap<usize, usize> = BTreeMap::new();
                for id in leases.iter().filter(|id| !ran_out(site, **id)) {
                    *eras.entry(self.era(*id)).or_default() += 1;
                }
                eras.values().any(|count| *count > 1)
            })
            .count() as u64;
        report.leases_done_twice = self.started.values().filter(|count| **count > 1).count() as u64;
        report.lost_acted = self
            .acted
            .iter()
            .zip(&self.acted_under)
            .filter(|(answer, list)| {
                !holds(catalogue, answer)
                    && self
                        .set_back
                        .range((
                            std::ops::Bound::Excluded(**list),
                            std::ops::Bound::Unbounded,
                        ))
                        .next()
                        .is_none()
            })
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
            let librarian = self.dice.below(librarians.max(1) as u64) as usize;
            let peer = self.dice.below(peers.max(1) as u64) as usize;
            match self.dice.below(12) {
                0 if librarians > 0 => {
                    let kill = if self.dice.chance(500) {
                        Fault::KillLibrarian(librarian)
                    } else {
                        Fault::CrashLibrarian(librarian)
                    };
                    self.fault(at, kill);
                    self.fault(back, Fault::ReviveLibrarian(librarian));
                }
                1 if librarians > 0 => {
                    let after = self.dice.below(3);
                    self.fault(at, Fault::FailSave(librarian, after));
                    self.fault(back, Fault::ReviveLibrarian(librarian));
                }
                2 if librarians > 1 => {
                    let sides = (0..librarians).map(|_| self.dice.below(3) as u8).collect();
                    self.fault(at, Fault::Cut(sides));
                    self.fault(back, Fault::Heal);
                }
                3 if librarians > 1 => {
                    let to = self.dice.below(librarians as u64) as usize;
                    self.fault(
                        at,
                        Fault::Block(Who::Librarian(librarian), Who::Librarian(to)),
                    );
                    self.fault(back, Fault::Unblock);
                }
                4 if librarians > 0 => {
                    let cut = (0..librarians).filter(|_| self.dice.chance(500)).collect();
                    self.fault(at, Fault::CutPeersFrom(cut));
                    self.fault(back, Fault::Heal);
                }
                5 if peers > 0 => {
                    self.fault(at, Fault::KillPeer(peer));
                    self.fault(back, Fault::RevivePeer(peer));
                }
                6 if peers > 0 => {
                    let until_then = at + self.dice.between(30_000, 90_000);
                    self.fault(at, Fault::FreezePeer(peer, until_then));
                }
                7 if !names.is_empty() => {
                    let site = names[self.dice.below(names.len() as u64) as usize].clone();
                    let pace = Pace(self.dice.between(500, 5_000));
                    self.fault(at, Fault::SetRate(site, pace));
                }
                8 if librarians > 0 => {
                    self.fault(at, Fault::Stick(librarian));
                    self.fault(back, Fault::Unstick(librarian));
                }
                9 if librarians > 0 => {
                    self.fault(at, Fault::BreakDisk(librarian));
                    self.fault(back, Fault::ReviveLibrarian(librarian));
                }
                10 if librarians > 0 && peers > 0 => {
                    let one_way = if self.dice.chance(500) {
                        (Who::Peer(peer), Who::Librarian(librarian))
                    } else {
                        (Who::Librarian(librarian), Who::Peer(peer))
                    };
                    self.fault(at, Fault::Block(one_way.0, one_way.1));
                    self.fault(back, Fault::Unblock);
                }
                _ if librarians > 1 => {
                    self.fault(at, Fault::StepBack(librarian));
                }
                _ => {}
            }
        }
        for index in 0..librarians {
            self.fault(until, Fault::Unstick(index));
            self.fault(until, Fault::ReviveLibrarian(index));
        }
        self.fault(until, Fault::Heal);
        self.fault(until, Fault::Unblock);
        for index in 0..peers {
            self.fault(until, Fault::RevivePeer(index));
        }
    }
}

impl World {
    pub fn change_lists(&mut self, until: Time, count: u64) {
        let mut moments: Vec<Time> = (0..count).map(|_| self.dice.below(until)).collect();
        moments.sort_unstable();
        let mut line: Vec<usize> = (0..self.setup.librarians).collect();
        for at in moments {
            let size = self.dice.between(1, 3.min(self.pool.len() as u64)) as usize;
            let mut librarians = Vec::new();
            while librarians.len() < size {
                let index = self.dice.below(self.pool.len() as u64) as usize;
                if !librarians.contains(&index) {
                    librarians.push(index);
                }
            }
            let mut left_out = Vec::new();
            for index in line.iter().filter(|index| !librarians.contains(index)) {
                if !self.dice.chance(500) {
                    continue;
                }
                left_out.push(*index);
                if self.dice.chance(500) {
                    let dies = at.saturating_sub(self.dice.below(20_000));
                    self.fault(dies, Fault::KillLibrarianUntil(*index, at + 400_000));
                }
            }
            let spread = self.dice.between(0, 30_000);
            self.fix_list(at, &librarians, &left_out, spread);
            line = librarians;
        }
    }
}

pub fn whole_copy_bytes(pages: u64) -> usize {
    whole_copy(pages).len()
}

pub struct CopyTaken {
    pub bytes: u64,
    pub pieces: u64,
    pub took: Time,
}

fn pretend_list(list: &FixedList, fingerprint: Option<[u8; 32]>) -> Held<'_> {
    Held {
        fixed: true,
        fingerprint: fingerprint.unwrap_or_else(|| {
            crate::fingerprint_of(&minicbor::to_vec(list.name).expect("encodes"))
        }),
        librarians: &list.librarians,
    }
}

pub fn copy_handed_over(pages: u64, round_trip: Time) -> CopyTaken {
    let settings = Settings::default();
    let bytes = whole_copy(pages);
    let old = librarian_id(0);
    let new = librarian_id(1);
    let first = FixedList {
        fingerprint: [0; 32],
        name: ListName::default(),
        librarians: vec![old],
        reliable: BTreeSet::from([old, new]),
    };
    let later = FixedList {
        fingerprint: [0; 32],
        name: ListName {
            restarts: 0,
            shift: 1,
        },
        librarians: vec![new],
        reliable: BTreeSet::from([old, new]),
    };
    let order = crate::types::CopyOrder {
        list: first.name,
        term: 1,
        index: 3,
    };
    let held = crate::types::HeldCopy {
        key: crate::types::CopyKey::of(order, &bytes),
        bytes,
    };
    let length = held.key.length;
    let mut disk = PretendDisk::new();
    disk.save_whole(vec![
        crate::disk::Write::ActsFrom(later.name),
        crate::disk::Write::Copy(Some(held)),
    ])
    .expect("saves");
    let first_name = first.name;
    let lists = vec![first, later];
    let start = |id: PeerId, disk: PretendDisk| {
        Librarian::start(
            id,
            Shelf::whole_row(),
            settings.clone(),
            disk,
            1,
            0,
            Lists {
                fixed: lists.clone(),
                complete_from: Some(first_name),
                kept_from: first_name,
            },
        )
        .map_err(|(stopped, _)| stopped)
        .expect("starts")
    };
    let mut librarians = [start(old, disk), start(new, PretendDisk::new())];
    let shelf = || ShelfLists {
        lists: lists
            .iter()
            .map(|list| (list.name, pretend_list(list, None)))
            .collect(),
        kept_from: first_name,
        running: None,
        has_librarian: true,
    };
    let mut now = 0;
    let mut mail: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut pieces = 0;
    while librarians[1].copy_order() != Some(order) {
        assert!(now < 86_400_000, "the copy was never taken");
        now += round_trip / 2;
        for (index, librarian) in librarians.iter_mut().enumerate() {
            for out in librarian.tick(now) {
                if let Out::Talk { bytes, .. } = out {
                    mail.push((1 - index, shelf().wrap("", &bytes).expect("known list")));
                }
            }
        }
        for (to, bytes) in std::mem::take(&mut mail) {
            let from = librarians[1 - to].me();
            let checked = message::check(librarians[to].me(), from, &bytes, &settings, |name| {
                name.is_empty().then(shelf)
            })
            .expect("a message between the two librarians");
            if let Ok(talk) = minicbor::decode::<Talk>(checked.bytes)
                && matches!(talk.mark, crate::types::Mark::Piece { .. })
            {
                pieces += 1;
            }
            for out in librarians[to].talk(now, checked.from, checked.bytes) {
                if let Out::Talk { bytes, .. } = out {
                    mail.push((1 - to, shelf().wrap("", &bytes).expect("known list")));
                }
            }
        }
    }
    CopyTaken {
        bytes: length,
        pieces,
        took: now,
    }
}

fn whole_copy(pages: u64) -> Vec<u8> {
    let mut catalogue = Catalogue::new(Pace::per_second(5), owc_crawl::CEILING);
    let site = "site.test".to_owned();
    let crawl = "measured".to_owned();
    let changes = [
        Change::CrawlStarted {
            request: CrawlRequest {
                id: crawl.clone(),
                pattern: "site.test/*".to_owned(),
                from: None,
                limit: None,
                member: MEMBER.into(),
                requested_at: 0,
            },
        },
        Change::LeaseHanded {
            site: site.clone(),
            crawl,
            peer: peer_id(0).into(),
            items: vec![0],
            pace: Pace::per_second(1),
            lasts: 60_000,
            ask: 1,
        },
        Change::LeaseReturned {
            site,
            lease: LeaseId {
                number: 2,
                ..LeaseId::default()
            },
            outcomes: vec![Outcome::Fetched {
                flagged: false,
                capture: Some([1; 32].into()),
                links: (1..pages)
                    .map(|page| {
                        format!(
                            "https://site.test/section-{}/an-article-with-a-title-{page}",
                            page % 100
                        )
                    })
                    .collect(),
                jumps: Vec::new(),
            }],
        },
    ];
    for (index, change) in changes.into_iter().enumerate() {
        let at = index as u64 + 1;
        let id = LeaseId {
            number: at,
            ..LeaseId::default()
        };
        assert!(catalogue.apply(id, &Entry { at, change }));
    }
    catalogue.to_bytes()
}

fn carries_raft(talk: &Talk) -> bool {
    matches!(
        talk.mark,
        crate::types::Mark::No
            | crate::types::Mark::AskStuck { .. }
            | crate::types::Mark::AgreeStuck { .. }
            | crate::types::Mark::CallStuck { .. }
            | crate::types::Mark::StepBack
    )
}

fn carries_entries(bytes: &[u8]) -> bool {
    minicbor::decode::<Talk>(bytes)
        .ok()
        .and_then(|talk| Message::decode(talk.message.as_slice()).ok())
        .is_some_and(|message| !message.entries.is_empty())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Fetch;

    struct Log {
        world: World,
        crawl: String,
        next_item: u32,
    }

    impl Log {
        fn new() -> Log {
            let mut log = Log {
                world: World::new(Setup::new(1, 10, 5)),
                crawl: String::new(),
                next_item: 1,
            };
            let request = CrawlRequest {
                id: "r".to_owned(),
                pattern: "site.test/*".to_owned(),
                from: None,
                limit: None,
                member: MEMBER.into(),
                requested_at: 0,
            };
            let settings = log.world.librarian_settings();
            log.world.starts.insert(
                ListName::default(),
                Catalogue::new(settings.site_pace, settings.ceiling),
            );
            log.add(0, Change::Started { copy: None });
            let started = log.add(0, Change::CrawlStarted { request });
            let mut catalogue = Catalogue::new(Pace(1), 1_000);
            let entry = log.world.committed[&(ListName::default(), started.number)]
                .1
                .clone()
                .unwrap();
            catalogue.apply(started, &entry);
            log.crawl = catalogue.crawl_of_request("r").unwrap().1.id.clone();
            let first = log.hand(0, 1, Pace(1), 0);
            let links = (1..=30).map(|page| address_of("site.test", page)).collect();
            log.add(
                0,
                Change::LeaseReturned {
                    site: "site.test".to_owned(),
                    lease: first,
                    outcomes: vec![Outcome::Fetched {
                        flagged: false,
                        capture: None,
                        links,
                        jumps: Vec::new(),
                    }],
                },
            );
            log
        }

        fn add(&mut self, at: Time, change: Change) -> LeaseId {
            let id = LeaseId {
                number: self.world.committed.len() as u64 + 1,
                ..LeaseId::default()
            };
            let key = (id.list, id.number);
            self.world
                .committed
                .insert(key, (1, Some(Entry { at, change })));
            self.world.committed_at.insert(key, at);
            id
        }

        fn hand(&mut self, at: Time, peer: u8, pace: Pace, item: u32) -> LeaseId {
            let change = Change::LeaseHanded {
                site: "site.test".to_owned(),
                crawl: self.crawl.clone(),
                peer: [peer; 32].into(),
                items: vec![item],
                pace,
                lasts: 60_000 + pace.gap(),
                ask: 1,
            };
            self.add(at, change)
        }

        fn hand_next(&mut self, at: Time, peer: u8, pace: Pace) -> LeaseId {
            let item = self.next_item;
            self.next_item += 1;
            self.hand(at, peer, pace, item)
        }

        fn set_rate(&mut self, at: Time, pace: Pace) {
            let site = "site.test".to_owned();
            self.add(at, Change::RateSet { site, pace });
        }

        fn paces_over_rate(&self) -> u64 {
            let mut report = Report::default();
            self.world.check_rates(&mut report);
            report.paces_over_rate
        }
    }

    #[test]
    fn a_lease_handed_out_after_a_rate_is_lowered_counts_against_the_new_rate() {
        let mut log = Log::new();
        for peer in 10..15 {
            log.hand_next(10_000, peer, Pace(1_000));
        }
        assert_eq!(log.paces_over_rate(), 0);
        log.hand_next(10_000, 15, Pace(1));
        assert_eq!(log.paces_over_rate(), 1, "over the first rate");
        let mut log = Log::new();
        for peer in 10..15 {
            log.hand_next(10_000, peer, Pace(1_000));
        }
        log.set_rate(20_000, Pace(1_000));
        assert_eq!(log.paces_over_rate(), 0, "the leases out keep their pace");
        log.hand_next(21_000, 20, Pace(1));
        assert_eq!(log.paces_over_rate(), 1, "on top of the leases still out");
    }

    #[test]
    fn a_rate_lowered_and_raised_again_frees_no_pace_the_leases_out_still_hold() {
        let mut log = Log::new();
        for peer in 10..15 {
            log.hand_next(10_000, peer, Pace(1_000));
        }
        log.set_rate(20_000, Pace(4_000));
        log.set_rate(21_000, Pace(5_000));
        assert_eq!(log.paces_over_rate(), 0);
        log.hand_next(22_000, 20, Pace(1_000));
        assert_eq!(log.paces_over_rate(), 1);
    }

    #[test]
    fn a_slow_lease_keeps_its_pace_after_a_rate_is_lowered_for_as_long_as_it_lasts() {
        let mut log = Log::new();
        let slow = log.hand_next(10_000, 10, Pace(10));
        log.set_rate(20_000, Pace(10));
        assert_eq!(log.paces_over_rate(), 0);
        let mut early = Log::new();
        early.hand_next(10_000, 10, Pace(10));
        early.set_rate(20_000, Pace(10));
        early.hand_next(150_000, 11, Pace(10));
        assert_eq!(early.paces_over_rate(), 1, "while the slow lease is out");
        log.add(
            180_000,
            Change::LeaseRanOut {
                site: "site.test".to_owned(),
                lease: slow,
            },
        );
        log.hand_next(181_000, 11, Pace(10));
        assert_eq!(log.paces_over_rate(), 0, "once the slow lease has ended");
    }

    #[test]
    fn an_address_counts_as_leased_twice_only_by_a_lease_that_can_fetch() {
        let mut world = World::new(Setup::new(1, 10, 2));
        world.now = 1_000_000;
        world.running.insert(
            LeaseId::default(),
            (
                Running {
                    peer: 1,
                    site: "site.test".to_owned(),
                    crawl: "first".to_owned(),
                    addresses: BTreeSet::from([path_of(&address_of("site.test", 0))]),
                    until: u64::MAX,
                },
                0,
            ),
        );
        let now = world.peers[0].clock.local(1_000_000);
        let mut leased_twice = |crawl: &str, asked: Time| {
            let ask = world.peers[0].number + 1;
            world.peers[0].number = ask;
            world.peers[0].asked = Some((ask, asked, world.now));
            let given = LeaseGiven {
                site: "site.test".to_owned(),
                crawl: crawl.to_owned(),
                lease: LeaseId {
                    number: 100 + ask,
                    ..LeaseId::default()
                },
                ask,
                fetches: vec![Fetch {
                    address: address_of("site.test", 0),
                    linked: String::new(),
                    follows: None,
                    keep: true,
                }],
                pace: Pace(1_000),
                lasts: 2_000,
            };
            let before = world.report.leased_twice;
            world.receive_lease(0, given);
            world.running.remove(&LeaseId {
                number: 100 + ask,
                ..LeaseId::default()
            });
            world.report.leased_twice - before
        };
        assert_eq!(leased_twice("first", now), 1);
        assert_eq!(leased_twice("first", 0), 0, "a lease whose time had passed");
    }

    #[test]
    fn a_different_fingerprint_cannot_stop_the_catalogue() {
        let mut world = World::new(Setup::new(1, 1, 1));
        world.run_to_active();
        let name = world.fix_list(world.now, &[0, 1, 2], &[], 0);
        while !world.librarians[0].held.contains(&name) || !world.librarians[1].held.contains(&name)
        {
            assert!(world.step());
        }
        world.librarians[0].fingerprints.insert(name, [4; 32]);
        world.librarians[1].fingerprints.insert(name, [5; 32]);
        let ask = minicbor::to_vec(Talk {
            from: librarian_id(0).into(),
            to: librarian_id(1).into(),
            list: name,
            mark: crate::Mark::AskCopy,
            message: Vec::new().into(),
            copy: None,
            first: false,
        })
        .unwrap();
        let bytes = world.shelf_lists(0).wrap("", &ask).unwrap();
        let before = world.librarian(1).unwrap().disk().load();
        let answer = world.receive_talk(1, librarian_id(0), &bytes);
        let last = message::NamedList {
            name,
            fingerprint: [5; 32].into(),
        };
        assert_eq!(answer, MessageAnswer::ListNotHeld(Some(last)));
        assert_eq!(world.librarian(1).unwrap().name(), Some(shift(0)));
        assert_eq!(world.librarian(1).unwrap().disk().load(), before);
        world.librarians[1].fingerprints.insert(name, [4; 32]);
        assert_eq!(
            world.receive_talk(1, librarian_id(0), &bytes),
            MessageAnswer::Taken
        );
        assert_eq!(world.librarian(1).unwrap().name(), Some(name));
    }

    fn shift(shift: u64) -> ListName {
        ListName { restarts: 0, shift }
    }

    fn copy_of(list: u64, index: u64) -> CopyKey {
        CopyKey::of(
            crate::types::CopyOrder {
                list: shift(list),
                term: 1,
                index,
            },
            &[],
        )
    }

    fn worked(changes: &[(u64, u64, Change)]) -> World {
        let mut world = World::new(Setup::new(1, 10, 1));
        world.committed.clear();
        for (list, index, change) in changes {
            let entry = Entry {
                at: 0,
                change: change.clone(),
            };
            world
                .committed
                .insert((shift(*list), *index), (1, Some(entry)));
        }
        world
    }

    fn rate(pace: u64) -> Change {
        Change::RateSet {
            site: "site.test".to_owned(),
            pace: Pace(pace),
        }
    }

    #[test]
    fn a_copy_holds_the_lists_before_its_own_only_through_the_first_change_its_list_committed() {
        let world = worked(&[
            (0, 1, Change::Started { copy: None }),
            (0, 2, rate(1)),
            (
                1,
                1,
                Change::Started {
                    copy: Some(copy_of(0, 2)),
                },
            ),
            (
                2,
                1,
                Change::Started {
                    copy: Some(copy_of(0, 1)),
                },
            ),
        ]);
        let all = BTreeSet::from([shift(0), shift(1), shift(2)]);
        assert!(world.lacking(shift(5), Some(copy_of(1, 1))).is_empty());
        assert_eq!(world.lacking(shift(5), Some(copy_of(3, 9))), all);
        assert_eq!(
            world.lacking(shift(5), Some(copy_of(0, 1))),
            BTreeSet::from([shift(0), shift(1)])
        );
        assert_eq!(
            world.lacking(shift(5), Some(copy_of(2, 1))),
            BTreeSet::from([shift(0), shift(1)])
        );
        assert_eq!(world.lacking(shift(5), Some(copy_of(1, 0))), all);
    }

    #[test]
    fn a_list_is_left_out_only_by_lists_that_keep_the_librarians_of_the_new_one() {
        let peers: Vec<PeerId> = (0..6).map(librarian_id).collect();
        let list = |name: u64, librarians: &[usize], left_out: &[usize]| FixedList {
            fingerprint: [0; 32],
            name: shift(name),
            librarians: librarians.iter().map(|index| peers[*index]).collect(),
            reliable: (0..6)
                .filter(|index| !left_out.contains(index))
                .map(|index| peers[index])
                .collect(),
        };
        let mut world = worked(&[]);
        world.fixed = BTreeMap::from([
            (shift(0), list(0, &[0, 1, 2], &[])),
            (shift(1), list(1, &[3, 4, 5], &[])),
            (shift(2), list(2, &[3, 4, 5], &[1])),
            (shift(3), list(3, &[0, 4, 5], &[1, 2])),
        ]);
        assert!(!world.left_out_by(shift(1), shift(0)));
        assert!(world.left_out_by(shift(3), shift(0)));
    }
}
