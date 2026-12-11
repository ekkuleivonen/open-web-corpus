use std::panic::{AssertUnwindSafe, catch_unwind};

use prost::Message as _;
use raft::eraftpb::{
    ConfState, Entry, EntryType, Message, MessageType, Snapshot, SnapshotMetadata,
};
use raft::{
    Config, GetEntriesContext, RaftState, RawNode, SnapshotStatus, StateRole, Storage,
    StorageError,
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

    fn guarded<T>(
        &mut self,
        work: impl FnOnce(&mut RawNode<Memory>) -> T,
    ) -> Result<T, Stopped> {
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
