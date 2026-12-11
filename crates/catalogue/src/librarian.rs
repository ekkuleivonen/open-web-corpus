use std::collections::{BTreeMap, BTreeSet, VecDeque};

use minicbor::bytes::ByteArray;
use owc_crawl::Pattern;

use crate::catalogue::{Catalogue, How};
use crate::rules::{self, Comer, Posting, SiteNow};
use crate::types::{
    Answer, Ask, Catchup, Change, Copy, CrawlRequest, Entry, Fetch, GiveBack, LeaseGiven, LeaseId,
    MemberId, Out, Pace, PeerId, Position, Settings, Talk, Time, Why, Work,
};

struct Active {
    turn_start: u64,
    acted: u64,
    matched: BTreeMap<PeerId, u64>,
    counts_from: BTreeMap<PeerId, u64>,
    held: Vec<(u64, Out)>,
    comers: VecDeque<Comer>,
    last_beat: Time,
}

struct Board {
    version: u64,
    shown: Option<(u64, u64)>,
    since: Time,
}

pub struct Librarian {
    me: PeerId,
    settings: Settings,
    rate: Pace,
    ranking: Vec<(PeerId, MemberId)>,
    first_line: Vec<PeerId>,
    catalogue: Catalogue,
    last: Position,
    base: Position,
    tail: VecDeque<Entry>,
    turn: u64,
    voted: (u64, PeerId),
    heard: BTreeMap<PeerId, Time>,
    missing_reports: BTreeMap<PeerId, BTreeSet<PeerId>>,
    work_mark: Time,
    active: Option<Active>,
    candidacy: Option<(u64, Time)>,
    last_beat: Time,
    board: Board,
}

const RESEND_CAP: u64 = 512;

impl Librarian {
    pub fn new(
        me: PeerId,
        site: &str,
        ranking: Vec<(PeerId, MemberId)>,
        line: usize,
        settings: Settings,
        rate: Pace,
        now: Time,
    ) -> Librarian {
        let first_line: Vec<PeerId> = ranking.iter().take(line).map(|(peer, _)| *peer).collect();
        let catalogue = Catalogue::new(site, &first_line, settings.ceiling);
        let first = first_line.first().copied().unwrap_or(me);
        let mut librarian = Librarian {
            me,
            settings,
            rate,
            ranking,
            first_line: first_line.clone(),
            catalogue,
            last: Position::default(),
            base: Position::default(),
            tail: VecDeque::new(),
            turn: 0,
            voted: (0, first),
            heard: first_line.iter().map(|peer| (*peer, now)).collect(),
            missing_reports: BTreeMap::new(),
            work_mark: now,
            active: None,
            candidacy: None,
            last_beat: now,
            board: Board {
                version: 0,
                shown: None,
                since: now,
            },
        };
        if first == me && first_line.contains(&me) {
            let mut outs = Vec::new();
            librarian.become_active(now, &mut outs);
        }
        librarian
    }

    pub fn me(&self) -> PeerId {
        self.me
    }

    pub fn catalogue(&self) -> &Catalogue {
        &self.catalogue
    }

    pub fn last(&self) -> Position {
        self.last
    }

    pub fn turn(&self) -> u64 {
        self.turn
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn acted(&self) -> Option<u64> {
        self.active.as_ref().map(|active| active.acted)
    }

    pub fn rate(&self) -> Pace {
        self.rate
    }

    pub fn set_rate(&mut self, rate: Pace) {
        self.rate = rate;
    }

    fn line(&self) -> Vec<PeerId> {
        self.catalogue.line()
    }

    fn in_line(&self) -> bool {
        self.line().contains(&self.me)
    }

    fn others(&self) -> Vec<PeerId> {
        self.line()
            .into_iter()
            .filter(|peer| *peer != self.me)
            .collect()
    }

    fn needed(&self) -> usize {
        self.line().len() / 2
    }

    fn active_of(&self, turn: u64) -> Option<PeerId> {
        self.catalogue.active_of(turn)
    }

    pub fn restart(&mut self, now: Time) -> Vec<Out> {
        self.active = None;
        self.candidacy = None;
        self.heard = self.line().into_iter().map(|peer| (peer, now)).collect();
        self.missing_reports.clear();
        self.work_mark = now;
        self.last_beat = now;
        let mut outs = Vec::new();
        if self.active_of(self.turn) == Some(self.me) && self.voted == (self.turn, self.me) {
            self.become_active(now, &mut outs);
        }
        self.refresh_board(now);
        outs
    }

    fn become_active(&mut self, now: Time, outs: &mut Vec<Out>) {
        self.candidacy = None;
        self.voted = (self.turn, self.me);
        let others = self.others();
        self.active = Some(Active {
            turn_start: self.last.number + 1,
            acted: 0,
            matched: others.iter().map(|peer| (*peer, 0)).collect(),
            counts_from: BTreeMap::new(),
            held: Vec::new(),
            comers: VecDeque::new(),
            last_beat: now.saturating_sub(self.settings.beat),
        });
        self.write(now, Change::TurnBegan, None, outs);
    }

    fn contains(&self, position: Position) -> bool {
        if position == self.base {
            return true;
        }
        if position.number <= self.base.number || position.number > self.last.number {
            return false;
        }
        self.entry_at(position.number)
            .is_some_and(|entry| entry.turn == position.turn)
    }

    fn entry_at(&self, number: u64) -> Option<&Entry> {
        let offset = number.checked_sub(self.base.number + 1)?;
        self.tail.get(offset as usize)
    }

    fn position_of(&self, number: u64) -> Position {
        if number == self.base.number {
            return self.base;
        }
        self.entry_at(number)
            .map(Entry::position)
            .unwrap_or(self.base)
    }

    fn hold(&mut self, entry: Entry, now: Time) {
        let had_waiting = self.catalogue.has_waiting();
        self.catalogue.apply(&entry);
        if matches!(entry.change, Change::LeaseHanded { .. })
            || (!had_waiting && self.catalogue.has_waiting())
        {
            self.work_mark = now;
        }
        self.last = entry.position();
        self.tail.push_back(entry);
        while self.tail.len() > self.settings.tail.max(1) {
            let dropped = self.tail.pop_front().expect("the tail is not empty");
            self.base = dropped.position();
        }
    }

    fn copy(&self) -> Box<Copy> {
        Box::new(Copy {
            last: self.last,
            catalogue: self.catalogue.clone(),
        })
    }

    fn take_copy(&mut self, copy: Copy, now: Time) {
        self.catalogue = copy.catalogue;
        self.last = copy.last;
        self.base = copy.last;
        self.tail.clear();
        self.work_mark = now;
    }

    fn write(&mut self, now: Time, change: Change, effect: Option<Out>, outs: &mut Vec<Out>) {
        let prev = self.last;
        let entry = Entry {
            turn: self.turn,
            number: self.last.number + 1,
            at: now,
            change,
        };
        let (gone, newcomer) = match &entry.change {
            Change::Replaced { gone, newcomer } => (Some(**gone), Some(**newcomer)),
            _ => (None, None),
        };
        let number = entry.number;
        self.hold(entry.clone(), now);
        let others = self.others();
        if let Some(active) = self.active.as_mut() {
            if let Some(effect) = effect {
                active.held.push((number, effect));
            }
            if let Some(gone) = gone {
                active.matched.remove(&gone);
                active.counts_from.remove(&gone);
            }
            if let Some(newcomer) = newcomer {
                active.counts_from.insert(newcomer, number);
                active.matched.insert(newcomer, 0);
            }
        }
        for peer in others {
            if Some(peer) == newcomer {
                outs.push(Out::Talk {
                    to: peer,
                    talk: Talk::Whole {
                        turn: self.turn,
                        copy: self.copy(),
                    },
                });
            } else {
                outs.push(Out::Talk {
                    to: peer,
                    talk: Talk::Append {
                        turn: self.turn,
                        prev,
                        entries: vec![entry.clone()],
                    },
                });
            }
        }
        self.release(outs);
    }

    fn release(&mut self, outs: &mut Vec<Out>) {
        let needed = self.needed();
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let mut confirmed: Vec<u64> = active
            .matched
            .iter()
            .filter(|(peer, _)| {
                active
                    .counts_from
                    .get(*peer)
                    .is_none_or(|from| active.acted >= *from)
            })
            .map(|(_, number)| *number)
            .collect();
        confirmed.sort_unstable_by(|a, b| b.cmp(a));
        let reached = if needed == 0 {
            self.last.number
        } else {
            confirmed.get(needed - 1).copied().unwrap_or(0)
        };
        if reached >= active.turn_start && reached > active.acted {
            active.acted = reached;
        }
        let acted = active.acted;
        active.counts_from.retain(|_, from| acted < *from);
        let (ready, waiting): (Vec<_>, Vec<_>) = active
            .held
            .drain(..)
            .partition(|(number, _)| *number <= acted);
        active.held = waiting;
        outs.extend(ready.into_iter().map(|(_, out)| out));
    }

    fn answer_when_acted(&mut self, number: u64, out: Out, outs: &mut Vec<Out>) {
        if let Some(active) = self.active.as_mut() {
            if active.acted >= number {
                outs.push(out);
            } else {
                active.held.push((number, out));
            }
        }
    }

    fn step_down(&mut self, turn: u64, leader: Option<PeerId>, now: Time, outs: &mut Vec<Out>) {
        if let Some(active) = self.active.take() {
            for comer in active.comers {
                outs.push(Out::Answer {
                    to: *comer.ask.peer,
                    answer: Answer::Refused {
                        work: Work::default(),
                        why: Why::NotActive {
                            active: leader.map(ByteArray::from),
                        },
                    },
                });
            }
        }
        self.turn = turn;
        if self.voted.0 < turn {
            self.voted = (turn, leader.unwrap_or(self.me));
        }
        if self.candidacy.is_some_and(|(wanted, _)| wanted <= turn) {
            self.candidacy = None;
        }
        if let Some(leader) = leader {
            self.heard.insert(leader, now);
        }
        self.work_mark = now;
    }

    pub fn talk(&mut self, now: Time, from: PeerId, talk: Talk) -> Vec<Out> {
        let mut outs = Vec::new();
        if from == self.me {
            return outs;
        }
        self.heard.insert(from, now);
        match talk {
            Talk::Append {
                turn,
                prev,
                entries,
            } => self.on_append(now, from, turn, prev, entries, &mut outs),
            Talk::Whole { turn, copy } => self.on_whole(now, from, turn, *copy, &mut outs),
            Talk::Confirm { turn, number } => {
                if turn == self.turn
                    && let Some(active) = self.active.as_mut()
                    && let Some(matched) = active.matched.get_mut(&from)
                {
                    *matched = (*matched).max(number);
                    self.release(&mut outs);
                }
            }
            Talk::Behind { turn, last } => {
                if turn == self.turn && self.active.is_some() {
                    self.catch_up(from, last, &mut outs);
                }
            }
            Talk::Takeover { turn, last } => self.on_takeover(now, from, turn, last, &mut outs),
            Talk::Grant {
                turn,
                last,
                catchup,
            } => self.on_grant(now, from, turn, last, catchup, &mut outs),
            Talk::Refuse { turn } => {
                if turn > self.turn {
                    let leader = self.active_of(turn);
                    self.step_down(turn, leader, now, &mut outs);
                }
            }
            Talk::Beat { turn, missing } => {
                self.missing_reports
                    .insert(from, missing.into_iter().map(|peer| *peer).collect());
                if turn > self.turn && self.in_line() {
                    let leader = self.active_of(turn);
                    self.step_down(turn, leader, now, &mut outs);
                }
            }
        }
        self.refresh_board(now);
        outs
    }

    fn on_append(
        &mut self,
        now: Time,
        from: PeerId,
        turn: u64,
        prev: Position,
        entries: Vec<Entry>,
        outs: &mut Vec<Out>,
    ) {
        if turn < self.turn || (turn == self.turn && self.voted.1 != from && self.voted.0 == turn) {
            outs.push(Out::Talk {
                to: from,
                talk: Talk::Refuse {
                    turn: self.turn.max(self.voted.0),
                },
            });
            return;
        }
        if turn > self.turn || self.active.is_some() || self.voted.0 < turn {
            self.step_down(turn, Some(from), now, outs);
        }
        if !self.contains(prev) {
            outs.push(Out::Talk {
                to: from,
                talk: Talk::Behind {
                    turn,
                    last: self.last,
                },
            });
            return;
        }
        let mut reached = prev.number;
        for entry in entries {
            if entry.number <= self.last.number {
                if self.contains(entry.position()) {
                    reached = entry.number;
                    continue;
                }
                outs.push(Out::Talk {
                    to: from,
                    talk: Talk::Behind {
                        turn,
                        last: self.last,
                    },
                });
                return;
            }
            if entry.number != self.last.number + 1 {
                break;
            }
            reached = entry.number;
            self.hold(entry, now);
        }
        outs.push(Out::Talk {
            to: from,
            talk: Talk::Confirm {
                turn,
                number: reached,
            },
        });
    }

    fn on_whole(&mut self, now: Time, from: PeerId, turn: u64, copy: Copy, outs: &mut Vec<Out>) {
        if turn < self.turn || (turn == self.turn && self.voted.0 == turn && self.voted.1 != from) {
            outs.push(Out::Talk {
                to: from,
                talk: Talk::Refuse {
                    turn: self.turn.max(self.voted.0),
                },
            });
            return;
        }
        self.step_down(turn, Some(from), now, outs);
        self.take_copy(copy, now);
        self.heard = self.line().into_iter().map(|peer| (peer, now)).collect();
        outs.push(Out::Talk {
            to: from,
            talk: Talk::Confirm {
                turn,
                number: self.last.number,
            },
        });
    }

    fn catch_up(&mut self, to: PeerId, last: Position, outs: &mut Vec<Out>) {
        if self.contains(last) {
            if let Some(active) = self.active.as_mut()
                && let Some(matched) = active.matched.get_mut(&to)
            {
                *matched = (*matched).max(last.number);
            }
            self.release(outs);
            self.send_after(to, last.number, outs);
        } else {
            outs.push(Out::Talk {
                to,
                talk: Talk::Whole {
                    turn: self.turn,
                    copy: self.copy(),
                },
            });
        }
    }

    fn entries_after(&self, number: u64) -> Option<(Position, Vec<Entry>)> {
        if number < self.base.number || number > self.last.number {
            return None;
        }
        let prev = self.position_of(number);
        let end = self.last.number.min(number + RESEND_CAP);
        let entries = (number + 1..=end)
            .filter_map(|at| self.entry_at(at).cloned())
            .collect();
        Some((prev, entries))
    }

    fn send_after(&self, to: PeerId, number: u64, outs: &mut Vec<Out>) {
        let talk = match self.entries_after(number) {
            Some((prev, entries)) => Talk::Append {
                turn: self.turn,
                prev,
                entries,
            },
            None => Talk::Whole {
                turn: self.turn,
                copy: self.copy(),
            },
        };
        outs.push(Out::Talk { to, talk });
    }

    fn gone(&self, peer: PeerId, now: Time, wait: Time) -> bool {
        let heard = self.heard.get(&peer).copied().unwrap_or(0);
        now.saturating_sub(heard) >= wait
    }

    fn stuck(&self, now: Time) -> bool {
        self.catalogue.has_waiting()
            && now.saturating_sub(self.work_mark) >= self.settings.stuck_wait
    }

    fn judges_active_lost(&self, now: Time) -> bool {
        match self.active_of(self.turn) {
            Some(active) if active != self.me => {
                self.gone(active, now, self.settings.silence) || self.stuck(now)
            }
            _ => false,
        }
    }

    fn on_takeover(
        &mut self,
        now: Time,
        from: PeerId,
        turn: u64,
        last: Position,
        outs: &mut Vec<Out>,
    ) {
        let refuse = Out::Talk {
            to: from,
            talk: Talk::Refuse {
                turn: self.turn.max(self.voted.0),
            },
        };
        if !self.in_line() || self.active_of(turn) != Some(from) {
            outs.push(refuse);
            return;
        }
        let again = self.voted == (turn, from);
        if !again {
            if self.voted.0 >= turn || turn <= self.turn || !self.judges_active_lost(now) {
                outs.push(refuse);
                return;
            }
            self.step_down(turn, Some(from), now, outs);
            self.voted = (turn, from);
        }
        outs.push(Out::Talk {
            to: from,
            talk: Talk::Grant {
                turn,
                last: self.last,
                catchup: self.catchup_for(last),
            },
        });
    }

    fn catchup_for(&self, theirs: Position) -> Option<Catchup> {
        if self.contains(theirs) {
            if theirs.number == self.last.number {
                return None;
            }
            if self.last.number - theirs.number <= RESEND_CAP
                && let Some((prev, entries)) = self.entries_after(theirs.number)
            {
                return Some(Catchup::Entries { prev, entries });
            }
        }
        (self.last > theirs).then(|| Catchup::Whole(self.copy()))
    }

    fn on_grant(
        &mut self,
        now: Time,
        from: PeerId,
        turn: u64,
        last: Position,
        catchup: Option<Catchup>,
        outs: &mut Vec<Out>,
    ) {
        if self.active_of(turn) != Some(self.me) || turn < self.turn || self.active.is_some() {
            return;
        }
        if self.voted.0 > turn || (self.voted.0 == turn && self.voted.1 != self.me) {
            return;
        }
        match catchup {
            Some(Catchup::Entries { prev, entries }) => {
                if self.contains(prev) {
                    for entry in entries {
                        if entry.number <= self.last.number {
                            if self.contains(entry.position()) {
                                continue;
                            }
                            break;
                        }
                        if entry.number != self.last.number + 1 {
                            break;
                        }
                        self.hold(entry, now);
                    }
                }
            }
            Some(Catchup::Whole(copy)) if copy.last > self.last => self.take_copy(*copy, now),
            _ => {}
        }
        if self.last < last {
            if turn > self.turn {
                self.step_down(turn, Some(self.me), now, outs);
            }
            self.candidacy = Some((turn, 0));
            return;
        }
        self.turn = turn;
        self.heard.insert(from, now);
        self.become_active(now, outs);
    }

    pub fn step_back(&mut self, now: Time) -> Vec<Out> {
        let mut outs = Vec::new();
        if self.active.is_none() || self.line().len() < 2 {
            return outs;
        }
        let turn = self.turn + 1;
        let Some(next) = self.active_of(turn) else {
            return outs;
        };
        self.step_down(turn, Some(next), now, &mut outs);
        self.voted = (turn, next);
        outs.push(Out::Talk {
            to: next,
            talk: Talk::Grant {
                turn,
                last: self.last,
                catchup: None,
            },
        });
        self.refresh_board(now);
        outs
    }

    pub fn tick(&mut self, now: Time) -> Vec<Out> {
        let mut outs = Vec::new();
        if !self.in_line() {
            return outs;
        }
        if self.active.is_some() {
            self.tick_active(now, &mut outs);
        } else {
            self.tick_standby(now, &mut outs);
        }
        self.refresh_board(now);
        outs
    }

    fn missing(&self, now: Time) -> Vec<PeerId> {
        self.others()
            .into_iter()
            .filter(|peer| self.gone(*peer, now, self.settings.missing_wait))
            .collect()
    }

    fn tick_standby(&mut self, now: Time, outs: &mut Vec<Out>) {
        if now.saturating_sub(self.last_beat) >= self.settings.beat {
            self.last_beat = now;
            let missing: Vec<ByteArray<32>> =
                self.missing(now).into_iter().map(ByteArray::from).collect();
            for peer in self.others() {
                outs.push(Out::Talk {
                    to: peer,
                    talk: Talk::Beat {
                        turn: self.turn,
                        missing: missing.clone(),
                    },
                });
            }
        }
        let want = if self.active_of(self.turn) == Some(self.me) {
            self.turn
        } else if self.active_of(self.turn + 1) == Some(self.me) && self.judges_active_lost(now) {
            self.turn + 1
        } else {
            self.candidacy = None;
            return;
        };
        if self.voted.0 > want || (self.voted.0 == want && self.voted.1 != self.me) {
            return;
        }
        let due = match self.candidacy {
            Some((turn, sent)) => turn != want || now.saturating_sub(sent) >= self.settings.beat,
            None => true,
        };
        if !due {
            return;
        }
        self.candidacy = Some((want, now));
        self.voted = (want, self.me);
        let next = want;
        for peer in self.others() {
            outs.push(Out::Talk {
                to: peer,
                talk: Talk::Takeover {
                    turn: next,
                    last: self.last,
                },
            });
        }
    }

    fn tick_active(&mut self, now: Time, outs: &mut Vec<Out>) {
        let ran_out: Vec<LeaseId> = self
            .catalogue
            .leases
            .iter()
            .filter(|(_, lease)| lease.ended.is_none() && lease.due_at <= now)
            .map(|(id, _)| *id)
            .collect();
        for lease in ran_out {
            self.write(now, Change::LeaseRanOut { lease }, None, outs);
        }
        let wait = self.settings.ask_wait;
        if let Some(active) = self.active.as_mut() {
            while active
                .comers
                .front()
                .is_some_and(|comer| now.saturating_sub(comer.came_at) >= wait)
            {
                let comer = active.comers.pop_front().expect("checked above");
                outs.push(Out::Answer {
                    to: *comer.ask.peer,
                    answer: Answer::Refused {
                        work: Work::default(),
                        why: Why::NoWork,
                    },
                });
            }
        }
        self.serve(now, outs);
        self.replace_missing(now, outs);
        let beat_due = self
            .active
            .as_ref()
            .is_some_and(|active| now.saturating_sub(active.last_beat) >= self.settings.beat);
        if beat_due {
            let matched: Vec<(PeerId, u64)> = self
                .active
                .as_ref()
                .map(|active| active.matched.iter().map(|(p, n)| (*p, *n)).collect())
                .unwrap_or_default();
            for (peer, number) in matched {
                if number >= self.base.number {
                    self.send_after(peer, number, outs);
                } else {
                    outs.push(Out::Talk {
                        to: peer,
                        talk: Talk::Append {
                            turn: self.turn,
                            prev: self.last,
                            entries: Vec::new(),
                        },
                    });
                }
            }
            if let Some(active) = self.active.as_mut() {
                active.last_beat = now;
            }
        }
    }

    fn replace_missing(&mut self, now: Time, outs: &mut Vec<Out>) {
        if self.line().len() < 3 {
            return;
        }
        let pending = self
            .active
            .as_ref()
            .is_some_and(|active| !active.counts_from.is_empty());
        if pending {
            return;
        }
        let line = self.line();
        let back =
            self.first_line.iter().copied().find(|peer| {
                !line.contains(peer) && !self.gone(*peer, now, self.settings.beat * 3)
            });
        if let Some(back) = back
            && let Some(stand_in) = line
                .iter()
                .copied()
                .find(|peer| !self.first_line.contains(peer) && *peer != self.me)
        {
            self.write(
                now,
                Change::Replaced {
                    gone: stand_in.into(),
                    newcomer: back.into(),
                },
                None,
                outs,
            );
            return;
        }
        for gone in self.missing(now) {
            let agreed = line.iter().any(|other| {
                *other != self.me
                    && *other != gone
                    && self
                        .missing_reports
                        .get(other)
                        .is_some_and(|missing| missing.contains(&gone))
            });
            if !agreed {
                continue;
            }
            if let Some(newcomer) = self.next_in_ranking(&line, gone) {
                self.write(
                    now,
                    Change::Replaced {
                        gone: gone.into(),
                        newcomer: newcomer.into(),
                    },
                    None,
                    outs,
                );
                return;
            }
        }
    }

    fn next_in_ranking(&self, line: &[PeerId], gone: PeerId) -> Option<PeerId> {
        let staying: Vec<PeerId> = line.iter().copied().filter(|peer| *peer != gone).collect();
        let members: BTreeSet<MemberId> = self
            .ranking
            .iter()
            .filter(|(peer, _)| staying.contains(peer))
            .map(|(_, member)| *member)
            .collect();
        let free = |(peer, _): &&(PeerId, MemberId)| *peer != gone && !staying.contains(peer);
        self.ranking
            .iter()
            .filter(free)
            .find(|(_, member)| !members.contains(member))
            .or_else(|| self.ranking.iter().find(free))
            .map(|(peer, _)| *peer)
    }

    fn not_active(&self, work: Work) -> Answer {
        Answer::Refused {
            work,
            why: Why::NotActive {
                active: self
                    .active_of(self.turn)
                    .filter(|peer| *peer != self.me)
                    .map(ByteArray::from),
            },
        }
    }

    pub fn take_request(&mut self, now: Time, from: PeerId, request: CrawlRequest) -> Vec<Out> {
        let mut outs = Vec::new();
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
            return outs;
        }
        let pattern = match Pattern::parse(&request.pattern) {
            Ok(pattern) => pattern,
            Err(bad) => {
                outs.push(refuse(Why::BadPattern(bad.0)));
                return outs;
            }
        };
        let start_site = crate::catalogue::start_of(&pattern, request.from.as_deref())
            .and_then(|start| start.host_str().and_then(owc_address::site));
        let pattern_site = pattern.start().host_str().and_then(owc_address::site);
        if pattern_site.as_deref() != Some(self.catalogue.site.as_str())
            || start_site != pattern_site
            || request.limit == Some(0)
        {
            outs.push(refuse(Why::OtherSite));
            return outs;
        }
        if let Some(crawl) = self.catalogue.crawl_of_request(&request.id) {
            let receipt = Out::Answer {
                to: from,
                answer: Answer::Receipt {
                    crawl_request: request.id.clone(),
                    crawl: crawl.id.clone(),
                },
            };
            self.answer_when_acted(self.last.number, receipt, &mut outs);
            return outs;
        }
        let limit = request
            .limit
            .unwrap_or(self.settings.ceiling)
            .min(self.settings.ceiling);
        let (crawl, change) = match self.catalogue.covering(&request, limit) {
            Some(crawl) => (
                crawl.id.clone(),
                Change::RequestJoined {
                    crawl: crawl.id.clone(),
                    request: request.clone(),
                },
            ),
            None => (
                request.id.clone(),
                Change::CrawlStarted {
                    request: request.clone(),
                },
            ),
        };
        let receipt = Out::Answer {
            to: from,
            answer: Answer::Receipt {
                crawl_request: request.id.clone(),
                crawl,
            },
        };
        self.write(now, change, Some(receipt), &mut outs);
        self.serve(now, &mut outs);
        self.refresh_board(now);
        outs
    }

    pub fn ask(&mut self, now: Time, ask: Ask) -> Vec<Out> {
        let mut outs = Vec::new();
        let peer = *ask.peer;
        let refuse = |work: Work, why: Why| Out::Answer {
            to: peer,
            answer: Answer::Refused { work, why },
        };
        if self.active.is_none() {
            outs.push(Out::Answer {
                to: peer,
                answer: self.not_active(Work::default()),
            });
            return outs;
        }
        if let Some(lease) = self.catalogue.open_lease_of(&peer) {
            let crawl = self.catalogue.leases[&lease].crawl.clone();
            outs.push(refuse(
                Work {
                    crawl: Some(crawl),
                    lease: Some(lease),
                    ..Work::default()
                },
                Why::HoldsLease,
            ));
            return outs;
        }
        if !rules::may_fetch(&ask, &self.catalogue.members()) {
            outs.push(refuse(Work::default(), Why::SiteMinimum));
            return outs;
        }
        if let Some(active) = self.active.as_mut() {
            active.comers.retain(|comer| *comer.ask.peer != peer);
            active.comers.push_back(Comer { ask, came_at: now });
        }
        self.serve(now, &mut outs);
        self.refresh_board(now);
        outs
    }

    fn serve(&mut self, now: Time, outs: &mut Vec<Out>) {
        loop {
            let Some(active) = self.active.as_ref() else {
                return;
            };
            let Some(index) = rules::choose(&active.comers) else {
                return;
            };
            let most = active.comers[index].ask.most_pace;
            let comers = active.comers.len() as u64;
            let Some(crawl) = self
                .catalogue
                .crawls
                .iter()
                .find(|crawl| crawl.is_running() && !crawl.waiting.is_empty())
            else {
                return;
            };
            let free = self
                .rate
                .thousandths()
                .saturating_sub(self.catalogue.out_pace(now));
            let Some(terms) = rules::lease_terms(
                free,
                most,
                crawl.waiting.len() as u64,
                comers,
                &self.settings,
            ) else {
                return;
            };
            let items: Vec<u32> = crawl
                .waiting
                .iter()
                .take(terms.pages as usize)
                .copied()
                .collect();
            let fetches = items
                .iter()
                .map(|index| {
                    let item = &crawl.items[*index as usize];
                    Fetch {
                        address: item.address.clone(),
                        linked: item.linked.clone(),
                        follows: item.follows,
                        keep: item.keep,
                    }
                })
                .collect();
            let crawl_id = crawl.id.clone();
            let comer = self
                .active
                .as_mut()
                .and_then(|active| active.comers.remove(index))
                .expect("chosen from the comers");
            let peer = comer.ask.peer;
            let due_at = now + self.settings.lease_length;
            let lease = LeaseId {
                turn: self.turn,
                number: self.last.number + 1,
            };
            let given = Out::Answer {
                to: *peer,
                answer: Answer::Lease(LeaseGiven {
                    site: self.catalogue.site.clone(),
                    crawl: crawl_id.clone(),
                    lease,
                    fetches,
                    pace: terms.pace,
                    due_at,
                }),
            };
            self.write(
                now,
                Change::LeaseHanded {
                    crawl: crawl_id,
                    peer,
                    items,
                    pace: terms.pace,
                    due_at,
                },
                Some(given),
                outs,
            );
        }
    }

    pub fn give_back(&mut self, now: Time, from: PeerId, back: GiveBack) -> Vec<Out> {
        let mut outs = Vec::new();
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
            return outs;
        }
        let refuse = |why: Why| Out::Answer {
            to: from,
            answer: Answer::Refused {
                work: work.clone(),
                why,
            },
        };
        let Some(lease) = self.catalogue.leases.get(&back.lease) else {
            outs.push(refuse(Why::UnknownLease));
            return outs;
        };
        if *lease.peer != from || lease.crawl != back.crawl {
            outs.push(refuse(Why::NotYours));
            return outs;
        }
        let accepted = Out::Answer {
            to: from,
            answer: Answer::Accepted {
                crawl: back.crawl.clone(),
                lease: back.lease,
            },
        };
        let late = Out::Answer {
            to: from,
            answer: Answer::RefusedLate {
                crawl: back.crawl.clone(),
                lease: back.lease,
            },
        };
        match lease.ended {
            Some(end) if end.how == How::Returned => {
                self.answer_when_acted(end.entry, accepted, &mut outs);
            }
            Some(end) if end.how == How::RefusedLate => {
                self.answer_when_acted(end.entry, late, &mut outs);
            }
            Some(_) => {
                self.write(
                    now,
                    Change::LeaseRefusedLate { lease: back.lease },
                    Some(late),
                    &mut outs,
                );
            }
            None if now >= lease.due_at => {
                self.write(
                    now,
                    Change::LeaseRanOut { lease: back.lease },
                    None,
                    &mut outs,
                );
                self.write(
                    now,
                    Change::LeaseRefusedLate { lease: back.lease },
                    Some(late),
                    &mut outs,
                );
            }
            None if lease.items.len() != back.outcomes.len() => {
                outs.push(refuse(Why::BadReturn));
            }
            None => {
                self.write(
                    now,
                    Change::LeaseReturned {
                        lease: back.lease,
                        outcomes: back.outcomes,
                    },
                    Some(accepted),
                    &mut outs,
                );
            }
        }
        self.serve(now, &mut outs);
        self.refresh_board(now);
        outs
    }

    fn site_now(&self, now: Time) -> SiteNow {
        SiteNow {
            waiting: self.catalogue.waiting(),
            pending: self.catalogue.pending(),
            free_pace: self
                .rate
                .thousandths()
                .saturating_sub(self.catalogue.out_pace(now)),
        }
    }

    fn refresh_board(&mut self, now: Time) {
        let shown = if self.active.is_some() {
            let site = self.site_now(now);
            let room = rules::room(&site, &self.settings);
            (room > 0).then_some((room, site.pending))
        } else {
            None
        };
        if shown != self.board.shown {
            if self.board.shown.is_none() {
                self.board.since = now;
            }
            self.board.shown = shown;
            self.board.version += 1;
        }
    }

    pub fn posting(&self, now: Time) -> Option<Posting> {
        self.active.as_ref()?;
        rules::posting(
            &self.catalogue.site,
            &self.site_now(now),
            &self.settings,
            now.saturating_sub(self.board.since),
        )
    }

    pub fn board_version(&self) -> u64 {
        self.board.version
    }

    pub fn board_changed_since(&self, version: u64) -> bool {
        self.board.version != version
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: PeerId = [1; 32];

    fn alone() -> Librarian {
        Librarian::new(
            ME,
            "example.com",
            vec![(ME, [11; 32])],
            1,
            Settings::default(),
            Pace::per_second(5),
            0,
        )
    }

    fn request(id: &str) -> CrawlRequest {
        CrawlRequest {
            id: id.to_owned(),
            pattern: "example.com/*".to_owned(),
            from: None,
            limit: None,
            member: [7; 32].into(),
            requested_at: 0,
        }
    }

    fn ask(peer: u8) -> Ask {
        Ask {
            peer: [peer; 32].into(),
            member: [peer; 32].into(),
            minimum: 0,
            most_pace: Pace::per_second(1),
        }
    }

    fn leases(outs: &[Out]) -> Vec<LeaseGiven> {
        outs.iter()
            .filter_map(|out| match out {
                Out::Answer {
                    answer: Answer::Lease(given),
                    ..
                } => Some(given.clone()),
                _ => None,
            })
            .collect()
    }

    const PEER: PeerId = [40; 32];

    struct Hand {
        librarians: Vec<Librarian>,
        mail: Vec<(usize, usize, Talk)>,
        answers: Vec<Answer>,
    }

    impl Hand {
        fn new(settings: Settings) -> Hand {
            let ranking: Vec<(PeerId, MemberId)> = (0..4)
                .map(|index| ([index + 1; 32], [index + 11; 32]))
                .collect();
            let librarians = ranking
                .iter()
                .map(|(me, _)| {
                    Librarian::new(
                        *me,
                        "example.com",
                        ranking.clone(),
                        3,
                        settings.clone(),
                        Pace::per_second(5),
                        0,
                    )
                })
                .collect();
            let mut hand = Hand {
                librarians,
                mail: Vec::new(),
                answers: Vec::new(),
            };
            let first = hand.librarians[0].restart(0);
            hand.post(0, first);
            hand
        }

        fn post(&mut self, from: usize, outs: Vec<Out>) {
            for out in outs {
                match out {
                    Out::Talk { to, talk } => {
                        let to = self.librarians.iter().position(|l| l.me() == to).unwrap();
                        self.mail.push((from, to, talk));
                    }
                    Out::Answer { answer, .. } => self.answers.push(answer),
                }
            }
        }

        fn deliver(&mut self, now: Time, open: impl Fn(usize, usize) -> bool) {
            for _ in 0..50 {
                let mail = std::mem::take(&mut self.mail);
                if mail.is_empty() {
                    return;
                }
                for (from, to, talk) in mail {
                    if open(from, to) {
                        let sender = self.librarians[from].me();
                        let outs = self.librarians[to].talk(now, sender, talk);
                        self.post(to, outs);
                    }
                }
            }
        }

        fn act(&mut self, index: usize, act: impl FnOnce(&mut Librarian) -> Vec<Out>) {
            let outs = act(&mut self.librarians[index]);
            self.post(index, outs);
        }

        fn count(&self, wanted: fn(&Answer) -> bool) -> usize {
            self.answers.iter().filter(|answer| wanted(answer)).count()
        }
    }

    fn everyone(_: usize, _: usize) -> bool {
        true
    }

    fn lease_given(answer: &Answer) -> bool {
        matches!(answer, Answer::Lease(_))
    }

    fn accepted(answer: &Answer) -> bool {
        matches!(answer, Answer::Accepted { .. })
    }

    fn lease_for(hand: &mut Hand, now: Time, peer: u8) -> LeaseGiven {
        hand.act(0, |l| l.ask(now, ask(peer)));
        hand.deliver(now, everyone);
        hand.answers
            .iter()
            .rev()
            .find_map(|answer| match answer {
                Answer::Lease(given) => Some(given.clone()),
                _ => None,
            })
            .expect("a lease was handed out")
    }

    fn started(settings: Settings) -> Hand {
        let mut hand = Hand::new(settings);
        hand.deliver(0, everyone);
        hand.act(0, |l| l.take_request(1, [3; 32], request("a")));
        hand.deliver(1, everyone);
        let first = lease_for(&mut hand, 2, PEER[0]);
        hand.act(0, |l| l.give_back(2, PEER, back(&first)));
        hand.deliver(2, everyone);
        hand
    }

    fn back(given: &LeaseGiven) -> GiveBack {
        GiveBack {
            crawl: given.crawl.clone(),
            lease: given.lease,
            outcomes: vec![
                crate::types::Outcome::Fetched {
                    flagged: false,
                    capture: None,
                    links: (0..9)
                        .map(|page| format!("https://example.com/{page}"))
                        .collect(),
                    jumps: Vec::new(),
                };
                given.fetches.len()
            ],
        }
    }

    #[test]
    fn links_are_accepted_only_once_a_standby_has_them_even_after_a_restart() {
        let mut hand = started(Settings::default());
        let given = lease_for(&mut hand, 3, PEER[0]);
        let before = hand.count(accepted);
        hand.act(0, |l| l.give_back(3, PEER, back(&given)));
        hand.mail.clear();
        hand.act(0, |l| l.restart(4));
        hand.act(0, |l| l.give_back(5, PEER, back(&given)));
        assert_eq!(hand.count(accepted), before);
        hand.deliver(5, everyone);
        assert_eq!(hand.count(accepted), before + 1);
    }

    #[test]
    fn a_replaced_librarian_that_believes_it_is_active_gets_nothing_confirmed() {
        let mut hand = started(Settings::default());
        let late = 10_000;
        hand.act(1, |l| l.tick(late));
        hand.act(2, |l| l.tick(late));
        hand.deliver(late, |from, to| from != 0 && to != 0);
        assert!(hand.librarians[1].is_active());
        assert!(hand.librarians[0].is_active());
        let handed = hand.count(lease_given);
        hand.act(0, |l| l.ask(late + 1, ask(PEER[0] + 1)));
        hand.deliver(late + 1, everyone);
        assert_eq!(hand.count(lease_given), handed);
        assert!(!hand.librarians[0].is_active());
        assert_eq!(hand.librarians[0].turn(), 1);
    }

    #[test]
    fn neither_a_newcomer_nor_a_replaced_librarian_confirms_for_the_two_that_brought_it_in() {
        let settings = Settings {
            missing_wait: 20_000,
            ..Settings::default()
        };
        let mut hand = started(settings);
        let mut now = 2;
        let both = |from: usize, to: usize| from < 2 && to < 2;
        loop {
            now += 500;
            assert!(now < 60_000, "the missing third was never replaced");
            hand.act(1, |l| l.tick(now));
            hand.deliver(now, both);
            hand.act(0, |l| l.tick(now));
            if hand.librarians[0].catalogue().line()[2] != hand.librarians[2].me() {
                break;
            }
            hand.deliver(now, both);
        }
        hand.deliver(now, |from, to| from != 1 && to != 1);
        let last = hand.librarians[0].last().number;
        let handed = hand.count(lease_given);
        hand.act(0, |l| l.ask(now, ask(PEER[0] + 1)));
        let stale = Talk::Confirm {
            turn: 0,
            number: last + 5,
        };
        let gone = hand.librarians[2].me();
        hand.act(0, |l| l.talk(now, gone, stale));
        hand.deliver(now, |from, to| from != 1 && to != 1);
        assert_eq!(hand.count(lease_given), handed);
        hand.deliver(now, everyone);
        hand.act(0, |l| l.tick(now + 1_000));
        hand.deliver(now + 1_000, everyone);
        assert_eq!(hand.count(lease_given), handed + 1);
    }

    #[test]
    fn a_repeated_crawl_request_is_one_crawl_and_a_peer_holds_one_lease() {
        let mut librarian = alone();
        librarian.take_request(1, [3; 32], request("a"));
        let again = librarian.take_request(2, [3; 32], request("a"));
        assert!(matches!(
            &again[..],
            [Out::Answer { answer: Answer::Receipt { crawl, .. }, .. }] if crawl == "a"
        ));
        assert_eq!(librarian.catalogue().crawls.len(), 1);
        let given = leases(&librarian.ask(3, ask(4)));
        assert_eq!(given.len(), 1);
        let back = GiveBack {
            crawl: "a".to_owned(),
            lease: given[0].lease,
            outcomes: vec![crate::types::Outcome::Fetched {
                flagged: false,
                capture: None,
                links: (0..30)
                    .map(|page| format!("https://example.com/{page}"))
                    .collect(),
                jumps: Vec::new(),
            }],
        };
        librarian.give_back(4, [4; 32], back);
        assert_eq!(leases(&librarian.ask(5, ask(4))).len(), 1);
        assert!(matches!(
            &librarian.ask(6, ask(4))[..],
            [Out::Answer {
                answer: Answer::Refused {
                    why: Why::HoldsLease,
                    ..
                },
                ..
            }]
        ));
    }

    #[test]
    fn a_peer_whose_site_minimum_is_not_met_gets_work_only_from_its_own_member() {
        let mut librarian = alone();
        librarian.take_request(1, [3; 32], request("a"));
        let cautious = |member: u8| Ask {
            member: [member; 32].into(),
            minimum: 2,
            ..ask(4)
        };
        assert!(matches!(
            &librarian.ask(2, cautious(4))[..],
            [Out::Answer {
                answer: Answer::Refused {
                    why: Why::SiteMinimum,
                    ..
                },
                ..
            }]
        ));
        assert_eq!(leases(&librarian.ask(3, cautious(7))).len(), 1);
    }

    #[test]
    fn the_board_changes_when_its_posting_does() {
        let mut librarian = alone();
        assert_eq!(librarian.posting(0), None);
        let version = librarian.board_version();
        librarian.take_request(1, [3; 32], request("a"));
        assert!(librarian.board_changed_since(version));
        let posting = librarian.posting(1).unwrap();
        assert_eq!((posting.room, posting.left), (1, 1));
        let version = librarian.board_version();
        librarian.ask(2, ask(4));
        assert!(librarian.board_changed_since(version));
        assert_eq!(librarian.posting(2), None);
    }
}
