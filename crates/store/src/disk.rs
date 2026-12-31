#[cfg(not(unix))]
use std::fs;
#[cfg(unix)]
use std::fs::{self, File};
use std::io;
use std::path::Path;

#[cfg(unix)]
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
pub fn sync_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
pub(crate) fn file_id(meta: &fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::ino(meta)
}

#[cfg(windows)]
pub(crate) fn file_id(meta: &fs::Metadata) -> u64 {
    std::os::windows::fs::MetadataExt::creation_time(meta)
}

pub fn make_dirs(dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let parent = dir
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    make_dirs(parent)?;
    match fs::create_dir(dir) {
        Ok(()) => sync_dir(parent),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && dir.is_dir() => Ok(()),
        Err(error) => Err(error),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp(u64, i64, i64, u64);

impl Stamp {
    pub fn read(path: &Path) -> io::Result<Self> {
        let meta = path.symlink_metadata()?;
        if !meta.is_file() {
            return Err(io::Error::other("expected a regular file"));
        }
        Ok(Self::of(&meta))
    }

    #[cfg(unix)]
    pub(crate) fn of(meta: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self(meta.ino(), meta.ctime(), meta.ctime_nsec(), meta.len())
    }

    #[cfg(windows)]
    pub(crate) fn of(meta: &fs::Metadata) -> Self {
        use std::os::windows::fs::MetadataExt;
        Self(
            meta.creation_time(),
            meta.last_write_time() as i64,
            0,
            meta.file_size(),
        )
    }

    pub fn size(&self) -> u64 {
        self.3
    }
}
