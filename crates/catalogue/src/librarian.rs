use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};

use minicbor::bytes::{ByteArray, ByteVec};
use prost::Message as _;
use raft::eraftpb::{Message, MessageType};

use crate::catalogue::{Catalogue, How, Start, start_of};
use crate::disk::Disk;
use crate::raft::{Applies, Raft, Refused, Stopped, Timing, encode};
use crate::rules::{self, Comer, SiteNow};
use crate::types::{
    Answer, Ask, Change, CrawlRequest, Entry, Fetch, GiveBack, Input, LeaseGiven, LeaseId, Out,
    Pace, PeerId, Posting, Settings, Stuck, Talk, Time, Watch, Why, Work,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    pub index: u64,
    pub term: u64,
    pub entry: Option<Entry>,
    pub took: bool,
}

struct Held {
    catalogue: Catalogue,
    applied: Vec<Applied>,
    unreadable: bool,
}

impl Applies for Held {
    fn apply(&mut self, index: u64, term: u64, data: &[u8]) {
        let entry = (!data.is_empty())
            .then(|| Entry::decode_sound(data))
            .flatten();
        let took = entry
            .as_ref()
            .is_some_and(|entry| self.catalogue.apply(index, entry));
        self.applied.push(Applied {
            index,
            term,
            entry,
            took,
        });
    }

    fn whole_copy(&self) -> Vec<u8> {
        self.catalogue.to_bytes()
    }

    fn take_whole_copy(&mut self, data: &[u8]) {
        match Catalogue::from_bytes(data) {
            Some(catalogue) => self.catalogue = catalogue,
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
        given: LeaseGiven,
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
    Rate,
}

struct Pending {
    term: u64,
    at: Time,
    act: Act,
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
            Act::Return { .. } | Act::Late { .. } | Act::Rate => {}
        }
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
    pub stuck_calls: u64,
    pub transfers: u64,
}

pub struct Librarian<D: Disk> {
    me: PeerId,
    line: Vec<PeerId>,
    shelf: Shelf,
    settings: Settings,
    raft: Raft<D>,
    held: Held,
    active: Option<Active>,
    ticked: Time,
    leader_seen: Option<u64>,
    work_mark: Time,
    told_at: Option<Time>,
    asked_at: Option<Time>,
    stuck_term: Option<u64>,
    board: Board,
    stopped: Option<Stopped>,
    counts: Counts,
    acted: Vec<(u64, Answer)>,
    recent: Vec<Applied>,
}

impl<D: Disk> Librarian<D> {
    pub fn start(
        me: PeerId,
        line: &[PeerId],
        shelf: Shelf,
        settings: Settings,
        disk: D,
        seed: u64,
        now: Time,
    ) -> Result<Librarian<D>, Stopped> {
        let position = line
            .iter()
            .position(|peer| *peer == me)
            .ok_or_else(|| Stopped("not one of the shelf's librarians".to_owned()))?;
        let mut held = Held {
            catalogue: Catalogue::new(settings.site_pace, settings.ceiling),
            applied: Vec::new(),
            unreadable: false,
        };
        let timing = Timing {
            heartbeat_ticks: settings.heartbeat_ticks,
            election_ticks: settings.election_ticks,
            compact_after: settings.compact_after,
            most_message: settings.most_talk,
        };
        let voters: Vec<u64> = (1..=line.len() as u64).collect();
        let raft = Raft::start(position as u64 + 1, &voters, disk, timing, seed, &mut held)?;
        if held.unreadable {
            return Err(Stopped("its own whole copy cannot be read".to_owned()));
        }
        Ok(Librarian {
            me,
            line: line.to_vec(),
            shelf,
            settings,
            raft,
            held,
            active: None,
            ticked: now,
            leader_seen: None,
            work_mark: now,
            told_at: None,
            asked_at: None,
            stuck_term: None,
            board: Board::default(),
            stopped: None,
            counts: Counts::default(),
            acted: Vec::new(),
            recent: Vec::new(),
        })
    }

    pub fn me(&self) -> PeerId {
        self.me
    }

    pub fn catalogue(&self) -> &Catalogue {
        &self.held.catalogue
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

    fn guard(&mut self, work: impl FnOnce(&mut Self, &mut Vec<Out>)) -> Vec<Out> {
        let mut outs = Vec::new();
        if self.stopped.is_some() {
            return outs;
        }
        self.recent.clear();
        self.acted.clear();
        let done = catch_unwind(AssertUnwindSafe(|| work(&mut *self, &mut outs)));
        if let Err(payload) = done {
            let why = payload
                .downcast_ref::<&str>()
                .map(|text| text.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a panic".to_owned());
            self.active = None;
            self.stopped = Some(Stopped(why));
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
                .map(|(index, _)| *index)
                .collect()
        })
    }

    pub fn active_peer(&self) -> Option<PeerId> {
        let leader = self.raft.leader()?;
        self.line.get(leader.checked_sub(1)? as usize).copied()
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
        self.held.catalogue.has_waiting()
            && now.saturating_sub(self.work_mark) >= self.settings.stuck_wait
    }

    fn hear(&mut self, now: Time, none_from: Option<ByteArray<32>>) {
        if none_from.is_some_and(|active| Some(*active) == self.active_peer()) {
            self.told_at = Some(now);
        }
    }

    fn told_recently(&self, now: Time) -> bool {
        self.told_at
            .is_some_and(|told| now.saturating_sub(told) < self.settings.stuck_wait)
    }

    fn call_if_stuck(&mut self, now: Time, outs: &mut Vec<Out>) {
        let rested = self
            .asked_at
            .is_none_or(|asked| now.saturating_sub(asked) >= self.settings.stuck_wait);
        if !(rested && self.told_recently(now) && self.judges_stuck(now)) {
            return;
        }
        self.asked_at = Some(now);
        self.counts.stuck_questions += 1;
        let others: Vec<PeerId> = self
            .line
            .iter()
            .copied()
            .filter(|peer| *peer != self.me)
            .collect();
        for peer in others {
            self.say(peer, Stuck::Ask, Vec::new(), outs);
        }
    }

    fn call_vote(&mut self, now: Time) {
        let asked = self
            .asked_at
            .is_some_and(|asked| now.saturating_sub(asked) < self.settings.stuck_wait);
        if !(asked && self.active.is_none() && self.told_recently(now) && self.judges_stuck(now)) {
            return;
        }
        self.told_at = None;
        if let Ok(Some(term)) = self.raft.campaign_forced() {
            self.stuck_term = Some(term);
            self.counts.stuck_calls += 1;
        }
    }

    fn say(&mut self, to: PeerId, stuck: Stuck, message: Vec<u8>, outs: &mut Vec<Out>) {
        let talk = Talk {
            from: self.me.into(),
            to: to.into(),
            stuck,
            message: ByteVec::from(message),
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
        let me = self.raft.me();
        let to = (1..=self.line.len() as u64)
            .cycle()
            .skip(me as usize)
            .find(|id| *id != me)
            .expect("two or more librarians");
        if self.raft.transfer(to).is_ok() {
            self.counts.transfers += 1;
        }
        self.finish(now, outs);
    }

    pub fn talk(&mut self, now: Time, from: PeerId, bytes: &[u8]) -> Vec<Out> {
        self.guard(|me, outs| me.talked(now, from, bytes, outs))
    }

    fn talked(&mut self, now: Time, from: PeerId, bytes: &[u8], outs: &mut Vec<Out>) {
        if bytes.len() > self.settings.most_talk {
            self.refuse_count("too large");
            return;
        }
        let Ok(talk) = minicbor::decode::<Talk>(bytes) else {
            self.refuse_count("unreadable");
            return;
        };
        let Some(id) = self.raft_id(&from) else {
            self.refuse_count("stranger");
            return;
        };
        if *talk.from != from || *talk.to != self.me {
            self.refuse_count("stranger");
            return;
        }
        let agrees = self.active.is_none() && self.judges_stuck(now);
        match talk.stuck {
            Stuck::No => {}
            Stuck::Ask => {
                if agrees {
                    self.say(from, Stuck::Agree, Vec::new(), outs);
                } else {
                    self.refuse_count("not stuck");
                }
                return;
            }
            Stuck::Agree => {
                self.call_vote(now);
                self.finish(now, outs);
                return;
            }
            Stuck::Call => {
                if !agrees {
                    self.refuse_count("not stuck");
                    return;
                }
            }
        }
        match self.raft.receive(id, &talk.message, &self.held) {
            Ok(()) => {}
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
        match input {
            Input::Ask(ask) => self.ask(now, from, ask, outs),
            Input::GiveBack(back) => self.give_back(now, from, back, outs),
            Input::Request(request) => self.take_request(now, from, request, outs),
            Input::Watch(watch) => self.watch(now, from, watch, outs),
        }
        self.finish(now, outs);
    }

    pub fn set_rate(&mut self, now: Time, site: &str, pace: Pace) -> Vec<Out> {
        self.guard(|me, outs| me.rate_set(now, site, pace, outs))
    }

    fn rate_set(&mut self, now: Time, site: &str, pace: Pace, outs: &mut Vec<Out>) {
        if self.active.is_some() && pace.is_sound() {
            let change = Change::RateSet {
                site: site.to_owned(),
                pace,
            };
            self.propose(now, change, Act::Rate, outs);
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
            Act::RanOut { .. } | Act::Rate => {}
        }
    }

    fn fail(&mut self, stopped: Stopped, outs: &mut Vec<Out>) {
        self.step_down(outs);
        self.stopped = Some(stopped);
    }

    fn step_down(&mut self, outs: &mut Vec<Out>) {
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
        for (peer, ..) in active.watchers {
            outs.push(Out::Answer {
                to: peer,
                answer: self.not_active(Work::default()),
            });
        }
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
        if *ask.peer != from {
            self.refuse_count("asked for another");
            return;
        }
        if self.active.is_none() {
            if ask
                .none_from
                .is_some_and(|active| Some(*active) == self.active_peer())
            {
                self.told_at = Some(now);
            }
            outs.push(Out::Answer {
                to: from,
                answer: self.not_active(work),
            });
            return;
        }
        if !self.shelf.holds(&ask.site) {
            outs.push(refuse(Why::OtherShelf, work));
            return;
        }
        let catalogue = &self.held.catalogue;
        let Some(site) = catalogue.site(&ask.site) else {
            outs.push(refuse(Why::NoWork, work));
            return;
        };
        if let Some(id) = site.lease_of(&from) {
            let lease = site.out.get(&id).expect("a holder's lease is out");
            if let Some(crawl) = site.crawl(&lease.crawl) {
                let given = LeaseGiven {
                    site: ask.site.clone(),
                    crawl: lease.crawl.clone(),
                    lease: id,
                    ask: lease.ask,
                    fetches: fetches(crawl, &lease.items),
                    pace: lease.pace,
                    lasts: lease.lasts,
                };
                self.acted
                    .push((self.raft.term(), Answer::Lease(given.clone())));
                outs.push(Out::Answer {
                    to: from,
                    answer: Answer::Lease(given),
                });
            }
            return;
        }
        if !rules::may_fetch(&ask, site.members()) {
            outs.push(refuse(Why::SiteMinimum, work));
            return;
        }
        let active = self.active.as_mut().expect("checked above");
        if active.has_lease_in_flight(&from, &ask.site) {
            return;
        }
        let comers = active.comers.entry(ask.site.clone()).or_default();
        if let Some(place) = comers.iter().position(|comer| *comer.ask.peer == from) {
            let earlier = comers.remove(place).expect("found above");
            if earlier.ask.number != ask.number {
                outs.push(refuse(
                    Why::AskedAgain,
                    Work {
                        ask: Some(earlier.ask.number),
                        ..Work::default()
                    },
                ));
            }
            comers.insert(
                place,
                Comer {
                    ask,
                    came_at: earlier.came_at,
                },
            );
        } else {
            comers.push_back(Comer { ask, came_at: now });
        }
    }

    fn give_back(&mut self, now: Time, from: PeerId, back: GiveBack, outs: &mut Vec<Out>) {
        let work = Work {
            crawl: Some(back.crawl.clone()),
            lease: Some(back.lease),
            ..Work::default()
        };
        if self.active.is_none() {
            outs.push(Out::Answer {
                to: from,
                answer: self.not_active(work),
            });
            return;
        }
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
        if self.active.is_none() {
            outs.push(Out::Answer {
                to: from,
                answer: self.not_active(work.clone()),
            });
            return;
        }
        let (pattern_site, ()) = match start_of(&request) {
            Start::Bad(why) => {
                outs.push(refuse(Why::BadPattern(why)));
                return;
            }
            Start::OtherSite => {
                outs.push(refuse(Why::BadStart));
                return;
            }
            Start::Good(pattern, _) => (crate::catalogue::site_of(&pattern.start()), ()),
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
        let active = self.active.as_mut().expect("checked above");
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
        if *watch.peer != from {
            self.refuse_count("watched for another");
            return;
        }
        if self.active.is_none() {
            self.hear(now, watch.none_from);
            outs.push(Out::Answer {
                to: from,
                answer: self.not_active(Work::default()),
            });
            return;
        }
        self.refresh_board(now);
        if watch.version != self.board.version {
            outs.push(Out::Answer {
                to: from,
                answer: self.board_answer(now),
            });
            return;
        }
        let active = self.active.as_mut().expect("checked above");
        active.watchers.retain(|(peer, ..)| *peer != from);
        active.watchers.push((from, now, watch.version));
    }

    fn finish(&mut self, now: Time, outs: &mut Vec<Out>) {
        loop {
            if self.stopped.is_some() {
                return;
            }
            let messages = match self.raft.ready(&mut self.held) {
                Ok(messages) => messages,
                Err(stopped) => {
                    self.fail(stopped, outs);
                    return;
                }
            };
            if self.held.unreadable {
                self.fail(Stopped("a whole copy could not be read".to_owned()), outs);
                return;
            }
            for message in messages {
                self.send(message, outs);
            }
            self.update_role(now, outs);
            self.after_apply(now, outs);
            if !self.serve(now, outs) {
                break;
            }
        }
        self.refresh_board(now);
        self.answer_watchers(now, outs);
    }

    fn send(&mut self, message: Message, outs: &mut Vec<Out>) {
        let Some(to) = message
            .to
            .checked_sub(1)
            .and_then(|position| self.line.get(position as usize))
            .copied()
        else {
            return;
        };
        let stuck = if message.msg_type == MessageType::MsgRequestVote as i32
            && Some(message.term) == self.stuck_term
        {
            Stuck::Call
        } else {
            Stuck::No
        };
        self.say(to, stuck, encode(&message), outs);
    }

    fn update_role(&mut self, now: Time, outs: &mut Vec<Out>) {
        let leader = self.raft.leader();
        if leader != self.leader_seen {
            self.leader_seen = leader;
            self.work_mark = now;
            self.told_at = None;
        }
        let term = self.raft.term();
        let leading = self.raft.is_leader();
        if self
            .active
            .as_ref()
            .is_some_and(|active| !leading || active.term != term)
        {
            self.step_down(outs);
        }
        if leading && self.active.is_none() {
            self.active = Some(Active::new(term));
        }
    }

    fn after_apply(&mut self, now: Time, outs: &mut Vec<Out>) {
        let applied = std::mem::take(&mut self.held.applied);
        let mut waiting = self.held.catalogue.has_waiting();
        let held_for = self.settings.held_for();
        for done in &applied {
            let has_waiting = self.held.catalogue.has_waiting();
            if (has_waiting && !waiting)
                || (done.took
                    && matches!(
                        done.entry,
                        Some(Entry {
                            change: Change::LeaseHanded { .. },
                            ..
                        })
                    ))
            {
                self.work_mark = now;
            }
            waiting = has_waiting;
            let Some(active) = self.active.as_mut() else {
                continue;
            };
            if done.term == active.term && !active.ready {
                active.ready = true;
                for (name, site) in &self.held.catalogue.sites {
                    for id in site.out.keys() {
                        active
                            .due
                            .entry(*id)
                            .or_insert((name.clone(), now + held_for));
                    }
                }
            }
            let mine = active.pending.remove(&done.index);
            if let Some(pending) = &mine {
                active.forget(pending);
            }
            if let Some(Entry { change, .. }) = &done.entry {
                match change {
                    Change::LeaseHanded { site, .. } if done.took && active.ready => {
                        let from = mine
                            .as_ref()
                            .filter(|pending| pending.term == done.term)
                            .map_or(now, |pending| pending.at);
                        active
                            .due
                            .insert(done.index, (site.clone(), from + held_for));
                    }
                    Change::LeaseReturned { lease, .. }
                    | Change::LeaseRanOut { lease, .. }
                    | Change::LeaseRefusedLate { lease, .. } => {
                        if !self
                            .held
                            .catalogue
                            .sites
                            .values()
                            .any(|site| site.out.contains_key(lease))
                        {
                            active.due.remove(lease);
                        }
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
                ask, given, site, ..
            } => {
                if took {
                    answer(*ask.peer, Answer::Lease(given), &mut self.acted, outs);
                } else if let Some(active) = self.active.as_mut() {
                    let comers = active.comers.entry(site).or_default();
                    if !comers.iter().any(|comer| *comer.ask.peer == *ask.peer) {
                        comers.push_front(Comer { ask, came_at: now });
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
            Act::RanOut { .. } | Act::Rate => {}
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
        let pace_taking = active.pace_taking.get(name).copied().unwrap_or(0);
        let free = site
            .rate
            .thousandths()
            .saturating_sub(site.out_pace())
            .saturating_sub(pace_taking);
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
                (!items.is_empty()).then(|| (crawl, items))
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
        let lease = self.raft.last_index() + 1;
        let given = LeaseGiven {
            site: name.to_owned(),
            crawl: crawl_id.clone(),
            lease,
            ask: comer.ask.number,
            fetches: fetched,
            pace: terms.pace,
            lasts: self.settings.lease_length,
        };
        let change = Change::LeaseHanded {
            site: name.to_owned(),
            crawl: crawl_id.clone(),
            peer: comer.ask.peer,
            items: items.clone(),
            pace: terms.pace,
            lasts: self.settings.lease_length,
            ask: comer.ask.number,
        };
        let act = Act::Lease {
            site: name.to_owned(),
            crawl: crawl_id.clone(),
            items: items.clone(),
            pace: terms.pace.thousandths(),
            ask: comer.ask,
            given,
        };
        if !self.propose(now, change, act, outs) {
            return false;
        }
        let index = self.raft.last_index();
        let active = self.active.as_mut().expect("still active after proposing");
        if index != lease {
            if let Some(Pending {
                act: Act::Lease { given, .. },
                ..
            }) = active.pending.get_mut(&index)
            {
                given.lease = index;
            }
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
        let pace_taking = active.pace_taking.get(name).copied().unwrap_or(0);
        Some(SiteNow {
            waiting: site.waiting().saturating_sub(taking),
            pending: site.pending(),
            free_pace: site
                .rate
                .thousandths()
                .saturating_sub(site.out_pace())
                .saturating_sub(pace_taking),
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

fn fetches(crawl: &crate::catalogue::Crawl, items: &[u32]) -> Vec<Fetch> {
    items
        .iter()
        .filter_map(|index| crawl.items.get(*index as usize))
        .map(|item| Fetch {
            address: item.address.clone(),
            linked: item.linked.clone(),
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

    struct One {
        librarian: Librarian<PretendDisk>,
        now: Time,
    }

    impl One {
        fn new() -> One {
            let mut librarian = Librarian::start(
                ME,
                &[ME],
                Shelf::whole_row(),
                Settings::default(),
                PretendDisk::new(),
                1,
                0,
            )
            .expect("starts");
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
            self.send(
                [peer; 32],
                Input::Ask(Ask {
                    peer: [peer; 32].into(),
                    member: [peer; 32].into(),
                    minimum,
                    most_pace: Pace::per_second(1),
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
            one.librarian.catalogue().sites["example.com"].crawls.len(),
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
        let site = &one.librarian.catalogue().sites["example.com"];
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
    fn only_a_shelfs_librarians_start_one_and_a_site_off_the_shelf_is_refused() {
        let empty = Librarian::start(
            ME,
            &[],
            Shelf::whole_row(),
            Settings::default(),
            PretendDisk::new(),
            1,
            0,
        );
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
}
