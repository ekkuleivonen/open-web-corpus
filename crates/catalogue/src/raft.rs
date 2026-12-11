use std::panic::{AssertUnwindSafe, catch_unwind};

use prost::Message as _;
use raft::eraftpb::{
    ConfState, Entry, EntryType, Message, MessageType, Snapshot, SnapshotMetadata,
};
use raft::{
    Config, GetEntriesContext, RaftState, RawNode, SnapshotStatus, StateRole, Storage, StorageError,
};
use slog::{Discard, Logger, o};

use crate::dice::Dice;
use crate::disk::{Disk, Saved, Write};

pub trait Applies {
    fn apply(&mut self, index: u64, term: u64, data: &[u8]);
    fn whole_copy(&self) -> Vec<u8>;
    fn take_whole_copy(&mut self, data: &[u8]);
    fn entry_is_sound(&self, data: &[u8]) -> bool;
    fn whole_copy_is_sound(&self, data: &[u8]) -> bool;
}

#[derive(Clone, Debug)]
pub struct Timing {
    pub heartbeat_ticks: usize,
    pub election_ticks: usize,
    pub compact_after: u64,
    pub most_message: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    Stopped,
    TooLarge,
    Unreadable,
    NotForMe,
    Stranger,
    Kind,
    Numbers,
    Entries,
    WholeCopy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stopped(pub String);

const MOST_NUMBER: u64 = 1 << 48;

struct Memory(Saved);

impl Storage for Memory {
    fn initial_state(&self) -> raft::Result<RaftState> {
        Ok(RaftState {
            hard_state: self.0.hard.clone(),
            conf_state: self.0.metadata().conf_state.unwrap_or_default(),
        })
    }

    fn entries(
        &self,
        low: u64,
        high: u64,
        max_size: impl Into<Option<u64>>,
        _context: GetEntriesContext,
    ) -> raft::Result<Vec<Entry>> {
        let first = self.0.first_index();
        if low < first {
            return Err(raft::Error::Store(StorageError::Compacted));
        }
        if high > self.0.last_index() + 1 || low > high {
            return Err(raft::Error::Store(StorageError::Unavailable));
        }
        let mut entries = self.0.entries[(low - first) as usize..(high - first) as usize].to_vec();
        raft::util::limit_size(&mut entries, max_size.into());
        Ok(entries)
    }

    fn term(&self, index: u64) -> raft::Result<u64> {
        let meta = self.0.metadata();
        if index == meta.index {
            return Ok(meta.term);
        }
        if index < meta.index {
            return Err(raft::Error::Store(StorageError::Compacted));
        }
        if index > self.0.last_index() {
            return Err(raft::Error::Store(StorageError::Unavailable));
        }
        Ok(self.0.entries[(index - self.0.first_index()) as usize].term)
    }

    fn first_index(&self) -> raft::Result<u64> {
        Ok(self.0.first_index())
    }

    fn last_index(&self) -> raft::Result<u64> {
        Ok(self.0.last_index())
    }

    fn snapshot(&self, request_index: u64, _to: u64) -> raft::Result<Snapshot> {
        if self.0.metadata().index < request_index {
            return Err(raft::Error::Store(
                StorageError::SnapshotTemporarilyUnavailable,
            ));
        }
        Ok(self.0.snapshot.clone())
    }
}

pub struct Raft<D: Disk> {
    raw: Option<RawNode<Memory>>,
    disk: D,
    me: u64,
    voters: Vec<u64>,
    dice: Dice,
    timing: Timing,
    wait: (u64, StateRole, u64, usize),
    applied: u64,
    stopped: Option<Stopped>,
}

fn panic_text(payload: Box<dyn std::any::Any + Send>) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| text.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "raft-rs panicked".to_owned())
}

pub fn encode(message: &Message) -> Vec<u8> {
    message.encode_to_vec()
}

impl<D: Disk> Raft<D> {
    pub fn start(
        me: u64,
        voters: &[u64],
        mut disk: D,
        timing: Timing,
        seed: u64,
        app: &mut impl Applies,
    ) -> Result<Raft<D>, Stopped> {
        let mut saved = disk.load();
        if saved.is_empty() {
            let snapshot = Snapshot {
                data: app.whole_copy(),
                metadata: Some(SnapshotMetadata {
                    conf_state: Some(ConfState {
                        voters: voters.to_vec(),
                        ..ConfState::default()
                    }),
                    index: 0,
                    term: 0,
                }),
            };
            disk.write(Write::Install(snapshot.clone()));
            disk.flush()
                .map_err(|_| Stopped("the disk failed".to_owned()))?;
            saved.write(Write::Install(snapshot));
        } else {
            app.take_whole_copy(&saved.snapshot.data);
        }
        let applied = saved.metadata().index;
        saved.hard.commit = saved.hard.commit.max(applied).min(saved.last_index());
        let config = Config {
            id: me,
            election_tick: timing.election_ticks,
            heartbeat_tick: timing.heartbeat_ticks,
            min_election_tick: timing.election_ticks,
            max_election_tick: timing.election_ticks * 2,
            applied,
            max_size_per_msg: 1 << 20,
            max_inflight_msgs: 256,
            check_quorum: true,
            pre_vote: true,
            disable_proposal_forwarding: true,
            ..Config::default()
        };
        let logger = Logger::root(Discard, o!());
        let raw = catch_unwind(AssertUnwindSafe(|| {
            RawNode::new(&config, Memory(saved), &logger)
        }))
        .map_err(|payload| Stopped(panic_text(payload)))?
        .map_err(|error| Stopped(error.to_string()))?;
        let mut sorted = voters.to_vec();
        sorted.sort_unstable();
        let mut raft = Raft {
            raw: Some(raw),
            disk,
            me,
            voters: sorted,
            dice: Dice::new(seed),
            timing,
            wait: (u64::MAX, StateRole::Follower, 0, 0),
            applied,
            stopped: None,
        };
        raft.settle_wait();
        Ok(raft)
    }

    pub fn stopped(&self) -> Option<&Stopped> {
        self.stopped.as_ref()
    }

    pub fn disk(&self) -> &D {
        &self.disk
    }

    pub fn disk_mut(&mut self) -> &mut D {
        &mut self.disk
    }

    pub fn into_disk(self) -> D {
        self.disk
    }

    pub fn me(&self) -> u64 {
        self.me
    }

    pub fn is_leader(&self) -> bool {
        self.raw
            .as_ref()
            .is_some_and(|raw| raw.raft.state == StateRole::Leader)
    }

    pub fn leader(&self) -> Option<u64> {
        self.raw
            .as_ref()
            .map(|raw| raw.raft.leader_id)
            .filter(|leader| *leader != 0)
    }

    pub fn term(&self) -> u64 {
        self.raw.as_ref().map_or(0, |raw| raw.raft.term)
    }

    pub fn applied(&self) -> u64 {
        self.applied
    }

    pub fn last_index(&self) -> u64 {
        self.raw
            .as_ref()
            .map_or(0, |raw| raw.raft.raft_log.last_index())
    }

    fn guarded<T>(&mut self, work: impl FnOnce(&mut RawNode<Memory>) -> T) -> Result<T, Stopped> {
        if let Some(stopped) = &self.stopped {
            return Err(stopped.clone());
        }
        let raw = self
            .raw
            .as_mut()
            .expect("a running group has its raft-rs member");
        match catch_unwind(AssertUnwindSafe(|| work(raw))) {
            Ok(value) => {
                self.settle_wait();
                Ok(value)
            }
            Err(payload) => Err(self.stop(panic_text(payload))),
        }
    }

    fn stop(&mut self, why: String) -> Stopped {
        let stopped = Stopped(why);
        self.raw = None;
        self.stopped = Some(stopped.clone());
        stopped
    }

    fn settle_wait(&mut self) {
        let Some(raw) = self.raw.as_mut() else {
            return;
        };
        let now = (
            raw.raft.term,
            raw.raft.state,
            raw.raft.leader_id,
            raw.raft.randomized_election_timeout(),
        );
        if now != self.wait {
            let low = self.timing.election_ticks as u64;
            let wait = (low + self.dice.below(low)) as usize;
            raw.raft.set_randomized_election_timeout(wait);
            self.wait = (now.0, now.1, now.2, wait);
        }
    }

    pub fn tick(&mut self) -> Result<(), Stopped> {
        self.guarded(|raw| {
            raw.tick();
        })
    }

    pub fn propose(&mut self, data: Vec<u8>) -> Result<Option<(u64, u64)>, Stopped> {
        self.guarded(|raw| {
            if raw.raft.state != StateRole::Leader {
                return None;
            }
            raw.propose(Vec::new(), data).ok()?;
            Some((raw.raft.raft_log.last_index(), raw.raft.term))
        })
    }

    pub fn campaign_forced(&mut self) -> Result<Option<u64>, Stopped> {
        let me = self.me;
        self.guarded(|raw| {
            if raw.raft.state == StateRole::Leader || raw.raft.leader_id == 0 {
                return None;
            }
            let mut nudge = Message::default();
            nudge.set_msg_type(MessageType::MsgTimeoutNow);
            nudge.from = raw.raft.leader_id;
            nudge.to = me;
            nudge.term = raw.raft.term;
            raw.step(nudge).ok()?;
            Some(raw.raft.term)
        })
    }

    pub fn transfer(&mut self, to: u64) -> Result<(), Stopped> {
        self.guarded(|raw| raw.transfer_leader(to))
    }

    pub fn check(&self, from: u64, message: &Message, app: &impl Applies) -> Result<(), Refused> {
        let raw = self.raw.as_ref().ok_or(Refused::Stopped)?;
        if message.to != self.me {
            return Err(Refused::NotForMe);
        }
        if message.from != from || from == self.me || !self.voters.contains(&from) {
            return Err(Refused::Stranger);
        }
        let kind = MessageType::try_from(message.msg_type).map_err(|_| Refused::Kind)?;
        let allowed = matches!(
            kind,
            MessageType::MsgAppend
                | MessageType::MsgAppendResponse
                | MessageType::MsgRequestVote
                | MessageType::MsgRequestVoteResponse
                | MessageType::MsgRequestPreVote
                | MessageType::MsgRequestPreVoteResponse
                | MessageType::MsgSnapshot
                | MessageType::MsgHeartbeat
                | MessageType::MsgHeartbeatResponse
                | MessageType::MsgTimeoutNow
        );
        if !allowed {
            return Err(Refused::Kind);
        }
        let numbers = [
            message.term,
            message.log_term,
            message.index,
            message.commit,
            message.commit_term,
            message.reject_hint,
            message.request_snapshot,
        ];
        if numbers.iter().any(|number| *number >= MOST_NUMBER) || message.term == 0 {
            return Err(Refused::Numbers);
        }
        if kind == MessageType::MsgHeartbeat && message.commit > raw.raft.raft_log.last_index() {
            return Err(Refused::Numbers);
        }
        if kind == MessageType::MsgTimeoutNow
            && (message.from != raw.raft.leader_id || message.term != raw.raft.term)
        {
            return Err(Refused::Stranger);
        }
        if !message.entries.is_empty() {
            if kind != MessageType::MsgAppend {
                return Err(Refused::Entries);
            }
            let mut term = message.log_term;
            for (offset, entry) in message.entries.iter().enumerate() {
                let sound = entry.entry_type == EntryType::EntryNormal as i32
                    && entry.index == message.index + 1 + offset as u64
                    && entry.term >= term
                    && entry.term <= message.term
                    && (entry.data.is_empty() || app.entry_is_sound(&entry.data));
                if !sound {
                    return Err(Refused::Entries);
                }
                term = entry.term;
            }
        }
        if let Some(snapshot) = &message.snapshot {
            if kind != MessageType::MsgSnapshot {
                return Err(Refused::WholeCopy);
            }
            let Some(meta) = &snapshot.metadata else {
                return Err(Refused::WholeCopy);
            };
            let conf = meta.conf_state.clone().unwrap_or_default();
            let mut voters = conf.voters.clone();
            voters.sort_unstable();
            let sound = voters == self.voters
                && conf.learners.is_empty()
                && conf.voters_outgoing.is_empty()
                && conf.learners_next.is_empty()
                && meta.index < MOST_NUMBER
                && meta.term <= message.term
                && app.whole_copy_is_sound(&snapshot.data);
            if !sound {
                return Err(Refused::WholeCopy);
            }
        } else if kind == MessageType::MsgSnapshot {
            return Err(Refused::WholeCopy);
        }
        Ok(())
    }

    pub fn receive(&mut self, from: u64, bytes: &[u8], app: &impl Applies) -> Result<(), Refused> {
        if bytes.len() > self.timing.most_message {
            return Err(Refused::TooLarge);
        }
        let message = Message::decode(bytes).map_err(|_| Refused::Unreadable)?;
        self.check(from, &message, app)?;
        self.guarded(|raw| {
            let _ = raw.step(message);
        })
        .map_err(|_| Refused::Stopped)
    }

    pub fn ready(&mut self, app: &mut impl Applies) -> Result<Vec<Message>, Stopped> {
        let mut out = Vec::new();
        loop {
            let has_ready = self.guarded(|raw| raw.has_ready())?;
            if !has_ready {
                break;
            }
            let mut ready = self.guarded(|raw| raw.ready())?;
            out.extend(ready.take_messages());
            if !ready.snapshot().is_empty() {
                let snapshot = ready.snapshot().clone();
                app.take_whole_copy(&snapshot.data);
                self.applied = snapshot.metadata.as_ref().map_or(0, |meta| meta.index);
                self.write(Write::Install(snapshot));
            }
            self.apply(ready.take_committed_entries(), app);
            if !ready.entries().is_empty() {
                self.write(Write::Append(ready.take_entries()));
            }
            if let Some(hard) = ready.hs() {
                self.write(Write::Hard(hard.clone()));
            }
            if self.disk.flush().is_err() {
                return Err(self.stop("the disk failed".to_owned()));
            }
            out.extend(ready.take_persisted_messages());
            let mut light = self.guarded(|raw| raw.advance_append(ready))?;
            if light.commit_index().is_some() {
                let hard = self.guarded(|raw| raw.raft.hard_state())?;
                self.write(Write::Hard(hard));
            }
            out.extend(light.take_messages());
            self.apply(light.take_committed_entries(), app);
            let applied = self.applied;
            self.guarded(|raw| raw.advance_apply_to(applied))?;
        }
        self.compact(app)?;
        let sent_whole: Vec<u64> = out
            .iter()
            .filter(|message| message.msg_type == MessageType::MsgSnapshot as i32)
            .map(|message| message.to)
            .collect();
        for to in sent_whole {
            self.guarded(|raw| raw.report_snapshot(to, SnapshotStatus::Finish))?;
        }
        Ok(out)
    }

    fn write(&mut self, write: Write) {
        if let Some(raw) = self.raw.as_mut() {
            raw.mut_store().0.write(write.clone());
        }
        self.disk.write(write);
    }

    fn apply(&mut self, entries: Vec<Entry>, app: &mut impl Applies) {
        for entry in entries {
            if entry.index <= self.applied {
                continue;
            }
            if entry.entry_type == EntryType::EntryNormal as i32 {
                app.apply(entry.index, entry.term, &entry.data);
            }
            self.applied = entry.index;
        }
    }

    fn compact(&mut self, app: &impl Applies) -> Result<(), Stopped> {
        let Some(raw) = self.raw.as_ref() else {
            return Ok(());
        };
        let saved = &raw.store().0;
        let snapshot_index = saved.metadata().index;
        if self.applied < snapshot_index + self.timing.compact_after.max(1) {
            return Ok(());
        }
        let applied = self.applied;
        let term = raw
            .store()
            .term(applied)
            .map_err(|error| Stopped(error.to_string()))?;
        let snapshot = Snapshot {
            data: app.whole_copy(),
            metadata: Some(SnapshotMetadata {
                conf_state: saved.metadata().conf_state,
                index: applied,
                term,
            }),
        };
        self.write(Write::Compact(snapshot));
        if self.disk.flush().is_err() {
            return Err(self.stop("the disk failed".to_owned()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::disk::{DiskFailed, PretendDisk};

    type Log = Rc<RefCell<Vec<String>>>;

    struct Recording {
        disk: PretendDisk,
        log: Log,
    }

    impl Disk for Recording {
        fn load(&self) -> Saved {
            self.disk.load()
        }

        fn write(&mut self, write: Write) {
            let what = match &write {
                Write::Install(_) => "install".to_owned(),
                Write::Compact(_) => "compact".to_owned(),
                Write::Append(entries) => format!(
                    "append {:?}",
                    entries.iter().map(|entry| entry.index).collect::<Vec<_>>()
                ),
                Write::Hard(hard) => format!("hard {}", hard.commit),
            };
            self.log.borrow_mut().push(what);
            self.disk.write(write);
        }

        fn flush(&mut self) -> Result<(), DiskFailed> {
            self.log.borrow_mut().push("flush".to_owned());
            self.disk.flush()
        }
    }

    struct Book {
        entries: Vec<Vec<u8>>,
        log: Log,
    }

    impl Applies for Book {
        fn apply(&mut self, index: u64, _term: u64, data: &[u8]) {
            self.log.borrow_mut().push(format!("apply {index}"));
            self.entries.push(data.to_vec());
        }

        fn whole_copy(&self) -> Vec<u8> {
            self.entries.concat()
        }

        fn take_whole_copy(&mut self, data: &[u8]) {
            self.entries = vec![data.to_vec()];
        }

        fn entry_is_sound(&self, data: &[u8]) -> bool {
            data != b"bad"
        }

        fn whole_copy_is_sound(&self, _data: &[u8]) -> bool {
            true
        }
    }

    fn timing() -> Timing {
        Timing {
            heartbeat_ticks: 1,
            election_ticks: 5,
            compact_after: 1_000,
            most_message: 1 << 20,
        }
    }

    struct Pair {
        members: Vec<(Raft<Recording>, Book)>,
        log: Log,
    }

    impl Pair {
        fn new(count: u64, seed: u64) -> Pair {
            let log: Log = Rc::default();
            let voters: Vec<u64> = (1..=count).collect();
            let members = voters
                .iter()
                .map(|me| {
                    let mut book = Book {
                        entries: Vec::new(),
                        log: log.clone(),
                    };
                    let disk = Recording {
                        disk: PretendDisk::new(),
                        log: log.clone(),
                    };
                    let raft = Raft::start(*me, &voters, disk, timing(), seed + me, &mut book)
                        .expect("starts");
                    (raft, book)
                })
                .collect();
            Pair { members, log }
        }

        fn ready(&mut self, member: usize) -> Vec<Message> {
            let (raft, book) = &mut self.members[member];
            raft.ready(book).expect("runs")
        }

        fn deliver(&mut self, messages: Vec<Message>) -> Vec<Message> {
            let mut out = Vec::new();
            for message in messages {
                let to = message.to as usize - 1;
                let (raft, book) = &mut self.members[to];
                raft.receive(message.from, &encode(&message), book)
                    .expect("accepted");
                out.extend(self.ready(to));
            }
            out
        }

        fn settle(&mut self, mut messages: Vec<Message>) {
            while !messages.is_empty() {
                messages = self.deliver(messages);
            }
        }

        fn elect_first(&mut self) {
            for _ in 0..100 {
                if self.members[0].0.is_leader() {
                    return;
                }
                self.members[0].0.tick().expect("ticks");
                let messages = self.ready(0);
                self.settle(messages);
            }
            panic!("no active librarian");
        }

        fn propose(&mut self, data: &[u8]) -> Vec<Message> {
            self.members[0].0.propose(data.to_vec()).expect("runs");
            self.ready(0)
        }
    }

    #[test]
    fn a_ready_applies_what_was_committed_then_writes_and_flushes_before_answering() {
        let mut pair = Pair::new(2, 1);
        pair.elect_first();
        let first = pair.propose(b"first");
        let confirmed = pair.deliver(first);
        let commit_broadcast = pair.deliver(confirmed);
        assert!(!commit_broadcast.is_empty());
        let second = pair.propose(b"second");
        pair.log.borrow_mut().clear();
        let answers = pair.deliver(second);
        assert_eq!(
            *pair.log.borrow(),
            ["apply 2", "append [3]", "hard 2", "flush"],
            "the standby's one ready"
        );
        assert!(
            answers
                .iter()
                .all(|message| message.msg_type == MessageType::MsgAppendResponse as i32)
        );

        let mut alone = Pair::new(1, 2);
        alone.elect_first();
        alone.log.borrow_mut().clear();
        alone.propose(b"only");
        assert_eq!(
            *alone.log.borrow(),
            ["append [2]", "flush", "hard 2", "apply 2"],
            "one librarian commits its own entry once it is on disk"
        );
    }

    #[test]
    fn a_failed_flush_stops_the_group_before_any_message_that_needs_it_goes_out() {
        let mut pair = Pair::new(2, 3);
        pair.elect_first();
        let append = pair.propose(b"entry");
        pair.members[1].0.disk.disk.fail_next_flush();
        let message = &append[0];
        let (raft, book) = &mut pair.members[1];
        raft.receive(message.from, &encode(message), book)
            .expect("accepted");
        assert!(raft.ready(book).is_err());
        assert!(raft.stopped().is_some());
        assert!(raft.tick().is_err());
    }

    fn standby_after_one_entry() -> Pair {
        let mut pair = Pair::new(3, 5);
        pair.elect_first();
        let append = pair.propose(b"entry");
        pair.settle(append);
        pair
    }

    #[test]
    fn a_message_that_does_not_hold_together_never_reaches_raft() {
        let pair = standby_after_one_entry();
        let (raft, book) = &pair.members[1];
        let term = raft.term();
        let base = |kind: MessageType| {
            let mut message = Message::default();
            message.set_msg_type(kind);
            message.from = 1;
            message.to = 2;
            message.term = term;
            message
        };
        let entry = |index: u64, data: &[u8], kind: EntryType| Entry {
            entry_type: kind as i32,
            term,
            index,
            data: data.to_vec(),
            ..Entry::default()
        };
        let mut cases: Vec<(&str, Message, Refused)> = Vec::new();
        let mut heartbeat = base(MessageType::MsgHeartbeat);
        heartbeat.commit = 1_000_000;
        cases.push(("a heartbeat past the end", heartbeat, Refused::Numbers));
        let mut huge = base(MessageType::MsgHeartbeat);
        huge.term = u64::MAX;
        cases.push(("an impossible term", huge, Refused::Numbers));
        let mut other = base(MessageType::MsgHeartbeat);
        other.from = 7;
        cases.push(("not one of the three", other, Refused::Stranger));
        let mut elsewhere = base(MessageType::MsgHeartbeat);
        elsewhere.to = 3;
        cases.push(("meant for another", elsewhere, Refused::NotForMe));
        cases.push((
            "a kind kept local",
            base(MessageType::MsgPropose),
            Refused::Kind,
        ));
        cases.push((
            "a vote kept local",
            base(MessageType::MsgHup),
            Refused::Kind,
        ));
        let mut change = base(MessageType::MsgAppend);
        change.index = 2;
        change.log_term = term;
        change.entries = vec![entry(3, b"x", EntryType::EntryConfChangeV2)];
        cases.push(("a change of members", change, Refused::Entries));
        let mut bad = base(MessageType::MsgAppend);
        bad.index = 2;
        bad.log_term = term;
        bad.entries = vec![entry(3, b"bad", EntryType::EntryNormal)];
        cases.push(("an entry that does not decode", bad, Refused::Entries));
        let mut gap = base(MessageType::MsgAppend);
        gap.index = 2;
        gap.log_term = term;
        gap.entries = vec![entry(5, b"x", EntryType::EntryNormal)];
        cases.push(("entries with a gap", gap, Refused::Entries));
        let mut whole = base(MessageType::MsgSnapshot);
        whole.snapshot = Some(Snapshot {
            data: Vec::new(),
            metadata: Some(SnapshotMetadata {
                conf_state: Some(ConfState {
                    voters: vec![1, 2, 9],
                    ..ConfState::default()
                }),
                index: 2,
                term,
            }),
        });
        cases.push(("a whole copy with other members", whole, Refused::WholeCopy));
        cases.push((
            "a whole copy missing",
            base(MessageType::MsgSnapshot),
            Refused::WholeCopy,
        ));
        let mut timeout = base(MessageType::MsgTimeoutNow);
        timeout.from = 3;
        cases.push(("a call to vote from a standby", timeout, Refused::Stranger));
        for (what, message, refused) in cases {
            assert_eq!(
                raft.check(message.from, &message, book),
                Err(refused),
                "{what}"
            );
        }
        let mut sound = base(MessageType::MsgHeartbeat);
        sound.commit = raft.last_index();
        assert_eq!(raft.check(1, &sound, book), Ok(()));
    }

    #[test]
    fn a_panic_in_raft_stops_only_that_group() {
        let mut pair = standby_after_one_entry();
        let (raft, _) = &mut pair.members[1];
        let mut heartbeat = Message::default();
        heartbeat.set_msg_type(MessageType::MsgHeartbeat);
        heartbeat.from = 1;
        heartbeat.to = 2;
        heartbeat.term = raft.term();
        heartbeat.commit = 1_000_000;
        let stepped = raft.guarded(|raw| raw.step(heartbeat));
        assert!(stepped.is_err());
        assert!(raft.stopped().is_some());
        assert!(raft.tick().is_err());
        let (other, other_book) = &mut pair.members[2];
        other.tick().expect("the third keeps going");
        other.ready(other_book).expect("the third keeps going");
    }

    fn election_messages(seed: u64) -> Vec<(u64, Vec<u8>)> {
        let mut pair = Pair::new(3, seed);
        let mut seen = Vec::new();
        for _ in 0..200 {
            for member in 0..3 {
                pair.members[member].0.tick().expect("ticks");
                let mut messages = pair.ready(member);
                while !messages.is_empty() {
                    seen.extend(messages.iter().map(|message| (message.to, encode(message))));
                    messages = pair.deliver(messages);
                }
            }
        }
        seen
    }

    #[test]
    fn the_same_seed_gives_the_same_elections() {
        let first = election_messages(40);
        assert!(first.len() > 100);
        assert_eq!(first, election_messages(40));
        assert_ne!(first, election_messages(41));
    }
}
