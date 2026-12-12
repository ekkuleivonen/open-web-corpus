use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

use minicbor::bytes::ByteArray;
use minicbor::{Decode, Decoder, Encode, Encoder};
use owc_crawl::Pattern;
use owc_parse::normal_form;
use url::Url;

use crate::types::{
    Change, CrawlRequest, Entry, LEASES_KEPT, LeaseId, MOST_LASTS, MOST_LEASE_PAGES, MOST_PACE,
    MemberId, Outcome, Pace, PeerId, Time, text_is_sound,
};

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

#[derive(Clone, Debug, Encode, Decode)]
pub struct Item {
    #[n(0)]
    pub address: String,
    #[n(1)]
    pub linked: Option<String>,
    #[n(2)]
    pub follows: Option<ByteArray<32>>,
    #[n(3)]
    pub keep: bool,
    #[n(4)]
    pub role: Role,
    #[n(5)]
    pub state: ItemState,
    #[cbor(skip)]
    generation: u32,
}

impl Item {
    pub fn linked(&self) -> &str {
        self.linked.as_deref().unwrap_or(&self.address)
    }

    fn is_sound(&self) -> bool {
        text_is_sound(&self.address)
            && self
                .linked
                .as_deref()
                .is_none_or(|linked| text_is_sound(linked) && linked != self.address)
    }
}

impl PartialEq for Item {
    fn eq(&self, other: &Item) -> bool {
        (
            &self.address,
            &self.linked,
            self.follows,
            self.keep,
            self.role,
            self.state,
        ) == (
            &other.address,
            &other.linked,
            other.follows,
            other.keep,
            other.role,
            other.state,
        )
    }
}

impl Eq for Item {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Ending {
    #[n(0)]
    Finished,
    #[n(1)]
    Capped,
}

#[derive(Encode)]
struct CrawlOut<'a> {
    #[n(0)]
    requests: &'a [CrawlRequest],
    #[n(1)]
    limit: u64,
    #[n(2)]
    items: &'a [Item],
    #[n(3)]
    waiting: Vec<u32>,
    #[n(4)]
    left_out: bool,
    #[n(5)]
    started_at: Time,
    #[n(6)]
    ended: Option<(Ending, Time)>,
    #[n(7)]
    admitted: u64,
    #[n(8)]
    captured: u64,
}

#[derive(Decode)]
struct CrawlIn {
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
    #[n(7)]
    admitted: u64,
    #[n(8)]
    captured: u64,
}

#[derive(Clone, Debug)]
pub struct Crawl {
    pub id: String,
    pub requests: Vec<CrawlRequest>,
    pub pattern: Pattern,
    pub start: Url,
    pub limit: u64,
    pub items: Vec<Item>,
    to_do: VecDeque<(u32, u32)>,
    waiting: u64,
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
        self.requests == other.requests
            && self.limit == other.limit
            && self.items == other.items
            && self.waiting_items().eq(other.waiting_items())
            && self.left_out == other.left_out
            && self.started_at == other.started_at
            && self.ended == other.ended
            && self.admitted == other.admitted
            && self.captured == other.captured
            && self.leased == other.leased
            && self.seen == other.seen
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

pub fn site_of(address: &Url) -> Option<String> {
    address.host_str().and_then(owc_address::site)
}

pub enum Start {
    Bad(String),
    OtherSite,
    Good(Pattern, Url),
}

pub fn start_of(request: &CrawlRequest) -> Start {
    let pattern = match Pattern::parse(&request.pattern) {
        Ok(pattern) => pattern,
        Err(bad) => return Start::Bad(bad.0),
    };
    let start = match request.from.as_deref() {
        None => pattern.start(),
        Some(from) => match Url::parse(from) {
            Ok(from)
                if matches!(from.scheme(), "http" | "https")
                    && from.username().is_empty()
                    && from.password().is_none()
                    && from.host_str().is_some() =>
            {
                from
            }
            _ => return Start::Bad(format!("{from}: not a public http or https address")),
        },
    };
    match (site_of(&pattern.start()), site_of(&start)) {
        (Some(site), Some(other)) if site == other => Start::Good(pattern, start),
        _ => Start::OtherSite,
    }
}

fn written(address: &Url, linked: String) -> Option<String> {
    (linked != address.as_str()).then_some(linked)
}

impl Crawl {
    fn new(request: CrawlRequest, limit: u64, at: Time) -> Option<Crawl> {
        let Start::Good(pattern, start) = start_of(&request) else {
            return None;
        };
        let mut crawl = Crawl {
            id: request.id.clone(),
            requests: vec![request],
            pattern,
            start,
            limit,
            items: Vec::new(),
            to_do: VecDeque::new(),
            waiting: 0,
            admitted: 0,
            captured: 0,
            leased: 0,
            left_out: false,
            started_at: at,
            ended: None,
            seen: HashSet::new(),
        };
        crawl.list_start();
        Some(crawl)
    }

    pub fn site(&self) -> Option<String> {
        site_of(&self.pattern.start())
    }

    pub fn normal_start(&self) -> Url {
        normal_form(&self.start)
    }

    fn from_stored(stored: CrawlIn) -> Option<Crawl> {
        let first = stored.requests.first()?;
        let Start::Good(pattern, start) = start_of(first) else {
            return None;
        };
        let requests_sound = stored.requests.iter().all(CrawlRequest::is_sound);
        if !requests_sound
            || stored.limit == 0
            || stored.items.len() > u32::MAX as usize
            || !stored.items.iter().all(Item::is_sound)
        {
            return None;
        }
        let mut listed = BTreeSet::new();
        for index in &stored.waiting {
            let item = stored.items.get(*index as usize)?;
            if item.state != ItemState::Waiting || !listed.insert(*index) {
                return None;
            }
        }
        let waiting_items = stored
            .items
            .iter()
            .filter(|item| item.state == ItemState::Waiting)
            .count();
        if waiting_items != listed.len() {
            return None;
        }
        let count = |wanted: fn(&Item) -> bool| stored.items.iter().filter(|i| wanted(i)).count();
        let leased = count(|item| matches!(item.state, ItemState::Leased(_))) as u64;
        if stored.ended.is_some() {
            if !stored.items.is_empty() {
                return None;
            }
        } else if stored.admitted != count(|item| item.keep) as u64
            || stored.captured != count(|item| item.keep && item.state == ItemState::Done) as u64
        {
            return None;
        }
        if stored.admitted > stored.limit || stored.captured > stored.admitted {
            return None;
        }
        let seen: HashSet<String> = stored
            .items
            .iter()
            .filter(|item| item.keep)
            .map(|item| item.address.clone())
            .collect();
        if stored.ended.is_none() && seen.len() as u64 != stored.admitted {
            return None;
        }
        Some(Crawl {
            id: first.id.clone(),
            pattern,
            start,
            admitted: stored.admitted,
            captured: stored.captured,
            leased,
            to_do: stored.waiting.iter().map(|index| (*index, 0)).collect(),
            waiting: stored.waiting.len() as u64,
            requests: stored.requests,
            limit: stored.limit,
            items: stored.items,
            left_out: stored.left_out,
            started_at: stored.started_at,
            ended: stored.ended,
            seen,
        })
    }

    pub fn is_running(&self) -> bool {
        self.ended.is_none()
    }

    pub fn waiting(&self) -> u64 {
        self.waiting
    }

    pub fn pending(&self) -> u64 {
        self.waiting + self.leased
    }

    fn is_listed(&self, (index, generation): (u32, u32)) -> bool {
        self.items
            .get(index as usize)
            .is_some_and(|item| item.state == ItemState::Waiting && item.generation == generation)
    }

    pub fn waiting_items(&self) -> impl Iterator<Item = u32> + '_ {
        self.to_do
            .iter()
            .filter(|entry| self.is_listed(**entry))
            .map(|(index, _)| *index)
    }

    fn put_on_list(&mut self, index: u32, front: bool) {
        let item = &mut self.items[index as usize];
        item.state = ItemState::Waiting;
        item.generation = item.generation.wrapping_add(1);
        let entry = (index, item.generation);
        if front {
            self.to_do.push_front(entry);
        } else {
            self.to_do.push_back(entry);
        }
        self.waiting += 1;
    }

    fn drop_stale_front(&mut self) {
        while let Some(front) = self.to_do.front() {
            if self.is_listed(*front) {
                return;
            }
            self.to_do.pop_front();
        }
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
            linked: written(&address, linked),
            address: address.to_string(),
            follows,
            keep,
            role,
            state: ItemState::Done,
            generation: 0,
        });
        self.put_on_list(index, front);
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

    fn list_link(&mut self, linked: &str) -> bool {
        let Ok(linked) = Url::parse(linked) else {
            return false;
        };
        let address = normal_form(&linked);
        !self.known(&address) && self.admit(address, linked.to_string(), None)
    }

    fn list_jump(&mut self, target: &str, follows: Option<ByteArray<32>>) -> bool {
        let Ok(target) = Url::parse(target) else {
            return false;
        };
        let address = normal_form(&target);
        !self.seen.contains(address.as_str()) && self.admit(address, target.to_string(), follows)
    }

    fn list_start(&mut self) {
        let address = normal_form(&self.start);
        let keep = self.pattern.matches(&address);
        let linked = self.start.to_string();
        self.push(address, linked, None, keep, Role::Start, true);
    }

    fn list_front_page(&mut self) {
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

    fn take(&mut self, items: &[u32], lease: LeaseId) -> bool {
        let all_waiting = items.iter().all(|index| {
            self.items
                .get(*index as usize)
                .is_some_and(|item| item.state == ItemState::Waiting)
        });
        let unique: BTreeSet<&u32> = items.iter().collect();
        if !all_waiting || unique.len() != items.len() || items.is_empty() {
            return false;
        }
        for index in items {
            self.items[*index as usize].state = ItemState::Leased(lease);
        }
        self.waiting -= items.len() as u64;
        self.leased += items.len() as u64;
        self.drop_stale_front();
        true
    }

    fn take_back(&mut self, index: u32, lease: LeaseId) -> bool {
        let Some(item) = self.items.get_mut(index as usize) else {
            return false;
        };
        if item.state != ItemState::Leased(lease) {
            return false;
        }
        item.state = ItemState::Done;
        self.leased -= 1;
        true
    }

    fn end_if_empty(&mut self, at: Time) -> bool {
        if self.ended.is_some() || self.waiting > 0 || self.leased > 0 {
            return false;
        }
        let ending = if self.left_out {
            Ending::Capped
        } else {
            Ending::Finished
        };
        self.ended = Some((ending, at));
        self.items = Vec::new();
        self.to_do = VecDeque::new();
        self.seen = HashSet::new();
        true
    }
}

impl<C> Encode<C> for Crawl {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        CrawlOut {
            requests: &self.requests,
            limit: self.limit,
            items: &self.items,
            waiting: self.waiting_items().collect(),
            left_out: self.left_out,
            started_at: self.started_at,
            ended: self.ended,
            admitted: self.admitted,
            captured: self.captured,
        }
        .encode(e, ctx)
    }
}

impl<'b, C> Decode<'b, C> for Crawl {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Crawl, minicbor::decode::Error> {
        let stored = CrawlIn::decode(d, ctx)?;
        Crawl::from_stored(stored)
            .ok_or_else(|| minicbor::decode::Error::message("a crawl that does not hold together"))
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
    pub lasts: Time,
    #[n(6)]
    pub ended: Option<LeaseEnd>,
    #[n(7)]
    pub captured: u64,
    #[n(8)]
    pub new_links: u64,
    #[n(9)]
    pub ask: u64,
    #[n(10)]
    pub pages: u64,
}

impl Lease {
    pub fn due_at(&self) -> Time {
        self.handed_at.saturating_add(self.lasts)
    }

    fn is_sound(&self) -> bool {
        let unique: BTreeSet<&u32> = self.items.iter().collect();
        self.items.len() <= MOST_LEASE_PAGES
            && unique.len() == self.items.len()
            && self.pages as usize <= MOST_LEASE_PAGES
            && self.pages > 0
            && self.captured <= self.pages
            && self.lasts > 0
            && self.lasts <= MOST_LASTS
            && text_is_sound(&self.crawl)
    }
}

struct Handed<'a> {
    crawl: &'a str,
    peer: PeerId,
    items: &'a [u32],
    pace: Pace,
    lasts: Time,
    ask: u64,
}

#[derive(Encode)]
struct SiteOut<'a> {
    #[n(0)]
    rate: Pace,
    #[n(1)]
    crawls: &'a [Crawl],
    #[n(2)]
    out: &'a BTreeMap<LeaseId, Lease>,
    #[n(3)]
    ended: &'a BTreeMap<LeaseId, Lease>,
}

#[derive(Decode)]
struct SiteIn {
    #[n(0)]
    rate: Pace,
    #[n(1)]
    crawls: Vec<Crawl>,
    #[n(2)]
    out: BTreeMap<LeaseId, Lease>,
    #[n(3)]
    ended: BTreeMap<LeaseId, Lease>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Site {
    pub rate: Pace,
    pub crawls: Vec<Crawl>,
    pub out: BTreeMap<LeaseId, Lease>,
    pub ended: BTreeMap<LeaseId, Lease>,
    members: BTreeSet<MemberId>,
    holders: BTreeMap<PeerId, LeaseId>,
    out_pace: u64,
}

impl<C> Encode<C> for Site {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        SiteOut {
            rate: self.rate,
            crawls: &self.crawls,
            out: &self.out,
            ended: &self.ended,
        }
        .encode(e, ctx)
    }
}

impl Site {
    fn new(rate: Pace) -> Site {
        Site {
            rate,
            crawls: Vec::new(),
            out: BTreeMap::new(),
            ended: BTreeMap::new(),
            members: BTreeSet::new(),
            holders: BTreeMap::new(),
            out_pace: 0,
        }
    }

    fn from_stored(stored: SiteIn) -> Option<Site> {
        if !stored.rate.is_sound() {
            return None;
        }
        let mut site = Site::new(stored.rate);
        let crawl_ids: BTreeSet<&str> = stored.crawls.iter().map(|c| c.id.as_str()).collect();
        if crawl_ids.len() != stored.crawls.len() {
            return None;
        }
        let mut leased_items: BTreeMap<(String, u32), LeaseId> = BTreeMap::new();
        for (id, lease) in &stored.out {
            let crawl = stored.crawls.iter().find(|c| c.id == lease.crawl)?;
            if lease.ended.is_some()
                || !lease.is_sound()
                || lease.items.is_empty()
                || lease.items.len() as u64 != lease.pages
                || !lease.pace.is_sound()
                || site.holders.insert(*lease.peer, *id).is_some()
            {
                return None;
            }
            for index in &lease.items {
                let item = crawl.items.get(*index as usize)?;
                if item.state != ItemState::Leased(*id) {
                    return None;
                }
                leased_items.insert((crawl.id.clone(), *index), *id);
            }
            site.out_pace = site.out_pace.checked_add(lease.pace.thousandths())?;
        }
        for (id, lease) in &stored.ended {
            let crawl = stored.crawls.iter().find(|c| c.id == lease.crawl)?;
            let items_known = if crawl.is_running() {
                lease.items.len() as u64 == lease.pages
                    && lease
                        .items
                        .iter()
                        .all(|index| (*index as usize) < crawl.items.len())
            } else {
                lease.items.is_empty()
            };
            if lease.ended.is_none()
                || stored.out.contains_key(id)
                || !lease.is_sound()
                || !items_known
                || lease.pace.thousandths() > MOST_PACE
            {
                return None;
            }
        }
        for crawl in &stored.crawls {
            let leased = crawl
                .items
                .iter()
                .filter(|item| matches!(item.state, ItemState::Leased(_)))
                .count();
            let held = leased_items.keys().filter(|(c, _)| *c == crawl.id).count();
            if leased != held {
                return None;
            }
            site.members.extend(crawl.members());
        }
        site.crawls = stored.crawls;
        site.out = stored.out;
        site.ended = stored.ended;
        Some(site)
    }

    pub fn members(&self) -> &BTreeSet<MemberId> {
        &self.members
    }

    pub fn out_pace(&self) -> u64 {
        self.out_pace
    }

    pub fn lease_of(&self, peer: &PeerId) -> Option<LeaseId> {
        self.holders.get(peer).copied()
    }

    pub fn lease(&self, id: LeaseId) -> Option<&Lease> {
        self.out.get(&id).or_else(|| self.ended.get(&id))
    }

    pub fn crawl(&self, id: &str) -> Option<&Crawl> {
        self.crawls.iter().find(|crawl| crawl.id == id)
    }

    fn crawl_mut(&mut self, id: &str) -> Option<&mut Crawl> {
        self.crawls.iter_mut().find(|crawl| crawl.id == id)
    }

    pub fn waiting(&self) -> u64 {
        self.crawls
            .iter()
            .filter(|crawl| crawl.is_running())
            .map(Crawl::waiting)
            .sum()
    }

    pub fn pending(&self) -> u64 {
        self.crawls
            .iter()
            .filter(|crawl| crawl.is_running())
            .map(Crawl::pending)
            .sum()
    }

    pub fn covering(&self, request: &CrawlRequest, limit: u64) -> Option<&Crawl> {
        let Start::Good(pattern, start) = start_of(request) else {
            return None;
        };
        let start = normal_form(&start);
        self.crawls.iter().find(|crawl| {
            crawl.is_running()
                && crawl.pattern == pattern
                && crawl.normal_start() == start
                && crawl.limit >= limit
        })
    }

    fn end_lease(&mut self, id: LeaseId, how: How, at: Time) -> Option<&mut Lease> {
        let mut lease = self.out.remove(&id)?;
        self.holders.remove(&*lease.peer);
        self.out_pace -= lease.pace.thousandths();
        lease.ended = Some(LeaseEnd { how, at });
        self.ended.insert(id, lease);
        self.ended.get_mut(&id)
    }

    fn hand(&mut self, id: LeaseId, given: Handed<'_>, at: Time) -> bool {
        let Handed {
            crawl,
            peer,
            items,
            pace,
            lasts,
            ask,
        } = given;
        if self.holders.contains_key(&peer)
            || self.out.contains_key(&id)
            || self.ended.contains_key(&id)
        {
            return false;
        }
        let Some(running) = self.crawl_mut(crawl).filter(|c| c.is_running()) else {
            return false;
        };
        if !running.take(items, id) {
            return false;
        }
        self.holders.insert(peer, id);
        self.out_pace = self.out_pace.saturating_add(pace.thousandths());
        self.out.insert(
            id,
            Lease {
                crawl: crawl.to_owned(),
                peer: peer.into(),
                items: items.to_vec(),
                pace,
                handed_at: at,
                lasts,
                ended: None,
                captured: 0,
                new_links: 0,
                ask,
                pages: items.len() as u64,
            },
        );
        true
    }

    fn end_crawl_if_empty(&mut self, crawl: &str, at: Time) -> bool {
        let Some(running) = self.crawl_mut(crawl) else {
            return false;
        };
        if !running.end_if_empty(at) {
            return false;
        }
        for lease in self.ended.values_mut() {
            if lease.crawl == crawl {
                lease.items = Vec::new();
            }
        }
        true
    }

    fn ran_out(&mut self, id: LeaseId, how: How, at: Time) -> Option<String> {
        let lease = self.end_lease(id, how, at)?;
        let (crawl, items) = (lease.crawl.clone(), lease.items.clone());
        if let Some(running) = self.crawl_mut(&crawl) {
            for index in items.iter().rev() {
                if running.take_back(*index, id) {
                    running.put_on_list(*index, true);
                }
            }
        }
        Some(crawl)
    }

    fn returned(&mut self, id: LeaseId, outcomes: &[Outcome], at: Time) -> Option<String> {
        let lease = self.out.get(&id)?;
        if lease.items.len() != outcomes.len() {
            return None;
        }
        let (crawl, items) = (lease.crawl.clone(), lease.items.clone());
        let running = self.crawl_mut(&crawl)?;
        let admitted_before = running.admitted;
        let mut captured = 0;
        let mut back = Vec::new();
        for (index, outcome) in items.iter().zip(outcomes) {
            if !running.take_back(*index, id) {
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
                    let item = &running.items[*index as usize];
                    let (keep, role) = (item.keep, item.role);
                    if keep {
                        running.captured += 1;
                        captured += 1;
                    }
                    let follows = if keep { *capture } else { None };
                    for link in links {
                        running.list_link(link);
                    }
                    for jump in jumps {
                        running.list_jump(jump, follows);
                    }
                    if role == Role::Start && *flagged && running.pattern.has_wildcard() {
                        running.list_front_page();
                    }
                }
            }
        }
        for index in back.iter().rev() {
            running.put_on_list(*index, true);
        }
        let new_links = running.admitted - admitted_before;
        if let Some(ended) = self.end_lease(id, How::Returned, at) {
            ended.captured = captured;
            ended.new_links = new_links;
        }
        Some(crawl)
    }
}

#[derive(Encode)]
struct CatalogueOut<'a> {
    #[n(0)]
    rate: Pace,
    #[n(1)]
    ceiling: u64,
    #[n(2)]
    sites: &'a BTreeMap<String, Site>,
    #[n(3)]
    last_lease: LeaseId,
    #[n(4)]
    latest: Time,
    #[n(5)]
    started: bool,
}

#[derive(Decode)]
struct CatalogueIn {
    #[n(0)]
    rate: Pace,
    #[n(1)]
    ceiling: u64,
    #[n(2)]
    sites: BTreeMap<String, SiteIn>,
    #[n(3)]
    last_lease: LeaseId,
    #[n(4)]
    latest: Time,
    #[n(5)]
    started: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Catalogue {
    pub rate: Pace,
    pub ceiling: u64,
    pub sites: BTreeMap<String, Site>,
    pub last_lease: LeaseId,
    pub latest: Time,
    pub started: bool,
    requests: BTreeMap<String, (String, String)>,
    waiting_sites: BTreeSet<String>,
    forget_at: BTreeSet<(Time, String, String)>,
}

impl Catalogue {
    pub fn new(rate: Pace, ceiling: u64) -> Catalogue {
        Catalogue {
            rate,
            ceiling,
            sites: BTreeMap::new(),
            last_lease: LeaseId::default(),
            latest: 0,
            started: true,
            requests: BTreeMap::new(),
            waiting_sites: BTreeSet::new(),
            forget_at: BTreeSet::new(),
        }
    }

    pub fn not_started(rate: Pace, ceiling: u64) -> Catalogue {
        Catalogue {
            started: false,
            ..Catalogue::new(rate, ceiling)
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        minicbor::to_vec(self).expect("a catalogue encodes")
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Catalogue> {
        minicbor::decode(bytes).ok()
    }

    pub fn site(&self, name: &str) -> Option<&Site> {
        self.sites.get(name)
    }

    pub fn crawl_of_request(&self, request: &str) -> Option<(&str, &Crawl)> {
        let (site, crawl) = self.requests.get(request)?;
        Some((site.as_str(), self.sites.get(site)?.crawl(crawl)?))
    }

    pub fn has_waiting_with_room(&self) -> bool {
        self.waiting_sites.iter().any(|name| {
            self.sites
                .get(name)
                .is_some_and(|site| site.rate.thousandths() > site.out_pace())
        })
    }

    fn start_crawl(&mut self, request: &CrawlRequest, at: Time) -> Option<String> {
        if self.requests.contains_key(&request.id) {
            return None;
        }
        let limit = request.limit.unwrap_or(self.ceiling).min(self.ceiling);
        if limit == 0 {
            return None;
        }
        let crawl = Crawl::new(request.clone(), limit, at)?;
        let name = crawl.site()?;
        let rate = self.rate;
        let site = self
            .sites
            .entry(name.clone())
            .or_insert_with(|| Site::new(rate));
        if site.crawl(&crawl.id).is_some() {
            return None;
        }
        site.members.insert(*request.member);
        self.requests
            .insert(request.id.clone(), (name.clone(), crawl.id.clone()));
        site.crawls.push(crawl);
        Some(name)
    }

    fn join(&mut self, crawl: &str, request: &CrawlRequest, at: Time) -> Option<String> {
        if self.requests.contains_key(&request.id) {
            return None;
        }
        let (name, _) = self.requests.get(crawl).cloned()?;
        let site = self.sites.get_mut(&name)?;
        let Some(joined) = site.crawl_mut(crawl).filter(|c| c.is_running()) else {
            return self.start_crawl(request, at);
        };
        joined.requests.push(request.clone());
        site.members.insert(*request.member);
        self.requests
            .insert(request.id.clone(), (name.clone(), crawl.to_owned()));
        Some(name)
    }

    fn change(&mut self, id: LeaseId, entry: &Entry) -> Option<(String, Option<String>)> {
        let at = entry.at;
        match &entry.change {
            Change::CrawlStarted { request } => {
                self.start_crawl(request, at).map(|site| (site, None))
            }
            Change::RequestJoined { crawl, request } => {
                self.join(crawl, request, at).map(|site| (site, None))
            }
            Change::LeaseHanded {
                site,
                crawl,
                peer,
                items,
                pace,
                lasts,
                ask,
            } => {
                let known = self.sites.get_mut(site)?;
                let given = Handed {
                    crawl,
                    peer: **peer,
                    items,
                    pace: *pace,
                    lasts: *lasts,
                    ask: *ask,
                };
                if !known.hand(id, given, at) {
                    return None;
                }
                self.last_lease = self.last_lease.max(id);
                Some((site.clone(), None))
            }
            Change::LeaseReturned {
                site,
                lease,
                outcomes,
            } => {
                let crawl = self.sites.get_mut(site)?.returned(*lease, outcomes, at)?;
                Some((site.clone(), Some(crawl)))
            }
            Change::LeaseRanOut { site, lease } => {
                let crawl = self.sites.get_mut(site)?.ran_out(*lease, How::RanOut, at)?;
                Some((site.clone(), Some(crawl)))
            }
            Change::LeaseRefusedLate { site, lease } => {
                let known = self.sites.get_mut(site)?;
                if known.out.contains_key(lease) {
                    let crawl = known.ran_out(*lease, How::RefusedLate, at)?;
                    return Some((site.clone(), Some(crawl)));
                }
                match known.ended.get_mut(lease) {
                    Some(ended) if ended.ended.is_some_and(|end| end.how == How::RanOut) => {
                        ended.ended = Some(LeaseEnd {
                            how: How::RefusedLate,
                            at,
                        });
                        Some((site.clone(), None))
                    }
                    _ => None,
                }
            }
            Change::RateSet { site, pace } => {
                let rate = self.rate;
                self.sites
                    .entry(site.clone())
                    .or_insert_with(|| Site::new(rate))
                    .rate = *pace;
                Some((site.clone(), None))
            }
            Change::Started { .. } => None,
        }
    }

    pub fn apply(&mut self, id: LeaseId, entry: &Entry) -> bool {
        if !self.started {
            return false;
        }
        let changed = self.change(id, entry);
        if let Some((name, crawl)) = &changed {
            self.latest = self.latest.max(entry.at);
            if let Some(crawl) = crawl
                && let Some(site) = self.sites.get_mut(name)
                && site.end_crawl_if_empty(crawl, entry.at)
                && site.ended.values().any(|lease| lease.crawl == *crawl)
            {
                let until = entry.at.saturating_add(LEASES_KEPT);
                self.forget_at.insert((until, name.clone(), crawl.clone()));
            }
            self.note_waiting(name);
        }
        self.forget_old();
        changed.is_some()
    }

    fn note_waiting(&mut self, name: &str) {
        if self.sites.get(name).is_some_and(|site| site.waiting() > 0) {
            self.waiting_sites.insert(name.to_owned());
        } else {
            self.waiting_sites.remove(name);
        }
    }

    fn forget_old(&mut self) {
        while let Some(first) = self.forget_at.first()
            && first.0 <= self.latest
        {
            let (_, name, crawl) = self.forget_at.pop_first().expect("checked above");
            if let Some(site) = self.sites.get_mut(&name) {
                site.ended.retain(|_, lease| lease.crawl != crawl);
            }
        }
    }
}

impl<C> Encode<C> for Catalogue {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        CatalogueOut {
            rate: self.rate,
            ceiling: self.ceiling,
            sites: &self.sites,
            last_lease: self.last_lease,
            latest: self.latest,
            started: self.started,
        }
        .encode(e, ctx)
    }
}

impl<'b, C> Decode<'b, C> for Catalogue {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Catalogue, minicbor::decode::Error> {
        let stored = CatalogueIn::decode(d, ctx)?;
        let refuse = || minicbor::decode::Error::message("a catalogue that does not hold together");
        if !stored.rate.is_sound() || stored.ceiling == 0 {
            return Err(refuse());
        }
        let mut catalogue = Catalogue::new(stored.rate, stored.ceiling);
        catalogue.last_lease = stored.last_lease;
        catalogue.latest = stored.latest;
        catalogue.started = stored.started;
        for (name, stored_site) in stored.sites {
            if !text_is_sound(&name) {
                return Err(refuse());
            }
            let site = Site::from_stored(stored_site).ok_or_else(refuse)?;
            let highest = site.out.keys().chain(site.ended.keys()).max();
            if highest.is_some_and(|id| *id > catalogue.last_lease) {
                return Err(refuse());
            }
            for crawl in &site.crawls {
                if crawl.site().as_deref() != Some(name.as_str()) || crawl.limit > stored.ceiling {
                    return Err(refuse());
                }
                for request in &crawl.requests {
                    let earlier = catalogue
                        .requests
                        .insert(request.id.clone(), (name.clone(), crawl.id.clone()));
                    if earlier.is_some() {
                        return Err(refuse());
                    }
                }
                if let Some((_, ended_at)) = crawl.ended
                    && site.ended.values().any(|lease| lease.crawl == crawl.id)
                {
                    let until = ended_at.saturating_add(LEASES_KEPT);
                    if until <= catalogue.latest {
                        return Err(refuse());
                    }
                    catalogue
                        .forget_at
                        .insert((until, name.clone(), crawl.id.clone()));
                }
            }
            if site.waiting() > 0 {
                catalogue.waiting_sites.insert(name.clone());
            }
            catalogue.sites.insert(name, site);
        }
        Ok(catalogue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dice::Dice;
    use crate::types::MOST_TEXT;

    const SITE: &str = "example.com";

    fn number(number: u64) -> LeaseId {
        LeaseId {
            number,
            ..LeaseId::default()
        }
    }

    fn request(id: &str, pattern: &str, limit: Option<u64>) -> CrawlRequest {
        CrawlRequest {
            id: id.to_owned(),
            pattern: pattern.to_owned(),
            from: None,
            limit,
            member: [7; 32].into(),
            requested_at: 0,
        }
    }

    struct Log {
        catalogue: Catalogue,
        index: u64,
    }

    impl Log {
        fn new(request: CrawlRequest) -> Log {
            let mut log = Log {
                catalogue: Catalogue::new(Pace::per_second(5), 1_000_000),
                index: 0,
            };
            assert!(log.apply(Change::CrawlStarted { request }));
            log
        }

        fn apply(&mut self, change: Change) -> bool {
            self.apply_at(change, self.index + 1)
        }

        fn apply_at(&mut self, change: Change, at: Time) -> bool {
            self.index += 1;
            let id = LeaseId {
                number: self.index,
                ..LeaseId::default()
            };
            self.catalogue.apply(id, &Entry { at, change })
        }

        fn crawl(&self) -> &Crawl {
            &self.catalogue.sites[SITE].crawls[0]
        }

        fn hand(&mut self, peer: u8, items: Vec<u32>) -> Option<LeaseId> {
            let handed = self.apply(Change::LeaseHanded {
                site: SITE.to_owned(),
                crawl: self.crawl().id.clone(),
                peer: [peer; 32].into(),
                items,
                pace: Pace::per_second(1),
                lasts: 60_000,
                ask: 1,
            });
            handed.then_some(number(self.index))
        }

        fn fetch_all(&mut self, found: impl Fn(&str) -> Outcome) -> Vec<String> {
            let items: Vec<u32> = self.crawl().waiting_items().collect();
            let addresses: Vec<String> = items
                .iter()
                .map(|index| self.crawl().items[*index as usize].address.clone())
                .collect();
            let lease = self.hand(2, items).expect("handed");
            let outcomes = addresses.iter().map(|address| found(address)).collect();
            assert!(self.apply(Change::LeaseReturned {
                site: SITE.to_owned(),
                lease,
                outcomes,
            }));
            addresses
        }

        fn round_trip(&self) -> Option<Catalogue> {
            Catalogue::from_bytes(&self.catalogue.to_bytes())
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
        let mut log = Log::new(request("r", "example.com/*", None));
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
        assert_eq!(log.crawl().items[4].follows, Some([9; 32].into()));
        let third = log.fetch_all(|_| links(&[], &[]));
        assert_eq!(third, ["https://example.com/b"]);
        assert_eq!(log.crawl().ended, Some((Ending::Finished, log.index)));
    }

    #[test]
    fn a_capped_crawl_admits_no_more_than_its_limit_and_ends_capped() {
        let mut log = Log::new(request("r", "example.com/*", Some(3)));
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
        assert_eq!(log.crawl().ended, Some((Ending::Capped, log.index)));
    }

    #[test]
    fn a_flagged_start_falls_back_to_the_front_page_only_for_a_pattern_with_a_wildcard() {
        for (pattern, fallback) in [("example.com/docs/*", true), ("example.com/docs/1", false)] {
            let mut log = Log::new(request("r", pattern, None));
            log.fetch_all(|_| Outcome::Fetched {
                flagged: true,
                capture: None,
                links: Vec::new(),
                jumps: Vec::new(),
            });
            let next = if log.crawl().waiting() > 0 {
                log.fetch_all(|_| links(&["https://example.com/docs/2"], &[]))
            } else {
                Vec::new()
            };
            let expected: &[&str] = if fallback {
                &["https://example.com/"]
            } else {
                &[]
            };
            assert_eq!(next, expected, "{pattern}");
        }
    }

    #[test]
    fn a_lease_that_runs_out_puts_its_addresses_first_and_one_out_of_order_is_not_handed_twice() {
        let mut log = Log::new(request("r", "example.com/*", None));
        let found: Vec<String> = (0..6)
            .map(|page| format!("https://example.com/{page}"))
            .collect();
        let found: Vec<&str> = found.iter().map(String::as_str).collect();
        log.fetch_all(|_| links(&found, &[]));
        let first = log.hand(3, vec![3, 4]).expect("from the middle");
        let second = log.hand(4, vec![1, 2]).expect("from the front");
        assert!(log.hand(5, vec![4, 5]).is_none(), "one address already out");
        assert!(log.apply(Change::LeaseRanOut {
            site: SITE.to_owned(),
            lease: first,
        }));
        assert!(!log.apply(Change::LeaseRanOut {
            site: SITE.to_owned(),
            lease: first,
        }));
        assert_eq!(
            log.crawl().waiting_items().collect::<Vec<_>>(),
            [3, 4, 5, 6]
        );
        assert!(log.hand(5, vec![3, 4]).is_some());
        assert_eq!(log.crawl().waiting_items().collect::<Vec<_>>(), [5, 6]);
        let site = &log.catalogue.sites[SITE];
        assert_eq!(site.out.len(), 2);
        assert_eq!(site.out_pace(), 2_000);
        assert!(site.out.contains_key(&second));
        assert_eq!(log.round_trip(), Some(log.catalogue.clone()));
    }

    #[test]
    fn an_entry_that_does_not_fit_the_catalogue_changes_nothing() {
        let mut log = Log::new(request("r", "example.com/*", None));
        log.fetch_all(|_| links(&["https://example.com/a", "https://example.com/b"], &[]));
        let before = log.catalogue.clone();
        let lease = |site: &str, crawl: &str, items: Vec<u32>| Change::LeaseHanded {
            site: site.to_owned(),
            crawl: crawl.to_owned(),
            peer: [2; 32].into(),
            items,
            pace: Pace::per_second(1),
            lasts: 60_000,
            ask: 1,
        };
        let changes = [
            lease(SITE, "r", vec![99]),
            lease(SITE, "r", vec![1, 1]),
            lease(SITE, "r", vec![0]),
            lease(SITE, "r", vec![]),
            lease(SITE, "nothing", vec![1]),
            lease("other.test", "r", vec![1]),
            Change::LeaseReturned {
                site: SITE.to_owned(),
                lease: number(1),
                outcomes: Vec::new(),
            },
            Change::LeaseRanOut {
                site: SITE.to_owned(),
                lease: number(77),
            },
            Change::RequestJoined {
                crawl: "nothing".to_owned(),
                request: request("s", "example.com/*", None),
            },
            Change::CrawlStarted {
                request: request("r", "example.com/*", None),
            },
            Change::CrawlStarted {
                request: request("t", "example.com/*", Some(0)),
            },
            Change::CrawlStarted {
                request: CrawlRequest {
                    from: Some("ftp://example.com/".to_owned()),
                    ..request("u", "example.com/*", None)
                },
            },
        ];
        for change in changes {
            assert!(!log.apply(change.clone()), "{change:?}");
            assert_eq!(log.catalogue, before, "{change:?}");
        }
        assert!(log.hand(2, vec![1]).is_some());
        let held = log.catalogue.clone();
        assert!(
            log.hand(2, vec![2]).is_none(),
            "a peer holds one lease for a site"
        );
        assert_eq!(log.catalogue, held);
    }

    fn sound() -> Log {
        let mut log = Log::new(request("r", "example.com/*", None));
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
        log.hand(3, vec![1, 2]).expect("handed");
        assert!(log.apply(Change::CrawlStarted {
            request: request("q", "other.test/*", None),
        }));
        assert!(log.apply(Change::CrawlStarted {
            request: CrawlRequest {
                from: Some("https://third.test/".to_owned()),
                ..request("p", "third.test/docs/*", None)
            },
        }));
        log
    }

    fn site(catalogue: &mut Catalogue) -> &mut Site {
        catalogue.sites.get_mut(SITE).unwrap()
    }

    fn refused(what: &str, spoil: impl FnOnce(&mut Catalogue)) {
        let mut catalogue = sound().catalogue;
        spoil(&mut catalogue);
        assert_eq!(Catalogue::from_bytes(&catalogue.to_bytes()), None, "{what}");
    }

    #[test]
    fn a_crawl_that_ends_keeps_its_counts_and_its_leases_for_thirty_days() {
        let mut log = Log::new(request("r", "example.com/*", None));
        log.fetch_all(|_| links(&["https://example.com/a"], &[]));
        log.fetch_all(|_| links(&[], &[]));
        let crawl = log.crawl();
        let ended_at = crawl.ended.expect("ended").1;
        assert!(crawl.items.is_empty());
        assert_eq!((crawl.admitted, crawl.captured), (2, 2));
        let ended = &log.catalogue.sites[SITE].ended;
        assert_eq!(ended.len(), 2);
        assert!(
            ended
                .values()
                .all(|lease| lease.items.is_empty() && lease.pages == 1 && lease.captured == 1)
        );
        assert_eq!(log.round_trip(), Some(log.catalogue.clone()));
        let other = |id: &str, pattern: &str| Change::CrawlStarted {
            request: request(id, pattern, None),
        };
        assert!(log.apply_at(other("s", "other.test/*"), ended_at + LEASES_KEPT - 1));
        assert_eq!(log.catalogue.sites[SITE].ended.len(), 2);
        assert_eq!(log.round_trip(), Some(log.catalogue.clone()));
        assert!(log.apply_at(other("t", "other.test/x/*"), ended_at + LEASES_KEPT));
        assert!(log.catalogue.sites[SITE].ended.is_empty());
        assert_eq!(log.crawl().captured, 2);
        assert_eq!(log.round_trip(), Some(log.catalogue.clone()));
    }

    #[test]
    fn a_catalogue_from_another_peer_that_does_not_hold_together_is_refused() {
        assert!(sound().round_trip().is_some());
        refused("an item past the end", |c| {
            site(c).crawls[0].items.truncate(2);
        });
        refused("one address twice in a lease", |c| {
            site(c).out.values_mut().next().unwrap().items.push(1);
        });
        refused("an item leased by no lease", |c| {
            site(c).crawls[0].items[3].state = ItemState::Leased(number(999));
        });
        refused("a lease whose item is not leased to it", |c| {
            site(c).crawls[0].items[1].state = ItemState::Done;
        });
        refused("a pace that overflows", |c| {
            site(c).out.values_mut().next().unwrap().pace = Pace(u64::MAX);
        });
        refused("a site with no pace", |c| site(c).rate = Pace(0));
        refused("an ended crawl with pages left", |c| {
            site(c).crawls[0].ended = Some((Ending::Finished, 1));
        });
        refused("a lease that is out and ended", |c| {
            let (id, lease) = site(c)
                .out
                .iter()
                .next()
                .map(|(i, l)| (*i, l.clone()))
                .unwrap();
            site(c).ended.insert(id, lease);
        });
        refused("a crawl under another site's name", |c| {
            let other = c.sites.remove("other.test").unwrap();
            c.sites.insert("elsewhere.test".to_owned(), other);
        });
        refused("a crawl request that does not hold together", |c| {
            let mut joined = site(c).crawls[0].requests[0].clone();
            joined.id = String::new();
            site(c).crawls[0].requests.push(joined);
        });
        refused("a crawl with no pages allowed", |c| {
            c.sites.get_mut("third.test").unwrap().crawls[0].limit = 0;
        });
        refused("a crawl that kept more than its limit", |c| {
            site(c).crawls[0].limit = 2;
        });
        refused("a lease that lasts no time", |c| {
            site(c).out.values_mut().next().unwrap().lasts = 0;
        });
        refused("a lease that lasts too long", |c| {
            site(c).out.values_mut().next().unwrap().lasts = MOST_LASTS + 1;
        });
        refused("an ended lease naming an address past the end", |c| {
            site(c).ended.values_mut().next().unwrap().items = vec![99];
        });
        refused("an address that is too long", |c| {
            site(c).crawls[0].items[3].address =
                format!("https://example.com/{}", "x".repeat(MOST_TEXT));
        });
        refused("a lease numbered past the last one handed out", |c| {
            c.last_lease = number(1);
        });
        refused("one crawl request twice", |c| {
            let mut copy = c.sites["other.test"].crawls[0].clone();
            copy.requests[0].id = "r".to_owned();
            copy.id = "r".to_owned();
            c.sites.get_mut("other.test").unwrap().crawls[0] = copy;
        });
    }

    #[test]
    fn corrupted_bytes_never_panic_and_what_decodes_holds_together() {
        let bytes = sound().catalogue.to_bytes();
        let entry = minicbor::to_vec(Entry {
            at: 1,
            change: Change::LeaseReturned {
                site: SITE.to_owned(),
                lease: number(3),
                outcomes: vec![links(&["https://example.com/x"], &[])],
            },
        })
        .unwrap();
        let mut dice = Dice::new(5);
        let mut decoded = 0;
        for round in 0..3_000 {
            let source = if round % 2 == 0 { &bytes } else { &entry };
            let mut spoiled = source.clone();
            for _ in 0..=dice.below(3) {
                if spoiled.is_empty() {
                    break;
                }
                let at = dice.below(spoiled.len() as u64) as usize;
                match dice.below(3) {
                    0 => spoiled[at] = dice.roll() as u8,
                    1 => spoiled.truncate(at),
                    _ => spoiled.insert(at, dice.roll() as u8),
                }
            }
            if let Some(catalogue) = Catalogue::from_bytes(&spoiled) {
                decoded += 1;
                assert_eq!(
                    Catalogue::from_bytes(&catalogue.to_bytes()),
                    Some(catalogue)
                );
            }
            if let Some(entry) = Entry::decode_sound(&spoiled) {
                let mut log = sound();
                log.catalogue.apply(number(50), &entry);
                assert!(log.round_trip().is_some());
            }
        }
        assert!(decoded > 0);
    }
}
