use std::collections::BTreeMap;
use std::io;

use super::{CHANGES, Files, Folder};

pub type PretendDisk = Folder<PretendFiles>;

#[derive(Clone, Debug, Default)]
pub struct PretendFiles {
    published: bool,
    files: BTreeMap<&'static str, Vec<u8>>,
    writing: Option<(&'static str, Vec<u8>)>,
    replacements: BTreeMap<&'static str, &'static str>,
    fails_after: Option<u64>,
    breaks_next: bool,
    #[cfg(test)]
    lose_power_after_changes_replaced: bool,
}

impl Default for PretendDisk {
    fn default() -> Self {
        Self::start(PretendFiles::default()).expect("a new pretend folder")
    }
}

impl PretendDisk {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fail_after(&mut self, units: u64) {
        self.files.fails_after = Some(units);
    }

    pub fn break_next_save(&mut self) {
        self.files.breaks_next = true;
    }

    pub fn crash(&mut self, keep_in_doubt: bool) {
        self.crash_after(if keep_in_doubt { usize::MAX } else { 0 });
    }

    pub(crate) fn unsynced(&self) -> usize {
        self.files
            .writing
            .as_ref()
            .map_or(0, |(_, bytes)| bytes.len())
    }

    pub(crate) fn crash_after(&mut self, bytes: usize) {
        let mut files = std::mem::take(&mut self.files);
        files.crash(bytes);
        *self = Self::start(files).expect("a crash must leave a readable folder");
    }
}

impl PretendFiles {
    fn finish_write(&mut self, keep: usize) {
        if let Some((name, mut bytes)) = self.writing.take() {
            bytes.truncate(keep);
            if name == CHANGES {
                self.files.get_mut(name).unwrap().extend(bytes);
            } else {
                self.files.insert(name, bytes);
            }
        }
    }

    fn crash(&mut self, bytes: usize) {
        self.finish_write(bytes);
        self.replacements.clear();
        self.fails_after = None;
        self.breaks_next = false;
        if !self.published {
            self.files.clear();
        }
    }
}

impl Files for PretendFiles {
    fn prepare(&mut self) -> io::Result<bool> {
        Ok(!self.published)
    }

    fn publish(&mut self) -> io::Result<()> {
        self.published = true;
        Ok(())
    }

    fn remove(&mut self, name: &'static str) -> io::Result<()> {
        self.files.remove(name);
        Ok(())
    }

    fn read(&self, name: &'static str) -> io::Result<Vec<u8>> {
        Ok(self.files.get(name).ok_or(io::ErrorKind::NotFound)?.clone())
    }

    fn write(&mut self, name: &'static str, bytes: &[u8]) -> io::Result<()> {
        if (name == CHANGES) != self.files.contains_key(name) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.writing = Some((name, bytes.to_vec()));
        Ok(())
    }

    fn sync_file(&mut self) -> io::Result<()> {
        assert!(!self.breaks_next, "the disk broke");
        if let Some(left) = self.fails_after.take() {
            self.fails_after = Some(left.checked_sub(1).ok_or(io::ErrorKind::Other)?);
        }
        self.finish_write(usize::MAX);
        Ok(())
    }

    fn replace(&mut self, from: &'static str, to: &'static str) -> io::Result<()> {
        self.replacements.insert(to, from);
        Ok(())
    }

    fn sync_folder(&mut self) -> io::Result<()> {
        #[cfg(test)]
        if self.lose_power_after_changes_replaced
            && let Some(from) = self.replacements.remove(CHANGES)
        {
            let bytes = self.files.remove(from).unwrap();
            self.files.insert(CHANGES, bytes);
            self.lose_power_after_changes_replaced = false;
            return Err(io::ErrorKind::Other.into());
        }
        for (to, from) in std::mem::take(&mut self.replacements) {
            let bytes = self.files.remove(from).ok_or(io::ErrorKind::NotFound)?;
            self.files.insert(to, bytes);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::{Disk, DiskFailed, Write, record};
    use raft::eraftpb::{HardState, Snapshot};

    fn vote(term: u64) -> Vec<Write> {
        vec![Write::Hard(HardState {
            term,
            vote: term,
            ..HardState::default()
        })]
    }

    #[test]
    fn every_cut_leaves_the_last_confirmed_vote_and_room_for_another() {
        let mut disk = PretendDisk::new();
        disk.save_whole(vote(1)).unwrap();
        disk.fail_after(0);
        assert_eq!(disk.save_whole(vote(2)), Err(DiskFailed));
        for cut in 0..disk.unsynced() {
            let mut restarted = disk.clone();
            restarted.crash_after(cut);
            assert_eq!(restarted.load().hard.vote, 1, "cut at byte {cut}");
            restarted.save_whole(vote(3)).unwrap();
            restarted.crash(false);
            assert_eq!(restarted.load().hard.vote, 3, "cut at byte {cut}");
        }
    }

    #[test]
    fn bytes_inside_a_torn_snapshot_are_not_a_later_unit() {
        let mut disk = PretendDisk::new();
        let snapshot = Snapshot {
            data: record::encode(3, vote(3)).unwrap(),
            ..Snapshot::default()
        };
        disk.save_whole(vote(1)).unwrap();
        disk.fail_after(0);
        assert_eq!(
            disk.save_whole(vec![Write::Install(snapshot.clone())]),
            Err(DiskFailed)
        );
        let mut whole = disk.clone();
        whole.crash(true);
        assert_eq!(whole.load().snapshot, snapshot);
        disk.crash_after(disk.unsynced() - 1);
        assert_eq!(disk.load().hard.vote, 1);
    }

    #[test]
    fn losing_power_as_changes_is_replaced_cannot_lose_the_vote() {
        let mut disk = PretendDisk::new();
        disk.save_whole(vote(4)).unwrap();
        disk.files.lose_power_after_changes_replaced = true;
        assert_eq!(disk.rewrite(), Err(DiskFailed));
        disk.crash(false);
        assert_eq!(disk.load().hard.vote, 4);
    }

    #[test]
    fn old_changes_cannot_undo_a_vote_already_in_state() {
        let mut disk = PretendDisk::new();
        disk.save_whole(vote(1)).unwrap();
        disk.save_whole(vote(2)).unwrap();
        disk.fail_after(1);
        assert_eq!(disk.rewrite(), Err(DiskFailed));
        *disk
            .files
            .files
            .get_mut(CHANGES)
            .unwrap()
            .last_mut()
            .unwrap() ^= 1;
        disk.crash(false);
        assert_eq!(disk.load().hard.vote, 2);
    }

    #[test]
    fn only_the_last_unit_may_be_damaged_and_no_number_may_be_missing() {
        let mut disk = PretendDisk::new();
        disk.save_whole(vote(1)).unwrap();
        let mut next = record::encode(2, vote(2)).unwrap();
        *next.last_mut().unwrap() ^= 1;
        let later = record::encode(3, vote(3)).unwrap();
        for middle in [&[][..], &next[..5], &next] {
            let mut files = disk.files.clone();
            let changes = files.files.get_mut(CHANGES).unwrap();
            changes.extend(middle);
            changes.extend(&later);
            assert!(PretendDisk::start(files).is_err());
        }
        disk.files.files.get_mut(CHANGES).unwrap().extend(next);
        disk.crash(false);
        assert_eq!(disk.load().hard.vote, 1);
    }

    #[test]
    fn rewriting_waits_until_changes_is_larger_than_both_limits() {
        let mut disk = PretendDisk::new();
        let install = |size| {
            vec![Write::Install(Snapshot {
                data: vec![1; size],
                ..Snapshot::default()
            })]
        };
        disk.save_whole(install(9 << 20)).unwrap();
        assert!(!disk.files.files[CHANGES].is_empty());
        disk.save_whole(install(18 << 20)).unwrap();
        assert!(disk.files.files[CHANGES].is_empty());
        disk.save_whole(install(17 << 20)).unwrap();
        assert!(!disk.files.files[CHANGES].is_empty());
        disk.crash(false);
        assert_eq!(disk.saved.snapshot.data.len(), 17 << 20);
    }
}
