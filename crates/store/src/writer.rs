use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::DateTime;

use crate::CaptureRecord;
use crate::archive::Metadata;
use crate::disk::{make_dirs, sync_dir};
use crate::store::corrupt;

pub struct ArchivePolicy {
    pub max_age: Duration,
    pub resources: Box<dyn Fn() -> (Option<u64>, Option<u64>) + Send>,
    pub now: Box<dyn Fn() -> SystemTime + Send>,
}

impl Default for ArchivePolicy {
    fn default() -> Self {
        Self {
            max_age: Duration::from_secs(900),
            resources: Box::new(|| (None, None)),
            now: Box::new(SystemTime::now),
        }
    }
}

fn target((upload, disk): (Option<u64>, Option<u64>)) -> u64 {
    upload
        .map_or(64 << 20, |speed| speed.saturating_mul(60))
        .clamp(1 << 20, 256 << 20)
        .min(disk.map_or(u64::MAX, |bytes| bytes / 16))
        .max(1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Location {
    pub id: u64,
    pub start: u64,
    pub end: u64,
}

impl Location {
    pub const SIZE: u64 = 24;

    pub fn write(&self, out: &mut File) -> io::Result<()> {
        for n in [self.id, self.start, self.end] {
            out.write_all(&n.to_le_bytes())?;
        }
        Ok(())
    }

    pub fn read(input: &mut impl Read) -> io::Result<Self> {
        let mut next = || {
            let mut bytes = [0; 8];
            input.read_exact(&mut bytes)?;
            Ok::<_, io::Error>(u64::from_le_bytes(bytes))
        };
        let position = Self {
            id: next()?,
            start: next()?,
            end: next()?,
        };
        if position.start >= position.end || position.id > i64::MAX as u64 {
            return Err(corrupt("invalid WARC offset".into()));
        }
        Ok(position)
    }
}

fn opened(root: &Path, id: u64) -> PathBuf {
    root.join("archive").join(format!("open-{id}.warc.gz"))
}

fn manifest(root: &Path, id: u64) -> PathBuf {
    root.join("locations").join(id.to_string())
}

fn sealed(root: &Path, id: u64, hash: blake3::Hash) -> PathBuf {
    let day = DateTime::from_timestamp_nanos(id as i64).date_naive();
    root.join("archive")
        .join(day.to_string())
        .join(format!("{hash}.warc.gz"))
}

pub(crate) fn resolve(root: &Path, id: u64) -> io::Result<(PathBuf, File)> {
    let open = opened(root, id);
    match File::open(&open) {
        Ok(file) => Ok((open, file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let bytes: [u8; 32] = fs::read(manifest(root, id))?
                .try_into()
                .map_err(|_| corrupt("invalid WARC location".into()))?;
            let path = sealed(root, id, bytes.into());
            let file = File::open(&path)?;
            Ok((path, file))
        }
        Err(error) => Err(error),
    }
}

pub(crate) struct Writer {
    pub file: File,
    pub id: u64,
    pub length: u64,
    target: u64,
    pub deadline: SystemTime,
    hash: blake3::Hasher,
}

impl Writer {
    fn new(file: File, id: u64, target: u64, policy: &ArchivePolicy) -> Self {
        let start = Duration::from_nanos(id);
        let midnight = Duration::from_secs((start.as_secs() / 86400 + 1) * 86400);
        Self {
            file,
            id,
            target,
            length: 0,
            deadline: UNIX_EPOCH + start.saturating_add(policy.max_age).min(midnight),
            hash: blake3::Hasher::new(),
        }
    }

    pub fn start(root: &Path, policy: &ArchivePolicy) -> io::Result<Self> {
        let dir = root.join("archive");
        make_dirs(&dir)?;
        make_dirs(&root.join("locations"))?;
        let mut id = (policy.now)()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos() as u64;
        while manifest(root, id).try_exists()? {
            id += 1;
        }
        let bytes = target((policy.resources)());
        let target = dir.join("target");
        let mut setting = File::create(target)?;
        setting.write_all(&bytes.to_le_bytes())?;
        setting.sync_all()?;
        let file = File::create_new(opened(root, id))?;
        sync_dir(&dir)?;
        Ok(Self::new(file, id, bytes, policy))
    }

    pub fn recover(root: &Path, policy: &ArchivePolicy) -> io::Result<Option<Self>> {
        let dir = root.join("archive");
        let mut writer = None;
        if dir.try_exists()? {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if !name.starts_with("open-") {
                    continue;
                }
                let id = name
                    .strip_prefix("open-")
                    .and_then(|s| s.strip_suffix(".warc.gz"))
                    .and_then(|s| s.parse::<u64>().ok())
                    .filter(|n| *n <= i64::MAX as u64 && opened(root, *n) == entry.path())
                    .ok_or_else(|| corrupt("invalid open WARC name".into()))?;
                if writer.is_some() {
                    return Err(corrupt("multiple open WARC files".into()));
                }
                let file = OpenOptions::new()
                    .append(true)
                    .read(true)
                    .open(entry.path())?;
                let target = fs::read(dir.join("target"))?
                    .try_into()
                    .map(u64::from_le_bytes)
                    .map_err(|_| corrupt("invalid WARC target".into()))?;
                writer = Some(Self::new(file, id, target, policy));
            }
        }
        Ok(writer)
    }

    pub fn resume(&mut self) -> io::Result<()> {
        if self.file.metadata()?.len() < self.length {
            return Err(corrupt("truncated WARC".into()));
        }
        self.hash.update_reader((&self.file).take(self.length))?;
        if self.file.metadata()?.len() > self.length {
            self.file.set_len(self.length)?;
            self.file.sync_all()?;
        }
        Ok(())
    }

    pub fn append(
        &mut self,
        meta: &mut Metadata,
        record: &CaptureRecord,
        body: Option<&[u8]>,
    ) -> io::Result<Location> {
        let start = self.length;
        meta.write(&mut self.file, &mut self.hash, record, body)?;
        self.file.sync_data()?;
        self.length = self.file.stream_position()?;
        Ok(Location {
            id: self.id,
            start,
            end: self.length,
        })
    }

    pub fn due(&self, now: SystemTime) -> bool {
        self.length != 0 && (self.length >= self.target || now >= self.deadline)
    }

    pub fn seal(&self, root: &Path) -> io::Result<PathBuf> {
        let hash = self.hash.finalize();
        let path = sealed(root, self.id, hash);
        let day = path.parent().unwrap();
        make_dirs(day)?;
        let location = manifest(root, self.id);
        let mut map = File::create(&location)?;
        map.write_all(hash.as_bytes())?;
        map.sync_all()?;
        sync_dir(location.parent().unwrap())?;
        fs::rename(opened(root, self.id), &path)?;
        sync_dir(day)?;
        sync_dir(&root.join("archive"))?;
        Ok(path)
    }
}

#[cfg(test)]
#[test]
fn target_uses_one_minute_of_upload_with_disk_and_rate_bounds() {
    assert_eq!(target((None, None)), 64 << 20);
    assert_eq!(target((Some(2 << 20), None)), 120 << 20);
    assert_eq!(target((Some(1), None)), 1 << 20);
    assert_eq!(target((Some(u64::MAX), None)), 256 << 20);
    assert_eq!(target((None, Some(64 << 20))), 4 << 20);
    assert_eq!(target((Some(u64::MAX), Some(0))), 1);
}
