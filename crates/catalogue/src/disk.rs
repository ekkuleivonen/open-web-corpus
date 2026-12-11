use raft::eraftpb::{Entry, HardState, Snapshot, SnapshotMetadata};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saved {
    pub hard: HardState,
    pub snapshot: Snapshot,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Write {
    Install(Snapshot),
    Compact(Snapshot),
    Append(Vec<Entry>),
    Hard(HardState),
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
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskFailed;

pub trait Disk {
    fn load(&self) -> Saved;
    fn write(&mut self, write: Write);
    fn flush(&mut self) -> Result<(), DiskFailed>;
}

#[derive(Clone, Debug, Default)]
pub struct PretendDisk {
    durable: Saved,
    unflushed: Vec<Write>,
    fail_next_flush: bool,
    break_next_flush: bool,
    pub flushes: u64,
}

impl PretendDisk {
    pub fn new() -> PretendDisk {
        PretendDisk::default()
    }

    pub fn fail_next_flush(&mut self) {
        self.fail_next_flush = true;
    }

    pub fn break_next_flush(&mut self) {
        self.break_next_flush = true;
    }

    pub fn unflushed(&self) -> usize {
        self.unflushed.len()
    }

    pub fn crash(&mut self, kept: usize) {
        let kept = kept.min(self.unflushed.len());
        for write in self.unflushed.drain(..).take(kept) {
            self.durable.write(write);
        }
        self.fail_next_flush = false;
        self.break_next_flush = false;
    }
}

impl Disk for PretendDisk {
    fn load(&self) -> Saved {
        self.durable.clone()
    }

    fn write(&mut self, write: Write) {
        self.unflushed.push(write);
    }

    fn flush(&mut self) -> Result<(), DiskFailed> {
        assert!(!self.break_next_flush, "the disk broke");
        if self.fail_next_flush {
            return Err(DiskFailed);
        }
        self.flushes += 1;
        for write in self.unflushed.drain(..) {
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
    fn a_crash_keeps_what_was_flushed_and_at_most_a_first_part_of_the_rest() {
        let mut disk = PretendDisk::new();
        disk.write(Write::Install(Snapshot {
            data: Vec::new(),
            metadata: Some(SnapshotMetadata::default()),
        }));
        disk.write(Write::Append(vec![entry(1, 1)]));
        disk.flush().expect("flushes");
        disk.write(Write::Append(vec![entry(2, 1)]));
        disk.write(Write::Append(vec![entry(3, 1)]));
        disk.fail_next_flush();
        assert!(disk.flush().is_err());
        let mut lost = disk.clone();
        lost.crash(0);
        assert_eq!(lost.load().last_index(), 1);
        disk.crash(1);
        assert_eq!(disk.load().last_index(), 2);
        assert!(disk.flush().is_ok());
    }
}
