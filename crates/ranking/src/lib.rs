mod disk_level;
mod held;
mod plan;
mod sketch;

use std::cmp::Ordering;

pub use disk_level::next_disk_level;
pub use held::{Held, Posted, renews, vote};
use plan::{Plan, REST, holders};
pub use plan::{next_total_step, total_bytes};
pub use sketch::{PLACES, Sketch, add_segment, one_copy};

pub const MOST_SEGMENTS: u32 = 1 << 16;

pub fn is_valid_segment_count(count: u32) -> bool {
    (1..=MOST_SEGMENTS).contains(&count)
}

pub fn segment_key(site: &str, segment: u32) -> String {
    match segment {
        0 => site.to_owned(),
        p => format!("{site}/{p}"),
    }
}

pub fn root_site(key: &str) -> &str {
    key.split_once('/').map_or(key, |(site, _)| site)
}

pub fn split_segment_key(key: &str) -> Option<(&str, u32)> {
    let site = root_site(key);
    if site.is_empty() {
        return None;
    }
    if key == site {
        return Some((site, 0));
    }
    let suffix = &key[site.len() + 1..];
    if suffix.starts_with(['0', '+']) {
        return None;
    }
    Some((site, suffix.parse().ok()?))
}

pub fn place_of_address(address: &str) -> u64 {
    let hash = blake3::hash(address.as_bytes());
    u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap())
}

const FRACTION_BITS: u32 = 32;

const GIB: u64 = 1 << 30;
const TABLE_BYTES_PER_CORE: u64 = 128 * GIB;
const TABLE_CORES: u64 = 4;
const TABLE_BYTES_PER_MEMORY_BYTE: u64 = 64;
const MEMORY_PER_CORE: u64 = 2 * GIB;
const ARCHIVE_SHARE: u64 = 5;
pub const MAX_BYTES: u64 = (1 << 53) - 1;
pub const MAX_MILLICORES: u64 = 8192 * 1000;
const DISPATCHERS: usize = 3;
pub const CONTACTS: usize = 3;
pub const MOST_HOLDERS: usize = 6;
const LINK: [u64; 3] = [16, 18, 20];
const MIXED: u8 = 1;
const NEWCOMER: u8 = 1;
const HIGHEST_STEP: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Archive,
    Index,
    Dispatch,
    Fetch,
    Contact,
}

impl Job {
    pub fn key(self, key: &[u8]) -> Vec<u8> {
        let domain: &[u8] = match self {
            Self::Archive => b"archive",
            Self::Index => b"index",
            Self::Dispatch => b"dispatch",
            Self::Fetch => b"fetch",
            Self::Contact => b"contact",
        };
        [domain, key].concat()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer<I> {
    pub id: I,
    pub fleet: I,
    pub storage: u64,
    pub cpu_millicores: u64,
    pub memory_bytes: u64,
    pub renders_pages: bool,
    pub reliability_step: Option<u8>,
    pub total_step: Option<u16>,
    pub holds_index: Option<bool>,
    pub holds_archive: Option<bool>,
    pub displaced: bool,
    pub not_ready: Vec<Job>,
    pub no_answer: bool,
    pub data_centre: bool,
    pub connection: Option<u8>,
    pub slow_disk: bool,
}

impl<I> Offer<I> {
    pub fn takes(&self, job: Job) -> bool {
        self.storage > 0 && (self.renders_pages || !matches!(job, Job::Dispatch | Job::Fetch))
    }

    fn step(&self) -> u8 {
        self.reliability_step
            .filter(|&step| step <= HIGHEST_STEP)
            .unwrap_or(NEWCOMER)
    }

    fn same_for_keeping(&self, other: &Self) -> bool
    where
        I: PartialEq,
    {
        self.id == other.id
            && self.fleet == other.fleet
            && self.storage == other.storage
            && self.cpu_millicores == other.cpu_millicores
            && self.memory_bytes == other.memory_bytes
            && self.renders_pages == other.renders_pages
            && self.weight(Job::Dispatch) == other.weight(Job::Dispatch)
            && self.no_answer == other.no_answer
    }

    fn holds(&self, job: Job) -> Option<bool> {
        match job {
            Job::Index => self.holds_index,
            Job::Archive => self.holds_archive,
            Job::Dispatch | Job::Fetch | Job::Contact => None,
        }
    }

    fn link(&self) -> u64 {
        let connection = self.connection.filter(|&c| usize::from(c) < LINK.len());
        LINK[usize::from(connection.unwrap_or(MIXED))]
    }

    fn table_speed(&self) -> u64 {
        let cpu = self.cpu_millicores.min(TABLE_CORES * 1000) * TABLE_BYTES_PER_CORE / 1000;
        let memory = self
            .memory_bytes
            .saturating_mul(TABLE_BYTES_PER_MEMORY_BYTE);
        let storage = self.storage - self.storage / ARCHIVE_SHARE;
        cpu.min(memory).min(storage)
    }

    pub fn weight(&self, job: Job) -> u64 {
        let weight = match job {
            Job::Archive => (self.storage - self.table_speed()).max(u64::from(self.storage > 0)),
            Job::Index => self.table_speed(),
            Job::Dispatch | Job::Fetch => {
                if self.memory_bytes == 0 || self.cpu_millicores == 0 {
                    return 0;
                }
                let memory = u128::from(self.memory_bytes) * 1000 / u128::from(MEMORY_PER_CORE);
                let twice = job == Job::Dispatch && self.step() == HIGHEST_STEP;
                self.cpu_millicores.min((memory as u64).max(1)) << u32::from(twice)
            }
            Job::Contact => return u64::from(self.storage > 0),
        };
        weight * self.link()
    }
}

pub type Weight = (u8, u64);

#[derive(Clone, Debug, Default)]
pub struct Board<I> {
    offers: Vec<Offer<I>>,
    plan: Plan,
}

impl<I> From<Vec<Offer<I>>> for Board<I> {
    fn from(offers: Vec<Offer<I>>) -> Self {
        let plan = Plan::new(&offers);
        Self { offers, plan }
    }
}

impl<I> std::ops::Deref for Board<I> {
    type Target = [Offer<I>];

    fn deref(&self) -> &Self::Target {
        &self.offers
    }
}

impl<I> Board<I> {
    pub fn copies(&self, job: Job) -> usize {
        self.plan.copies[usize::from(job == Job::Index)]
    }

    pub fn same_for_keeping(&self, other: &Self) -> bool
    where
        I: PartialEq,
    {
        self.plan == other.plan
            && self
                .iter()
                .zip(other.iter())
                .all(|(a, b)| a.same_for_keeping(b))
    }

    fn weighed(&self, job: Job) -> impl Iterator<Item = (&Offer<I>, Weight)> {
        self.offers
            .iter()
            .zip(&self.plan.weights)
            .filter(move |(offer, _)| offer.takes(job))
            .map(move |(offer, &[archive, index])| {
                let weight = match job {
                    Job::Archive => archive,
                    Job::Index => index,
                    Job::Dispatch | Job::Fetch => (REST, offer.weight(job)),
                    Job::Contact => (offer.step(), offer.weight(job)),
                };
                (offer, weight)
            })
    }
}

pub fn ranking_for<I: AsRef<[u8]> + Clone + PartialEq>(
    board: &Board<I>,
    job: Job,
    key: &[u8],
) -> Vec<I> {
    ranked_offers(board, job, key)
        .into_iter()
        .map(|offer| offer.id.clone())
        .collect()
}

fn ranked_offers<'a, I: AsRef<[u8]> + PartialEq>(
    board: &'a Board<I>,
    job: Job,
    key: &[u8],
) -> Vec<&'a Offer<I>> {
    let key = job.key(key);
    let mut order = rank(
        board
            .weighed(job)
            .map(|(offer, weight)| (offer, offer.id.as_ref(), weight)),
        &key,
    );
    if matches!(job, Job::Archive | Job::Dispatch | Job::Contact) {
        second_from_another_fleet(&mut order, job);
    }
    order
}

pub fn job_order<'a, I: AsRef<[u8]> + PartialEq>(
    board: &'a Board<I>,
    job: Job,
    key: &[u8],
) -> Vec<&'a Offer<I>> {
    let mut ranked = ranked_offers(board, job, key);
    match job {
        Job::Archive | Job::Index => ranked.truncate(holders(board.copies(job), key)),
        Job::Dispatch => ranked.truncate(DISPATCHERS),
        Job::Contact => ranked.truncate(CONTACTS),
        Job::Fetch => {}
    }
    ranked
}

pub fn full_order<'a, I: AsRef<[u8]> + PartialEq>(
    board: &'a Board<I>,
    job: Job,
    key: &[u8],
) -> Vec<&'a Offer<I>> {
    let mut ranked = ranked_offers(board, job, key);
    if job == Job::Contact {
        ranked.truncate(CONTACTS);
    }
    ranked
}

pub fn active_order<'a, I: AsRef<[u8]> + PartialEq>(
    board: &'a Board<I>,
    job: Job,
    key: &[u8],
    own: Option<&I>,
) -> Vec<&'a Offer<I>> {
    let limit = match job {
        Job::Archive | Job::Index => holders(board.copies(job), key),
        Job::Dispatch => DISPATCHERS,
        Job::Contact => CONTACTS,
        Job::Fetch => usize::MAX,
    };
    let ranked = ranked_offers(board, job, key);
    let mut order: Vec<_> = ranked
        .iter()
        .copied()
        .filter(|offer| !offer.no_answer || own == Some(&offer.id))
        .collect();
    if order.is_empty() {
        order = ranked;
    }
    order.truncate(limit);
    order
}

pub fn contacts<I: AsRef<[u8]> + Clone + PartialEq>(
    board: &Board<I>,
    invitation: &[u8],
    inviter: &I,
) -> Vec<I> {
    let others = board.iter().filter(|offer| offer.id != *inviter);
    let board = Board::from(others.cloned().collect::<Vec<_>>());
    let order = job_order(&board, Job::Contact, invitation);
    order.into_iter().map(|offer| offer.id.clone()).collect()
}

pub fn root_archivers<'a, I: AsRef<[u8]> + PartialEq>(
    board: &'a Board<I>,
    site: &[u8],
) -> [TryNow<'a, I>; 2] {
    let mut current = ranked_offers(board, Job::Archive, site);
    let purpose = if current.iter().any(|p| !p.no_answer) {
        Purpose::Handover
    } else {
        Purpose::Read
    };
    let copies = holders(board.copies(Job::Archive), site);
    current.truncate(2 * copies);
    let displaced = current.split_off(current.len().min(copies));
    [current, displaced].map(|group| try_now(group, purpose))
}

pub fn index_sources<'a, I: AsRef<[u8]> + PartialEq>(
    board: &'a Board<I>,
    key: &[u8],
    own: &I,
) -> Vec<&'a Offer<I>> {
    let planned_indexes = job_order(board, Job::Index, key);
    let (indexes, archives) = if planned_indexes.iter().any(|p| p.id == *own) {
        (planned_indexes, job_order(board, Job::Archive, key))
    } else {
        let active_indexes = active_order(board, Job::Index, key, Some(own));
        if !active_indexes.iter().any(|p| p.id == *own) {
            return Vec::new();
        }
        (active_indexes, active_order(board, Job::Archive, key, None))
    };
    let Some(rank) = indexes.iter().position(|p| p.id == *own) else {
        return Vec::new();
    };
    let earlier = &indexes[..rank];
    let later = indexes[rank + 1..].iter().copied();
    let later = later.filter(|p| !archives.contains(p)).collect::<Vec<_>>();
    let sources = earlier
        .iter()
        .rev()
        .copied()
        .chain(
            archives
                .into_iter()
                .filter(|p| p.id != *own && !earlier.contains(p)),
        )
        .chain(later)
        .collect();
    ready_first(ask_first(sources), |p| {
        if earlier.contains(&p) {
            Job::Index
        } else {
            Job::Archive
        }
    })
}

pub fn repair_order<'a, I: PartialEq>(
    holders: Vec<&'a Offer<I>>,
    own: &I,
) -> [Vec<&'a Offer<I>>; 2] {
    let rank = holders
        .iter()
        .position(|p| p.id == *own)
        .unwrap_or(holders.len());
    let (earlier, rest) = holders.split_at(rank);
    [
        ask_first(rest.iter().skip(1).copied().collect()),
        ask_first(earlier.to_vec()),
    ]
}

pub fn dispatch_order<'a, I: PartialEq>(
    mut order: Vec<&'a Offer<I>>,
    own: &I,
) -> Vec<&'a Offer<I>> {
    order.sort_by_key(|offer| offer.id != *own && offer.no_answer);
    ready_first(order, |_| Job::Dispatch)
}

pub fn earlier_dispatchers<'a, I: PartialEq>(order: Vec<&'a Offer<I>>, own: &I) -> TryNow<'a, I> {
    let earlier = order
        .into_iter()
        .take_while(|offer| offer.id != *own)
        .collect();
    try_now(earlier, Purpose::Handover)
}

fn ready_first<I>(mut order: Vec<&Offer<I>>, job: impl Fn(&Offer<I>) -> Job) -> Vec<&Offer<I>> {
    order.sort_by_key(|p| p.not_ready.contains(&job(p)));
    order
}

fn for_work<I>(order: Vec<&Offer<I>>, job: Job) -> Vec<&Offer<I>> {
    ready_first(ask_first(order), |_| job)
}

pub fn fetchers<'a, I: AsRef<[u8]> + PartialEq>(board: &'a Board<I>, page: &[u8]) -> TryNow<'a, I> {
    let mut order = job_order(board, Job::Fetch, page);
    order.sort_by_key(|offer| (offer.not_ready.contains(&Job::Fetch), offer.data_centre));
    try_now(order, Purpose::Read)
}

pub fn ask_first<I>(mut order: Vec<&Offer<I>>) -> Vec<&Offer<I>> {
    order.sort_by_key(|offer| offer.no_answer);
    order
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Read,
    Handover,
}

pub struct TryNow<'a, I> {
    pub ask: Vec<&'a Offer<I>>,
    pub unanswered: Vec<&'a Offer<I>>,
}

pub fn try_now<I>(order: Vec<&Offer<I>>, purpose: Purpose) -> TryNow<'_, I> {
    let (mut ask, mut unanswered): (Vec<_>, Vec<_>) =
        order.into_iter().partition(|offer| !offer.no_answer);
    if ask.is_empty() && purpose == Purpose::Read {
        std::mem::swap(&mut ask, &mut unanswered);
    }
    TryNow { ask, unanswered }
}

fn second_from_another_fleet<I: PartialEq>(order: &mut [&Offer<I>], job: Job) {
    let Some(first) = order.first() else {
        return;
    };
    let other = order
        .iter()
        .position(|offer| offer.fleet != first.fleet && offer.weight(job) > 0);
    if let Some(place) = other {
        order[1..=place].rotate_right(1);
    }
}

fn for_question<I>(board: &Board<I>, job: Job, peers: &mut Vec<&Offer<I>>) {
    if board
        .iter()
        .any(|p| p.holds(job) == Some(true) && p.takes(job) && p.weight(job) > 0)
    {
        peers.retain(|p| {
            p.holds(job) != Some(false) || job == Job::Index && (p.displaced || p.no_answer)
        });
    }
}

pub fn read_order<'a, I: AsRef<[u8]> + PartialEq>(
    board: &'a Board<I>,
    job: Job,
    key: &[u8],
) -> Vec<&'a Offer<I>> {
    let mut holders = full_order(board, job, key);
    for_question(board, job, &mut holders);
    for_work(holders, job)
}

pub fn displaced<'a, I: AsRef<[u8]> + PartialEq>(
    board: &'a Board<I>,
    job: Job,
    key: &[u8],
) -> Vec<&'a Offer<I>> {
    let mut order = ranked_offers(board, job, key);
    order.retain(|p| p.displaced);
    ask_first(order)
}

pub fn candidates<I>(board: &Board<I>, job: Job) -> impl Iterator<Item = (&Offer<I>, Weight)> {
    board.weighed(job).filter(|&(_, (_, weight))| weight > 0)
}

pub fn peers_for_everything<I: Ord>(board: &Board<I>, job: Job) -> Vec<&Offer<I>> {
    let mut peers = candidates(board, job).map(|(offer, _)| offer).collect();
    for_question(board, job, &mut peers);
    peers.sort_unstable_by_key(|peer| &peer.id);
    peers
}

pub struct Indexer {
    pub id: String,
    pub weight: Weight,
    pub taking_part: bool,
    pub not_ready: bool,
}

fn ranked_indexers<'a>(indexers: &'a [Indexer], key: &[u8]) -> Vec<&'a Indexer> {
    let peers = indexers.iter();
    rank(
        peers.map(|p| (p, p.id.as_bytes(), p.weight)),
        &Job::Index.key(key),
    )
}

pub fn answering_indexer<'a>(
    indexers: &'a [Indexer],
    copies: usize,
    key: &[u8],
) -> Option<&'a str> {
    ranked_indexers(indexers, key)
        .into_iter()
        .take(holders(copies, key))
        .filter(|p| p.taking_part)
        .min_by_key(|p| p.not_ready)
        .map(|p| p.id.as_str())
}

pub fn first_with_tables<'a>(
    indexers: &'a [Indexer],
    key: &[u8],
    has_tables: impl Fn(&str) -> bool,
) -> Option<&'a str> {
    ranked_indexers(indexers, key)
        .into_iter()
        .find(|p| p.taking_part && has_tables(&p.id))
        .map(|p| p.id.as_str())
}

fn rank<'a, T>(peers: impl Iterator<Item = (T, &'a [u8], Weight)>, key: &[u8]) -> Vec<T> {
    let mut draws: Vec<_> = peers
        .map(|(peer, id, (turn, weight))| (turn, Draw::new(key, id, weight), id, peer))
        .collect();
    draws.sort_by(|(turn, left, left_id, _), (other, right, right_id, _)| {
        other
            .cmp(turn)
            .then_with(|| left.order(right))
            .then_with(|| left_id.cmp(right_id))
    });
    draws.into_iter().map(|(.., peer)| peer).collect()
}

pub fn choose<I: Clone>(
    ranking: &[I],
    enough: impl Fn(&[I]) -> bool,
    fits: impl Fn(&I) -> bool,
) -> Vec<I> {
    let mut taken = Vec::new();
    for id in ranking {
        if enough(&taken) {
            break;
        }
        if fits(id) {
            taken.push(id.clone());
        }
    }
    taken
}

struct Draw {
    hash: u64,
    distance: u64,
    weight: u64,
}

impl Draw {
    fn new(key: &[u8], id: &[u8], weight: u64) -> Self {
        let hash = hash(key, id);
        Self {
            hash,
            distance: distance(hash),
            weight,
        }
    }

    fn order(&self, other: &Self) -> Ordering {
        let by_weight = match (self.weight, other.weight) {
            (0, 0) => Ordering::Equal,
            (0, _) => Ordering::Greater,
            (_, 0) => Ordering::Less,
            (mine, theirs) => {
                let left = u128::from(self.distance) * u128::from(theirs);
                let right = u128::from(other.distance) * u128::from(mine);
                left.cmp(&right)
            }
        };
        by_weight.then_with(|| other.hash.cmp(&self.hash))
    }
}

fn hash(key: &[u8], id: &[u8]) -> u64 {
    let mut hasher = blake3::Hasher::new_derive_key("open-web-corpus ranking draw");
    hasher.update(&(key.len() as u64).to_le_bytes());
    hasher.update(key);
    hasher.update(id);
    let mut first = [0; 8];
    first.copy_from_slice(&hasher.finalize().as_bytes()[..8]);
    u64::from_le_bytes(first)
}

fn distance(hash: u64) -> u64 {
    (64 << FRACTION_BITS) - log2(u128::from(hash) + 1)
}

fn log2(value: u128) -> u64 {
    let whole = 127 - value.leading_zeros();
    let mut mantissa = ((value << (127 - whole)) >> 64) as u64;
    let mut fraction = 0;
    for _ in 0..FRACTION_BITS {
        let square = (u128::from(mantissa) * u128::from(mantissa)) >> 63;
        fraction <<= 1;
        if square >> 64 == 0 {
            mantissa = square as u64;
        } else {
            mantissa = (square >> 1) as u64;
            fraction |= 1;
        }
    }
    (u64::from(whole) << FRACTION_BITS) | fraction
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(offers: &[Offer<&'static str>]) -> &'static Board<&'static str> {
        Box::leak(Box::new(offers.to_vec().into()))
    }

    #[derive(Clone)]
    struct Peer {
        id: &'static str,
        weight: u64,
    }

    fn ranking(board: &[Peer], key: &[u8]) -> Vec<&'static str> {
        let peers = board.iter();
        rank(
            peers.map(|p| (p.id, p.id.as_bytes(), (REST, p.weight))),
            key,
        )
    }

    #[test]
    fn segment_keys_have_one_spelling() {
        for segment in [0, 1, 3, u32::MAX] {
            let key = segment_key("example.com", segment);
            assert_eq!(root_site(&key), "example.com");
            assert_eq!(split_segment_key(&key), Some(("example.com", segment)));
        }
        assert_eq!(segment_key("example.com", 0), "example.com");
        assert_eq!(segment_key("example.com", 3), "example.com/3");
        for key in [
            "",
            "/1",
            "a/",
            "a/0",
            "a/01",
            "a/+1",
            "a/-1",
            "a/b",
            "a/1/2",
            "a/4294967296",
        ] {
            assert_eq!(split_segment_key(key), None, "{key}");
        }
    }

    const JOBS: [Job; 4] = [Job::Archive, Job::Index, Job::Dispatch, Job::Fetch];

    fn offer(id: &'static str, disk_gib: u64, cores: u64, ram_gib: u64) -> Offer<&'static str> {
        Offer {
            id,
            fleet: "fleet",
            storage: disk_gib * GIB,
            cpu_millicores: cores * 1000,
            memory_bytes: ram_gib * GIB,
            renders_pages: true,
            reliability_step: None,
            total_step: Some(250),
            holds_archive: None,
            holds_index: None,
            not_ready: Vec::new(),
            no_answer: false,
            data_centre: false,
            displaced: false,
            connection: None,
            slow_disk: false,
        }
    }

    #[test]
    fn when_a_holder_leaves_the_new_third_holders_can_still_answer_for_their_old_segments() {
        let peers = ["a", "b", "c", "d"].map(|id| offer(id, 64, 1, 2));
        let staying = peers[..3]
            .iter()
            .map(|p| Indexer {
                id: p.id.into(),
                weight: (REST, p.weight(Job::Index)),
                taking_part: true,
                not_ready: true,
            })
            .collect::<Vec<_>>();
        let mut third = std::collections::BTreeSet::new();
        for site in keys(100) {
            let key = site.as_bytes();
            let old = job_order(on(&peers), Job::Index, key);
            let new = job_order(on(&peers[..3]), Job::Index, key);
            if !old.contains(&new[2]) {
                third.insert(new[2].id);
            }
            let answer = answering_indexer(&staying, 3 * 256, key).unwrap();
            assert_eq!(answer, new[0].id);
            assert!(old.iter().any(|p| p.id == answer));
        }
        assert_eq!(third.len(), 3);
    }

    #[test]
    fn a_ready_fourth_indexer_never_replaces_a_holder_for_a_question() {
        let mut board = ["a", "b", "c", "d"].map(|id| offer(id, 64, 1, 2));
        let key = b"example.com";
        let order = ranking_for(on(&board), Job::Index, key);
        board.sort_by_key(|p| order.iter().position(|id| id == &p.id).unwrap());
        let mut indexers = board.map(|p| Indexer {
            id: p.id.to_owned(),
            weight: (REST, p.weight(Job::Index)),
            taking_part: true,
            not_ready: p.id != order[3],
        });
        for id in &order[..3] {
            assert_eq!(answering_indexer(&indexers, 3 * 256, key), Some(*id));
            indexers
                .iter_mut()
                .find(|p| p.id == *id)
                .unwrap()
                .taking_part = false;
        }
        assert_eq!(answering_indexer(&indexers, 3 * 256, key), None);
    }

    #[test]
    fn a_peer_with_segments_for_others_is_asked_but_keeps_nothing_more() {
        let mut board = ["a", "b", "c", "d", "e"].map(|id| offer(id, 64, 1, 2));
        let key = b"example.com";
        let order = ranking_for(on(&board), Job::Index, key);
        let indexers = board.clone().map(|p| Indexer {
            id: p.id.to_owned(),
            weight: (REST, p.weight(Job::Index)),
            taking_part: p.id != order[3],
            not_ready: false,
        });
        for peer in &mut board {
            peer.holds_index = Some(peer.id == order[0]);
            peer.displaced = [order[1], order[4], order[3]].contains(&peer.id);
            peer.no_answer = peer.id == order[1];
        }
        let ids = |peers: Vec<&Offer<&'static str>>| peers.iter().map(|p| p.id).collect::<Vec<_>>();
        let others = ids(displaced(on(&board), Job::Index, key));
        assert_eq!(others, [order[3], order[4], order[1]]);
        assert_eq!(peers_for_everything(on(&board), Job::Index).len(), 4);
        assert_eq!(ids(job_order(on(&board), Job::Index, key)), order[..3]);
        let first = |has: &[&str]| first_with_tables(&indexers, key, |id| has.contains(&id));
        assert_eq!(first(&others), Some(order[1]));
        assert_eq!(first(&others[..2]), Some(order[4]));
        assert_eq!(first(&[]), None);
    }

    #[test]
    fn readiness_changes_work_only_for_the_named_job() {
        let key = b"example.com";
        for job in JOBS {
            let mut board = ["a", "b", "c"].map(|id| offer(id, 64, 1, 2));
            let ids = |order: Vec<&Offer<&'static str>>| {
                order.into_iter().map(|p| p.id).collect::<Vec<_>>()
            };
            let order = ids(job_order(on(&board), job, key));
            for peer in &mut board {
                if peer.id == order[0] {
                    peer.not_ready.push(job);
                }
                peer.no_answer = peer.id == order[1];
            }
            let holders = job_order(on(&board), job, key);
            assert_eq!(ids(holders.clone()), order);
            assert_eq!(
                ids(for_work(holders.clone(), job)),
                [order[2], order[1], order[0]]
            );
            for other in JOBS.into_iter().filter(|&other| other != job) {
                assert_eq!(for_work(holders.clone(), other), ask_first(holders.clone()));
            }
            if job == Job::Dispatch {
                assert_eq!(
                    ids(dispatch_order(holders, &order[1])),
                    [order[1], order[2], order[0]]
                );
            } else if job != Job::Fetch {
                assert_eq!(
                    ids(read_order(on(&board), job, key)),
                    [order[2], order[1], order[0]]
                );
            }
        }
    }

    #[test]
    fn a_no_answer_note_changes_who_is_asked_but_moves_no_copy() {
        let mut board = ["a", "b", "c", "d"].map(|id| offer(id, 64, 1, 2));
        board[2].fleet = "other";
        for job in JOBS {
            let key = b"example.com";
            let order = ranking_for(on(&board), job, key);
            let count = if job == Job::Fetch { 4 } else { 3 };
            for offer in &mut board {
                offer.no_answer = offer.id == order[0];
            }
            assert_eq!(ranking_for(on(&board), job, key), order);
            let holders = job_order(on(&board), job, key);
            let ids = |peers: Vec<&Offer<&'static str>>| {
                peers.into_iter().map(|p| p.id).collect::<Vec<_>>()
            };
            let mut expected = order[..count].to_vec();
            expected.rotate_left(1);
            assert_eq!(ids(ask_first(holders.clone())), expected);
            let now = try_now(holders, Purpose::Read);
            assert_eq!(ids(now.ask), order[1..count]);
            assert_eq!(ids(now.unanswered), order[..1]);
        }
        for offer in &mut board {
            offer.no_answer = true;
        }
        let all = ranked_offers(on(&board), Job::Archive, b"site");
        let read = try_now(all.clone(), Purpose::Read);
        assert_eq!(read.ask, all);
        assert!(read.unanswered.is_empty());
        let handover = try_now(all.clone(), Purpose::Handover);
        assert!(handover.ask.is_empty());
        assert_eq!(handover.unanswered, all);
    }

    #[test]
    fn notes_change_repair_and_catch_up_within_the_chosen_holders() {
        let mut board = ["a", "b", "c", "d", "e", "f", "g"].map(|id| offer(id, 64, 1, 2));
        let key = b"example.com";
        let archives = ranking_for(on(&board), Job::Archive, key);
        let indexes = ranking_for(on(&board), Job::Index, key);
        let ids =
            |peers: Vec<&Offer<&'static str>>| peers.into_iter().map(|p| p.id).collect::<Vec<_>>();
        for peer in &mut board {
            peer.no_answer = peer.id == archives[0] || peer.id == archives[3];
        }
        let [current, displaced] = root_archivers(on(&board), key);
        assert_eq!(ids(current.ask), archives[1..3]);
        assert_eq!(ids(current.unanswered), archives[..1]);
        assert_eq!(ids(displaced.ask), archives[4..6]);
        assert_eq!(ids(displaced.unanswered), archives[3..4]);
        for peer in &mut board {
            peer.no_answer = peer.id == indexes[1];
        }
        let sources = ids(index_sources(on(&board), key, &indexes[2]));
        let mut expected = vec![indexes[0]];
        expected.extend(archives[..3].iter().filter(|id| !indexes[..3].contains(id)));
        expected.push(indexes[1]);
        assert_eq!(sources, expected);
        let stand_in = ids(index_sources(on(&board), key, &indexes[3]));
        assert!(stand_in.contains(&indexes[0]));
        assert!(stand_in.contains(&indexes[2]));
        assert!(index_sources(on(&board), key, &indexes[4]).is_empty());
        let dispatchers = ranking_for(on(&board), Job::Dispatch, key);
        for peer in &mut board {
            peer.no_answer = peer.id == dispatchers[1];
        }
        let ranks = job_order(on(&board), Job::Dispatch, key);
        let [later, earlier] = repair_order(ranks, &dispatchers[0]);
        assert!(earlier.is_empty());
        assert_eq!(ids(later), [dispatchers[2], dispatchers[1]]);
    }

    #[test]
    fn fetch_names_who_to_try_now_by_readiness_then_data_centre_then_the_draw() {
        type Facts = (&'static str, bool, bool, bool);
        type Groups = &'static [&'static [&'static str]];
        let ids =
            |peers: Vec<&Offer<&'static str>>| peers.into_iter().map(|p| p.id).collect::<Vec<_>>();
        let before = ["a", "b", "c", "d"].map(|id| offer(id, 64, 1, 2));
        let with = |facts: [Facts; 4]| {
            facts.map(|(id, no_answer, not_ready, data_centre)| Offer {
                no_answer,
                not_ready: if not_ready { vec![Job::Fetch] } else { vec![] },
                data_centre,
                ..offer(id, 64, 1, 2)
            })
        };
        let (yes, no) = (true, false);
        let cases: [(&str, [Facts; 4], Groups, Groups); 7] = [
            (
                "all on",
                [
                    ("a", no, no, no),
                    ("b", no, no, no),
                    ("c", no, no, yes),
                    ("d", no, no, yes),
                ],
                &[&["a", "b"], &["c", "d"]],
                &[],
            ),
            (
                "one off",
                [
                    ("a", yes, no, no),
                    ("b", no, no, no),
                    ("c", no, no, yes),
                    ("d", no, no, yes),
                ],
                &[&["b"], &["c", "d"]],
                &[&["a"]],
            ),
            (
                "one not ready",
                [
                    ("a", no, yes, no),
                    ("b", no, no, no),
                    ("c", no, no, yes),
                    ("d", no, no, yes),
                ],
                &[&["b"], &["c", "d"], &["a"]],
                &[],
            ),
            (
                "one off and one not ready",
                [
                    ("a", yes, no, no),
                    ("b", no, yes, no),
                    ("c", no, no, yes),
                    ("d", no, yes, yes),
                ],
                &[&["c"], &["b"], &["d"]],
                &[&["a"]],
            ),
            (
                "the whole first group off",
                [
                    ("a", yes, no, no),
                    ("b", yes, no, no),
                    ("c", no, no, yes),
                    ("d", no, no, yes),
                ],
                &[&["c", "d"]],
                &[&["a", "b"]],
            ),
            (
                "everyone noted",
                [
                    ("a", yes, no, no),
                    ("b", yes, yes, no),
                    ("c", yes, no, yes),
                    ("d", yes, no, yes),
                ],
                &[&["a"], &["c", "d"], &["b"]],
                &[],
            ),
            (
                "all in a data centre",
                [
                    ("a", no, no, yes),
                    ("b", no, no, yes),
                    ("c", no, no, yes),
                    ("d", no, no, yes),
                ],
                &[&["a", "b", "c", "d"]],
                &[],
            ),
        ];
        for page in keys(50) {
            let key = page.as_bytes();
            let draw = ids(job_order(on(&before), Job::Fetch, key));
            for (name, facts, ask, unanswered) in &cases {
                let board = with(*facts);
                let expected = |groups: Groups| {
                    let mut order = Vec::new();
                    for group in groups {
                        order.extend(draw.iter().copied().filter(|id| group.contains(id)));
                    }
                    order
                };
                let now = fetchers(on(&board), key);
                assert_eq!(ids(now.ask), expected(ask), "{name}");
                assert_eq!(ids(now.unanswered), expected(unanswered), "{name}");
            }
            let alone = with([("a", yes, yes, yes); 4]);
            assert_eq!(ids(fetchers(on(&alone[..1]), key).ask), ["a"]);
        }
    }

    #[test]
    fn a_data_centre_changes_no_order_but_fetch() {
        let ids =
            |peers: Vec<&Offer<&'static str>>| peers.into_iter().map(|p| p.id).collect::<Vec<_>>();
        let mut before = ["a", "b", "c", "d"].map(|id| offer(id, 64, 1, 2));
        before[0].no_answer = true;
        before[1].not_ready.extend(JOBS);
        let mut after = before.clone();
        after[1].data_centre = true;
        after[2].data_centre = true;
        for site in keys(50) {
            let key = site.as_bytes();
            let orders = |board: &[Offer<&'static str>]| {
                [Job::Archive, Job::Index, Job::Dispatch].map(|job| {
                    let order = job_order(on(board), job, key);
                    let own: &str = order[0].id;
                    (
                        ids(order.clone()),
                        ids(read_order(on(board), job, key)),
                        ids(dispatch_order(order, &own)),
                        ids(index_sources(on(board), key, &own)),
                    )
                })
            };
            assert_eq!(orders(&before), orders(&after));
        }
    }

    #[test]
    fn an_indexer_tries_a_ready_archiver_first_for_its_inputs() {
        let mut board = ["a", "b", "c", "d"].map(|id| offer(id, 64, 1, 2));
        let key = b"example.com";
        let own = job_order(on(&board), Job::Index, key)[0].id;
        let sources = |board: &[Offer<&'static str>]| {
            index_sources(on(board), key, &own)
                .into_iter()
                .map(|p| p.id)
                .collect::<Vec<_>>()
        };
        let mut expected = sources(&board);
        board
            .iter_mut()
            .find(|p| p.id == expected[0])
            .unwrap()
            .not_ready
            .push(Job::Archive);
        expected.rotate_left(1);
        assert_eq!(sources(&board), expected);
    }

    #[test]
    fn questions_use_the_data_reported_for_the_job_and_keep_unknown_peers() {
        let mut board = ["a", "b", "c", "d"].map(|id| offer(id, 64, 1, 2));
        let ids =
            |peers: Vec<&Offer<&'static str>>| peers.into_iter().map(|p| p.id).collect::<Vec<_>>();
        for peer in &mut board[..3] {
            peer.holds_archive = Some(false);
            peer.holds_index = Some(false);
        }
        for job in JOBS {
            assert_eq!(
                ids(peers_for_everything(on(&board), job)),
                ["a", "b", "c", "d"]
            );
            assert_eq!(ids(peers_for_everything(on(&board[..1]), job)), ["a"]);
        }
        board[0].holds_index = Some(true);
        board[1].holds_archive = Some(true);
        board[0].no_answer = true;
        assert_eq!(
            ids(peers_for_everything(on(&board), Job::Archive)),
            ["b", "d"]
        );
        assert_eq!(
            ids(peers_for_everything(on(&board), Job::Index)),
            ["a", "d"]
        );
        let now = try_now(peers_for_everything(on(&board), Job::Index), Purpose::Read);
        assert_eq!(ids(now.ask), ["d"]);
        assert_eq!(ids(now.unanswered), ["a"]);
        for job in [Job::Dispatch, Job::Fetch] {
            assert_eq!(
                ids(peers_for_everything(on(&board), job)),
                ["a", "b", "c", "d"]
            );
        }
    }

    #[test]
    fn reading_a_segment_only_asks_its_holders_with_the_right_data() {
        let mut board = ["a", "b", "c", "d"].map(|id| offer(id, 64, 1, 2));
        let key = b"example.com";
        for job in [Job::Archive, Job::Index] {
            let order = ranking_for(on(&board), job, key);
            for peer in &mut board {
                let holds = Some(peer.id != order[0]);
                peer.holds_archive = if job == Job::Archive {
                    holds
                } else {
                    Some(true)
                };
                peer.holds_index = if job == Job::Index { holds } else { Some(true) };
                peer.no_answer = peer.id == order[1];
            }
            let read: Vec<_> = read_order(on(&board), job, key)
                .into_iter()
                .map(|p| p.id)
                .collect();
            assert_eq!(read, [order[2], order[3], order[1]]);
            let all = try_now(job_order(on(&board), job, key), Purpose::Read);
            assert_eq!(all.ask[0].id, order[0]);
            assert_eq!(all.unanswered[0].id, order[1]);
        }
    }

    #[test]
    fn full_and_active_orders_fall_back_past_silent_holders_without_changing_copy_limits() {
        let mut board = ["a", "b", "c", "d", "e", "f"].map(|id| offer(id, 64, 1, 2));
        let key = b"example.com";
        let ids =
            |peers: Vec<&Offer<&'static str>>| peers.into_iter().map(|p| p.id).collect::<Vec<_>>();
        for job in [Job::Archive, Job::Index, Job::Dispatch] {
            let full = ranking_for(on(&board), job, key);
            assert_eq!(ids(full_order(on(&board), job, key)), full);
            assert_eq!(ids(job_order(on(&board), job, key)), full[..3]);
            assert_eq!(ids(active_order(on(&board), job, key, None)), full[..3]);
            for peer in &mut board {
                peer.no_answer = full[..3].contains(&peer.id);
            }
            assert_eq!(ids(job_order(on(&board), job, key)), full[..3]);
            assert_eq!(ids(active_order(on(&board), job, key, None)), full[3..6]);
            for peer in &mut board {
                peer.no_answer = peer.id != full[4];
            }
            assert_eq!(ids(active_order(on(&board), job, key, None)), [full[4]]);
            assert_eq!(
                ids(active_order(on(&board), job, key, Some(&full[3]))),
                [full[3], full[4]]
            );
            for peer in &mut board {
                peer.no_answer = false;
            }
        }
        let indexes = ranking_for(on(&board), Job::Index, key);
        let archives = ranking_for(on(&board), Job::Archive, key);
        for peer in &mut board {
            peer.no_answer = indexes[..3].contains(&peer.id);
        }
        let stand_in_sources = ids(index_sources(on(&board), key, &indexes[3]));
        let active_archives = ids(active_order(
            on(&board),
            Job::Archive,
            key,
            Some(&indexes[3]),
        ));
        assert!(
            active_archives
                .iter()
                .filter(|id| *id != &indexes[3])
                .all(|id| stand_in_sources.contains(id))
        );
        assert_eq!(ids(full_order(on(&board), Job::Contact, key)).len(), 3);
        assert_eq!(archives.len(), 6);
    }

    #[test]
    fn holding_data_never_changes_placement_handover_repair_or_segment_counts() {
        let before = ["a", "b", "c", "d", "e", "f"].map(|id| offer(id, 64, 1, 2));
        let mut after = before.clone();
        for peer in &mut after {
            peer.holds_archive = Some(peer.id == "a");
            peer.holds_index = Some(peer.id == "b");
            peer.not_ready.extend(JOBS);
            peer.data_centre = peer.id < "d";
        }
        let ids =
            |peers: Vec<&Offer<&'static str>>| peers.into_iter().map(|p| p.id).collect::<Vec<_>>();
        for site in keys(20) {
            let key = site.as_bytes();
            let orders = |board: &[Offer<&'static str>]| {
                let jobs = JOBS.map(|job| {
                    let holders = job_order(on(board), job, key);
                    let handover = try_now(holders.clone(), Purpose::Handover);
                    let repair = repair_order(holders.clone(), &"a");
                    (
                        ranking_for(on(board), job, key),
                        ids(holders),
                        ids(handover.ask),
                        repair.map(ids),
                    )
                });
                let roots = root_archivers(on(board), key).map(|now| ids(now.ask));
                let sources = board
                    .iter()
                    .map(|p| ids(index_sources(on(board), key, &p.id)))
                    .collect::<Vec<_>>();
                (jobs, roots, sources)
            };
            assert_eq!(orders(&before), orders(&after));
        }
    }

    #[test]
    fn disk_beyond_the_table_speed_counts_for_the_archive() {
        let disk = offer("disk", 8192, 1, 8);
        let laptop = offer("laptop", 128, 16, 32);
        let server = offer("server", 4096, 32, 64);
        let weights = |peer: &Offer<_>| JOBS.map(|job| peer.weight(job) / LINK[1]);
        assert_eq!(weights(&disk), [8064 * GIB, 128 * GIB, 1000, 1000]);
        let fifth = 128 * GIB / 5;
        assert_eq!(weights(&laptop), [fifth, 128 * GIB - fifth, 16000, 16000]);
        assert_eq!(weights(&server), [3584 * GIB, 512 * GIB, 32000, 32000]);
        let limited = offer("limited", 1024, 32, 1);
        assert_eq!(weights(&limited), [960 * GIB, 64 * GIB, 500, 500]);
    }

    #[test]
    fn dispatch_counts_twice_at_the_highest_step_and_fetch_ignores_it() {
        let mut peer = offer("a", 64, 4, 8);
        for (step, dispatch) in [(0, 4000), (1, 4000), (2, 4000), (3, 8000)] {
            peer.reliability_step = Some(step);
            assert_eq!(peer.weight(Job::Dispatch) / LINK[1], dispatch);
            assert_eq!(peer.weight(Job::Fetch) / LINK[1], 4000);
        }
    }

    #[test]
    fn a_direct_connection_weighs_a_quarter_more_than_a_relayed_one_in_every_ranking() {
        let mut peer = offer("a", 64, 1, 2);
        for job in JOBS {
            let weight = |peer: &Offer<_>| peer.weight(job);
            peer.connection = Some(0);
            let one = weight(&peer) / 16;
            assert_eq!(weight(&peer), 16 * one);
            for (connection, link) in [(None, 18), (Some(1), 18), (Some(2), 20), (Some(3), 18)] {
                peer.connection = connection;
                assert_eq!(weight(&peer), link * one, "{job:?} {connection:?}");
            }
        }
    }

    #[test]
    fn a_direct_peer_gets_more_dispatch_and_fetch_and_a_relayed_one_still_some() {
        let mut board = ["a", "b", "c", "d"].map(|id| offer(id, 64, 4, 8));
        board[0].connection = Some(2);
        board[1].connection = Some(0);
        for job in [Job::Dispatch, Job::Fetch] {
            let mut first = [0; 2];
            for key in keys(4000) {
                let order = ranking_for(on(&board), job, key.as_bytes());
                first[0] += usize::from(order[0] == "a");
                first[1] += usize::from(order[0] == "b");
            }
            assert!((1030..1190).contains(&first[0]), "{job:?} {first:?}");
            assert!((810..970).contains(&first[1]), "{job:?} {first:?}");
        }
        board[0].data_centre = true;
        for key in keys(50) {
            let order = fetchers(on(&board), key.as_bytes()).ask;
            assert_eq!(order[3].id, "a");
        }
    }

    #[test]
    fn the_smallest_offer_can_do_every_job_alone() {
        let board = [Offer {
            id: "alone",
            fleet: "fleet",
            storage: 1,
            cpu_millicores: 1,
            memory_bytes: 1,
            renders_pages: true,
            reliability_step: None,
            total_step: None,
            holds_archive: None,
            holds_index: None,
            not_ready: Vec::new(),
            no_answer: false,
            data_centre: false,
            displaced: false,
            connection: None,
            slow_disk: false,
        }];
        let empty = offer("empty", 0, 0, 0);
        for job in JOBS {
            assert_eq!(board[0].weight(job), LINK[1]);
            assert_eq!(ranking_for(on(&board), job, b"example.com"), ["alone"]);
            assert_eq!(empty.weight(job), 0);
        }
    }

    #[test]
    fn a_peer_that_cannot_render_pages_keeps_data_but_never_dispatches_or_fetches() {
        let board = [
            offer("renders", 64, 4, 8),
            Offer {
                renders_pages: false,
                ..offer("cannot", 4096, 64, 256)
            },
        ];
        for site in ["example.com", "example.org", "example.net"] {
            for job in [Job::Dispatch, Job::Fetch] {
                assert_eq!(ranking_for(on(&board), job, site.as_bytes()), ["renders"]);
            }
            for job in [Job::Archive, Job::Index] {
                assert!(ranking_for(on(&board), job, site.as_bytes()).contains(&"cannot"));
            }
        }
        let fetchers = peers_for_everything(on(&board), Job::Fetch);
        assert!(fetchers.iter().all(|peer| peer.id == "renders"));
    }

    #[test]
    fn unrestricted_questions_only_include_positive_offers_for_that_job() {
        let board = [
            offer("disk", 1, 0, 4),
            offer("cpu", 1, 2, 4),
            offer("no-ram", 1, 2, 0),
            offer("leaving", 0, 2, 4),
        ];
        let ids = |job| {
            peers_for_everything(on(&board), job)
                .into_iter()
                .map(|peer| peer.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(Job::Archive), ["cpu", "disk", "no-ram"]);
        assert_eq!(ids(Job::Index), ["cpu"]);
        assert_eq!(ids(Job::Dispatch), ["cpu"]);
        assert_eq!(ids(Job::Fetch), ["cpu"]);
    }

    #[test]
    fn each_job_has_its_own_draw_independent_of_board_order() {
        let mut board = ["a", "b", "c", "d", "e", "f", "g", "h"].map(|id| offer(id, 128, 1, 2));
        let ranks =
            |board: &[Offer<_>]| JOBS.map(|job| ranking_for(on(board), job, b"example.com"));
        let before = ranks(&board);
        for (i, order) in before.iter().enumerate() {
            assert!(!before[..i].contains(order));
        }
        board.rotate_left(3);
        board.reverse();
        assert_eq!(ranks(&board), before);
    }

    #[test]
    fn the_second_copy_goes_to_another_fleet_and_the_rest_keep_their_order() {
        let mut one_fleet = ["a", "b", "c", "d", "e"].map(|id| offer(id, 128, 1, 2));
        one_fleet[4].storage = GIB;
        let mut fleets = one_fleet.clone();
        fleets[3].fleet = "other";
        fleets[4].fleet = "third";
        let mut moved = 0;
        for key in keys(500) {
            for job in JOBS {
                let before = ranking_for(on(&one_fleet), job, key.as_bytes());
                let after = ranking_for(on(&fleets), job, key.as_bytes());
                if matches!(job, Job::Index | Job::Fetch) {
                    assert_eq!(after, before);
                    continue;
                }
                let fleet = |id: &str| fleets.iter().find(|offer| offer.id == id).unwrap().fleet;
                let promoted = *before
                    .iter()
                    .find(|id| fleet(id) != fleet(before[0]))
                    .unwrap();
                let mut expected = before.clone();
                expected.retain(|id| *id != promoted);
                expected.insert(1, promoted);
                assert_eq!(after, expected, "{job:?} {key}");
                moved += usize::from(after != before);
            }
        }
        assert!(moved > 0);
    }

    fn board(peers: &[(&'static str, u64)]) -> Vec<Peer> {
        peers
            .iter()
            .map(|&(id, weight)| Peer { id, weight })
            .collect()
    }

    fn five() -> Vec<Peer> {
        board(&[
            ("a120", 100),
            ("b202", 250),
            ("c771", 500),
            ("j990", 1000),
            ("k310", 8000),
        ])
    }

    fn keys(count: usize) -> Vec<String> {
        (0..count)
            .map(|index| format!("site-{index}.test"))
            .collect()
    }

    #[test]
    fn contacts_come_by_reliability_step_with_the_second_from_another_fleet() {
        let mut board = ["a", "b", "c", "d", "e", "f"].map(|id| offer(id, 64, 1, 2));
        for (peer, step) in board.iter_mut().zip([3, 3, 3, 2, 0, 3]) {
            peer.reliability_step = Some(step);
        }
        let named = |board: &[Offer<&'static str>], key: &str| {
            contacts(&board.to_vec().into(), key.as_bytes(), &"f")
        };
        assert_eq!(named(&board, "one"), ["a", "b", "c"]);
        assert_eq!(named(&board, "two"), ["b", "a", "c"]);
        board[3].fleet = "other";
        let mut first = std::collections::BTreeSet::new();
        for key in keys(50) {
            let order = named(&board, &key);
            assert_eq!(order.len(), 3);
            assert_eq!(order[1], "d");
            first.insert(order[0]);
            board[0].fleet = "third";
            assert!(!named(&board, &key).contains(&"d"));
            board[0].fleet = "fleet";
        }
        assert_eq!(first.len(), 3);
        for peer in &mut board {
            peer.renders_pages = false;
            peer.connection = Some(0);
            peer.no_answer = peer.id < "c";
            peer.not_ready.extend(JOBS);
        }
        board[1].storage = 0;
        assert_eq!(named(&board[1..], "one"), ["c", "d", "e"]);
        assert!(named(&board[5..], "one").is_empty());
    }

    #[test]
    fn a_peer_that_offers_no_storage_is_leaving_and_takes_no_work() {
        let board = [offer("a", 10, 4, 8), offer("b", 0, 4, 8)];
        for job in JOBS {
            assert_eq!(ranking_for(on(&board), job, b"example.com"), ["a"]);
        }
    }

    #[test]
    fn rankings_are_pinned() {
        let board = five();
        assert_eq!(
            ranking(&board, b"example.com"),
            ["b202", "k310", "c771", "j990", "a120"]
        );
        assert_eq!(
            ranking(&board, b"wikipedia.org"),
            ["k310", "j990", "b202", "c771", "a120"]
        );
        assert_eq!(
            ranking(&board, b"owc.test"),
            ["k310", "c771", "j990", "b202", "a120"]
        );
    }

    #[test]
    fn logarithms_are_pinned() {
        assert_eq!(log2(1), 0);
        assert_eq!(log2(2), 1 << 32);
        assert_eq!(log2(3), 6_807_362_105);
        assert_eq!(log2(1_000_000_007), 128_408_152_788);
        assert_eq!(log2(u128::from(u64::MAX)), 274_877_906_943);
        assert_eq!(log2(1 << 64), 64 << 32);
    }

    #[test]
    fn the_rest_keep_their_order_when_a_peer_joins_or_grows() {
        let before = five();
        let mut joined = before.clone();
        joined.push(Peer {
            id: "f400",
            weight: 2000,
        });
        let mut grown = before.clone();
        grown[1].weight *= 8;
        for key in keys(500) {
            let old = ranking(&before, key.as_bytes());
            let mut with_newcomer = ranking(&joined, key.as_bytes());
            with_newcomer.retain(|id| *id != "f400");
            assert_eq!(with_newcomer, old, "{key}");
            let without_grown = |ranking: Vec<&'static str>| -> Vec<&'static str> {
                ranking.into_iter().filter(|id| *id != "b202").collect()
            };
            assert_eq!(
                without_grown(ranking(&grown, key.as_bytes())),
                without_grown(old),
                "{key}"
            );
        }
    }

    #[test]
    fn first_place_follows_weight() {
        let board = board(&[("a120", 1), ("b202", 3)]);
        let keys = keys(20_000);
        let heavy_first = keys
            .iter()
            .filter(|key| ranking(&board, key.as_bytes())[0] == "b202")
            .count();
        assert!(
            (14_700..=15_300).contains(&heavy_first),
            "the peer with three quarters of the weight came first {heavy_first} times in 20000"
        );
    }

    #[test]
    fn a_peer_with_no_weight_comes_last() {
        let board = board(&[("a120", 0), ("b202", 1), ("c771", 1)]);
        for key in keys(200) {
            assert_eq!(ranking(&board, key.as_bytes())[2], "a120", "{key}");
        }
    }

    #[test]
    fn choose_takes_peers_that_fit_until_there_are_enough() {
        let ranking = ["a120", "b202", "c771", "j990"];
        let chosen = choose(&ranking, |taken| taken.len() >= 2, |id| *id != "b202");
        assert_eq!(chosen, ["a120", "c771"]);
        assert_eq!(
            choose(&ranking, |taken| taken.len() >= 9, |_| true),
            ranking
        );
    }
}
