use std::panic::{AssertUnwindSafe, catch_unwind};

use prost::Message as _;
use raft::eraftpb::{
    ConfState, Entry, EntryType, Message, MessageType, Snapshot, SnapshotMetadata,
};
use raft::{
    CAMPAIGN_TRANSFER, Config, GetEntriesContext, RaftState, RawNode, SnapshotStatus, StateRole,
    Storage, StorageError,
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
    TakeOver,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stopped(pub String);

const MOST_NUMBER: u64 = 1 << 48;

struct Memory(Saved);

impl Storage for Memory {
    fn initial_state(&self) -> raft::Result<RaftState> {
        Ok(RaftState {
            hard_state: self.0.hard,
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
    along: Vec<Write>,
}

pub const DISK_FAILED: &str = "the disk failed";

pub struct Done {
    pub messages: Vec<Message>,
    pub confirmed: Vec<(Vec<u8>, u64)>,
}

pub(crate) fn panic_text(payload: Box<dyn std::any::Any + Send>) -> String {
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
    ) -> Result<Raft<D>, (Stopped, D)> {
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
            if disk
                .save_whole(vec![Write::Install(snapshot.clone())])
                .is_err()
            {
                return Err((Stopped(DISK_FAILED.to_owned()), disk));
            }
            saved.write(Write::Install(snapshot));
        } else if !saved.holds_together() {
            return Err((
                Stopped("the disk holds entries of a later term than its own".to_owned()),
                disk,
            ));
        } else {
            app.take_whole_copy(&saved.snapshot.data);
        }
        let mut applied = saved.metadata().index;
        saved.hard.commit = saved.hard.commit.max(applied).min(saved.last_index());
        for entry in saved
            .entries
            .iter()
            .take_while(|entry| entry.index <= saved.hard.commit)
        {
            if entry.entry_type == EntryType::EntryNormal as i32 {
                app.apply(entry.index, entry.term, &entry.data);
            }
            applied = entry.index;
        }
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
        let raw = match catch_unwind(AssertUnwindSafe(|| {
            RawNode::new(&config, Memory(saved), &logger)
        })) {
            Ok(Ok(raw)) => raw,
            Ok(Err(error)) => return Err((Stopped(error.to_string()), disk)),
            Err(payload) => return Err((Stopped(panic_text(payload)), disk)),
        };
        let mut sorted = voters.to_vec();
        sorted.sort_unstable();
        let mut raft = Raft {
            raw: Some(raw),
            disk,
            me,
            voters: sorted,
            dice: Dice::new(seed.wrapping_add(me.wrapping_mul(0xd1b5_4a32_d192_ed03))),
            timing,
            wait: (u64::MAX, StateRole::Follower, 0, 0),
            applied,
            stopped: None,
            along: Vec::new(),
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

    pub fn is_active(&self) -> bool {
        self.raw
            .as_ref()
            .is_some_and(|raw| raw.raft.state == StateRole::Leader)
    }

    pub fn active(&self) -> Option<u64> {
        self.raw
            .as_ref()
            .map(|raw| raw.raft.leader_id)
            .filter(|active| *active != 0)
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
            .expect("a running librarian has its raft-rs member");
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

    pub fn is_transferring(&self) -> bool {
        self.raw
            .as_ref()
            .is_some_and(|raw| raw.raft.lead_transferee.is_some())
    }

    pub fn heard_from(&self, id: u64) -> bool {
        self.raw.as_ref().is_some_and(|raw| {
            raw.raft
                .prs()
                .get(id)
                .is_some_and(|progress| progress.recent_active)
        })
    }

    pub fn check(
        &self,
        from: u64,
        message: &Message,
        may_take_over: bool,
        app: &impl Applies,
    ) -> Result<(), Refused> {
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
        if numbers.iter().any(|number| *number >= MOST_NUMBER)
            || message.term == 0
            || message.priority != 0
            || message.deprecated_priority != 0
        {
            return Err(Refused::Numbers);
        }
        let last = raw.raft.raft_log.last_index();
        let past_the_end = match kind {
            MessageType::MsgHeartbeat => message.commit > last,
            MessageType::MsgAppendResponse => {
                (!message.reject && message.index > last) || message.request_snapshot > last
            }
            MessageType::MsgAppend => message.index > 0 && message.log_term == 0,
            _ => false,
        };
        if past_the_end {
            return Err(Refused::Numbers);
        }
        let votes = matches!(
            kind,
            MessageType::MsgRequestVote | MessageType::MsgRequestPreVote
        );
        if votes && message.context == CAMPAIGN_TRANSFER && !may_take_over {
            return Err(Refused::TakeOver);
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
                    && entry.term > 0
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
                && !conf.auto_leave
                && meta.index > raw.raft.raft_log.committed
                && meta.term > 0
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

    pub fn receive(
        &mut self,
        from: u64,
        bytes: &[u8],
        may_take_over: bool,
        app: &impl Applies,
    ) -> Result<MessageType, Refused> {
        if bytes.len() > self.timing.most_message {
            return Err(Refused::TooLarge);
        }
        let message = Message::decode(bytes).map_err(|_| Refused::Unreadable)?;
        self.receive_message(from, message, may_take_over, app)
    }

    pub fn receive_message(
        &mut self,
        from: u64,
        message: Message,
        may_take_over: bool,
        app: &impl Applies,
    ) -> Result<MessageType, Refused> {
        self.check(from, &message, may_take_over, app)?;
        let kind = message.msg_type();
        self.guarded(|raw| {
            let _ = raw.step(message);
        })
        .map_err(|_| Refused::Stopped)?;
        Ok(kind)
    }

    pub fn save_along(&mut self, write: Write) {
        self.along.push(write);
    }

    fn open(&mut self, opening: &[u8]) -> Result<(), Stopped> {
        let data = opening.to_vec();
        self.guarded(|raw| {
            let log = &raw.raft.raft_log;
            let empty = raw.raft.state == StateRole::Leader
                && log.first_index() == 1
                && log
                    .entries(1, None, GetEntriesContext::empty(false))
                    .is_ok_and(|entries| entries.iter().all(|entry| entry.data.is_empty()));
            if !empty || raw.propose(Vec::new(), data).is_err() {
                return;
            }
            let me = raw.raft.id;
            raw.raft
                .msgs
                .retain(|message| message.msg_type() != MessageType::MsgAppend);
            let others: Vec<u64> = raw
                .raft
                .prs()
                .iter()
                .map(|(id, _)| *id)
                .filter(|id| *id != me)
                .collect();
            for id in others {
                if let Some(progress) = raw.raft.mut_prs().get_mut(id) {
                    progress.resume();
                }
            }
            raw.raft.bcast_append();
        })
    }

    pub fn ready(
        &mut self,
        app: &mut impl Applies,
        opening: Option<&[u8]>,
    ) -> Result<Done, Stopped> {
        let mut out = Vec::new();
        let mut confirmed = Vec::new();
        loop {
            if let Some(opening) = opening {
                self.open(opening)?;
            }
            let has_ready = self.guarded(|raw| raw.has_ready())?;
            if !has_ready {
                break;
            }
            let mut ready = self.guarded(|raw| raw.ready())?;
            out.extend(ready.take_messages());
            let snapshot = (!ready.snapshot().is_empty()).then(|| ready.snapshot().clone());
            let mut unit = Vec::new();
            if let Some(snapshot) = &snapshot {
                unit.push(Write::Install(snapshot.clone()));
            }
            if !ready.entries().is_empty() {
                unit.push(Write::Append(ready.take_entries()));
            }
            if let Some(hard) = ready.hs() {
                unit.push(Write::Hard(*hard));
            }
            self.save(unit)?;
            if let Some(snapshot) = snapshot {
                app.take_whole_copy(&snapshot.data);
                self.applied = snapshot.metadata.as_ref().map_or(0, |meta| meta.index);
            }
            confirmed.extend(
                ready
                    .take_read_states()
                    .into_iter()
                    .map(|state| (state.request_ctx, state.index)),
            );
            self.apply(ready.take_committed_entries(), app);
            out.extend(ready.take_persisted_messages());
            let mut light = self.guarded(|raw| raw.advance_append(ready))?;
            if light.commit_index().is_some() {
                let hard = self.guarded(|raw| raw.raft.hard_state())?;
                self.save(vec![Write::Hard(hard)])?;
            }
            out.extend(light.take_messages());
            self.apply(light.take_committed_entries(), app);
            let applied = self.applied;
            self.guarded(|raw| raw.advance_apply_to(applied))?;
        }
        self.save(Vec::new())?;
        self.compact(app)?;
        for message in &out {
            if message.msg_type == MessageType::MsgSnapshot as i32 {
                let to = message.to;
                self.guarded(|raw| raw.report_snapshot(to, SnapshotStatus::Finish))?;
            }
        }
        Ok(Done {
            messages: out,
            confirmed,
        })
    }

    pub fn unapplied(&self) -> Vec<Entry> {
        let Some(raw) = self.raw.as_ref() else {
            return Vec::new();
        };
        raw.raft
            .raft_log
            .entries(self.applied + 1, None, GetEntriesContext::empty(false))
            .unwrap_or_default()
    }

    pub fn takes_append(&self, from: u64, message: &Message, app: &impl Applies) -> bool {
        let Some(raw) = self.raw.as_ref() else {
            return false;
        };
        self.check(from, message, false, app).is_ok()
            && message.msg_type() == MessageType::MsgAppend
            && message.term >= raw.raft.term
            && !(raw.raft.state == StateRole::Leader && message.term == raw.raft.term)
            && raw
                .raft
                .raft_log
                .match_term(message.index, message.log_term)
    }

    pub fn writes(&self, message: &Message, index: u64) -> bool {
        self.raw.as_ref().is_some_and(|raw| {
            message
                .entries
                .iter()
                .take_while(|entry| entry.index <= index)
                .any(|entry| !raw.raft.raft_log.match_term(entry.index, entry.term))
        })
    }

    pub fn holds_entry(&self, index: u64, term: u64) -> bool {
        self.raw
            .as_ref()
            .is_some_and(|raw| raw.raft.raft_log.match_term(index, term))
    }

    pub fn first_index(&self) -> u64 {
        self.raw
            .as_ref()
            .map_or(0, |raw| raw.raft.raft_log.first_index())
    }

    pub fn matched(&self, id: u64) -> u64 {
        self.raw
            .as_ref()
            .and_then(|raw| raw.raft.prs().get(id))
            .map_or(0, |progress| progress.matched)
    }

    pub fn last_term(&self) -> u64 {
        self.raw
            .as_ref()
            .map_or(0, |raw| raw.raft.raft_log.last_term())
    }

    pub fn confirm_active(&mut self, context: Vec<u8>) -> Result<bool, Stopped> {
        self.guarded(|raw| {
            let before = raw.raft.pending_read_count() + raw.raft.ready_read_count();
            raw.read_index(context);
            raw.raft.pending_read_count() + raw.raft.ready_read_count() > before
        })
    }

    fn save(&mut self, mut unit: Vec<Write>) -> Result<(), Stopped> {
        unit.splice(0..0, std::mem::take(&mut self.along));
        if unit.is_empty() {
            return Ok(());
        }
        if self.disk.save_whole(unit.clone()).is_err() {
            return Err(self.stop(DISK_FAILED.to_owned()));
        }
        if let Some(raw) = self.raw.as_mut() {
            for write in unit {
                raw.mut_store().0.write(write);
            }
        }
        Ok(())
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
        let term = match raw.store().term(applied) {
            Ok(term) => term,
            Err(error) => return Err(self.stop(error.to_string())),
        };
        let snapshot = Snapshot {
            data: app.whole_copy(),
            metadata: Some(SnapshotMetadata {
                conf_state: saved.metadata().conf_state,
                index: applied,
                term,
            }),
        };
        self.save(vec![Write::Compact(snapshot)])
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::disk::{DiskFailed, PretendDisk};

    type Log = Rc<RefCell<Vec<String>>>;

    #[derive(Debug)]
    struct Recording {
        disk: PretendDisk,
        log: Log,
    }

    impl Disk for Recording {
        fn load(&self) -> Saved {
            self.disk.load()
        }

        fn save_whole(&mut self, unit: Vec<Write>) -> Result<(), DiskFailed> {
            let what: Vec<String> = unit
                .iter()
                .map(|write| match write {
                    Write::Install(_) => "install".to_owned(),
                    Write::Compact(_) => "compact".to_owned(),
                    Write::Append(entries) => format!(
                        "append {:?}",
                        entries.iter().map(|entry| entry.index).collect::<Vec<_>>()
                    ),
                    Write::Hard(hard) => format!("hard {}", hard.commit),
                    other => format!("{other:?}"),
                })
                .collect();
            self.log
                .borrow_mut()
                .push(format!("save {}", what.join(", ")));
            self.disk.save_whole(unit)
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
            self.log.borrow_mut().push("take a whole copy".to_owned());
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
            Pair::with(count, seed, timing())
        }

        fn with(count: u64, seed: u64, timing: Timing) -> Pair {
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
                    let raft = Raft::start(*me, &voters, disk, timing.clone(), seed, &mut book)
                        .expect("starts");
                    (raft, book)
                })
                .collect();
            Pair { members, log }
        }

        fn ready(&mut self, member: usize) -> Vec<Message> {
            let (raft, book) = &mut self.members[member];
            raft.ready(book, None).expect("runs").messages
        }

        fn deliver(&mut self, messages: Vec<Message>) -> Vec<Message> {
            let mut out = Vec::new();
            for message in messages {
                let to = message.to as usize - 1;
                let (raft, book) = &mut self.members[to];
                raft.receive(message.from, &encode(&message), true, book)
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
                if self.members[0].0.is_active() {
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
    fn a_ready_saves_its_writes_as_one_unit_before_it_applies_or_answers() {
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
            ["save append [3], hard 2", "apply 2"],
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
            ["save append [2]", "save hard 2", "apply 2"],
            "one librarian commits its own entry once it is on disk"
        );
    }

    #[test]
    fn a_whole_copy_is_taken_only_once_it_is_saved() {
        let short = Timing {
            compact_after: 2,
            ..timing()
        };
        let mut pair = Pair::with(2, 6, short);
        pair.elect_first();
        for data in [b"a", b"b", b"c", b"d"] {
            let messages = pair.propose(data);
            pair.settle(messages);
        }
        let active = &pair.members[0].0;
        let snapshot = active.raw.as_ref().expect("running").store().snapshot(1, 2);
        let mut whole = Message::default();
        whole.set_msg_type(MessageType::MsgSnapshot);
        whole.from = 1;
        whole.to = 2;
        whole.term = active.term();
        whole.snapshot = Some(snapshot.expect("a whole copy"));
        let mut fresh = Pair::new(2, 6);
        let (raft, book) = &mut fresh.members[1];
        raft.disk.disk.fail_after(0);
        raft.receive(1, &encode(&whole), true, book)
            .expect("accepted");
        fresh.log.borrow_mut().clear();
        assert!(raft.ready(book, None).is_err());
        assert!(
            !fresh
                .log
                .borrow()
                .iter()
                .any(|line| line == "take a whole copy"),
            "{:?}",
            fresh.log.borrow()
        );
    }

    #[test]
    fn a_failed_save_stops_the_librarian_before_any_message_that_needs_it_goes_out() {
        let mut pair = Pair::new(2, 3);
        pair.elect_first();
        let append = pair.propose(b"entry");
        pair.members[1].0.disk.disk.fail_after(0);
        let message = &append[0];
        let (raft, book) = &mut pair.members[1];
        raft.receive(message.from, &encode(message), true, book)
            .expect("accepted");
        assert!(raft.ready(book, None).is_err());
        assert!(raft.stopped().is_some());
        assert!(raft.tick().is_err());
    }

    #[test]
    fn a_standby_that_crashes_while_saving_a_new_term_with_its_entries_starts_again() {
        let mut pair = Pair::new(3, 21);
        let mut messages = Vec::new();
        for _ in 0..100 {
            pair.members[0].0.tick().expect("ticks");
            messages = pair.ready(0);
            if !messages.is_empty() {
                break;
            }
        }
        let mut to_third = Vec::new();
        while !messages.is_empty() {
            let (third, others): (Vec<Message>, Vec<Message>) =
                messages.into_iter().partition(|m| m.to == 3);
            to_third.extend(
                third.into_iter().filter(|m| {
                    m.msg_type == MessageType::MsgAppend as i32 && !m.entries.is_empty()
                }),
            );
            messages = pair.deliver(others);
        }
        assert!(pair.members[0].0.is_active());
        assert!(!to_third.is_empty());
        let (third, book) = &mut pair.members[2];
        assert_eq!(third.term(), 0);
        third.disk.disk.fail_after(0);
        third
            .receive(1, &encode(&to_third[0]), false, book)
            .expect("accepted");
        assert!(third.ready(book, None).is_err());
        for keep in [false, true] {
            let mut disk = third.disk.disk.clone();
            disk.crash(keep);
            let mut book = Book {
                entries: Vec::new(),
                log: Rc::default(),
            };
            let recording = Recording {
                disk,
                log: Rc::default(),
            };
            let started = Raft::start(3, &[1, 2, 3], recording, timing(), 21, &mut book);
            assert!(started.is_ok(), "kept the unit in doubt: {keep}");
        }
    }

    #[test]
    fn a_disk_whose_term_is_older_than_its_last_entry_is_refused() {
        let mut disk = PretendDisk::new();
        let entry = |index: u64, term: u64| Entry {
            index,
            term,
            ..Entry::default()
        };
        disk.save_whole(vec![
            Write::Install(Snapshot {
                data: Vec::new(),
                metadata: Some(SnapshotMetadata {
                    conf_state: Some(ConfState {
                        voters: vec![1, 2],
                        ..ConfState::default()
                    }),
                    ..SnapshotMetadata::default()
                }),
            }),
            Write::Append(vec![entry(1, 1), entry(2, 3)]),
            Write::Hard(HardStateOf::term(2)),
        ])
        .expect("saves");
        let mut book = Book {
            entries: Vec::new(),
            log: Rc::default(),
        };
        let refused = Raft::start(2, &[1, 2], disk.clone(), timing(), 1, &mut book);
        assert!(refused.is_err());
        disk.save_whole(vec![Write::Hard(HardStateOf::term(3))])
            .expect("saves");
        assert!(Raft::start(2, &[1, 2], disk, timing(), 1, &mut book).is_ok());
    }

    struct HardStateOf;

    impl HardStateOf {
        fn term(term: u64) -> raft::eraftpb::HardState {
            raft::eraftpb::HardState {
                term,
                ..raft::eraftpb::HardState::default()
            }
        }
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
        let (active, active_book) = &pair.members[0];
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
        let whole_of = |index: u64, term: u64, edit: &dyn Fn(&mut ConfState)| {
            let mut conf = ConfState {
                voters: vec![1, 2, 3],
                ..ConfState::default()
            };
            edit(&mut conf);
            let mut message = base(MessageType::MsgSnapshot);
            message.snapshot = Some(Snapshot {
                data: Vec::new(),
                metadata: Some(SnapshotMetadata {
                    conf_state: Some(conf),
                    index,
                    term,
                }),
            });
            message
        };
        let whole = |index: u64, edit: &dyn Fn(&mut ConfState)| whole_of(index, term, edit);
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
        cases.push((
            "a whole copy with other members",
            whole(3, &|conf| conf.voters = vec![1, 2, 9]),
            Refused::WholeCopy,
        ));
        cases.push((
            "a whole copy that leaves by itself",
            whole(3, &|conf| conf.auto_leave = true),
            Refused::WholeCopy,
        ));
        cases.push((
            "a whole copy of nothing",
            whole(0, &|_| {}),
            Refused::WholeCopy,
        ));
        cases.push((
            "a whole copy of no term",
            whole_of(3, 0, &|_| {}),
            Refused::WholeCopy,
        ));
        let mut overwrites = whole_of(2, term + 1, &|_| {});
        overwrites.term = term + 1;
        cases.push((
            "a whole copy at what is committed here, of another term",
            overwrites,
            Refused::WholeCopy,
        ));
        let mut past = base(MessageType::MsgAppend);
        past.index = 5;
        past.entries = vec![entry(6, b"x", EntryType::EntryNormal)];
        cases.push((
            "entries after an index past the end, of no term",
            past,
            Refused::Numbers,
        ));
        let mut no_term = base(MessageType::MsgAppend);
        no_term.entries = vec![Entry {
            term: 0,
            ..entry(1, b"x", EntryType::EntryNormal)
        }];
        cases.push(("an entry of no term", no_term, Refused::Entries));
        cases.push((
            "a whole copy missing",
            base(MessageType::MsgSnapshot),
            Refused::WholeCopy,
        ));
        let mut timeout = base(MessageType::MsgTimeoutNow);
        timeout.from = 3;
        cases.push(("a call to vote from a standby", timeout, Refused::Stranger));
        let mut take_over = base(MessageType::MsgRequestVote);
        take_over.from = 3;
        take_over.term = term + 1;
        take_over.context = CAMPAIGN_TRANSFER.to_vec();
        cases.push((
            "a vote that ignores the active librarian, unmarked",
            take_over,
            Refused::TakeOver,
        ));
        for (what, message, refused) in cases {
            assert_eq!(
                raft.check(message.from, &message, false, book),
                Err(refused),
                "{what}"
            );
        }
        let mut sound = base(MessageType::MsgHeartbeat);
        sound.commit = raft.last_index();
        assert_eq!(raft.check(1, &sound, false, book), Ok(()));
        let mut ahead = base(MessageType::MsgAppend);
        ahead.index = raft.last_index() + 3;
        ahead.log_term = term;
        assert_eq!(
            raft.check(1, &ahead, false, book),
            Ok(()),
            "an append past the end of a term is refused by Raft itself, which says where this log ends"
        );

        let answer = |index: u64| {
            let mut message = Message::default();
            message.set_msg_type(MessageType::MsgAppendResponse);
            message.from = 2;
            message.to = 1;
            message.term = term;
            message.index = index;
            message
        };
        assert_eq!(
            active.check(2, &answer(active.last_index() + 5), false, active_book),
            Err(Refused::Numbers),
            "an answer holding entries the active librarian never wrote"
        );
        assert_eq!(
            active.check(2, &answer(active.last_index()), false, active_book),
            Ok(())
        );
        let mut asks_ahead = answer(1);
        asks_ahead.reject = true;
        asks_ahead.request_snapshot = active.last_index() + 1;
        assert_eq!(
            active.check(2, &asks_ahead, false, active_book),
            Err(Refused::Numbers),
            "a whole copy asked for past the end"
        );
    }

    #[test]
    fn a_vote_request_with_a_priority_never_reaches_a_fresh_librarian() {
        let mut pair = Pair::new(3, 1);
        let (raft, book) = &mut pair.members[1];
        assert_eq!(raft.term(), 0);
        for (priority, deprecated) in [(-1, 0), (0, 1)] {
            let mut ask = Message::default();
            ask.set_msg_type(MessageType::MsgRequestPreVote);
            ask.from = 1;
            ask.to = 2;
            ask.term = 1;
            ask.priority = priority;
            ask.deprecated_priority = deprecated;
            assert_eq!(
                raft.receive(1, &encode(&ask), false, book),
                Err(Refused::Numbers)
            );
        }
        let mut ask = Message::default();
        ask.set_msg_type(MessageType::MsgRequestPreVote);
        ask.from = 1;
        ask.to = 2;
        ask.term = 1;
        assert_eq!(
            raft.receive(1, &encode(&ask), false, book),
            Ok(MessageType::MsgRequestPreVote)
        );
        assert!(raft.ready(book, None).is_ok(), "the librarian still runs");
    }

    #[test]
    fn a_panic_in_raft_stops_only_that_librarian() {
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
        other
            .ready(other_book, None)
            .expect("the third keeps going");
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

    #[test]
    fn members_given_one_seed_still_vote_one_in() {
        let mut pair = Pair::new(3, 9);
        for _ in 0..400 {
            let mut messages = Vec::new();
            for member in 0..3 {
                pair.members[member].0.tick().expect("ticks");
                messages.extend(pair.ready(member));
            }
            pair.settle(messages);
            if pair.members.iter().any(|(raft, _)| raft.is_active()) {
                return;
            }
        }
        panic!("three members that time out together never vote one in");
    }
}
