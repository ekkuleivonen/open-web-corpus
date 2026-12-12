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
