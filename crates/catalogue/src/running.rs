use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};

use minicbor::bytes::{ByteArray, ByteVec};
use prost::Message as _;
use raft::eraftpb::{Message, MessageType};

use crate::catalogue::{Catalogue, Crawl, How, Start, site_of, start_of};
use crate::disk::{Disk, Write};
use crate::raft::{Applies, DISK_FAILED, Raft, Refused, Stopped, Timing, encode, panic_text};
use crate::rules::{self, Comer, SiteNow};
use crate::types::{
    Answer, Ask, Change, CopyKey, CopyOrder, CrawlRequest, Entry, Fetch, GiveBack, HeldCopy, Input,
    LeaseGiven, LeaseId, ListName, MOST_AROUND_A_MESSAGE, Mark, Out, Pace, PeerId, Posting,
    Settings, Talk, Time, Watch, Why, Work,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shelf {
    pub from: String,
    pub to: Option<String>,
}

pub fn reversed(site: &str) -> String {
    site.split('.').rev().collect::<Vec<_>>().join(".")
}

impl Shelf {
    pub fn whole_row() -> Shelf {
        Shelf {
            from: String::new(),
            to: None,
        }
    }

    pub fn holds(&self, site: &str) -> bool {
        let key = reversed(site);
        key >= self.from && self.to.as_ref().is_none_or(|to| key < *to)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    pub list: ListName,
    pub index: u64,
    pub term: u64,
    pub entry: Option<Entry>,
    pub took: bool,
    pub started_waiting: bool,
    pub started_from: Option<Box<Catalogue>>,
}

pub fn first_copy(data: &[u8]) -> Option<Option<CopyKey>> {
    match Entry::decode_sound(data)?.change {
        Change::Started { copy } => Some(copy),
        _ => None,
    }
}

pub fn first_of(message: &Message) -> Option<Option<CopyKey>> {
    message
        .entries
        .iter()
        .find_map(|entry| first_copy(&entry.data))
}

pub fn is_first_change(data: &[u8]) -> bool {
    matches!(
        Entry::decode_sound(data),
        Some(Entry {
            change: Change::Started { .. },
            ..
        })
    )
}

struct Held {
    catalogue: Catalogue,
    list: ListName,
    rate: Pace,
    ceiling: u64,
    copy: Option<HeldCopy>,
    first: Option<(u64, Option<CopyKey>)>,
    applied: Vec<Applied>,
    unreadable: bool,
    missing_copy: bool,
    took_whole_copy: bool,
}

impl Held {
    fn new(list: ListName, settings: &Settings, copy: Option<HeldCopy>) -> Held {
        Held {
            catalogue: Catalogue::not_started(settings.site_pace, settings.ceiling),
            list,
            rate: settings.site_pace,
            ceiling: settings.ceiling,
            copy,
            first: None,
            applied: Vec::new(),
            unreadable: false,
            missing_copy: false,
            took_whole_copy: false,
        }
    }

    fn first(&self, copy: Option<CopyKey>) -> Option<Catalogue> {
        let Some(key) = copy else {
            return Some(Catalogue::new(self.rate, self.ceiling));
        };
        let held = self.copy.as_ref().filter(|held| held.key == key)?;
        let mut catalogue = Catalogue::from_bytes(&held.bytes)?;
        catalogue.started = true;
        Some(catalogue)
    }
}

impl Applies for Held {
    fn apply(&mut self, index: u64, term: u64, data: &[u8]) {
        let entry = (!data.is_empty())
            .then(|| Entry::decode_sound(data))
            .flatten();
        let waited = self.catalogue.has_waiting_with_room();
        let mut started_from = None;
        let took = match &entry {
            Some(Entry {
                change: Change::Started { copy },
                ..
            }) if !self.catalogue.started => match self.first(*copy) {
                Some(catalogue) => {
                    started_from = Some(Box::new(catalogue.clone()));
                    self.catalogue = catalogue;
                    self.first = Some((index, *copy));
                    true
                }
                None => {
                    self.missing_copy = true;
                    false
                }
            },
            Some(entry) => {
                let id = LeaseId {
                    list: self.list,
                    number: index,
                };
                self.catalogue.apply(id, entry)
            }
            None => false,
        };
        self.applied.push(Applied {
            list: self.list,
            index,
            term,
            entry,
            took,
            started_waiting: !waited && self.catalogue.has_waiting_with_room(),
            started_from,
        });
    }

    fn whole_copy(&self) -> Vec<u8> {
        self.catalogue.to_bytes()
    }

    fn take_whole_copy(&mut self, data: &[u8]) {
        match Catalogue::from_bytes(data) {
            Some(catalogue) => {
                self.catalogue = catalogue;
                self.took_whole_copy = true;
            }
            None => self.unreadable = true,
        }
    }

    fn entry_is_sound(&self, data: &[u8]) -> bool {
        Entry::decode_sound(data).is_some()
    }

    fn whole_copy_is_sound(&self, data: &[u8]) -> bool {
        Catalogue::from_bytes(data).is_some()
    }
}

enum Act {
    Lease {
        site: String,
        crawl: String,
        items: Vec<u32>,
        pace: u64,
        ask: Ask,
        came_at: Time,
        given: Box<LeaseGiven>,
    },
    Return {
        to: PeerId,
        site: String,
        crawl: String,
        lease: LeaseId,
    },
    Late {
        to: PeerId,
        crawl: String,
        lease: LeaseId,
    },
    RanOut {
        lease: LeaseId,
    },
    Request {
        to: Vec<PeerId>,
        id: String,
    },
    Rate {
        site: String,
        pace: u64,
    },
}

struct Pending {
    term: u64,
    at: Time,
    act: Act,
}

struct Waiting {
    context: u64,
    from: PeerId,
    input: Input,
    size: usize,
}

struct Active {
    term: u64,
    ready: bool,
    pending: BTreeMap<u64, Pending>,
    taking: BTreeMap<String, BTreeSet<(String, u32)>>,
    pace_taking: BTreeMap<String, u64>,
    ending: BTreeSet<LeaseId>,
    starting: BTreeMap<String, u64>,
    comers: BTreeMap<String, VecDeque<Comer>>,
    due: BTreeMap<LeaseId, (String, Time)>,
    watchers: Vec<(PeerId, Time, u64)>,
    waiting: VecDeque<Waiting>,
    waiting_bytes: usize,
    confirmed: VecDeque<(u64, u64)>,
    unconfirmed: Option<u64>,
}

impl Active {
    fn new(term: u64) -> Active {
        Active {
            term,
            ready: false,
            pending: BTreeMap::new(),
            taking: BTreeMap::new(),
            pace_taking: BTreeMap::new(),
            ending: BTreeSet::new(),
            starting: BTreeMap::new(),
            comers: BTreeMap::new(),
            due: BTreeMap::new(),
            watchers: Vec::new(),
            waiting: VecDeque::new(),
            waiting_bytes: 0,
            confirmed: VecDeque::new(),
            unconfirmed: None,
        }
    }

    fn has_lease_in_flight(&self, peer: &PeerId, site: &str) -> bool {
        self.pending.values().any(|pending| {
            matches!(&pending.act, Act::Lease { site: wanted, ask, .. }
                if *wanted == site && *ask.peer == *peer)
        })
    }

    fn forget(&mut self, pending: &Pending) {
        match &pending.act {
            Act::Lease {
                site,
                crawl,
                items,
                pace,
                ..
            } => {
                if let Some(taking) = self.taking.get_mut(site) {
                    for index in items {
                        taking.remove(&(crawl.clone(), *index));
                    }
                }
                if let Some(taking) = self.pace_taking.get_mut(site) {
                    *taking = taking.saturating_sub(*pace);
                }
            }
            Act::RanOut { lease } => {
                self.ending.remove(lease);
            }
            Act::Request { id, .. } => {
                self.starting.remove(id);
            }
            Act::Return { .. } | Act::Late { .. } | Act::Rate { .. } => {}
        }
    }

    fn free_pace(&self, name: &str, site: &crate::catalogue::Site) -> u64 {
        let lowered = self
            .pending
            .values()
            .filter_map(|pending| match &pending.act {
                Act::Rate { site, pace } if site == name => Some(*pace),
                _ => None,
            })
            .min();
        let rate = lowered.map_or(site.rate.thousandths(), |pace| {
            pace.min(site.rate.thousandths())
        });
        rate.saturating_sub(site.out_pace())
            .saturating_sub(self.pace_taking.get(name).copied().unwrap_or(0))
    }
}

#[derive(Default)]
struct Board {
    version: u64,
    shown: Vec<(String, u64, u64, u64)>,
    since: BTreeMap<String, Time>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub talks_sent: u64,
    pub refused: BTreeMap<String, u64>,
    pub stuck_questions: u64,
    pub stuck_agreements: u64,
    pub stuck_calls: u64,
    pub transfers: u64,
    pub inputs_dropped: u64,
    pub whole_copies_too_large: u64,
    pub stops: u64,
    pub went_on_without: u64,
    pub copies_asked: u64,
    pub copies_taken: u64,
    pub pieces_sent: u64,
}

impl Counts {
    pub fn add(&mut self, other: &Counts) {
        self.talks_sent += other.talks_sent;
        for (why, count) in &other.refused {
            *self.refused.entry(why.clone()).or_default() += count;
        }
        self.stuck_questions += other.stuck_questions;
        self.stuck_agreements += other.stuck_agreements;
        self.stuck_calls += other.stuck_calls;
        self.transfers += other.transfers;
        self.inputs_dropped += other.inputs_dropped;
        self.whole_copies_too_large += other.whole_copies_too_large;
        self.stops += other.stops;
        self.went_on_without += other.went_on_without;
        self.copies_asked += other.copies_asked;
        self.copies_taken += other.copies_taken;
        self.pieces_sent += other.pieces_sent;
    }
}

pub struct Place {
    pub me: PeerId,
    pub line: Vec<PeerId>,
    pub name: ListName,
    pub shelf: Shelf,
    pub settings: Settings,
    pub seed: u64,
}

struct Asked {
    at: Time,
    term: u64,
    last_lease: LeaseId,
}

pub struct Running<D: Disk> {
    me: PeerId,
    line: Vec<PeerId>,
    name: ListName,
    giving: BTreeMap<PeerId, (HeldCopy, Time)>,
    offered: Option<(HeldCopy, Time)>,
    shelf: Shelf,
    settings: Settings,
    raft: Raft<D>,
    held: Held,
    active: Option<Active>,
    ticked: Time,
    active_seen: Option<u64>,
    work_mark: Time,
    held_until: BTreeMap<LeaseId, Time>,
    told_at: Option<Time>,
    asked: Option<Asked>,
    stuck_call: Option<(u64, LeaseId)>,
    take_over_term: Option<u64>,
    stepping_back: Option<BTreeSet<u64>>,
    next_context: u64,
    board: Board,
    stopped: Option<Stopped>,
    counts: Counts,
    acted: Vec<(u64, Answer)>,
    recent: Vec<Applied>,
}

fn work_of(input: &Input) -> Work {
    match input {
        Input::Ask(ask) => Work {
            ask: Some(ask.number),
            ..Work::default()
        },
        Input::GiveBack(back) => Work {
            crawl: Some(back.crawl.clone()),
            lease: Some(back.lease),
            ..Work::default()
        },
        Input::Request(request) => Work {
            crawl_request: Some(request.id.clone()),
            ..Work::default()
        },
        Input::Watch(_) => Work::default(),
    }
}

impl<D: Disk> Running<D> {
    pub fn start(
        place: Place,
        disk: D,
        now: Time,
        copy: Option<HeldCopy>,
    ) -> Result<Running<D>, (Stopped, D)> {
        let Place {
            me,
            line,
            name,
            shelf,
            settings,
            seed,
        } = place;
        let Some(position) = line.iter().position(|peer| *peer == me) else {
            return Err((
                Stopped("not one of the shelf's librarians".to_owned()),
                disk,
            ));
        };
        let mut held = Held::new(name, &settings, copy);
        let timing = Timing {
            heartbeat_ticks: settings.heartbeat_ticks,
            election_ticks: settings.election_ticks,
            compact_after: settings.compact_after,
            most_message: settings.most_talk,
        };
        let voters: Vec<u64> = (1..=line.len() as u64).collect();
        let raft = Raft::start(position as u64 + 1, &voters, disk, timing, seed, &mut held)?;
        if held.unreadable || held.missing_copy {
            return Err((
                Stopped("its own whole copy cannot be read".to_owned()),
                raft.into_disk(),
            ));
        }
        held.took_whole_copy = false;
        held.applied.clear();
        let mut librarian = Running {
            me,
            line,
            name,
            giving: BTreeMap::new(),
            offered: None,
            shelf,
            settings,
            raft,
            held,
            active: None,
            ticked: now,
            active_seen: None,
            work_mark: now,
            held_until: BTreeMap::new(),
            told_at: None,
            asked: None,
            stuck_call: None,
            take_over_term: None,
            stepping_back: None,
            next_context: 0,
            board: Board::default(),
            stopped: None,
            counts: Counts::default(),
            acted: Vec::new(),
            recent: Vec::new(),
        };
        librarian.note_leases(now);
        Ok(librarian)
    }

    pub fn me(&self) -> PeerId {
        self.me
    }

    pub fn catalogue(&self) -> Option<&Catalogue> {
        self.stopped.is_none().then_some(&self.held.catalogue)
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some() && self.stopped.is_none()
    }

    pub fn term(&self) -> u64 {
        self.raft.term()
    }

    pub fn applied(&self) -> u64 {
        self.raft.applied()
    }

    pub fn last_index(&self) -> u64 {
        self.raft.last_index()
    }

    pub fn stopped(&self) -> Option<&Stopped> {
        self.stopped.as_ref()
    }

    pub fn counts(&self) -> &Counts {
        &self.counts
    }

    pub fn disk(&self) -> &D {
        self.raft.disk()
    }

    pub fn disk_mut(&mut self) -> &mut D {
        self.raft.disk_mut()
    }

    pub fn into_disk(self) -> D {
        self.raft.into_disk()
    }

    pub fn take_applied(&mut self) -> Vec<Applied> {
        std::mem::take(&mut self.recent)
    }

    pub fn name(&self) -> ListName {
        self.name
    }

    pub fn line(&self) -> &[PeerId] {
        &self.line
    }

    pub fn held_copy(&self) -> Option<&HeldCopy> {
        self.held.copy.as_ref()
    }

    pub fn copy_order(&self) -> Option<CopyOrder> {
        self.held.copy.as_ref().map(|held| held.key.order)
    }

    pub fn hold_copy(&mut self, copy: Option<HeldCopy>) {
        self.held.copy = copy;
    }

    pub fn copy_bytes(&mut self, key: &CopyKey, to: &PeerId, now: Time) -> Option<&[u8]> {
        if let Some((given, at)) = self.giving.get_mut(to)
            && given.key == *key
        {
            *at = now;
            return Some(given.bytes.as_slice());
        }
        if let Some((offered, at)) = self.offered.as_mut()
            && offered.key == *key
        {
            *at = now;
            return Some(offered.bytes.as_slice());
        }
        self.held
            .copy
            .as_ref()
            .filter(|held| held.key == *key)
            .map(|held| held.bytes.as_slice())
    }

    pub fn copy_to_give(&mut self, now: Time) -> Option<CopyKey> {
        if !self.started() {
            return self.held.copy.as_ref().map(|held| held.key);
        }
        let order = CopyOrder {
            list: self.name,
            term: self.raft.last_term(),
            index: self.raft.last_index(),
        };
        match self.offered.as_mut() {
            Some((offered, at)) if offered.key.order == order => {
                *at = now;
                Some(offered.key)
            }
            _ => {
                let copy = self.copy()?;
                let key = copy.key;
                self.offered = Some((copy, now));
                Some(key)
            }
        }
    }

    pub fn tidy(&mut self, now: Time) -> Vec<Out> {
        self.guard(|me, outs| me.tidied(now, outs))
    }

    fn tidied(&mut self, now: Time, outs: &mut Vec<Out>) {
        let idle = self.settings.copy_ask_again.saturating_mul(4);
        let given: Vec<PeerId> = self
            .giving
            .iter()
            .filter(|(peer, (copy, at))| {
                let has_it = self
                    .raft_id(peer)
                    .is_some_and(|id| self.raft.matched(id) >= copy.key.order.index);
                has_it || now.saturating_sub(*at) >= idle
            })
            .map(|(peer, _)| *peer)
            .collect();
        for peer in given {
            self.giving.remove(&peer);
        }
        if self
            .offered
            .as_ref()
            .is_some_and(|(_, at)| now.saturating_sub(*at) >= idle)
        {
            self.offered = None;
        }
        let needed = self
            .held
            .first
            .is_some_and(|(index, copy)| copy.is_some() && index >= self.raft.first_index());
        if self.held.copy.is_none() || !self.held.catalogue.started || needed {
            return;
        }
        if self
            .raft
            .disk_mut()
            .save_whole(vec![Write::Copy(None)])
            .is_err()
        {
            self.fail(Stopped(DISK_FAILED.to_owned()), outs);
            return;
        }
        self.held.copy = None;
    }

    pub fn holds(&self, copy: Option<CopyKey>) -> bool {
        copy.is_none() || self.held.copy.as_ref().map(|held| held.key) == copy
    }

    pub fn started(&self) -> bool {
        self.held.catalogue.started
    }

    pub fn holds_first(&self) -> bool {
        self.held.catalogue.started
            || self
                .raft
                .unapplied()
                .iter()
                .any(|entry| is_first_change(&entry.data))
    }

    pub fn takes_first(&self, from: &PeerId, message: &Message) -> bool {
        !self.held.catalogue.started
            && message.index == 0
            && !self.opens_unlike_raft(message)
            && message
                .entries
                .iter()
                .find(|entry| is_first_change(&entry.data))
                .is_some_and(|first| self.raft.writes(message, first.index))
            && self
                .raft_id(from)
                .is_some_and(|id| self.raft.takes_append(id, message, &self.held))
    }

    pub fn copy(&self) -> Option<HeldCopy> {
        if !self.started() {
            return self.held.copy.clone();
        }
        let mut held = Held::new(self.name, &self.settings, self.held.copy.clone());
        held.catalogue = self.held.catalogue.clone();
        for entry in self.raft.unapplied() {
            held.apply(entry.index, entry.term, &entry.data);
        }
        let order = CopyOrder {
            list: self.name,
            term: self.raft.last_term(),
            index: self.raft.last_index(),
        };
        let bytes = held.catalogue.to_bytes();
        Some(HeldCopy {
            key: CopyKey::of(order, &bytes),
            bytes,
        })
    }

    pub fn leave(&mut self) -> Vec<Out> {
        let mut outs = Vec::new();
        self.step_down(&mut outs);
        outs
    }

    pub fn take_whole(&mut self, now: Time, from: PeerId, message: Message) -> Vec<Out> {
        self.guard(|me, outs| {
            let Some(id) = me.raft_id(&from) else {
                me.refuse_count("stranger");
                return;
            };
            match me.raft.receive_message(id, message, false, &me.held) {
                Ok(_) => me.finish(now, outs),
                Err(Refused::Stopped) => {
                    if let Some(stopped) = me.raft.stopped().cloned() {
                        me.fail(stopped, outs);
                    }
                }
                Err(refused) => me.refuse_count(&format!("{refused:?}")),
            }
        })
    }

    fn guard(&mut self, work: impl FnOnce(&mut Self, &mut Vec<Out>)) -> Vec<Out> {
        let mut outs = Vec::new();
        if self.stopped.is_some() {
            return outs;
        }
        self.recent.clear();
        self.acted.clear();
        let done = catch_unwind(AssertUnwindSafe(|| work(&mut *self, &mut outs)));
        if let Err(payload) = done {
            self.active = None;
            self.stopped = Some(Stopped(panic_text(payload)));
            outs.clear();
        }
        outs
    }

    pub fn take_acted(&mut self) -> Vec<(u64, Answer)> {
        std::mem::take(&mut self.acted)
    }

    pub fn pending_leases(&self) -> Vec<LeaseId> {
        self.active.as_ref().map_or_else(Vec::new, |active| {
            active
                .pending
                .iter()
                .filter(|(_, pending)| matches!(pending.act, Act::Lease { .. }))
                .map(|(index, _)| LeaseId {
                    list: self.name,
                    number: *index,
                })
                .collect()
        })
    }

    pub fn active_peer(&self) -> Option<PeerId> {
        let active = self.raft.active()?;
        self.line.get(active.checked_sub(1)? as usize).copied()
    }

    fn raft_id(&self, peer: &PeerId) -> Option<u64> {
        self.line
            .iter()
            .position(|known| known == peer)
            .map(|position| position as u64 + 1)
    }

    fn refuse_count(&mut self, why: &str) {
        *self.counts.refused.entry(why.to_owned()).or_default() += 1;
    }

    fn not_active(&self, work: Work) -> Answer {
        Answer::Refused {
            work,
            why: Why::NotActive {
                active: self
                    .active_peer()
                    .filter(|peer| *peer != self.me)
                    .map(ByteArray::from),
            },
        }
    }

    pub fn tick(&mut self, now: Time) -> Vec<Out> {
        self.guard(|me, outs| me.ticked(now, outs))
    }

    fn ticked(&mut self, now: Time, outs: &mut Vec<Out>) {
        let step = self.settings.tick.max(1);
        let ticks = now.saturating_sub(self.ticked) / step;
        self.ticked += ticks * step;
        let most = (self.settings.election_ticks as u64) * 4;
        for _ in 0..ticks.min(most) {
            if let Err(stopped) = self.raft.tick() {
                self.fail(stopped, outs);
                return;
            }
        }
        if self.active.is_some() && self.stepping_back.is_some() && !self.raft.is_transferring() {
            self.transfer_next();
        }
        if self.active.is_none() {
            self.call_if_stuck(now, outs);
        }
        if let Some(active) = self.active.as_mut() {
            let wait = self.settings.ask_wait;
            for comers in active.comers.values_mut() {
                while comers
                    .front()
                    .is_some_and(|comer| now.saturating_sub(comer.came_at) >= wait)
                {
                    let comer = comers.pop_front().expect("checked above");
                    outs.push(Out::Answer {
                        to: *comer.ask.peer,
                        answer: Answer::Refused {
                            work: Work {
                                ask: Some(comer.ask.number),
                                ..Work::default()
                            },
                            why: Why::NoWork,
                        },
                    });
                }
            }
        }
        self.finish(now, outs);
    }

    fn judges_stuck(&self, now: Time) -> bool {
        let since = if self.held.catalogue.has_waiting_with_room() {
            Some(self.work_mark)
        } else {
            self.held_until
                .values()
                .min()
                .map(|until| (*until).max(self.work_mark))
        };
        since.is_some_and(|since| now.saturating_sub(since) >= self.settings.stuck_wait)
    }

    fn note_leases(&mut self, now: Time) {
        let mut held_until = BTreeMap::new();
        for site in self.held.catalogue.sites.values() {
            for (id, lease) in &site.out {
                let until = self
                    .held_until
                    .get(id)
                    .copied()
                    .unwrap_or_else(|| now.saturating_add(self.settings.held_for(lease.lasts)));
                held_until.insert(*id, until);
            }
        }
        self.held_until = held_until;
    }

    fn agrees(&self, now: Time, last_lease: LeaseId) -> bool {
        self.held.catalogue.last_lease == last_lease && self.judges_stuck(now)
    }

    fn told_recently(&self, now: Time) -> bool {
        self.told_at
            .is_some_and(|told| now.saturating_sub(told) < self.settings.stuck_wait)
    }

    fn hear(&mut self, now: Time, none_from: Option<ByteArray<32>>) {
        if none_from.is_some_and(|active| Some(*active) == self.active_peer()) {
            self.told_at = Some(now);
        }
    }

    fn call_if_stuck(&mut self, now: Time, outs: &mut Vec<Out>) {
        if !(self.told_recently(now) && self.judges_stuck(now)) {
            return;
        }
        let (term, last_lease) = (self.raft.term(), self.held.catalogue.last_lease);
        let again = self.asked.as_ref().is_none_or(|asked| {
            (asked.term, asked.last_lease) != (term, last_lease)
                || now.saturating_sub(asked.at) >= self.settings.stuck_ask_again
        });
        if !again {
            return;
        }
        self.asked = Some(Asked {
            at: now,
            term,
            last_lease,
        });
        self.counts.stuck_questions += 1;
        let others: Vec<PeerId> = self
            .line
            .iter()
            .copied()
            .filter(|peer| *peer != self.me)
            .collect();
        for peer in others {
            self.say(peer, Mark::AskStuck { term, last_lease }, Vec::new(), outs);
        }
    }

    fn call_vote(&mut self, now: Time, term: u64, last_lease: LeaseId) {
        let asked = self
            .asked
            .as_ref()
            .is_some_and(|asked| (asked.term, asked.last_lease) == (term, last_lease));
        let holds = self.raft.term() == term && self.agrees(now, last_lease);
        if !(asked && holds && self.active.is_none() && self.told_recently(now)) {
            self.refuse_count("agreement too late");
            return;
        }
        self.told_at = None;
        self.asked = None;
        if let Ok(Some(term)) = self.raft.campaign_forced() {
            self.stuck_call = Some((term, last_lease));
            self.counts.stuck_calls += 1;
        }
    }

    fn say(&mut self, to: PeerId, mark: Mark, message: Vec<u8>, outs: &mut Vec<Out>) {
        self.say_first(to, mark, message, false, outs);
    }

    fn say_first(
        &mut self,
        to: PeerId,
        mark: Mark,
        message: Vec<u8>,
        first: bool,
        outs: &mut Vec<Out>,
    ) {
        let talk = Talk {
            from: self.me.into(),
            to: to.into(),
            mark,
            message: ByteVec::from(message),
            list: self.name,
            copy: self.copy_order(),
            first,
        };
        self.counts.talks_sent += 1;
        outs.push(Out::Talk {
            to,
            bytes: minicbor::to_vec(&talk).expect("a talk encodes"),
        });
    }

    pub fn step_back(&mut self, now: Time) -> Vec<Out> {
        self.guard(|me, outs| me.stepped_back(now, outs))
    }

    fn stepped_back(&mut self, now: Time, outs: &mut Vec<Out>) {
        if self.active.is_none() || self.line.len() < 2 {
            return;
        }
        self.stepping_back = Some(BTreeSet::new());
        self.transfer_next();
        self.finish(now, outs);
    }

    fn transfer_next(&mut self) {
        let Some(tried) = self.stepping_back.as_ref() else {
            return;
        };
        let me = self.raft.me();
        let count = self.line.len() as u64;
        let mut order: Vec<u64> = (1..=count)
            .cycle()
            .skip(me as usize)
            .take(count as usize)
            .filter(|id| *id != me && !tried.contains(id))
            .collect();
        order.sort_by_key(|id| !self.raft.heard_from(*id));
        let Some(to) = order.first().copied() else {
            self.stepping_back = None;
            return;
        };
        if let Some(tried) = self.stepping_back.as_mut() {
            tried.insert(to);
        }
        if self.raft.transfer(to).is_ok() {
            self.counts.transfers += 1;
        }
    }

    pub fn talk(&mut self, now: Time, from: PeerId, bytes: &[u8]) -> Vec<Out> {
        self.guard(|me, outs| me.talked(now, from, bytes, None, outs))
    }

    pub fn take_first(
        &mut self,
        now: Time,
        from: PeerId,
        bytes: &[u8],
        copy: HeldCopy,
    ) -> Vec<Out> {
        self.guard(|me, outs| me.talked(now, from, bytes, Some(copy), outs))
    }

    fn opens_unlike_raft(&self, message: &Message) -> bool {
        if message.msg_type() != MessageType::MsgAppend
            || self.held.catalogue.started
            || message.index != 0
            || message.entries.is_empty()
        {
            return false;
        }
        let [empty, first, rest @ ..] = message.entries.as_slice() else {
            return true;
        };
        let opens = empty.data.is_empty()
            && first.term == empty.term
            && is_first_change(&first.data)
            && !rest.iter().any(|entry| is_first_change(&entry.data))
            && message.commit != 1;
        !opens
    }

    fn replaces_the_first_change(&self, message: &Message) -> bool {
        message.msg_type() == MessageType::MsgAppend
            && !self.held.catalogue.started
            && message.index == 1
            && message
                .entries
                .first()
                .is_some_and(|entry| !is_first_change(&entry.data))
    }

    fn carries_first_past_the_opening(&self, message: &Message) -> bool {
        message.msg_type() == MessageType::MsgAppend
            && message.index > 0
            && first_of(message).is_some()
            && self.raft.holds_entry(message.index, message.log_term)
    }

    fn talked(
        &mut self,
        now: Time,
        from: PeerId,
        bytes: &[u8],
        with: Option<HeldCopy>,
        outs: &mut Vec<Out>,
    ) {
        if bytes.len() > self.settings.most_talk + MOST_AROUND_A_MESSAGE {
            self.refuse_count("too large");
            return;
        }
        let Ok(talk) = minicbor::decode::<Talk>(bytes) else {
            self.refuse_count("unreadable");
            return;
        };
        if talk.message.len() > self.settings.most_talk {
            self.refuse_count("too large");
            return;
        }
        let Some(id) = self.raft_id(&from) else {
            self.refuse_count("stranger");
            return;
        };
        if *talk.from != from || *talk.to != self.me {
            self.refuse_count("stranger");
            return;
        }
        if talk.list != self.name {
            self.refuse_count("another list");
            return;
        }
        let may_take_over = match talk.mark {
            Mark::AskStuck { term, last_lease } => {
                if self.raft.term() == term && self.agrees(now, last_lease) {
                    self.counts.stuck_agreements += 1;
                    self.say(
                        from,
                        Mark::AgreeStuck { term, last_lease },
                        Vec::new(),
                        outs,
                    );
                } else {
                    self.refuse_count("not stuck");
                }
                return;
            }
            Mark::AgreeStuck { term, last_lease } => {
                self.call_vote(now, term, last_lease);
                self.finish(now, outs);
                return;
            }
            Mark::CallStuck { last_lease } => self.agrees(now, last_lease),
            Mark::StepBack => true,
            Mark::No => false,
            Mark::AskCopy
            | Mark::HasCopy { .. }
            | Mark::WantPiece { .. }
            | Mark::Piece { .. }
            | Mark::NoPiece { .. }
            | Mark::Whole { .. } => {
                self.refuse_count("not for the catalogue");
                return;
            }
        };
        let Ok(message) = Message::decode(talk.message.as_slice()) else {
            self.refuse_count("Unreadable");
            return;
        };
        if self.opens_unlike_raft(&message) {
            self.refuse_count("an opening Raft does not make");
            return;
        }
        if self.replaces_the_first_change(&message) {
            self.refuse_count("a first change replaced");
            return;
        }
        if self.carries_first_past_the_opening(&message) {
            self.refuse_count("a first change past the opening of the log");
            return;
        }
        if let Some(copy) = with {
            let named = first_of(&message) == Some(Some(copy.key));
            if !named || !self.takes_first(&from, &message) {
                self.refuse_count("first change too late");
                return;
            }
            self.raft.save_along(Write::Copy(Some(copy.clone())));
            self.held.copy = Some(copy);
        }
        match self
            .raft
            .receive_message(id, message, may_take_over, &self.held)
        {
            Ok(MessageType::MsgTimeoutNow) => self.take_over_term = Some(self.raft.term()),
            Ok(_) => {}
            Err(Refused::Stopped) => {
                if let Some(stopped) = self.raft.stopped().cloned() {
                    self.fail(stopped, outs);
                }
                return;
            }
            Err(refused) => {
                self.refuse_count(&format!("{refused:?}"));
                return;
            }
        }
        self.finish(now, outs);
    }

    pub fn input(&mut self, now: Time, from: PeerId, bytes: &[u8]) -> Vec<Out> {
        if self.stopped.is_some() {
            let work = minicbor::decode::<Input>(bytes)
                .map(|input| work_of(&input))
                .unwrap_or_default();
            return vec![Out::Answer {
                to: from,
                answer: Answer::Refused {
                    work,
                    why: Why::Stopped,
                },
            }];
        }
        self.guard(|me, outs| me.took_input(now, from, bytes, outs))
    }

    fn took_input(&mut self, now: Time, from: PeerId, bytes: &[u8], outs: &mut Vec<Out>) {
        if bytes.len() > self.settings.most_input {
            self.refuse_count("too large");
            return;
        }
        let Some(input) = minicbor::decode::<Input>(bytes)
            .ok()
            .filter(Input::is_sound)
        else {
            self.refuse_count("unreadable");
            return;
        };
        let peer = match &input {
            Input::Ask(ask) => Some(*ask.peer),
            Input::Watch(watch) => Some(*watch.peer),
            Input::GiveBack(_) | Input::Request(_) => None,
        };
        if peer.is_some_and(|peer| peer != from) {
            self.refuse_count("for another");
            return;
        }
        if self.active.is_none() {
            match &input {
                Input::Ask(ask) => self.hear(now, ask.none_from),
                Input::Watch(watch) => self.hear(now, watch.none_from),
                Input::GiveBack(back) => self.hear(now, back.none_from),
                Input::Request(_) => {}
            }
            outs.push(Out::Answer {
                to: from,
                answer: self.not_active(work_of(&input)),
            });
            return;
        }
        match input {
            Input::Watch(watch) => self.watch(now, from, watch, outs),
            input => self.hold(from, input, bytes.len(), outs),
        }
        self.finish(now, outs);
    }

    fn hold(&mut self, from: PeerId, input: Input, size: usize, outs: &mut Vec<Out>) {
        self.next_context += 1;
        let context = self.next_context;
        let most = self.settings.most_talk;
        let Some(active) = self.active.as_mut() else {
            return;
        };
        active.waiting.push_back(Waiting {
            context,
            from,
            input,
            size,
        });
        active.waiting_bytes += size;
        let mut dropped = 0;
        while active.waiting_bytes > most
            && let Some(oldest) = active.waiting.pop_front()
        {
            active.waiting_bytes -= oldest.size;
            dropped += 1;
        }
        self.counts.inputs_dropped += dropped;
        self.confirm(context, outs);
    }

    fn confirm(&mut self, context: u64, outs: &mut Vec<Out>) {
        match self.raft.confirm_active(context.to_be_bytes().to_vec()) {
            Ok(true) => {}
            Ok(false) => {
                if let Some(active) = self.active.as_mut() {
                    active.unconfirmed = Some(context);
                }
            }
            Err(stopped) => self.fail(stopped, outs),
        }
    }

    fn release(&mut self, now: Time, outs: &mut Vec<Out>) -> bool {
        let mut released = false;
        if let Some(active) = self.active.as_mut()
            && active.ready
            && let Some(context) = active.unconfirmed.take()
        {
            self.confirm(context, outs);
            released = true;
        }
        loop {
            let applied = self.raft.applied();
            if self.stopped.is_some() || self.raft.is_transferring() {
                return released;
            }
            let Some(active) = self.active.as_mut() else {
                return released;
            };
            if !active.ready {
                return released;
            }
            let Some(&(context, index)) = active.confirmed.front() else {
                return released;
            };
            if applied < index {
                return released;
            }
            if active
                .waiting
                .front()
                .is_none_or(|waiting| waiting.context > context)
            {
                active.confirmed.pop_front();
                continue;
            }
            let Waiting {
                from, input, size, ..
            } = active.waiting.pop_front().expect("checked above");
            active.waiting_bytes -= size;
            released = true;
            match input {
                Input::Ask(ask) => self.ask(now, from, ask, outs),
                Input::GiveBack(back) => self.give_back(now, from, back, outs),
                Input::Request(request) => self.take_request(now, from, request, outs),
                Input::Watch(watch) => self.watch(now, from, watch, outs),
            }
        }
    }

    pub fn set_rate(&mut self, now: Time, site: &str, pace: Pace) -> Vec<Out> {
        self.guard(|me, outs| me.rate_set(now, site, pace, outs))
    }

    fn rate_set(&mut self, now: Time, site: &str, pace: Pace, outs: &mut Vec<Out>) {
        if self.active.as_ref().is_some_and(|active| active.ready) && pace.is_sound() {
            let change = Change::RateSet {
                site: site.to_owned(),
                pace,
            };
            let act = Act::Rate {
                site: site.to_owned(),
                pace: pace.thousandths(),
            };
            self.propose(now, change, act, outs);
        }
        self.finish(now, outs);
    }

    fn propose(&mut self, now: Time, change: Change, act: Act, outs: &mut Vec<Out>) -> bool {
        let data = minicbor::to_vec(Entry { at: now, change }).expect("an entry encodes");
        match self.raft.propose(data) {
            Ok(Some((index, term))) => {
                if let Some(active) = self.active.as_mut() {
                    active.pending.insert(index, Pending { term, at: now, act });
                }
                true
            }
            Ok(None) => {
                self.answer_lost(act, outs);
                false
            }
            Err(stopped) => {
                self.answer_lost(act, outs);
                self.fail(stopped, outs);
                false
            }
        }
    }

    fn answer_lost(&self, act: Act, outs: &mut Vec<Out>) {
        let mut send = |to: PeerId, work: Work| {
            outs.push(Out::Answer {
                to,
                answer: self.not_active(work),
            })
        };
        match act {
            Act::Lease { ask, given, .. } => send(
                *ask.peer,
                Work {
                    crawl: Some(given.crawl),
                    lease: Some(given.lease),
                    ask: Some(ask.number),
                    ..Work::default()
                },
            ),
            Act::Return {
                to, crawl, lease, ..
            }
            | Act::Late { to, crawl, lease } => send(
                to,
                Work {
                    crawl: Some(crawl),
                    lease: Some(lease),
                    ..Work::default()
                },
            ),
            Act::Request { to, id } => {
                for peer in to {
                    send(
                        peer,
                        Work {
                            crawl_request: Some(id.clone()),
                            ..Work::default()
                        },
                    );
                }
            }
            Act::RanOut { .. } | Act::Rate { .. } => {}
        }
    }

    fn fail(&mut self, stopped: Stopped, outs: &mut Vec<Out>) {
        self.step_down(outs);
        self.stopped = Some(stopped);
    }

    fn step_down(&mut self, outs: &mut Vec<Out>) {
        self.stepping_back = None;
        let Some(mut active) = self.active.take() else {
            return;
        };
        for (_, pending) in std::mem::take(&mut active.pending) {
            self.answer_lost(pending.act, outs);
        }
        for comer in active.comers.into_values().flatten() {
            outs.push(Out::Answer {
                to: *comer.ask.peer,
                answer: self.not_active(Work {
                    ask: Some(comer.ask.number),
                    ..Work::default()
                }),
            });
        }
        for waiting in active.waiting {
            outs.push(Out::Answer {
                to: waiting.from,
                answer: self.not_active(work_of(&waiting.input)),
            });
        }
        for (peer, ..) in active.watchers {
            outs.push(Out::Answer {
                to: peer,
                answer: self.not_active(Work::default()),
            });
        }
    }

    fn lease_given(&self, site: &str, id: LeaseId) -> Option<LeaseGiven> {
        let known = self.held.catalogue.site(site)?;
        let lease = known.out.get(&id)?;
        let crawl = known.crawl(&lease.crawl)?;
        Some(LeaseGiven {
            site: site.to_owned(),
            crawl: lease.crawl.clone(),
            lease: id,
            ask: lease.ask,
            fetches: fetches(crawl, &lease.items),
            pace: lease.pace,
            lasts: lease.lasts,
        })
    }

    fn send_held_lease(&mut self, to: PeerId, site: &str, id: LeaseId, outs: &mut Vec<Out>) {
        let Some(given) = self.lease_given(site, id) else {
            return;
        };
        self.acted
            .push((self.raft.term(), Answer::Lease(given.clone())));
        outs.push(Out::Answer {
            to,
            answer: Answer::Lease(given),
        });
    }

    fn ask(&mut self, now: Time, from: PeerId, ask: Ask, outs: &mut Vec<Out>) {
        let work = Work {
            ask: Some(ask.number),
            ..Work::default()
        };
        let refuse = |why: Why, work: Work| Out::Answer {
            to: from,
            answer: Answer::Refused { work, why },
        };
        if !self.shelf.holds(&ask.site) {
            outs.push(refuse(Why::OtherShelf, work));
            return;
        }
        let Some(site) = self.held.catalogue.site(&ask.site) else {
            outs.push(refuse(Why::NoWork, work));
            return;
        };
        if let Some(id) = site.lease_of(&from) {
            let ending = self
                .active
                .as_ref()
                .is_some_and(|active| active.ending.contains(&id));
            let older = site.lease(id).is_some_and(|lease| ask.number < lease.ask);
            if !ending && !older {
                self.send_held_lease(from, &ask.site, id, outs);
            }
            return;
        }
        if !rules::may_fetch(&ask, site.members()) {
            outs.push(refuse(Why::SiteMinimum, work));
            return;
        }
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if active.has_lease_in_flight(&from, &ask.site) {
            return;
        }
        let comers = active.comers.entry(ask.site.clone()).or_default();
        match comers.iter_mut().find(|comer| *comer.ask.peer == from) {
            Some(earlier) if ask.number > earlier.ask.number => {
                outs.push(refuse(
                    Why::AskedAgain,
                    Work {
                        ask: Some(earlier.ask.number),
                        ..Work::default()
                    },
                ));
                earlier.ask = ask;
            }
            Some(_) => {}
            None => comers.push_back(Comer { ask, came_at: now }),
        }
    }

    fn give_back(&mut self, now: Time, from: PeerId, back: GiveBack, outs: &mut Vec<Out>) {
        let work = Work {
            crawl: Some(back.crawl.clone()),
            lease: Some(back.lease),
            ..Work::default()
        };
        let refuse = |why: Why| Out::Answer {
            to: from,
            answer: Answer::Refused {
                work: work.clone(),
                why,
            },
        };
        let Some(site) = self.held.catalogue.site(&back.site) else {
            outs.push(refuse(Why::UnknownLease));
            return;
        };
        let Some(lease) = site.lease(back.lease) else {
            outs.push(refuse(Why::UnknownLease));
            return;
        };
        if *lease.peer != from || lease.crawl != back.crawl {
            outs.push(refuse(Why::NotYours));
            return;
        }
        let accepted = Answer::Accepted {
            crawl: back.crawl.clone(),
            lease: back.lease,
        };
        let late = Answer::RefusedLate {
            crawl: back.crawl.clone(),
            lease: back.lease,
        };
        match lease.ended.map(|end| end.how) {
            Some(How::Returned) => {
                self.acted.push((self.raft.term(), accepted.clone()));
                outs.push(Out::Answer {
                    to: from,
                    answer: accepted,
                });
            }
            Some(How::RefusedLate) => outs.push(Out::Answer {
                to: from,
                answer: late,
            }),
            Some(How::RanOut) => {
                let change = Change::LeaseRefusedLate {
                    site: back.site,
                    lease: back.lease,
                };
                let act = Act::Late {
                    to: from,
                    crawl: back.crawl,
                    lease: back.lease,
                };
                self.propose(now, change, act, outs);
            }
            None if lease.items.len() != back.outcomes.len() => outs.push(refuse(Why::BadReturn)),
            None => {
                let change = Change::LeaseReturned {
                    site: back.site.clone(),
                    lease: back.lease,
                    outcomes: back.outcomes,
                };
                let act = Act::Return {
                    to: from,
                    site: back.site,
                    crawl: back.crawl,
                    lease: back.lease,
                };
                self.propose(now, change, act, outs);
            }
        }
    }

    fn take_request(
        &mut self,
        now: Time,
        from: PeerId,
        request: CrawlRequest,
        outs: &mut Vec<Out>,
    ) {
        let work = Work {
            crawl_request: Some(request.id.clone()),
            ..Work::default()
        };
        let refuse = |why: Why| Out::Answer {
            to: from,
            answer: Answer::Refused {
                work: work.clone(),
                why,
            },
        };
        let pattern_site = match start_of(&request) {
            Start::Bad(why) => {
                outs.push(refuse(Why::BadPattern(why)));
                return;
            }
            Start::OtherSite => {
                outs.push(refuse(Why::BadStart));
                return;
            }
            Start::Good(pattern, _) => site_of(&pattern.start()),
        };
        if request.limit == Some(0) {
            outs.push(refuse(Why::BadLimit));
            return;
        }
        let Some(site) = pattern_site.filter(|site| self.shelf.holds(site)) else {
            outs.push(refuse(Why::OtherShelf));
            return;
        };
        if let Some((_, crawl)) = self.held.catalogue.crawl_of_request(&request.id) {
            let receipt = Answer::Receipt {
                crawl_request: request.id.clone(),
                crawl: crawl.id.clone(),
            };
            self.acted.push((self.raft.term(), receipt.clone()));
            outs.push(Out::Answer {
                to: from,
                answer: receipt,
            });
            return;
        }
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if let Some(index) = active.starting.get(&request.id)
            && let Some(Pending {
                act: Act::Request { to, .. },
                ..
            }) = active.pending.get_mut(index)
        {
            if !to.contains(&from) {
                to.push(from);
            }
            return;
        }
        let limit = request
            .limit
            .unwrap_or(self.settings.ceiling)
            .min(self.settings.ceiling);
        let change = match self
            .held
            .catalogue
            .site(&site)
            .and_then(|known| known.covering(&request, limit))
        {
            Some(crawl) => Change::RequestJoined {
                crawl: crawl.id.clone(),
                request: request.clone(),
            },
            None => Change::CrawlStarted {
                request: request.clone(),
            },
        };
        let id = request.id.clone();
        let act = Act::Request {
            to: vec![from],
            id: id.clone(),
        };
        if self.propose(now, change, act, outs) {
            let index = self.raft.last_index();
            if let Some(active) = self.active.as_mut() {
                active.starting.insert(id, index);
            }
        }
    }

    fn watch(&mut self, now: Time, from: PeerId, watch: Watch, outs: &mut Vec<Out>) {
        self.refresh_board(now);
        if watch.version != self.board.version {
            outs.push(Out::Answer {
                to: from,
                answer: self.board_answer(now),
            });
            return;
        }
        let Some(active) = self.active.as_mut() else {
            return;
        };
        active.watchers.retain(|(peer, ..)| *peer != from);
        active.watchers.push((from, now, watch.version));
    }

    fn finish(&mut self, now: Time, outs: &mut Vec<Out>) {
        loop {
            if self.stopped.is_some() {
                return;
            }
            let opening = (!self.held.catalogue.started).then(|| {
                let copy = self.held.copy.as_ref().map(|held| held.key);
                let entry = Entry {
                    at: now,
                    change: Change::Started { copy },
                };
                minicbor::to_vec(entry).expect("an entry encodes")
            });
            let done = match self.raft.ready(&mut self.held, opening.as_deref()) {
                Ok(done) => done,
                Err(stopped) => {
                    self.fail(stopped, outs);
                    return;
                }
            };
            if self.held.unreadable {
                self.fail(Stopped("a whole copy could not be read".to_owned()), outs);
                return;
            }
            if self.held.missing_copy {
                self.fail(
                    Stopped("a first change whose copy it does not hold".to_owned()),
                    outs,
                );
                return;
            }
            for message in done.messages {
                self.send(message, now, outs);
            }
            self.update_role(now, outs);
            if let Some(active) = self.active.as_mut() {
                for (context, index) in done.confirmed {
                    if let Ok(bytes) = <[u8; 8]>::try_from(context.as_slice()) {
                        active
                            .confirmed
                            .push_back((u64::from_be_bytes(bytes), index));
                    }
                }
            }
            self.after_apply(now, outs);
            let released = self.release(now, outs);
            if !(self.serve(now, outs) || released) {
                break;
            }
        }
        self.refresh_board(now);
        self.answer_watchers(now, outs);
    }

    fn send(&mut self, mut message: Message, now: Time, outs: &mut Vec<Out>) {
        let Some(to) = message
            .to
            .checked_sub(1)
            .and_then(|position| self.line.get(position as usize))
            .copied()
        else {
            return;
        };
        if let Some(snapshot) = message.snapshot.as_mut() {
            let bytes = std::mem::take(&mut snapshot.data);
            let meta = snapshot.metadata.clone().unwrap_or_default();
            let order = CopyOrder {
                list: self.name,
                term: meta.term,
                index: meta.index,
            };
            let key = CopyKey::of(order, &bytes);
            if key.length > self.settings.most_copy {
                self.counts.whole_copies_too_large += 1;
                return;
            }
            let taking = self.settings.copy_ask_again.saturating_mul(2);
            if self
                .giving
                .get(&to)
                .is_some_and(|(given, at)| given.key != key && now.saturating_sub(*at) < taking)
            {
                return;
            }
            self.giving.insert(to, (HeldCopy { key, bytes }, now));
            self.say(to, Mark::Whole { copy: key }, encode(&message), outs);
            return;
        }
        let asks_vote = matches!(
            message.msg_type(),
            MessageType::MsgRequestVote | MessageType::MsgRequestPreVote
        );
        let first = asks_vote && self.holds_first();
        let votes = message.msg_type == MessageType::MsgRequestVote as i32;
        let mark = match self.stuck_call {
            Some((term, last_lease)) if votes && message.term == term => {
                Mark::CallStuck { last_lease }
            }
            _ if votes && Some(message.term) == self.take_over_term => Mark::StepBack,
            _ => Mark::No,
        };
        self.say_first(to, mark, encode(&message), first, outs);
    }

    fn update_role(&mut self, now: Time, outs: &mut Vec<Out>) {
        let active = self.raft.active();
        if active != self.active_seen {
            self.active_seen = active;
            self.work_mark = now;
            self.told_at = None;
        }
        let term = self.raft.term();
        let voted_in = self.raft.is_active();
        if self
            .active
            .as_ref()
            .is_some_and(|active| !voted_in || active.term != term)
        {
            self.step_down(outs);
        }
        if voted_in && self.active.is_none() {
            self.active = Some(Active::new(term));
        }
    }

    fn after_apply(&mut self, now: Time, outs: &mut Vec<Out>) {
        let applied = std::mem::take(&mut self.held.applied);
        if std::mem::take(&mut self.held.took_whole_copy)
            && self.held.catalogue.has_waiting_with_room()
        {
            self.work_mark = now;
        }
        for done in &applied {
            let handed = done.took
                && matches!(
                    done.entry,
                    Some(Entry {
                        change: Change::LeaseHanded { .. },
                        ..
                    })
                );
            if done.started_waiting || handed {
                self.work_mark = now;
            }
            let Some(active) = self.active.as_mut() else {
                continue;
            };
            if done.term == active.term && !active.ready && self.held.catalogue.started {
                active.ready = true;
                for (name, site) in &self.held.catalogue.sites {
                    for (id, lease) in &site.out {
                        let due = now.saturating_add(self.settings.held_for(lease.lasts));
                        active.due.entry(*id).or_insert((name.clone(), due));
                    }
                }
            }
            let mine = active.pending.remove(&done.index);
            if let Some(pending) = &mine {
                active.forget(pending);
            }
            if let Some(Entry { change, .. }) = &done.entry {
                match change {
                    Change::LeaseHanded { site, lasts, .. } if done.took && active.ready => {
                        let from = mine
                            .as_ref()
                            .filter(|pending| pending.term == done.term)
                            .map_or(now, |pending| pending.at);
                        let due = from.saturating_add(self.settings.held_for(*lasts));
                        let id = LeaseId {
                            list: self.name,
                            number: done.index,
                        };
                        active.due.insert(id, (site.clone(), due));
                    }
                    Change::LeaseReturned { lease, .. }
                    | Change::LeaseRanOut { lease, .. }
                    | Change::LeaseRefusedLate { lease, .. }
                        if !self
                            .held
                            .catalogue
                            .sites
                            .values()
                            .any(|site| site.out.contains_key(lease)) =>
                    {
                        active.due.remove(lease);
                    }
                    _ => {}
                }
            }
            match mine {
                Some(pending) if pending.term == done.term => {
                    self.act(now, pending, done.took, outs)
                }
                Some(pending) => self.answer_lost(pending.act, outs),
                None => {}
            }
        }
        self.recent.extend(applied);
        self.note_leases(now);
        let applied_to = self.raft.applied();
        if let Some(active) = self.active.as_mut() {
            let skipped: Vec<u64> = active
                .pending
                .range(..=applied_to)
                .map(|(index, _)| *index)
                .collect();
            let lost: Vec<Pending> = skipped
                .into_iter()
                .filter_map(|index| active.pending.remove(&index))
                .collect();
            for pending in lost {
                if let Some(active) = self.active.as_mut() {
                    active.forget(&pending);
                }
                self.answer_lost(pending.act, outs);
            }
        }
    }

    fn act(&mut self, now: Time, pending: Pending, took: bool, outs: &mut Vec<Out>) {
        let term = pending.term;
        let answer =
            |to: PeerId, answer: Answer, acted: &mut Vec<(u64, Answer)>, outs: &mut Vec<Out>| {
                acted.push((term, answer.clone()));
                outs.push(Out::Answer { to, answer });
            };
        match pending.act {
            Act::Lease {
                ask,
                given,
                site,
                came_at,
                ..
            } => {
                if took {
                    answer(*ask.peer, Answer::Lease(*given), &mut self.acted, outs);
                } else if let Some(active) = self.active.as_mut() {
                    let comers = active.comers.entry(site).or_default();
                    if !comers.iter().any(|comer| *comer.ask.peer == *ask.peer) {
                        comers.push_front(Comer { ask, came_at });
                    }
                }
            }
            Act::Return {
                to,
                site,
                crawl,
                lease,
            } => {
                let how = self
                    .held
                    .catalogue
                    .site(&site)
                    .and_then(|known| known.lease(lease))
                    .and_then(|lease| lease.ended)
                    .map(|end| end.how);
                match how {
                    Some(How::Returned) => {
                        answer(to, Answer::Accepted { crawl, lease }, &mut self.acted, outs)
                    }
                    Some(How::RanOut) if !took => {
                        let change = Change::LeaseRefusedLate { site, lease };
                        let act = Act::Late { to, crawl, lease };
                        self.propose(now, change, act, outs);
                    }
                    _ => outs.push(Out::Answer {
                        to,
                        answer: Answer::RefusedLate { crawl, lease },
                    }),
                }
            }
            Act::Late { to, crawl, lease } => outs.push(Out::Answer {
                to,
                answer: Answer::RefusedLate { crawl, lease },
            }),
            Act::Request { to, id } => {
                let receipt = self
                    .held
                    .catalogue
                    .crawl_of_request(&id)
                    .map(|(_, crawl)| crawl.id.clone());
                for peer in to {
                    match &receipt {
                        Some(crawl) => answer(
                            peer,
                            Answer::Receipt {
                                crawl_request: id.clone(),
                                crawl: crawl.clone(),
                            },
                            &mut self.acted,
                            outs,
                        ),
                        None => outs.push(Out::Answer {
                            to: peer,
                            answer: Answer::Refused {
                                work: Work {
                                    crawl_request: Some(id.clone()),
                                    ..Work::default()
                                },
                                why: Why::BadStart,
                            },
                        }),
                    }
                }
            }
            Act::RanOut { .. } | Act::Rate { .. } => {}
        }
    }

    fn serve(&mut self, now: Time, outs: &mut Vec<Out>) -> bool {
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        if !active.ready {
            return false;
        }
        let mut proposed = false;
        let ran_out: Vec<(LeaseId, String)> = active
            .due
            .iter()
            .filter(|(id, (_, due))| *due <= now && !active.ending.contains(id))
            .map(|(id, (site, _))| (*id, site.clone()))
            .collect();
        for (lease, site) in ran_out {
            let change = Change::LeaseRanOut { site, lease };
            if self.propose(now, change, Act::RanOut { lease }, outs) {
                proposed = true;
                if let Some(active) = self.active.as_mut() {
                    active.ending.insert(lease);
                }
            }
        }
        if self.raft.is_transferring() {
            return proposed;
        }
        let sites: Vec<String> = self
            .active
            .as_ref()
            .map(|active| {
                active
                    .comers
                    .iter()
                    .filter(|(_, comers)| !comers.is_empty())
                    .map(|(site, _)| site.clone())
                    .collect()
            })
            .unwrap_or_default();
        for site in sites {
            while self.hand_one(now, &site, outs) {
                proposed = true;
            }
        }
        proposed
    }

    fn hand_one(&mut self, now: Time, name: &str, outs: &mut Vec<Out>) -> bool {
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        let Some(comers) = active.comers.get(name) else {
            return false;
        };
        let Some(chosen) = rules::choose(comers) else {
            return false;
        };
        let Some(site) = self.held.catalogue.site(name) else {
            return false;
        };
        let empty = BTreeSet::new();
        let taking = active.taking.get(name).unwrap_or(&empty);
        let free = active.free_pace(name, site);
        let waiting = site.waiting().saturating_sub(taking.len() as u64);
        let comer = &comers[chosen];
        let Some(terms) = rules::lease_terms(
            free,
            comer.ask.most_pace,
            waiting,
            comers.len() as u64,
            &self.settings,
        ) else {
            return false;
        };
        let picked = site
            .crawls
            .iter()
            .filter(|crawl| crawl.is_running())
            .find_map(|crawl| {
                let items: Vec<u32> = crawl
                    .waiting_items()
                    .filter(|index| !taking.contains(&(crawl.id.clone(), *index)))
                    .take(terms.pages as usize)
                    .collect();
                (!items.is_empty()).then_some((crawl, items))
            });
        let Some((crawl, items)) = picked else {
            return false;
        };
        let crawl_id = crawl.id.clone();
        let fetched = fetches(crawl, &items);
        let active = self.active.as_mut().expect("checked above");
        let comer = active
            .comers
            .get_mut(name)
            .and_then(|comers| comers.remove(chosen))
            .expect("chosen from the comers");
        let lease = LeaseId {
            list: self.name,
            number: self.raft.last_index() + 1,
        };
        let lasts = terms.lasts;
        let given = LeaseGiven {
            site: name.to_owned(),
            crawl: crawl_id.clone(),
            lease,
            ask: comer.ask.number,
            fetches: fetched,
            pace: terms.pace,
            lasts,
        };
        let change = Change::LeaseHanded {
            site: name.to_owned(),
            crawl: crawl_id.clone(),
            peer: comer.ask.peer,
            items: items.clone(),
            pace: terms.pace,
            lasts,
            ask: comer.ask.number,
        };
        let act = Act::Lease {
            site: name.to_owned(),
            crawl: crawl_id.clone(),
            items: items.clone(),
            pace: terms.pace.thousandths(),
            ask: comer.ask,
            came_at: comer.came_at,
            given: Box::new(given),
        };
        if !self.propose(now, change, act, outs) {
            return false;
        }
        let index = self.raft.last_index();
        let active = self.active.as_mut().expect("still active after proposing");
        if index != lease.number
            && let Some(Pending {
                act: Act::Lease { given, .. },
                ..
            }) = active.pending.get_mut(&index)
        {
            given.lease = LeaseId {
                list: self.name,
                number: index,
            };
        }
        let taking = active.taking.entry(name.to_owned()).or_default();
        for index in items {
            taking.insert((crawl_id.clone(), index));
        }
        *active.pace_taking.entry(name.to_owned()).or_default() += terms.pace.thousandths();
        true
    }

    fn site_now(&self, name: &str) -> Option<SiteNow> {
        let site = self.held.catalogue.site(name)?;
        let active = self.active.as_ref()?;
        let taking = active.taking.get(name).map_or(0, BTreeSet::len) as u64;
        Some(SiteNow {
            waiting: site.waiting().saturating_sub(taking),
            pending: site.pending(),
            free_pace: active.free_pace(name, site),
            members: site.members().len() as u64,
        })
    }

    fn refresh_board(&mut self, now: Time) {
        let mut shown = Vec::new();
        if self.active.as_ref().is_some_and(|active| active.ready) {
            for name in self.held.catalogue.sites.keys() {
                let Some(site) = self.site_now(name) else {
                    continue;
                };
                let room = rules::room(&site, &self.settings);
                if room > 0 {
                    shown.push((name.clone(), site.members, room, site.pending));
                }
            }
        }
        if shown != self.board.shown {
            for (name, ..) in &shown {
                self.board.since.entry(name.clone()).or_insert(now);
            }
            self.board
                .since
                .retain(|name, _| shown.iter().any(|(shown, ..)| shown == name));
            self.board.shown = shown;
            self.board.version += 1;
        }
    }

    pub fn board_version(&self) -> u64 {
        self.board.version
    }

    pub fn postings(&self, now: Time) -> Vec<Posting> {
        if self.stopped.is_some() {
            return Vec::new();
        }
        self.board
            .shown
            .iter()
            .map(|(site, members, room, left)| Posting {
                site: site.clone(),
                members: *members,
                room: *room,
                left: *left,
                waited: now.saturating_sub(self.board.since.get(site).copied().unwrap_or(now)),
            })
            .collect()
    }

    fn board_answer(&self, now: Time) -> Answer {
        Answer::Board {
            version: self.board.version,
            postings: self.postings(now),
        }
    }

    fn answer_watchers(&mut self, now: Time, outs: &mut Vec<Out>) {
        let version = self.board.version;
        let wait = self.settings.watch_wait;
        let answer = self.board_answer(now);
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let (due, stay): (Vec<_>, Vec<_>) = std::mem::take(&mut active.watchers)
            .into_iter()
            .partition(|(_, since, seen)| *seen != version || now.saturating_sub(*since) >= wait);
        active.watchers = stay;
        for (peer, ..) in due {
            outs.push(Out::Answer {
                to: peer,
                answer: answer.clone(),
            });
        }
    }
}

fn fetches(crawl: &Crawl, items: &[u32]) -> Vec<Fetch> {
    items
        .iter()
        .filter_map(|index| crawl.items.get(*index as usize))
        .map(|item| Fetch {
            address: item.address.clone(),
            linked: item.linked().to_owned(),
            follows: item.follows,
            keep: item.keep,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::PretendDisk;
    use crate::types::Outcome;

    const ME: PeerId = [1; 32];
    const MEMBER: PeerId = [7; 32];

    fn place(line: &[PeerId]) -> Place {
        Place {
            me: ME,
            line: line.to_vec(),
            name: ListName::default(),
            shelf: Shelf::whole_row(),
            settings: Settings::default(),
            seed: 1,
        }
    }

    struct One {
        librarian: Running<PretendDisk>,
        now: Time,
    }

    impl One {
        fn new() -> One {
            One::under(ListName::default())
        }

        fn under(name: ListName) -> One {
            let place = Place {
                name,
                ..place(&[ME])
            };
            let mut librarian = Running::start(place, PretendDisk::new(), 0, None).expect("starts");
            let mut now = 0;
            while !librarian.is_active() {
                now += 100;
                librarian.tick(now);
                assert!(now < 60_000, "one librarian becomes active alone");
            }
            One { librarian, now }
        }

        fn send(&mut self, from: PeerId, input: Input) -> Vec<Answer> {
            self.now += 10;
            let bytes = minicbor::to_vec(&input).expect("encodes");
            self.librarian
                .input(self.now, from, &bytes)
                .into_iter()
                .filter_map(|out| match out {
                    Out::Answer { answer, .. } => Some(answer),
                    Out::Talk { .. } => None,
                })
                .collect()
        }

        fn request(
            &mut self,
            id: &str,
            member: u8,
            edit: impl FnOnce(&mut CrawlRequest),
        ) -> Answer {
            let mut request = CrawlRequest {
                id: id.to_owned(),
                pattern: "example.com/*".to_owned(),
                from: None,
                limit: None,
                member: [member; 32].into(),
                requested_at: 0,
            };
            edit(&mut request);
            let mut answers = self.send(MEMBER, Input::Request(request));
            assert_eq!(answers.len(), 1, "{answers:?}");
            answers.remove(0)
        }

        fn ask(&mut self, peer: u8, number: u64, minimum: u64) -> Vec<Answer> {
            self.ask_at(peer, number, minimum, Pace::per_second(1))
        }

        fn ask_at(&mut self, peer: u8, number: u64, minimum: u64, pace: Pace) -> Vec<Answer> {
            self.send(
                [peer; 32],
                Input::Ask(Ask {
                    peer: [peer; 32].into(),
                    member: [peer; 32].into(),
                    minimum,
                    most_pace: pace,
                    site: "example.com".to_owned(),
                    number,
                    none_from: None,
                }),
            )
        }

        fn give_back(&mut self, peer: u8, given: &LeaseGiven, links: usize) -> Vec<Answer> {
            let outcomes = given
                .fetches
                .iter()
                .map(|_| Outcome::Fetched {
                    flagged: false,
                    capture: None,
                    links: (0..links)
                        .map(|page| format!("https://example.com/{page}"))
                        .collect(),
                    jumps: Vec::new(),
                })
                .collect();
            self.send(
                [peer; 32],
                Input::GiveBack(GiveBack {
                    site: given.site.clone(),
                    crawl: given.crawl.clone(),
                    lease: given.lease,
                    outcomes,
                    none_from: None,
                }),
            )
        }
    }

    fn why(answer: &Answer) -> Option<&Why> {
        match answer {
            Answer::Refused { why, .. } => Some(why),
            _ => None,
        }
    }

    fn lease(answers: &[Answer]) -> LeaseGiven {
        answers
            .iter()
            .find_map(|answer| match answer {
                Answer::Lease(given) => Some(given.clone()),
                _ => None,
            })
            .expect("a lease")
    }

    #[test]
    fn a_crawl_request_is_refused_for_what_cannot_be_crawled_and_joined_by_its_normal_form() {
        let mut one = One::new();
        let refusals = [
            (
                "ftp",
                Some("ftp://example.com/"),
                None,
                Why::BadPattern(String::new()),
            ),
            (
                "password",
                Some("https://me:secret@example.com/"),
                None,
                Why::BadPattern(String::new()),
            ),
            (
                "other site",
                Some("https://other.test/"),
                None,
                Why::BadStart,
            ),
            ("no pages", None, Some(0), Why::BadLimit),
        ];
        for (id, from, limit, wanted) in refusals {
            let answer = one.request(id, 7, |request| {
                request.from = from.map(str::to_owned);
                request.limit = limit;
            });
            let got = why(&answer).cloned().expect("refused");
            assert_eq!(
                std::mem::discriminant(&got),
                std::mem::discriminant(&wanted),
                "{id}"
            );
        }
        let first = one.request("a", 7, |request| {
            request.from = Some("https://example.com/".to_owned())
        });
        assert!(
            matches!(first, Answer::Receipt { ref crawl, .. } if crawl == "a"),
            "{first:?}"
        );
        let joined = one.request("b", 8, |request| {
            request.from = Some("https://EXAMPLE.com:443/#top".to_owned());
        });
        assert!(
            matches!(joined, Answer::Receipt { ref crawl, .. } if crawl == "a"),
            "{joined:?}"
        );
        let again = one.request("a", 7, |_| {});
        assert!(
            matches!(again, Answer::Receipt { ref crawl, .. } if crawl == "a"),
            "{again:?}"
        );
        assert_eq!(
            one.librarian.catalogue().expect("running").sites["example.com"]
                .crawls
                .len(),
            1
        );
    }

    #[test]
    fn members_who_asked_count_after_their_crawl_ends_and_the_board_shows_them() {
        let mut one = One::new();
        one.request("a", 7, |request| request.limit = Some(1));
        let version = one.librarian.board_version();
        let given = lease(&one.ask(30, 1, 0));
        one.give_back(30, &given, 0);
        let site = &one.librarian.catalogue().expect("running").sites["example.com"];
        assert!(site.crawls.iter().all(|crawl| !crawl.is_running()));
        assert!(one.librarian.board_version() != version);
        one.request("b", 8, |_| {});
        let postings = one.librarian.postings(one.now);
        assert_eq!(postings.len(), 1);
        assert_eq!(postings[0].members, 2);
        let version = one.librarian.board_version();
        one.request("c", 9, |request| {
            request.pattern = "example.com/x/*".to_owned()
        });
        assert!(
            one.librarian.board_version() != version,
            "a third member changes the board"
        );
        let given = lease(&one.ask(31, 1, 3));
        assert_eq!(given.site, "example.com");
        let refused = one.ask(32, 1, 4);
        assert_eq!(why(&refused[0]), Some(&Why::SiteMinimum));
    }

    #[test]
    fn a_peer_that_asks_again_is_given_the_same_lease() {
        let mut one = One::new();
        one.request("a", 7, |_| {});
        let first = lease(&one.ask(30, 1, 0));
        one.give_back(30, &first, 30);
        let given = lease(&one.ask(30, 2, 0));
        let again = lease(&one.ask(30, 3, 0));
        assert_eq!(again, given);
        assert_eq!(again.ask, 2);
        assert_eq!(one.ask(30, 1, 0), Vec::new());
    }

    #[test]
    fn a_site_whose_free_pace_is_less_than_one_peers_is_posted_and_leased() {
        let mut one = One::new();
        one.request("a", 7, |_| {});
        let now = one.now;
        one.librarian.set_rate(now, "example.com", Pace(500));
        assert_eq!(one.librarian.postings(one.now).len(), 1);
        let given = lease(&one.ask(30, 1, 0));
        assert_eq!(given.pace, Pace(500));
        assert!(one.librarian.postings(one.now).is_empty());
    }

    #[test]
    fn pages_that_wait_on_a_site_with_no_room_are_not_work_owed() {
        let mut one = One::new();
        one.request("a", 7, |_| {});
        let start = lease(&one.ask(30, 1, 0));
        one.give_back(30, &start, 30);
        let now = one.now;
        one.librarian.set_rate(now, "example.com", Pace(1));
        let slow = lease(&one.ask(31, 1, 0));
        assert_eq!((slow.pace, slow.lasts), (Pace(1), 1_060_000));
        let handed = one.now;
        let wait = one.librarian.settings.stuck_wait;
        assert!(!one.librarian.judges_stuck(handed + wait + 1));
        let past = handed + one.librarian.settings.held_for(slow.lasts);
        assert!(one.librarian.judges_stuck(past + wait));
    }

    #[test]
    fn a_peer_too_slow_for_a_whole_lease_gets_one_address_and_holds_up_nobody() {
        let mut one = One::new();
        one.request("a", 7, |_| {});
        let start = lease(&one.ask(30, 1, 0));
        one.give_back(30, &start, 30);
        assert!(one.ask_at(31, 1, 0, Pace(0)).is_empty());
        let slow = lease(&one.ask_at(32, 1, 0, Pace(1)));
        assert_eq!(
            (slow.fetches.len(), slow.pace, slow.lasts),
            (1, Pace(1), 1_060_000)
        );
        let next = lease(&one.ask(33, 1, 0));
        assert!(next.fetches.len() > 1, "{next:?}");
    }

    #[test]
    fn only_a_shelfs_librarians_start_one_and_a_site_off_the_shelf_is_refused() {
        let empty = Running::start(place(&[]), PretendDisk::new(), 0, None);
        assert!(empty.is_err());
        let shelf = Shelf {
            from: "com.a".to_owned(),
            to: Some("com.m".to_owned()),
        };
        assert!(shelf.holds("example.com") && shelf.holds("a.com"));
        assert!(!shelf.holds("zebra.com") && !shelf.holds("example.org"));
        let mut one = One::new();
        one.librarian.shelf = shelf;
        let answer = one.request("z", 7, |request| request.pattern = "zebra.com/*".to_owned());
        assert_eq!(why(&answer), Some(&Why::OtherShelf));
    }

    #[test]
    fn a_librarian_that_starts_again_holds_what_was_committed_before_its_first_tick() {
        let mut one = One::new();
        one.request("a", 7, |_| {});
        let applied = one.librarian.applied();
        let disk = one.librarian.into_disk();
        let mut started = Running::start(place(&[ME]), disk, one.now, None).expect("starts");
        assert_eq!(started.applied(), applied);
        let catalogue = started.catalogue().expect("running");
        assert!(catalogue.crawl_of_request("a").is_some());
        started.tick(one.now + 100);
        let again: Vec<u64> = started
            .take_applied()
            .iter()
            .map(|done| done.index)
            .filter(|index| *index <= applied)
            .collect();
        assert_eq!(
            again,
            Vec::<u64>::new(),
            "entries replayed at start handed out again"
        );
    }

    struct Unreadable;

    impl Disk for Unreadable {
        fn load(&self) -> crate::disk::Saved {
            panic!("the disk cannot be read")
        }

        fn save_whole(
            &mut self,
            _unit: Vec<crate::disk::Write>,
        ) -> Result<(), crate::disk::DiskFailed> {
            Ok(())
        }
    }

    #[test]
    fn a_stopped_librarian_serves_nothing_and_says_so() {
        let mut one = One::new();
        one.request("a", 7, |_| {});
        assert_eq!(one.librarian.postings(one.now).len(), 1);
        one.librarian.disk_mut().break_next_save();
        let request = CrawlRequest {
            id: "b".to_owned(),
            pattern: "example.com/x/*".to_owned(),
            from: None,
            limit: None,
            member: [8; 32].into(),
            requested_at: 0,
        };
        assert!(one.send(MEMBER, Input::Request(request)).is_empty());
        assert!(one.librarian.stopped().is_some());
        assert!(one.librarian.catalogue().is_none());
        assert!(one.librarian.postings(one.now).is_empty());
        let answers = one.ask(30, 4, 0);
        assert!(
            matches!(&answers[..], [Answer::Refused { work, why: Why::Stopped }] if work.ask == Some(4)),
            "{answers:?}"
        );
        let started = crate::librarian::Librarian::start(
            ME,
            Shelf::whole_row(),
            Settings::default(),
            Unreadable,
            1,
            0,
            crate::librarian::Lists {
                fixed: vec![crate::librarian::first_list(&[ME])],
                complete_from: Some(ListName::default()),
                kept_from: ListName::default(),
            },
        );
        assert!(started.is_err());
    }

    #[test]
    fn a_return_of_a_lease_of_an_older_list_whose_number_is_used_again_is_refused() {
        let later = ListName {
            restarts: 0,
            shift: 1,
        };
        let mut one = One::under(later);
        one.request("a", 7, |_| {});
        let given = lease(&one.ask(30, 1, 0));
        assert_eq!(given.lease.list, later);
        let older = LeaseGiven {
            lease: LeaseId {
                list: ListName::default(),
                number: given.lease.number,
            },
            ..given.clone()
        };
        let refused = one.give_back(30, &older, 0);
        assert_eq!(why(&refused[0]), Some(&Why::UnknownLease));
        let site = &one.librarian.catalogue().expect("running").sites["example.com"];
        assert!(site.out.contains_key(&given.lease));
    }
}
