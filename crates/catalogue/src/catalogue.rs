use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

use minicbor::bytes::ByteArray;
use minicbor::{Decode, Decoder, Encode, Encoder};
use owc_crawl::Pattern;
use owc_parse::normal_form;
use url::Url;

use crate::types::{Change, CrawlRequest, Entry, LeaseId, MemberId, Outcome, Pace, PeerId, Time};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Role {
    #[n(0)]
    Start,
    #[n(1)]
    Fallback,
    #[n(2)]
    Link,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum ItemState {
    #[n(0)]
    Waiting,
    #[n(1)]
    Leased(#[n(0)] LeaseId),
    #[n(2)]
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Item {
    #[n(0)]
    pub address: String,
    #[n(1)]
    pub linked: String,
    #[n(2)]
    pub follows: Option<ByteArray<32>>,
    #[n(3)]
    pub keep: bool,
    #[n(4)]
    pub role: Role,
    #[n(5)]
    pub state: ItemState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Ending {
    #[n(0)]
    Finished,
    #[n(1)]
    Capped,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
struct StoredCrawl {
    #[n(0)]
    requests: Vec<CrawlRequest>,
    #[n(1)]
    limit: u64,
    #[n(2)]
    items: Vec<Item>,
    #[n(3)]
    waiting: Vec<u32>,
    #[n(4)]
    left_out: bool,
    #[n(5)]
    started_at: Time,
    #[n(6)]
    ended: Option<(Ending, Time)>,
}

#[derive(Clone, Debug)]
pub struct Crawl {
    pub id: String,
    pub requests: Vec<CrawlRequest>,
    pub pattern: Pattern,
    pub start: Url,
    pub limit: u64,
    pub items: Vec<Item>,
    pub waiting: VecDeque<u32>,
    pub admitted: u64,
    pub captured: u64,
    pub leased: u64,
    pub left_out: bool,
    pub started_at: Time,
    pub ended: Option<(Ending, Time)>,
    seen: HashSet<String>,
}

impl PartialEq for Crawl {
    fn eq(&self, other: &Crawl) -> bool {
        self.stored() == other.stored()
            && (self.admitted, self.captured, self.leased, &self.seen)
                == (other.admitted, other.captured, other.leased, &other.seen)
    }
}

fn other_scheme(address: &Url) -> Option<Url> {
    let mut other = address.clone();
    let scheme = if address.scheme() == "http" {
        "https"
    } else {
        "http"
    };
    other.set_scheme(scheme).ok()?;
    Some(other)
}

pub fn start_of(pattern: &Pattern, from: Option<&str>) -> Option<Url> {
    match from {
        Some(from) => Url::parse(from).ok(),
        None => Some(pattern.start()),
    }
}

impl Crawl {
    fn new(request: CrawlRequest, limit: u64, at: Time) -> Option<Crawl> {
        let pattern = Pattern::parse(&request.pattern).ok()?;
        let start = start_of(&pattern, request.from.as_deref())?;
        let mut crawl = Crawl {
            id: request.id.clone(),
            requests: vec![request],
            pattern,
            start,
            limit,
            items: Vec::new(),
            waiting: VecDeque::new(),
            admitted: 0,
            captured: 0,
            leased: 0,
            left_out: false,
            started_at: at,
            ended: None,
            seen: HashSet::new(),
        };
        crawl.queue_start();
        Some(crawl)
    }

    fn stored(&self) -> StoredCrawl {
        StoredCrawl {
            requests: self.requests.clone(),
            limit: self.limit,
            items: self.items.clone(),
            waiting: self.waiting.iter().copied().collect(),
            left_out: self.left_out,
            started_at: self.started_at,
            ended: self.ended,
        }
    }

    fn from_stored(stored: StoredCrawl) -> Option<Crawl> {
        let first = stored.requests.first()?;
        let pattern = Pattern::parse(&first.pattern).ok()?;
        let start = start_of(&pattern, first.from.as_deref())?;
        let seen = stored
            .items
            .iter()
            .filter(|item| item.keep)
            .map(|item| item.address.clone())
            .collect();
        let count = |wanted: fn(&Item) -> bool| stored.items.iter().filter(|i| wanted(i)).count();
        Some(Crawl {
            id: first.id.clone(),
            pattern,
            start,
            admitted: count(|item| item.keep) as u64,
            captured: count(|item| item.keep && item.state == ItemState::Done) as u64,
            leased: count(|item| matches!(item.state, ItemState::Leased(_))) as u64,
            requests: stored.requests,
            limit: stored.limit,
            items: stored.items,
            waiting: stored.waiting.into_iter().collect(),
            left_out: stored.left_out,
            started_at: stored.started_at,
            ended: stored.ended,
            seen,
        })
    }

    pub fn is_running(&self) -> bool {
        self.ended.is_none()
    }

    pub fn pending(&self) -> u64 {
        self.waiting.len() as u64 + self.leased
    }

    pub fn members(&self) -> impl Iterator<Item = MemberId> + '_ {
        self.requests.iter().map(|request| request.member.into())
    }

    fn known(&self, address: &Url) -> bool {
        self.seen.contains(address.as_str())
            || other_scheme(address).is_some_and(|other| self.seen.contains(other.as_str()))
    }

    fn push(
        &mut self,
        address: Url,
        linked: String,
        follows: Option<ByteArray<32>>,
        keep: bool,
        role: Role,
        front: bool,
    ) {
        if keep {
            self.seen.insert(address.to_string());
            self.admitted += 1;
        }
        let index = self.items.len() as u32;
        self.items.push(Item {
            address: address.to_string(),
            linked,
            follows,
            keep,
            role,
            state: ItemState::Waiting,
        });
        if front {
            self.waiting.push_front(index);
        } else {
            self.waiting.push_back(index);
        }
    }

    fn admit(&mut self, address: Url, linked: String, follows: Option<ByteArray<32>>) -> bool {
        if !self.pattern.matches(&address) {
            return false;
        }
        if self.admitted >= self.limit {
            self.left_out = true;
            return false;
        }
        self.push(address, linked, follows, true, Role::Link, false);
        true
    }

    fn queue_link(&mut self, linked: &str) -> bool {
        let Ok(linked) = Url::parse(linked) else {
            return false;
        };
        let address = normal_form(&linked);
        !self.known(&address) && self.admit(address, linked.to_string(), None)
    }

    fn queue_jump(&mut self, target: &str, follows: Option<ByteArray<32>>) -> bool {
        let Ok(target) = Url::parse(target) else {
            return false;
        };
        let address = normal_form(&target);
        !self.seen.contains(address.as_str()) && self.admit(address, target.to_string(), follows)
    }

    fn queue_start(&mut self) {
        let address = normal_form(&self.start);
        let keep = self.pattern.matches(&address);
        let linked = self.start.to_string();
        self.push(address, linked, None, keep, Role::Start, true);
    }

    fn queue_front_page(&mut self) {
        let mut front = self.start.clone();
        front.set_path("/");
        front.set_query(None);
        front.set_fragment(None);
        let address = normal_form(&front);
        if address == normal_form(&self.start) || self.known(&address) {
            return;
        }
        let keep = self.pattern.matches(&address);
        if keep && self.admitted >= self.limit {
            self.left_out = true;
            return;
        }
        self.push(address, front.to_string(), None, keep, Role::Fallback, true);
    }

    fn take_back(&mut self, index: u32, lease: LeaseId) -> bool {
        let Some(item) = self.items.get_mut(index as usize) else {
            return false;
        };
        if item.state != ItemState::Leased(lease) {
            return false;
        }
        item.state = ItemState::Waiting;
        self.leased -= 1;
        true
    }

    fn end_if_empty(&mut self, at: Time) {
        if self.ended.is_none() && self.waiting.is_empty() && self.leased == 0 {
            let ending = if self.left_out {
                Ending::Capped
            } else {
                Ending::Finished
            };
            self.ended = Some((ending, at));
        }
    }
}

impl<C> Encode<C> for Crawl {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        self.stored().encode(e, ctx)
    }
}

impl<'b, C> Decode<'b, C> for Crawl {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Crawl, minicbor::decode::Error> {
        let stored = StoredCrawl::decode(d, ctx)?;
        Crawl::from_stored(stored)
            .ok_or_else(|| minicbor::decode::Error::message("a crawl whose pattern cannot be read"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum How {
    #[n(0)]
    Returned,
    #[n(1)]
    RanOut,
    #[n(2)]
    RefusedLate,
}

impl How {
    pub fn as_str(self) -> &'static str {
        match self {
            How::Returned => "returned",
            How::RanOut => "ran_out",
            How::RefusedLate => "refused_late",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct LeaseEnd {
    #[n(0)]
    pub how: How,
    #[n(1)]
    pub at: Time,
    #[n(2)]
    pub entry: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Lease {
    #[n(0)]
    pub crawl: String,
    #[n(1)]
    pub peer: ByteArray<32>,
    #[n(2)]
    pub items: Vec<u32>,
    #[n(3)]
    pub pace: Pace,
    #[n(4)]
    pub handed_at: Time,
    #[n(5)]
    pub due_at: Time,
    #[n(6)]
    pub ended: Option<LeaseEnd>,
    #[n(7)]
    pub captured: Vec<u32>,
    #[n(8)]
    pub new_links: u64,
}

impl Lease {
    pub fn is_out(&self, now: Time) -> bool {
        self.ended.is_none() && now < self.due_at
    }
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub struct Catalogue {
    #[n(0)]
    pub site: String,
    #[n(1)]
    pub line: Vec<ByteArray<32>>,
    #[n(2)]
    pub crawls: Vec<Crawl>,
    #[n(3)]
    pub leases: BTreeMap<LeaseId, Lease>,
    #[n(4)]
    pub ceiling: u64,
}

impl Catalogue {
    pub fn new(site: &str, line: &[PeerId], ceiling: u64) -> Catalogue {
        Catalogue {
            site: site.to_owned(),
            line: line.iter().copied().map(ByteArray::from).collect(),
            crawls: Vec::new(),
            leases: BTreeMap::new(),
            ceiling,
        }
    }

    pub fn line(&self) -> Vec<PeerId> {
        self.line.iter().map(|peer| **peer).collect()
    }

    pub fn active_of(&self, turn: u64) -> Option<PeerId> {
        let line = self.line();
        line.get((turn % line.len().max(1) as u64) as usize)
            .copied()
    }

    pub fn crawl(&self, id: &str) -> Option<&Crawl> {
        self.crawls.iter().find(|crawl| crawl.id == id)
    }

    fn crawl_mut(&mut self, id: &str) -> Option<&mut Crawl> {
        self.crawls.iter_mut().find(|crawl| crawl.id == id)
    }

    pub fn crawl_of_request(&self, request: &str) -> Option<&Crawl> {
        self.crawls
            .iter()
            .find(|crawl| crawl.requests.iter().any(|known| known.id == request))
    }

    pub fn has_waiting(&self) -> bool {
        self.crawls
            .iter()
            .any(|crawl| crawl.is_running() && !crawl.waiting.is_empty())
    }

    pub fn waiting(&self) -> u64 {
        self.crawls
            .iter()
            .filter(|crawl| crawl.is_running())
            .map(|crawl| crawl.waiting.len() as u64)
            .sum()
    }

    pub fn pending(&self) -> u64 {
        self.crawls
            .iter()
            .filter(|crawl| crawl.is_running())
            .map(Crawl::pending)
            .sum()
    }

    pub fn out_pace(&self, now: Time) -> u64 {
        self.leases
            .values()
            .filter(|lease| lease.is_out(now))
            .map(|lease| lease.pace.thousandths())
            .sum()
    }

    pub fn open_lease_of(&self, peer: &PeerId) -> Option<LeaseId> {
        self.leases
            .iter()
            .find(|(_, lease)| lease.ended.is_none() && *lease.peer == *peer)
            .map(|(id, _)| *id)
    }

    pub fn members(&self) -> BTreeSet<MemberId> {
        self.crawls
            .iter()
            .filter(|crawl| crawl.is_running())
            .flat_map(Crawl::members)
            .collect()
    }

    pub fn covering(&self, request: &CrawlRequest, limit: u64) -> Option<&Crawl> {
        let pattern = Pattern::parse(&request.pattern).ok()?;
        let start = start_of(&pattern, request.from.as_deref())?;
        self.crawls.iter().find(|crawl| {
            crawl.is_running()
                && crawl.pattern == pattern
                && crawl.start == start
                && crawl.limit >= limit
        })
    }

    pub fn apply(&mut self, entry: &Entry) {
        let at = entry.at;
        match &entry.change {
            Change::TurnBegan => {}
            Change::CrawlStarted { request } => {
                let limit = request.limit.unwrap_or(self.ceiling).min(self.ceiling);
                if self.crawl(&request.id).is_none()
                    && let Some(crawl) = Crawl::new(request.clone(), limit, at)
                {
                    self.crawls.push(crawl);
                }
            }
            Change::RequestJoined { crawl, request } => {
                if let Some(crawl) = self.crawl_mut(crawl) {
                    crawl.requests.push(request.clone());
                }
            }
            Change::LeaseHanded {
                crawl,
                peer,
                items,
                pace,
                due_at,
            } => {
                let id = LeaseId {
                    turn: entry.turn,
                    number: entry.number,
                };
                let Some(running) = self.crawl_mut(crawl) else {
                    return;
                };
                let taken: BTreeSet<u32> = items.iter().copied().collect();
                running.waiting.retain(|index| !taken.contains(index));
                for index in items {
                    if let Some(item) = running.items.get_mut(*index as usize) {
                        item.state = ItemState::Leased(id);
                        running.leased += 1;
                    }
                }
                self.leases.insert(
                    id,
                    Lease {
                        crawl: crawl.clone(),
                        peer: *peer,
                        items: items.clone(),
                        pace: *pace,
                        handed_at: at,
                        due_at: *due_at,
                        ended: None,
                        captured: Vec::new(),
                        new_links: 0,
                    },
                );
            }
            Change::LeaseReturned { lease, outcomes } => {
                self.returned(*lease, outcomes, entry);
            }
            Change::LeaseRanOut { lease } => {
                let Some(held) = self.leases.get_mut(lease) else {
                    return;
                };
                if held.ended.is_some() {
                    return;
                }
                held.ended = Some(LeaseEnd {
                    how: How::RanOut,
                    at,
                    entry: entry.number,
                });
                let (crawl, items) = (held.crawl.clone(), held.items.clone());
                if let Some(running) = self.crawl_mut(&crawl) {
                    for index in items.iter().rev() {
                        if running.take_back(*index, *lease) {
                            running.waiting.push_front(*index);
                        }
                    }
                    running.end_if_empty(at);
                }
            }
            Change::LeaseRefusedLate { lease } => {
                if let Some(held) = self.leases.get_mut(lease)
                    && let Some(end) = held.ended.as_mut()
                    && end.how == How::RanOut
                {
                    end.how = How::RefusedLate;
                    end.at = at;
                    end.entry = entry.number;
                }
            }
            Change::Replaced { gone, newcomer } => {
                if !self.line.contains(newcomer)
                    && let Some(place) = self.line.iter_mut().find(|peer| *peer == gone)
                {
                    *place = *newcomer;
                }
            }
        }
    }

    fn returned(&mut self, lease: LeaseId, outcomes: &[Outcome], entry: &Entry) {
        let Some(held) = self.leases.get(&lease) else {
            return;
        };
        if held.ended.is_some() || held.items.len() != outcomes.len() {
            return;
        }
        let (crawl, items) = (held.crawl.clone(), held.items.clone());
        let Some(running) = self.crawl_mut(&crawl) else {
            return;
        };
        let admitted_before = running.admitted;
        let mut captured = Vec::new();
        let mut back = Vec::new();
        for (index, outcome) in items.iter().zip(outcomes) {
            if !running.take_back(*index, lease) {
                continue;
            }
            match outcome {
                Outcome::NotFetched => back.push(*index),
                Outcome::Fetched {
                    flagged,
                    capture,
                    links,
                    jumps,
                } => {
                    let item = &mut running.items[*index as usize];
                    item.state = ItemState::Done;
                    let (keep, role) = (item.keep, item.role);
                    if keep {
                        running.captured += 1;
                        captured.push(*index);
                    }
                    let follows = if keep { *capture } else { None };
                    for link in links {
                        running.queue_link(link);
                    }
                    for jump in jumps {
                        running.queue_jump(jump, follows);
                    }
                    if role == Role::Start && *flagged && running.pattern.has_wildcard() {
                        running.queue_front_page();
                    }
                }
            }
        }
        for index in back.iter().rev() {
            running.waiting.push_front(*index);
        }
        let new_links = running.admitted - admitted_before;
        running.end_if_empty(entry.at);
        let held = self.leases.get_mut(&lease).expect("looked up above");
        held.ended = Some(LeaseEnd {
            how: How::Returned,
            at: entry.at,
            entry: entry.number,
        });
        held.captured = captured;
        held.new_links = new_links;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(pattern: &str, limit: Option<u64>) -> CrawlRequest {
        CrawlRequest {
            id: "r".to_owned(),
            pattern: pattern.to_owned(),
            from: None,
            limit,
            member: [7; 32].into(),
            requested_at: 0,
        }
    }

    struct Log {
        catalogue: Catalogue,
        number: u64,
    }

    impl Log {
        fn new(request: CrawlRequest) -> Log {
            let mut log = Log {
                catalogue: Catalogue::new("example.com", &[[1; 32]], 1_000_000),
                number: 0,
            };
            log.apply(Change::CrawlStarted { request });
            log
        }

        fn apply(&mut self, change: Change) -> LeaseId {
            self.number += 1;
            self.catalogue.apply(&Entry {
                turn: 0,
                number: self.number,
                at: self.number,
                change,
            });
            LeaseId {
                turn: 0,
                number: self.number,
            }
        }

        fn crawl(&self) -> &Crawl {
            &self.catalogue.crawls[0]
        }

        fn fetch_all(&mut self, found: impl Fn(&str) -> Outcome) -> Vec<String> {
            let items: Vec<u32> = self.crawl().waiting.iter().copied().collect();
            let addresses: Vec<String> = items
                .iter()
                .map(|index| self.crawl().items[*index as usize].address.clone())
                .collect();
            let lease = self.apply(Change::LeaseHanded {
                crawl: "r".to_owned(),
                peer: [2; 32].into(),
                items,
                pace: Pace::per_second(1),
                due_at: 1_000_000,
            });
            let outcomes = addresses.iter().map(|address| found(address)).collect();
            self.apply(Change::LeaseReturned { lease, outcomes });
            addresses
        }
    }

    fn links(links: &[&str], jumps: &[&str]) -> Outcome {
        Outcome::Fetched {
            flagged: false,
            capture: Some([9; 32].into()),
            links: links.iter().map(|link| link.to_string()).collect(),
            jumps: jumps.iter().map(|jump| jump.to_string()).collect(),
        }
    }

    #[test]
    fn links_skip_the_other_scheme_but_a_jump_to_it_is_followed_once() {
        let mut log = Log::new(request("example.com/*", None));
        log.fetch_all(|_| {
            links(
                &[
                    "http://example.com/a",
                    "https://example.com/a",
                    "https://EXAMPLE.com:443/a#top",
                    "http://example.com/b",
                    "https://other.test/x",
                ],
                &["http://example.com/"],
            )
        });
        let second = log.fetch_all(|address| match address {
            "http://example.com/b" => links(&["https://example.com/b"], &["https://example.com/b"]),
            _ => links(&[], &[]),
        });
        assert_eq!(
            second,
            [
                "http://example.com/a",
                "http://example.com/b",
                "http://example.com/"
            ]
        );
        let third = log.fetch_all(|_| links(&[], &[]));
        assert_eq!(third, ["https://example.com/b"]);
        assert_eq!(log.crawl().items[4].follows, Some([9; 32].into()));
        assert_eq!(log.crawl().ended, Some((Ending::Finished, log.number)));
    }

    #[test]
    fn a_capped_crawl_admits_no_more_than_its_limit_and_ends_capped() {
        let mut log = Log::new(request("example.com/*", Some(3)));
        log.fetch_all(|_| {
            links(
                &[
                    "https://example.com/a",
                    "https://example.com/b",
                    "https://example.com/c",
                ],
                &[],
            )
        });
        log.fetch_all(|_| links(&["https://example.com/d"], &[]));
        assert_eq!(log.crawl().captured, 3);
        assert_eq!(log.crawl().ended, Some((Ending::Capped, log.number)));
    }

    #[test]
    fn a_flagged_start_falls_back_to_the_front_page_only_for_a_pattern_with_a_wildcard() {
        for (pattern, fallback) in [("example.com/docs/*", true), ("example.com/docs/1", false)] {
            let mut log = Log::new(request(pattern, None));
            log.fetch_all(|_| Outcome::Fetched {
                flagged: true,
                capture: None,
                links: Vec::new(),
                jumps: Vec::new(),
            });
            let next = log.fetch_all(|_| links(&["https://example.com/docs/2"], &[]));
            let expected: &[&str] = if fallback {
                &["https://example.com/"]
            } else {
                &[]
            };
            assert_eq!(next, expected, "{pattern}");
        }
    }

    #[test]
    fn a_whole_copy_carries_everything_a_catalogue_holds() {
        let mut log = Log::new(request("example.com/*", Some(4)));
        log.fetch_all(|_| {
            links(
                &[
                    "https://example.com/a",
                    "https://example.com/b",
                    "https://example.com/c",
                    "https://example.com/d",
                ],
                &[],
            )
        });
        let items: Vec<u32> = log.crawl().waiting.iter().copied().take(2).collect();
        let lease = log.apply(Change::LeaseHanded {
            crawl: "r".to_owned(),
            peer: [2; 32].into(),
            items,
            pace: Pace::per_second(1),
            due_at: 99,
        });
        log.apply(Change::LeaseReturned {
            lease,
            outcomes: vec![links(&[], &[]), Outcome::NotFetched],
        });
        let bytes = minicbor::to_vec(&log.catalogue).unwrap();
        let copy: Catalogue = minicbor::decode(&bytes).unwrap();
        assert_eq!(copy, log.catalogue);
        assert!(log.crawl().left_out);
        assert_eq!(
            log.crawl().waiting.iter().copied().collect::<Vec<_>>(),
            [2, 3]
        );
    }
}
