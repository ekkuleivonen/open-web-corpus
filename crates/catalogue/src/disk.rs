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
                let gone = index.saturating_sub(first - 1).min(self.entries.len() as u64);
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
    pub flushes: u64,
}

impl PretendDisk {
    pub fn new() -> PretendDisk {
        PretendDisk::default()
    }

    pub fn fail_next_flush(&mut self) {
        self.fail_next_flush = true;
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
