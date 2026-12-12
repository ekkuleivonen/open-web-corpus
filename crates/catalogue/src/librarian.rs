use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};

use minicbor::bytes::ByteVec;
use prost::Message as _;
use raft::eraftpb::{Message, MessageType};

use crate::catalogue::Catalogue;
use crate::disk::{Disk, Write};
use crate::raft::{Stopped, panic_text};
use crate::running::{Applied, Counts, Place, Running, first_of};
use crate::types::{
    Answer, CopyKey, CopyOrder, FixedList, HeldCopy, Input, LeaseId, ListName,
    MOST_AROUND_A_MESSAGE, Mark, Out, Pace, PeerId, Posting, Settings, Talk, Time, Why, Work,
};

pub use crate::running::Shelf;

struct Taking {
    since: Time,
    asked_at: Option<Time>,
    answers: BTreeMap<PeerId, Option<CopyKey>>,
    went_on_without: bool,
}

enum Then {
    Newest,
    First { from: PeerId, talk: Vec<u8> },
    Whole { from: PeerId, message: Box<Message> },
}

struct Pull {
    key: CopyKey,
    list: ListName,
    from: Vec<PeerId>,
    at: usize,
    got: Vec<u8>,
    next: u64,
    asked_at: Time,
    misses: usize,
    then: Then,
}

pub struct Librarian<D: Disk> {
    me: PeerId,
    shelf: Shelf,
    settings: Settings,
    seed: u64,
    lists: BTreeMap<ListName, FixedList>,
    complete_from: Option<ListName>,
    kept_from: ListName,
    acts_from: Option<ListName>,
    running: Option<Running<D>>,
    idle: Option<D>,
    copy: Option<HeldCopy>,
    taking: Option<Taking>,
    pull: Option<Pull>,
    failed: Option<Stopped>,
    counts: Counts,
    applied: Vec<Applied>,
    acted: Vec<(ListName, u64, Answer)>,
    dropped: Vec<LeaseId>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lists {
    pub fixed: Vec<FixedList>,
    pub complete_from: Option<ListName>,
    pub kept_from: ListName,
}

pub fn quorum(count: usize) -> usize {
    count / 2 + 1
}

impl<D: Disk> Librarian<D> {
    pub fn start(
        me: PeerId,
        shelf: Shelf,
        settings: Settings,
        disk: D,
        seed: u64,
        now: Time,
        lists: Lists,
    ) -> Result<Librarian<D>, (Stopped, D)> {
        let saved = match catch_unwind(AssertUnwindSafe(|| disk.load())) {
            Ok(saved) => saved,
            Err(payload) => return Err((Stopped(panic_text(payload)), disk)),
        };
        let mut librarian = Librarian {
            me,
            shelf,
            settings,
            seed,
            lists: lists
                .fixed
                .into_iter()
                .map(|list| (list.name, list))
                .collect(),
            complete_from: lists.complete_from,
            kept_from: lists.kept_from,
            acts_from: saved.acts_from,
            running: None,
            idle: None,
            copy: None,
            taking: None,
            pull: None,
            failed: None,
            counts: Counts::default(),
            applied: Vec::new(),
            acted: Vec::new(),
            dropped: Vec::new(),
        };
        match saved.under {
            Some(list) => {
                let place = librarian.place(list.name, list.librarians.clone());
                librarian.lists.insert(list.name, list);
                let running = Running::start(place, disk, now, saved.copy)?;
                librarian.running = Some(running);
                librarian.taking = Some(Taking::new(now));
            }
            None => {
                librarian.idle = Some(disk);
                librarian.copy = saved.copy;
            }
        }
        librarian.collect();
        Ok(librarian)
    }

    fn place(&self, name: ListName, line: Vec<PeerId>) -> Place {
        Place {
            me: self.me,
            line,
            name,
            shelf: self.shelf.clone(),
            settings: self.settings.clone(),
            seed: self.seed,
        }
    }

    pub fn me(&self) -> PeerId {
        self.me
    }

    pub fn lists(&self) -> impl Iterator<Item = &FixedList> {
        self.lists.values()
    }

    pub fn last_list(&self) -> Option<ListName> {
        self.lists.keys().next_back().copied()
    }

    pub fn acts_from(&self) -> Option<ListName> {
        self.acts_from
    }

    pub fn name(&self) -> Option<ListName> {
        self.running.as_ref().map(Running::name)
    }

    pub fn copy_order(&self) -> Option<CopyOrder> {
        match &self.running {
            Some(running) => running.copy_order(),
            None => self.copy.as_ref().map(|held| held.key.order),
        }
    }

    pub fn holds_first(&self) -> bool {
        self.running.as_ref().is_some_and(Running::holds_first)
    }

    pub fn catalogue(&self) -> Option<&Catalogue> {
        if self.failed.is_some() {
            return None;
        }
        self.running
            .as_ref()
            .and_then(Running::catalogue)
            .filter(|catalogue| catalogue.started)
    }

    pub fn is_active(&self) -> bool {
        self.failed.is_none() && self.running.as_ref().is_some_and(Running::is_active)
    }

    pub fn term(&self) -> u64 {
        self.running.as_ref().map_or(0, Running::term)
    }

    pub fn applied(&self) -> u64 {
        self.running.as_ref().map_or(0, Running::applied)
    }

    pub fn last_index(&self) -> u64 {
        self.running.as_ref().map_or(0, Running::last_index)
    }

    pub fn stopped(&self) -> Option<&Stopped> {
        self.failed
            .as_ref()
            .or_else(|| self.running.as_ref().and_then(Running::stopped))
    }

    pub fn counts(&self) -> Counts {
        let mut counts = self.counts.clone();
        if let Some(running) = &self.running {
            counts.add(running.counts());
        }
        counts
    }

    pub fn disk(&self) -> &D {
        match &self.running {
            Some(running) => running.disk(),
            None => self.idle.as_ref().expect("a librarian keeps its disk"),
        }
    }

    pub fn disk_mut(&mut self) -> &mut D {
        match &mut self.running {
            Some(running) => running.disk_mut(),
            None => self.idle.as_mut().expect("a librarian keeps its disk"),
        }
    }

    pub fn into_disk(self) -> D {
        match self.running {
            Some(running) => running.into_disk(),
            None => self.idle.expect("a librarian keeps its disk"),
        }
    }

    pub fn take_applied(&mut self) -> Vec<Applied> {
        std::mem::take(&mut self.applied)
    }

    pub fn take_acted(&mut self) -> Vec<(ListName, u64, Answer)> {
        std::mem::take(&mut self.acted)
    }

    pub fn take_dropped(&mut self) -> Vec<LeaseId> {
        std::mem::take(&mut self.dropped)
    }

    pub fn pending_leases(&self) -> Vec<LeaseId> {
        self.running
            .as_ref()
            .map_or_else(Vec::new, Running::pending_leases)
    }

    pub fn active_peer(&self) -> Option<PeerId> {
        self.running.as_ref().and_then(Running::active_peer)
    }

    pub fn board_version(&self) -> u64 {
        self.running.as_ref().map_or(0, Running::board_version)
    }

    pub fn postings(&self, now: Time) -> Vec<Posting> {
        if self.failed.is_some() {
            return Vec::new();
        }
        self.running
            .as_ref()
            .map_or_else(Vec::new, |running| running.postings(now))
    }

    pub fn pulling_from(&self) -> Option<PeerId> {
        self.pull
            .as_ref()
            .and_then(|pull| pull.from.get(pull.at).copied())
    }

    pub fn is_ready(&self, now: Time) -> bool {
        self.ready(now)
    }

    fn collect(&mut self) {
        if let Some(running) = self.running.as_mut() {
            self.applied.extend(running.take_applied());
            let name = running.name();
            self.acted.extend(
                running
                    .take_acted()
                    .into_iter()
                    .map(|(term, answer)| (name, term, answer)),
            );
            if let Some(stopped) = running.stopped().cloned() {
                self.failed.get_or_insert(stopped);
            }
        }
    }

    fn guard(&mut self, now: Time, work: impl FnOnce(&mut Self, &mut Vec<Out>)) -> Vec<Out> {
        let mut outs = Vec::new();
        self.applied.clear();
        self.acted.clear();
        self.dropped.clear();
        if self.failed.is_some() {
            return outs;
        }
        let done = catch_unwind(AssertUnwindSafe(|| {
            self.settle(now, &mut outs);
            if self.failed.is_none() {
                work(&mut *self, &mut outs);
            }
            self.collect();
        }));
        if let Err(payload) = done {
            self.failed = Some(Stopped(panic_text(payload)));
        }
        if self.failed.is_some() {
            outs.retain(|out| matches!(out, Out::Answer { .. }));
        }
        outs
    }

    fn save(&mut self, unit: Vec<Write>) -> bool {
        if self.disk_mut().save_whole(unit).is_err() {
            self.failed = Some(Stopped(crate::raft::DISK_FAILED.to_owned()));
            return false;
        }
        true
    }

    pub(crate) fn hold_lists(&mut self, lists: &Lists) {
        let running = self.name();
        self.lists.retain(|name, _| Some(*name) == running);
        for list in &lists.fixed {
            if Some(list.name) != running {
                self.lists.insert(list.name, list.clone());
            }
        }
        self.complete_from = lists.complete_from;
        self.kept_from = lists.kept_from;
    }

    pub(crate) fn settle_lists(&mut self, now: Time) -> Vec<Out> {
        self.guard(now, |_, _| {})
    }

    pub fn learn(
        &mut self,
        now: Time,
        list: FixedList,
        complete_from: Option<ListName>,
    ) -> Vec<Out> {
        if self.name() != Some(list.name) {
            self.lists.insert(list.name, list);
        }
        self.complete_from = complete_from;
        self.guard(now, |_, _| {})
    }

    pub fn forget_lists_before(&mut self, name: ListName) {
        self.kept_from = self.kept_from.max(name);
        let last = self.last_list();
        let kept = self
            .running
            .as_ref()
            .map_or(name, |running| running.name().min(name));
        self.lists
            .retain(|known, _| *known >= kept || Some(*known) == last);
    }

    fn settle(&mut self, now: Time, outs: &mut Vec<Out>) {
        let Some(last) = self.lists.values().next_back().cloned() else {
            return;
        };
        if let Some(running) = &self.running {
            let name = running.name();
            let line = running.line().to_vec();
            let stopped_under = self.acts_from.is_some_and(|from| from > name);
            let others_later = self
                .lists
                .range((std::ops::Bound::Excluded(name), std::ops::Bound::Unbounded))
                .any(|(_, list)| !list.same_librarians(&line));
            if stopped_under || others_later {
                let to = self.acts_from.max(Some(last.name)).unwrap_or(last.name);
                self.leave(to, outs);
                if self.failed.is_some() {
                    return;
                }
            }
        }
        if self.running.is_some() {
            return;
        }
        let may_act = self.acts_from.is_none_or(|from| last.name >= from);
        if last.gives(&self.me) && may_act {
            self.begin(&last, now);
        } else if !last.gives(&self.me)
            && self.acts_from.is_none_or(|from| from < last.name)
            && self.save(vec![Write::ActsFrom(last.name)])
        {
            self.acts_from = Some(last.name);
            self.counts.stops += 1;
        }
    }

    fn leave(&mut self, to: ListName, outs: &mut Vec<Out>) {
        let Some(mut running) = self.running.take() else {
            return;
        };
        self.dropped.extend(running.pending_leases());
        self.applied.extend(running.take_applied());
        let name = running.name();
        self.acted.extend(
            running
                .take_acted()
                .into_iter()
                .map(|(term, answer)| (name, term, answer)),
        );
        let answers = running.leave();
        let copy = running.copy();
        self.idle = Some(running.into_disk());
        self.taking = None;
        if self.pull.as_ref().is_some_and(|pull| pull.list < to) {
            self.pull = None;
        }
        if !self.save(vec![
            Write::ActsFrom(to),
            Write::End,
            Write::Copy(copy.clone()),
        ]) {
            return;
        }
        outs.extend(answers);
        self.acts_from = Some(to);
        self.copy = copy;
        self.counts.stops += 1;
        self.offer(outs);
    }

    fn offer(&mut self, outs: &mut Vec<Out>) {
        let Some(key) = self.copy.as_ref().map(|held| held.key) else {
            return;
        };
        let Some(last) = self.lists.values().next_back().cloned() else {
            return;
        };
        let me = self.me;
        for peer in last.librarians.iter().filter(|peer| **peer != me) {
            self.say(
                *peer,
                last.name,
                Mark::HasCopy { copy: Some(key) },
                Vec::new(),
                outs,
            );
        }
    }

    fn begin(&mut self, list: &FixedList, now: Time) {
        if !self.save(vec![Write::Begin(list.clone())]) {
            return;
        }
        self.acts_from = self.acts_from.max(Some(list.name));
        let disk = self.idle.take().expect("an idle librarian keeps its disk");
        let place = self.place(list.name, list.librarians.clone());
        match Running::start(place, disk, now, self.copy.take()) {
            Ok(running) => {
                self.running = Some(running);
                self.taking = Some(Taking::new(now));
            }
            Err((stopped, disk)) => {
                self.copy = disk.load().copy;
                self.idle = Some(disk);
                self.failed = Some(stopped);
            }
        }
    }

    fn say(
        &mut self,
        to: PeerId,
        list: ListName,
        mark: Mark,
        message: Vec<u8>,
        outs: &mut Vec<Out>,
    ) {
        let talk = Talk {
            from: self.me.into(),
            to: to.into(),
            mark,
            message: ByteVec::from(message),
            list,
            copy: self.copy_order(),
            first: false,
        };
        self.counts.talks_sent += 1;
        outs.push(Out::Talk {
            to,
            bytes: minicbor::to_vec(&talk).expect("a talk encodes"),
        });
    }

    fn refuse_count(&mut self, why: &str) {
        *self.counts.refused.entry(why.to_owned()).or_default() += 1;
    }

    fn gives(&self, list: ListName, peer: &PeerId) -> bool {
        self.lists.get(&list).is_some_and(|known| known.gives(peer))
    }

    fn current(&self, named: ListName) -> bool {
        let Some(list) = self.lists.get(&named) else {
            return false;
        };
        self.lists
            .range((std::ops::Bound::Excluded(named), std::ops::Bound::Unbounded))
            .all(|(_, later)| later.same_librarians(&list.librarians))
    }

    fn answers_for(&self, named: ListName) -> bool {
        self.current(named)
            && self
                .running
                .as_ref()
                .is_none_or(|running| running.name() <= named)
    }

    fn speaks_for(&self, named: ListName, peer: &PeerId) -> bool {
        self.gives(named, peer) && self.current(named)
    }

    fn fits(&mut self, key: &CopyKey) -> bool {
        if key.length > self.settings.most_copy {
            self.counts.whole_copies_too_large += 1;
            return false;
        }
        true
    }

    fn earlier(&self, name: ListName) -> Vec<FixedList> {
        self.lists
            .range(..name)
            .map(|(_, list)| list.clone())
            .collect()
    }

    fn answered(&self, peer: &PeerId, mine: Option<CopyOrder>) -> bool {
        if *peer == self.me {
            return true;
        }
        match self
            .taking
            .as_ref()
            .and_then(|taking| taking.answers.get(peer))
        {
            Some(None) => true,
            Some(Some(key)) => mine.is_some_and(|mine| mine >= key.order),
            None => false,
        }
    }

    fn ready(&self, now: Time) -> bool {
        let Some(running) = &self.running else {
            return false;
        };
        if running.holds_first() {
            return true;
        }
        self.ready_without_first(now).is_some()
    }

    fn ready_without_first(&self, now: Time) -> Option<bool> {
        let running = self.running.as_ref()?;
        let taking = self.taking.as_ref()?;
        let name = running.name();
        let mine = running.copy_order();
        let waited = now.saturating_sub(taking.since) >= self.settings.old_ones_wait;
        let reliable = &self.lists.values().next_back()?.reliable;
        let needed = mine.map_or(self.kept_from, |mine| mine.list.max(self.kept_from));
        if self.complete_from.is_none_or(|from| from > needed) {
            return None;
        }
        let mut went_on_without = false;
        for list in self.earlier(name) {
            if mine.is_some_and(|mine| list.name < mine.list) {
                continue;
            }
            let answered = list
                .librarians
                .iter()
                .filter(|peer| self.answered(peer, mine))
                .count();
            if answered >= quorum(list.librarians.len()) {
                continue;
            }
            let left_out = list
                .librarians
                .iter()
                .all(|peer| self.answered(peer, mine) || !reliable.contains(peer));
            if waited && left_out {
                went_on_without = true;
                continue;
            }
            return None;
        }
        Some(went_on_without)
    }

    pub fn tick(&mut self, now: Time) -> Vec<Out> {
        self.guard(now, |me, outs| me.ticked(now, outs))
    }

    fn ticked(&mut self, now: Time, outs: &mut Vec<Out>) {
        let Some(running) = self.running.as_mut() else {
            return;
        };
        outs.extend(running.tidy(now));
        if running.started() {
            self.taking = None;
        }
        if running.holds_first() {
            if self
                .pull
                .as_ref()
                .is_some_and(|pull| matches!(pull.then, Then::Newest))
            {
                self.pull = None;
            }
        } else {
            if let Some(went_on_without) = self.ready_without_first(now)
                && let Some(taking) = self.taking.as_mut()
                && went_on_without
                && !taking.went_on_without
            {
                taking.went_on_without = true;
                self.counts.went_on_without += 1;
            }
            self.ask_old_ones(now, outs);
            if self.pull.is_none() {
                self.pull_newest(now, outs);
            }
        }
        self.retry_pull(now, outs);
        if self.ready(now) {
            let running = self.running.as_mut().expect("checked above");
            outs.extend(running.tick(now));
        }
    }

    fn ask_old_ones(&mut self, now: Time, outs: &mut Vec<Out>) {
        let Some(running) = &self.running else {
            return;
        };
        let Some(taking) = &self.taking else {
            return;
        };
        if taking
            .asked_at
            .is_some_and(|at| now.saturating_sub(at) < self.settings.copy_ask_again)
        {
            return;
        }
        let name = running.name();
        let mine = running.copy_order();
        let old: BTreeSet<PeerId> = self
            .earlier(name)
            .into_iter()
            .flat_map(|list| list.librarians)
            .filter(|peer| !self.answered(peer, mine) && !self.offered(peer))
            .collect();
        if let Some(taking) = self.taking.as_mut() {
            taking.asked_at = Some(now);
        }
        for peer in old {
            self.counts.copies_asked += 1;
            self.say(peer, name, Mark::AskCopy, Vec::new(), outs);
        }
    }

    fn offered(&self, peer: &PeerId) -> bool {
        self.taking
            .as_ref()
            .is_some_and(|taking| matches!(taking.answers.get(peer), Some(Some(_))))
    }

    pub fn input(&mut self, now: Time, from: PeerId, bytes: &[u8]) -> Vec<Out> {
        let refused = |why: Why| {
            let work = minicbor::decode::<Input>(bytes)
                .map(|input| work_of(&input))
                .unwrap_or_default();
            vec![Out::Answer {
                to: from,
                answer: Answer::Refused { work, why },
            }]
        };
        if self.failed.is_some() {
            return refused(Why::Stopped);
        }
        let outs = self.guard(now, |me, outs| {
            if let Some(running) = me.running.as_mut() {
                outs.extend(running.input(now, from, bytes));
            }
        });
        if self.running.is_none() && self.failed.is_none() {
            return refused(Why::NotActive { active: None });
        }
        outs
    }

    pub fn set_rate(&mut self, now: Time, site: &str, pace: Pace) -> Vec<Out> {
        self.guard(now, |me, outs| {
            if let Some(running) = me.running.as_mut() {
                outs.extend(running.set_rate(now, site, pace));
            }
        })
    }

    pub fn step_back(&mut self, now: Time) -> Vec<Out> {
        self.guard(now, |me, outs| {
            if let Some(running) = me.running.as_mut() {
                outs.extend(running.step_back(now));
            }
        })
    }

    pub fn talk(&mut self, now: Time, from: PeerId, bytes: &[u8]) -> Vec<Out> {
        self.guard(now, |me, outs| me.talked(now, from, bytes, outs))
    }

    fn talked(&mut self, now: Time, from: PeerId, bytes: &[u8], outs: &mut Vec<Out>) {
        if bytes.len() > self.settings.most_talk + MOST_AROUND_A_MESSAGE {
            self.refuse_count("too large");
            return;
        }
        let Ok(talk) = minicbor::decode::<Talk>(bytes) else {
            self.refuse_count("unreadable");
            return;
        };
        if *talk.from != from || *talk.to != self.me {
            self.refuse_count("stranger");
            return;
        }
        let named = talk.list;
        if !self.lists.contains_key(&named) {
            self.refuse_count("unknown list");
            return;
        }
        if self.speaks_for(named, &from) {
            self.stop_before(named, now, outs);
            if self.failed.is_some() {
                return;
            }
        }
        let older = self.acts_from.is_some_and(|from| named < from);
        match talk.mark {
            Mark::AskCopy => self.asked(now, from, named, outs),
            Mark::HasCopy { copy } => self.has_copy(now, from, named, copy, outs),
            Mark::WantPiece { copy, piece } => self.want_piece(now, from, named, copy, piece, outs),
            Mark::Piece { copy, piece } => self.piece(
                now,
                from,
                named,
                (copy, piece),
                talk.message.as_slice(),
                outs,
            ),
            Mark::NoPiece { copy } => self.no_piece(now, from, named, copy, outs),
            Mark::Whole { .. }
            | Mark::No
            | Mark::AskStuck { .. }
            | Mark::AgreeStuck { .. }
            | Mark::CallStuck { .. }
            | Mark::StepBack
                if older =>
            {
                self.refuse_count("older list")
            }
            Mark::Whole { copy } => self.whole(now, from, named, copy, &talk, outs),
            Mark::No
            | Mark::AskStuck { .. }
            | Mark::AgreeStuck { .. }
            | Mark::CallStuck { .. }
            | Mark::StepBack => self.catalogue_talk(now, from, named, &talk, bytes, outs),
        }
    }

    fn stop_before(&mut self, named: ListName, now: Time, outs: &mut Vec<Out>) {
        if self.acts_from.is_some_and(|from| from >= named) {
            return;
        }
        if self
            .running
            .as_ref()
            .is_some_and(|running| running.name() < named)
        {
            self.leave(named, outs);
        } else if self.running.is_none() && self.save(vec![Write::ActsFrom(named)]) {
            self.acts_from = Some(named);
            self.counts.stops += 1;
        }
        if self.failed.is_none() {
            self.settle(now, outs);
        }
    }

    fn asked(&mut self, now: Time, from: PeerId, named: ListName, outs: &mut Vec<Out>) {
        if !self.gives(named, &from) {
            self.refuse_count("stranger");
            return;
        }
        if !self.answers_for(named) {
            self.refuse_count("older list");
            return;
        }
        let copy = match self.running.as_mut() {
            Some(running) => running.copy_to_give(now),
            None => self.copy.as_ref().map(|held| held.key),
        };
        self.say(from, named, Mark::HasCopy { copy }, Vec::new(), outs);
    }

    fn has_copy(
        &mut self,
        now: Time,
        from: PeerId,
        named: ListName,
        copy: Option<CopyKey>,
        outs: &mut Vec<Out>,
    ) {
        let Some(running) = &self.running else {
            return;
        };
        if running.name() != named || running.holds_first() {
            return;
        }
        let known =
            self.gives(named, &from) || self.earlier(named).iter().any(|list| list.gives(&from));
        if !known {
            self.refuse_count("stranger");
            return;
        }
        if let Some(key) = &copy {
            if key.order.list > named {
                self.refuse_count("copy of a later list");
                return;
            }
            if !self.fits(key) {
                return;
            }
        }
        let Some(taking) = self.taking.as_mut() else {
            return;
        };
        let order = |offer: &Option<CopyKey>| offer.map(|key| key.order);
        if taking
            .answers
            .get(&from)
            .is_some_and(|before| order(before) > order(&copy))
        {
            return;
        }
        taking.answers.insert(from, copy);
        self.pull_newest(now, outs);
    }

    fn pull_newest(&mut self, now: Time, outs: &mut Vec<Out>) {
        let Some(running) = &self.running else {
            return;
        };
        let Some(taking) = &self.taking else {
            return;
        };
        if running.holds_first() {
            return;
        }
        let mine = running.copy_order();
        let Some(best) = taking
            .answers
            .values()
            .flatten()
            .max_by_key(|key| key.order)
        else {
            return;
        };
        if mine.is_some_and(|mine| mine >= best.order) {
            return;
        }
        if self
            .pull
            .as_ref()
            .is_some_and(|pull| !matches!(pull.then, Then::Newest) || pull.key.order >= best.order)
        {
            return;
        }
        let best = *best;
        let from = taking
            .answers
            .iter()
            .filter(|(_, key)| **key == Some(best))
            .map(|(peer, _)| *peer)
            .collect();
        let list = running.name();
        self.start_pull(best, list, from, Then::Newest, now, outs);
    }

    fn start_pull(
        &mut self,
        key: CopyKey,
        list: ListName,
        from: Vec<PeerId>,
        then: Then,
        now: Time,
        outs: &mut Vec<Out>,
    ) {
        if let Some(pull) = self.pull.as_mut()
            && pull.key == key
            && pull.list == list
        {
            for peer in from {
                if !pull.from.contains(&peer) {
                    pull.from.push(peer);
                }
            }
            if !matches!(then, Then::Newest) {
                pull.then = then;
            }
            return;
        }
        self.pull = Some(Pull {
            key,
            list,
            from,
            at: 0,
            got: Vec::new(),
            next: 0,
            asked_at: now,
            misses: 0,
            then,
        });
        self.ask_piece(now, outs);
    }

    fn ask_piece(&mut self, now: Time, outs: &mut Vec<Out>) {
        let Some(pull) = self.pull.as_mut() else {
            return;
        };
        let Some(to) = pull.from.get(pull.at).copied() else {
            self.give_up(now, outs);
            return;
        };
        pull.asked_at = now;
        let (list, copy, piece) = (pull.list, pull.key, pull.next);
        self.say(to, list, Mark::WantPiece { copy, piece }, Vec::new(), outs);
    }

    fn give_up(&mut self, now: Time, outs: &mut Vec<Out>) {
        if let Some(pull) = self.pull.take() {
            self.pull_failed(pull.key, now, outs);
        }
    }

    fn pull_failed(&mut self, key: CopyKey, now: Time, outs: &mut Vec<Out>) {
        if let Some(taking) = self.taking.as_mut() {
            taking.answers.retain(|_, offer| *offer != Some(key));
        }
        self.pull_newest(now, outs);
    }

    fn retry_pull(&mut self, now: Time, outs: &mut Vec<Out>) {
        let wait = self.settings.copy_ask_again;
        let Some(pull) = self.pull.as_mut() else {
            return;
        };
        if now.saturating_sub(pull.asked_at) < wait {
            return;
        }
        pull.misses += 1;
        if pull.misses >= 2 * pull.from.len().max(1) {
            self.give_up(now, outs);
            return;
        }
        pull.at = (pull.at + 1) % pull.from.len().max(1);
        self.ask_piece(now, outs);
    }

    fn want_piece(
        &mut self,
        now: Time,
        from: PeerId,
        named: ListName,
        copy: CopyKey,
        piece: u64,
        outs: &mut Vec<Out>,
    ) {
        if !self.gives(named, &from) {
            self.refuse_count("stranger");
            return;
        }
        if !self.answers_for(named) {
            self.refuse_count("older list");
            return;
        }
        let size = self.settings.piece.max(1);
        let cut = |bytes: &[u8]| {
            let start = piece.checked_mul(size)?;
            if start >= bytes.len() as u64 && !(start == 0 && bytes.is_empty()) {
                return None;
            }
            let end = start.saturating_add(size).min(bytes.len() as u64);
            Some(bytes[start as usize..end as usize].to_vec())
        };
        let slice = match self.running.as_mut() {
            Some(running) => running.copy_bytes(&copy, &from, now).and_then(cut),
            None => self
                .copy
                .as_ref()
                .filter(|held| held.key == copy)
                .and_then(|held| cut(&held.bytes)),
        };
        match slice {
            Some(slice) => {
                self.counts.pieces_sent += 1;
                self.say(from, named, Mark::Piece { copy, piece }, slice, outs);
            }
            None => self.say(from, named, Mark::NoPiece { copy }, Vec::new(), outs),
        }
    }

    fn piece(
        &mut self,
        now: Time,
        from: PeerId,
        named: ListName,
        (copy, piece): (CopyKey, u64),
        bytes: &[u8],
        outs: &mut Vec<Out>,
    ) {
        let size = self.settings.piece.max(1);
        let Some(pull) = self.pull.as_mut() else {
            return;
        };
        if pull.list != named
            || pull.key != copy
            || pull.next != piece
            || pull.from.get(pull.at) != Some(&from)
        {
            return;
        }
        let left = copy.length - pull.got.len() as u64;
        if bytes.len() as u64 != left.min(size) {
            self.refuse_count("piece of the wrong size");
            return;
        }
        pull.got.extend_from_slice(bytes);
        pull.next += 1;
        pull.misses = 0;
        if pull.next < copy.pieces(size) {
            self.ask_piece(now, outs);
            return;
        }
        let pull = self.pull.take().expect("checked above");
        let held = HeldCopy {
            key: copy,
            bytes: pull.got,
        };
        if CopyKey::of(copy.order, &held.bytes) != copy {
            self.refuse_count("copy that does not add up");
            self.pull_failed(copy, now, outs);
            return;
        }
        let whole = matches!(pull.then, Then::Whole { .. });
        if !whole && Catalogue::from_bytes(&held.bytes).is_none() {
            self.refuse_count("copy that cannot be read");
            self.pull_failed(copy, now, outs);
            return;
        }
        self.counts.copies_taken += 1;
        let Some(running) = self.running.as_mut() else {
            return;
        };
        match pull.then {
            Then::Newest => {
                if !running.holds_first() && running.copy_order() < Some(copy.order) {
                    self.hold(held, now, outs);
                }
            }
            Then::First { from, talk } => {
                outs.extend(running.take_first(now, from, &talk, held));
            }
            Then::Whole { from, mut message } => {
                if let Some(snapshot) = message.snapshot.as_mut() {
                    snapshot.data = held.bytes;
                }
                if running.name() == pull.list {
                    outs.extend(running.take_whole(now, from, *message));
                }
            }
        }
        self.pull_newest(now, outs);
    }

    fn hold(&mut self, held: HeldCopy, now: Time, outs: &mut Vec<Out>) {
        if !self.save(vec![Write::Copy(Some(held.clone()))]) {
            return;
        }
        match self.running.as_mut() {
            Some(running) => running.hold_copy(Some(held)),
            None => self.copy = Some(held),
        }
        self.pull_newest(now, outs);
    }

    fn no_piece(
        &mut self,
        now: Time,
        from: PeerId,
        named: ListName,
        copy: CopyKey,
        outs: &mut Vec<Out>,
    ) {
        let Some(pull) = self.pull.as_mut() else {
            return;
        };
        if pull.list != named || pull.key != copy || pull.from.get(pull.at) != Some(&from) {
            return;
        }
        pull.from.remove(pull.at);
        pull.at %= pull.from.len().max(1);
        self.ask_piece(now, outs);
    }

    fn whole(
        &mut self,
        now: Time,
        from: PeerId,
        named: ListName,
        copy: CopyKey,
        talk: &Talk,
        outs: &mut Vec<Out>,
    ) {
        let Some(running) = &self.running else {
            return;
        };
        if running.name() != named || !running.line().contains(&from) {
            self.refuse_count("stranger");
            return;
        }
        let Ok(message) = Message::decode(talk.message.as_slice()) else {
            self.refuse_count("unreadable");
            return;
        };
        let Some(meta) = message
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.metadata.as_ref())
        else {
            self.refuse_count("WholeCopy");
            return;
        };
        let order = CopyOrder {
            list: named,
            term: meta.term,
            index: meta.index,
        };
        if message.msg_type() != MessageType::MsgSnapshot
            || copy.order != order
            || message.term < running.term()
            || meta.index <= running.applied()
        {
            self.refuse_count("WholeCopy");
            return;
        }
        if !self.fits(&copy) {
            return;
        }
        if self.pull.as_ref().is_some_and(|pull| {
            matches!(pull.then, Then::Whole { .. }) && pull.key != copy && pull.misses == 0
        }) {
            return;
        }
        self.start_pull(
            copy,
            named,
            vec![from],
            Then::Whole {
                from,
                message: Box::new(message),
            },
            now,
            outs,
        );
    }

    fn catalogue_talk(
        &mut self,
        now: Time,
        from: PeerId,
        named: ListName,
        talk: &Talk,
        bytes: &[u8],
        outs: &mut Vec<Out>,
    ) {
        if !self.gives(named, &from) {
            self.refuse_count("stranger");
            return;
        }
        let Some(running) = &self.running else {
            return;
        };
        if running.name() != named {
            self.refuse_count("another list");
            return;
        }
        let message = Message::decode(talk.message.as_slice()).ok();
        if let Some(message) = &message
            && !self.lets_through(now, (from, named), talk, bytes, message, outs)
        {
            return;
        }
        if self.failed.is_some() {
            return;
        }
        let running = self.running.as_mut().expect("checked above");
        outs.extend(running.talk(now, from, bytes));
    }

    fn lets_through(
        &mut self,
        now: Time,
        (from, named): (PeerId, ListName),
        talk: &Talk,
        bytes: &[u8],
        message: &Message,
        outs: &mut Vec<Out>,
    ) -> bool {
        let running = self.running.as_ref().expect("checked by the caller");
        match message.msg_type() {
            MessageType::MsgRequestVote | MessageType::MsgRequestPreVote => {
                let holds_first = talk.first && message.index > 0 && message.log_term > 0;
                if running.holds_first() || holds_first {
                    return true;
                }
                if !self.ready(now) || talk.copy < running.copy_order() {
                    self.refuse_count("vote before a first change");
                    return false;
                }
                true
            }
            MessageType::MsgTimeoutNow => {
                if !self.ready(now) {
                    self.refuse_count("vote before a first change");
                    return false;
                }
                true
            }
            MessageType::MsgAppend => {
                let Some(Some(key)) = first_of(message) else {
                    return true;
                };
                if running.holds(Some(key)) || !running.takes_first(&from, message) {
                    return true;
                }
                if !self.fits(&key) {
                    return false;
                }
                let then = Then::First {
                    from,
                    talk: bytes.to_vec(),
                };
                self.start_pull(key, named, vec![from], then, now, outs);
                false
            }
            _ => true,
        }
    }
}

impl Taking {
    fn new(since: Time) -> Taking {
        Taking {
            since,
            asked_at: None,
            answers: BTreeMap::new(),
            went_on_without: false,
        }
    }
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

pub fn first_list(line: &[PeerId]) -> FixedList {
    FixedList {
        fingerprint: [0; 32],
        name: ListName::default(),
        librarians: line.to_vec(),
        reliable: line.iter().copied().collect(),
    }
}
