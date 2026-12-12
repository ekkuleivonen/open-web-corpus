use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::{CHANGES, DiskFailed, Files, Folder};

#[derive(Debug)]
pub struct RealFiles {
    path: PathBuf,
    destination: PathBuf,
    writing: Option<File>,
}

impl Folder<RealFiles> {
    pub fn open(path: &Path) -> Result<Self, DiskFailed> {
        Self::start(RealFiles {
            path: path.to_owned(),
            destination: path.to_owned(),
            writing: None,
        })
    }
}

impl Files for RealFiles {
    fn prepare(&mut self) -> io::Result<bool> {
        if self.path.try_exists()? {
            return Ok(false);
        }
        let mut name = OsString::from(".making-");
        name.push(self.path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        self.path.set_file_name(name);
        match fs::create_dir(&self.path) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                self.remove(super::STATE)?;
                self.remove(CHANGES)?;
            }
            Err(error) => return Err(error),
        }
        Ok(true)
    }

    fn publish(&mut self) -> io::Result<()> {
        if self.path != self.destination {
            fs::rename(&self.path, &self.destination)?;
            self.path.clone_from(&self.destination);
        }
        let parent = self
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        File::open(parent)?.sync_all()
    }

    fn remove(&mut self, name: &str) -> io::Result<()> {
        match fs::remove_file(self.path.join(name)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        fs::read(self.path.join(name))
    }

    fn write(&mut self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .append(name == CHANGES)
            .create_new(name != CHANGES)
            .open(self.path.join(name))?;
        file.write_all(bytes)?;
        self.writing = Some(file);
        Ok(())
    }

    fn sync_file(&mut self) -> io::Result<()> {
        self.writing
            .take()
            .ok_or(io::ErrorKind::InvalidInput)?
            .sync_all()
    }

    fn replace(&mut self, from: &str, to: &str) -> io::Result<()> {
        fs::rename(self.path.join(from), self.path.join(to))
    }

    fn sync_folder(&mut self) -> io::Result<()> {
        File::open(&self.path)?.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::{Disk, NEXT_CHANGES, NEXT_STATE, STATE, Write};
    use crate::first_list;
    use raft::eraftpb::HardState;

    #[test]
    fn only_a_new_folder_starts_empty_and_leftovers_do_not_hide_saved_units() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("shelf");
        let making = parent.path().join(".making-shelf");
        fs::create_dir(&making).unwrap();
        fs::write(making.join(STATE), b"unfinished").unwrap();
        let mut disk = Folder::open(&path).unwrap();
        let list = first_list(&[[2; 32]]);
        disk.save_whole(vec![Write::Begin(list.clone())]).unwrap();
        let hard = HardState {
            term: 3,
            vote: 1,
            ..HardState::default()
        };
        disk.save_whole(vec![Write::Hard(hard)]).unwrap();
        drop(disk);
        for name in [NEXT_STATE, NEXT_CHANGES] {
            fs::write(path.join(name), b"unfinished").unwrap();
        }
        let saved = Folder::open(&path).unwrap().load();
        assert_eq!(saved.under, Some(list));
        assert_eq!(saved.hard, hard);
        assert_eq!(fs::read_dir(&path).unwrap().count(), 2);
        fs::remove_file(path.join(CHANGES)).unwrap();
        assert!(Folder::open(&path).is_err());
        fs::write(path.join(CHANGES), []).unwrap();
        let mut state = fs::read(path.join(STATE)).unwrap();
        state[8] ^= 1;
        fs::write(path.join(STATE), state).unwrap();
        assert!(Folder::open(&path).is_err());
    }
}
