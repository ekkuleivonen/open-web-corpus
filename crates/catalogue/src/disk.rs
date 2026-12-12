mod codec;
mod real;
mod record;

pub use real::RealFiles;
use record::Record;
use std::io;

use minicbor::{Decode, Encode};
use raft::eraftpb::{Entry, HardState, Snapshot, SnapshotMetadata};

use crate::types::{FixedList, HeldCopy, ListName};

#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
pub struct Saved {
    #[n(0)]
    #[cbor(with = "codec")]
    pub hard: HardState,
    #[n(1)]
    #[cbor(with = "codec")]
    pub snapshot: Snapshot,
    #[n(2)]
    #[cbor(with = "codec::entries")]
    pub entries: Vec<Entry>,
    #[n(3)]
    pub acts_from: Option<ListName>,
    #[n(4)]
    pub under: Option<FixedList>,
    #[n(5)]
    pub copy: Option<HeldCopy>,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub enum Write {
    #[n(0)]
    Install(
        #[n(0)]
        #[cbor(with = "codec")]
        Snapshot,
    ),
    #[n(1)]
    Compact(
        #[n(0)]
        #[cbor(with = "codec")]
        Snapshot,
    ),
    #[n(2)]
    Append(
        #[n(0)]
        #[cbor(with = "codec::entries")]
        Vec<Entry>,
    ),
    #[n(3)]
    Hard(
        #[n(0)]
        #[cbor(with = "codec")]
        HardState,
    ),
    #[n(4)]
    ActsFrom(#[n(0)] ListName),
    #[n(5)]
    Begin(#[n(0)] FixedList),
    #[n(6)]
    End,
    #[n(7)]
    Copy(#[n(0)] Option<HeldCopy>),
}

impl Saved {
    pub fn metadata(&self) -> SnapshotMetadata {
        self.snapshot.metadata.clone().unwrap_or_default()
    }

    pub fn is_empty(&self) -> bool {
        self.snapshot.metadata.is_none()
    }

    pub fn first_index(&self) -> u64 {
        self.metadata().index + 1
    }

    pub fn last_index(&self) -> u64 {
        self.metadata().index + self.entries.len() as u64
    }

    pub fn write(&mut self, write: Write) {
        match write {
            Write::Install(snapshot) => {
                self.snapshot = snapshot;
                self.entries.clear();
            }
            Write::Compact(snapshot) => {
                let index = snapshot.metadata.as_ref().map_or(0, |meta| meta.index);
                let first = self.first_index();
                let gone = index
                    .saturating_sub(first - 1)
                    .min(self.entries.len() as u64);
                self.entries.drain(..gone as usize);
                self.snapshot = snapshot;
            }
            Write::Append(entries) => {
                let first = self.first_index();
                let fresh: Vec<Entry> = entries
                    .into_iter()
                    .filter(|entry| entry.index >= first)
                    .collect();
                let Some(start) = fresh.first().map(|entry| entry.index) else {
                    return;
                };
                let keep = (start - first).min(self.entries.len() as u64);
                self.entries.truncate(keep as usize);
                if self.last_index() + 1 == start {
                    self.entries.extend(fresh);
                }
            }
            Write::Hard(hard) => self.hard = hard,
            Write::ActsFrom(name) => self.acts_from = self.acts_from.max(Some(name)),
            Write::Begin(list) => {
                self.forget_raft();
                self.acts_from = self.acts_from.max(Some(list.name));
                self.under = Some(list);
            }
            Write::End => {
                self.forget_raft();
                self.under = None;
            }
            Write::Copy(copy) => self.copy = copy,
        }
    }

    fn forget_raft(&mut self) {
        self.hard = HardState::default();
        self.snapshot = Snapshot::default();
        self.entries.clear();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskFailed;

impl Saved {
    pub fn last_term(&self) -> u64 {
        self.entries
            .last()
            .map_or(self.metadata().term, |entry| entry.term)
    }

    pub fn holds_together(&self) -> bool {
        self.hard.term >= self.last_term()
    }
}

pub trait Disk {
    fn load(&self) -> Saved;
    fn save_whole(&mut self, unit: Vec<Write>) -> Result<(), DiskFailed>;
}

const STATE: &str = "state";
const CHANGES: &str = "changes";
const NEXT_STATE: &str = "state.new";
const NEXT_CHANGES: &str = "changes.new";

pub trait Files {
    fn prepare(&mut self) -> io::Result<bool>;
    fn publish(&mut self) -> io::Result<()>;
    fn remove(&mut self, name: &'static str) -> io::Result<()>;
    fn read(&self, name: &'static str) -> io::Result<Vec<u8>>;
    fn write(&mut self, name: &'static str, bytes: &[u8]) -> io::Result<()>;
    fn sync_file(&mut self) -> io::Result<()>;
    fn replace(&mut self, from: &'static str, to: &'static str) -> io::Result<()>;
    fn sync_folder(&mut self) -> io::Result<()>;
}

impl From<io::Error> for DiskFailed {
    fn from(_: io::Error) -> Self {
        DiskFailed
    }
}

#[derive(Clone, Debug)]
pub struct Folder<F> {
    files: F,
    saved: Saved,
    number: u64,
    state_size: usize,
    changes_size: usize,
    failed: bool,
}

impl<F: Files> Folder<F> {
    fn start(mut files: F) -> Result<Self, DiskFailed> {
        let new = files.prepare()?;
        files.remove(NEXT_STATE)?;
        files.remove(NEXT_CHANGES)?;
        let mut disk = Self {
            files,
            saved: Saved::default(),
            number: 0,
            state_size: 0,
            changes_size: 0,
            failed: false,
        };
        if !new {
            disk.read()?;
        }
        disk.rewrite()?;
        disk.files.publish()?;
        Ok(disk)
    }

    fn read(&mut self) -> Result<(), DiskFailed> {
        let bytes = self.files.read(STATE)?;
        let state = Record::state(&bytes)?;
        self.saved = state.decode()?;
        self.number = state.number;
        drop(bytes);
        let changes = self.files.read(CHANGES)?;
        let mut rest = changes.as_slice();
        let mut previous = None;
        while let Some(record) = Record::next(rest)? {
            if record.number == 0 || previous.is_some_and(|n| record.number - 1 != n) {
                return Err(DiskFailed);
            }
            previous = Some(record.number);
            rest = record.rest;
            if record.number <= self.number {
                continue;
            }
            if record.number - 1 != self.number {
                return Err(DiskFailed);
            }
            self.apply(record.number, record.decode()?);
        }
        Ok(())
    }

    fn apply(&mut self, number: u64, unit: Vec<Write>) {
        for write in unit {
            self.saved.write(write);
        }
        self.number = number;
    }

    fn rewrite(&mut self) -> Result<(), DiskFailed> {
        let state = record::encode(self.number, &self.saved)?;
        self.replace(NEXT_STATE, STATE, &state)?;
        self.replace(NEXT_CHANGES, CHANGES, &[])?;
        self.state_size = state.len();
        self.changes_size = 0;
        Ok(())
    }

    fn replace(&mut self, from: &'static str, to: &'static str, bytes: &[u8]) -> io::Result<()> {
        self.files.write(from, bytes)?;
        self.files.sync_file()?;
        self.files.replace(from, to)?;
        self.files.sync_folder()
    }
}

impl<F: Files> Disk for Folder<F> {
    fn load(&self) -> Saved {
        self.saved.clone()
    }

    fn save_whole(&mut self, unit: Vec<Write>) -> Result<(), DiskFailed> {
        if self.failed {
            return Err(DiskFailed);
        }
        self.failed = true;
        let number = self.number.checked_add(1).ok_or(DiskFailed)?;
        let bytes = record::encode(number, &unit)?;
        self.files.write(CHANGES, &bytes)?;
        self.files.sync_file()?;
        self.changes_size += bytes.len();
        self.apply(number, unit);
        if self.changes_size > self.state_size.max(16 << 20) {
            self.rewrite()?;
        }
        self.failed = false;
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub struct PretendDisk {
    durable: Saved,
    in_doubt: Option<Vec<Write>>,
    fails_after: Option<u64>,
    breaks_next: bool,
    pub saves: u64,
}

impl PretendDisk {
    pub fn new() -> PretendDisk {
        PretendDisk::default()
    }

    pub fn fail_after(&mut self, units: u64) {
        self.fails_after = Some(units);
    }

    pub fn break_next_save(&mut self) {
        self.breaks_next = true;
    }

    pub fn crash(&mut self, keep_in_doubt: bool) {
        if let Some(unit) = self.in_doubt.take()
            && keep_in_doubt
        {
            for write in unit {
                self.durable.write(write);
            }
        }
        self.fails_after = None;
        self.breaks_next = false;
    }
}

impl Disk for PretendDisk {
    fn load(&self) -> Saved {
        self.durable.clone()
    }

    fn save_whole(&mut self, unit: Vec<Write>) -> Result<(), DiskFailed> {
        assert!(!self.breaks_next, "the disk broke");
        match self.fails_after {
            Some(0) => {
                if self.in_doubt.is_none() {
                    self.in_doubt = Some(unit);
                }
                return Err(DiskFailed);
            }
            Some(left) => self.fails_after = Some(left - 1),
            None => {}
        }
        self.saves += 1;
        for write in unit {
            self.durable.write(write);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(index: u64, term: u64) -> Entry {
        Entry {
            index,
            term,
            ..Entry::default()
        }
    }

    fn started() -> Saved {
        let mut saved = Saved::default();
        saved.write(Write::Install(Snapshot {
            data: Vec::new(),
            metadata: Some(SnapshotMetadata::default()),
        }));
        saved
    }

    #[test]
    fn entries_written_again_from_an_index_replace_everything_after_it() {
        let mut saved = started();
        saved.write(Write::Append(
            (1..=5).map(|index| entry(index, 1)).collect(),
        ));
        saved.write(Write::Append(vec![entry(3, 2), entry(4, 2)]));
        let terms: Vec<(u64, u64)> = saved.entries.iter().map(|e| (e.index, e.term)).collect();
        assert_eq!(terms, [(1, 1), (2, 1), (3, 2), (4, 2)]);
        saved.write(Write::Compact(Snapshot {
            data: Vec::new(),
            metadata: Some(SnapshotMetadata {
                index: 2,
                term: 1,
                ..SnapshotMetadata::default()
            }),
        }));
        assert_eq!((saved.first_index(), saved.last_index()), (3, 4));
        saved.write(Write::Append(vec![entry(2, 3), entry(3, 3)]));
        let terms: Vec<(u64, u64)> = saved.entries.iter().map(|e| (e.index, e.term)).collect();
        assert_eq!(terms, [(3, 3)]);
    }

    #[test]
    fn a_crash_keeps_a_unit_whole_or_not_at_all_and_never_a_later_one() {
        let install = Write::Install(Snapshot {
            data: Vec::new(),
            metadata: Some(SnapshotMetadata::default()),
        });
        let mut disk = PretendDisk::new();
        disk.save_whole(vec![install, Write::Append(vec![entry(1, 1)])])
            .expect("saves");
        disk.fail_after(1);
        disk.save_whole(vec![Write::Append(vec![entry(2, 1)])])
            .expect("saves");
        let raised = HardState {
            term: 2,
            ..HardState::default()
        };
        let unit = vec![Write::Append(vec![entry(3, 2)]), Write::Hard(raised)];
        assert!(disk.save_whole(unit).is_err());
        assert!(
            disk.save_whole(vec![Write::Append(vec![entry(4, 2)])])
                .is_err()
        );
        let mut lost = disk.clone();
        lost.crash(false);
        let saved = lost.load();
        assert_eq!((saved.last_index(), saved.hard.term), (2, 0));
        disk.crash(true);
        let saved = disk.load();
        assert_eq!((saved.last_index(), saved.hard.term), (3, 2));
        assert!(saved.holds_together());
        assert!(disk.save_whole(Vec::new()).is_ok());
    }
}
