use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::DateTime;

use crate::archive::{Bodies, Entry, Metadata, read_entry};
use crate::chunk::Checkpoint;
use crate::disk::{make_dirs, sync_dir};
use crate::store::corrupt;
use crate::{CaptureRecord, Segment};
use minicbor::{Decode, Encode};

pub struct ArchivePolicy {
    pub max_age: Duration,
    pub resources: Box<dyn Fn() -> (Option<u64>, Option<u64>) + Send>,
    pub now: Box<dyn Fn() -> SystemTime + Send>,
}

impl ArchivePolicy {
    pub const MAX_AGE_SECONDS: std::num::NonZeroU32 = std::num::NonZeroU32::new(900).unwrap();
}

impl Default for ArchivePolicy {
    fn default() -> Self {
        Self {
            max_age: Duration::from_secs(Self::MAX_AGE_SECONDS.get().into()),
            resources: Box::new(|| (None, None)),
            now: Box::new(SystemTime::now),
        }
    }
}

impl ArchivePolicy {
    pub(crate) fn can_seal(&self) -> bool {
        (self.resources)().1.is_none_or(|free| free >= 1 << 20)
    }
}

fn target((upload, disk): (Option<u64>, Option<u64>)) -> u64 {
    upload
        .map_or(64 << 20, |speed| speed.saturating_mul(60))
        .min(disk.map_or(u64::MAX, |bytes| bytes / 16))
        .clamp(1 << 20, 256 << 20)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Location {
    pub id: u64,
    pub start: u64,
    pub end: u64,
}

#[derive(Clone, Copy)]
pub(crate) enum Input {
    Original(Location),
    Reference(Location, u64),
    Followed(Location, u64),
    Rows,
}

impl Location {
    pub const ROWS: u64 = u64::MAX;
    const REFERENCE: u64 = u64::MAX - 1;

    const FOLLOWED: u64 = u64::MAX - 2;

    pub fn followed(&self, out: &mut File, sequence: u64) -> io::Result<()> {
        out.write_all(&Self::FOLLOWED.to_le_bytes())?;
        out.write_all(&sequence.to_le_bytes())?;
        self.write(out)
    }

    pub fn reference(&self, out: &mut File, sequence: u64) -> io::Result<()> {
        out.write_all(&Self::REFERENCE.to_le_bytes())?;
        out.write_all(&sequence.to_le_bytes())?;
        self.write(out)
    }

    pub fn write(&self, out: &mut File) -> io::Result<()> {
        for n in [self.id, self.start, self.end] {
            out.write_all(&n.to_le_bytes())?;
        }
        Ok(())
    }

    pub fn read(input: &mut impl Read) -> io::Result<Input> {
        let mut next = || {
            let mut bytes = [0; 8];
            input.read_exact(&mut bytes)?;
            Ok::<_, io::Error>(u64::from_le_bytes(bytes))
        };
        let kind = next()?;
        let (sequence, id) = match kind {
            Self::ROWS => return Ok(Input::Rows),
            Self::REFERENCE | Self::FOLLOWED => (Some(next()?), next()?),
            id => (None, id),
        };
        let position = Self {
            id,
            start: next()?,
            end: next()?,
        };
        if position.start >= position.end || position.id > i64::MAX as u64 {
            return Err(corrupt("invalid WARC offset".into()));
        }
        Ok(match sequence {
            Some(sequence) if kind == Self::FOLLOWED => Input::Followed(position, sequence),
            Some(sequence) => Input::Reference(position, sequence),
            None => Input::Original(position),
        })
    }
}

pub(crate) fn opened(root: &Path, id: u64) -> PathBuf {
    root.join("archive").join(format!("open-{id}.warc.gz"))
}

pub(crate) fn takeover(root: &Path, id: u64) -> PathBuf {
    root.join("locations").join(format!("takeover-{id}"))
}

pub(crate) fn receipts(root: &Path, id: u64) -> PathBuf {
    root.join("locations").join(format!("receipts-{id}"))
}

pub(crate) fn written(root: &Path, id: u64) -> PathBuf {
    root.join("locations").join(format!("written-{id}"))
}

pub(crate) fn manifest(root: &Path, id: u64) -> PathBuf {
    root.join("locations").join(id.to_string())
}

pub(crate) fn sealed(root: &Path, id: u64, hash: blake3::Hash) -> PathBuf {
    let day = DateTime::from_timestamp_nanos(id as i64).date_naive();
    root.join("archive")
        .join(day.to_string())
        .join(format!("{hash}.warc.gz"))
}

pub(crate) fn segment_dir(root: &Path, segment_key: &str) -> PathBuf {
    root.join("locations/pieces")
        .join(blake3::hash(segment_key.as_bytes()).to_hex().as_str())
}

pub(crate) struct SegmentFile {
    pub path: PathBuf,
    pub location: PathBuf,
    pub id: u64,
    pub hash: blake3::Hash,
}

pub(crate) fn segment_files(root: &Path, segment_key: &str) -> io::Result<Vec<SegmentFile>> {
    let dir = segment_dir(root, segment_key);
    let mut files = Vec::new();
    if dir.try_exists()? {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let (id, hash) = name
                .to_str()
                .and_then(|s| s.split_once('-'))
                .and_then(|(id, hash)| {
                    Some((id.parse::<u64>().ok()?, blake3::Hash::from_hex(hash).ok()?))
                })
                .ok_or_else(|| corrupt("invalid segment file location".into()))?;
            files.push(SegmentFile {
                path: sealed(root, id, hash),
                location: entry.path(),
                id,
                hash,
            });
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

pub(crate) fn resolve(
    root: &Path,
    id: u64,
    damage: Option<(&crate::readers::Damage, &str)>,
) -> io::Result<(PathBuf, File)> {
    let failed = |path: &Path, error: io::Error| {
        if !crate::store::damaged_file(&error) {
            return crate::store::at_path(path, error);
        }
        if let Some((damage, site)) = damage {
            damage.record_file(site, path, crate::Stamp::read(path).ok());
        }
        corrupt(format!("{}: {error}", path.display()))
    };
    let open = opened(root, id);
    match File::open(&open) {
        Ok(file) => Ok((open, file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let location = manifest(root, id);
            let bytes: [u8; 32] = fs::read(&location)
                .and_then(|bytes| {
                    bytes
                        .try_into()
                        .map_err(|_| corrupt("invalid WARC location".into()))
                })
                .map_err(|error| failed(&location, error))?;
            let path = sealed(root, id, bytes.into());
            let file = File::open(&path).map_err(|error| failed(&path, error))?;
            Ok((path, file))
        }
        Err(error) => Err(failed(&open, error)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) struct Commit {
    #[n(0)]
    pub id: u64,
    #[n(1)]
    pub end: u64,
    #[cbor(n(2), with = "minicbor::bytes")]
    pub hash: [u8; 32],
}

#[derive(Encode, Decode)]
struct Active {
    #[n(0)]
    id: u64,
    #[n(1)]
    target: u64,
    #[n(2)]
    site: String,
    #[n(3)]
    prefix: String,
    #[n(4)]
    start: u64,
    #[n(5)]
    segment_key: Option<String>,
    #[n(6)]
    saved: Option<Commit>,
    #[n(7)]
    following: Option<bool>,
}

impl Active {
    fn save(&self, root: &Path) -> io::Result<()> {
        let bytes = minicbor::to_vec(self).map_err(io::Error::other)?;
        let dir = root.join("archive");
        let tmp = dir.join("writer.tmp");
        let mut file = File::create(&tmp)?;
        file.write_all(&bytes)?;
        file.write_all(blake3::hash(&bytes).as_bytes())?;
        file.sync_all()?;
        fs::rename(tmp, dir.join(format!("writer-{}", self.id)))?;
        sync_dir(&dir)
    }

    fn load(root: &Path, id: u64) -> io::Result<Self> {
        let path = root.join(format!("archive/writer-{id}"));
        let bytes = if path.try_exists()? {
            fs::read(path)?
        } else {
            fs::read(root.join("archive/writer"))?
        };
        let (bytes, digest) = bytes.split_at(bytes.len().saturating_sub(32));
        if blake3::hash(bytes).as_bytes() == digest
            && let Ok(active) = minicbor::decode::<Self>(bytes)
            && active.id == id
        {
            return Ok(active);
        }
        Err(corrupt(
            "open WARC does not match its writer or site checkpoint".into(),
        ))
    }
}

pub(crate) struct Writer {
    pub id: u64,
    length: u64,
    active: Active,
    pub deadline: SystemTime,
    pub crawls: Vec<u64>,
    pub pending: HashSet<[u8; 32]>,
    hash: blake3::Hasher,
}

impl Writer {
    fn new(active: Active, policy: &ArchivePolicy) -> Self {
        let id = active.id;
        let start = Duration::from_nanos(id);
        let midnight = Duration::from_secs((start.as_secs() / 86400 + 1) * 86400);
        Self {
            id,
            active,
            length: 0,
            crawls: Vec::new(),
            pending: HashSet::new(),
            deadline: UNIX_EPOCH + start.saturating_add(policy.max_age).min(midnight),
            hash: blake3::Hasher::new(),
        }
    }

    pub fn start(
        root: &Path,
        policy: &ArchivePolicy,
        segment: &Segment,
        segment_key: &str,
        following: Option<u64>,
    ) -> io::Result<Self> {
        let dir = root.join("archive");
        make_dirs(&dir)?;
        make_dirs(&root.join("locations"))?;
        let mut id = if let Some(id) = following {
            id
        } else {
            (policy.now)()
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_nanos() as u64
        };
        while manifest(root, id).try_exists()? || opened(root, id).try_exists()? {
            if following.is_some() {
                return Err(corrupt("archive file already exists".into()));
            }
            id += 1;
        }
        let active = Active {
            id,
            target: target((policy.resources)()),
            site: segment.site.clone(),
            prefix: segment.prefix.clone(),
            start: 0,
            segment_key: Some(segment_key.to_owned()),
            saved: None,
            following: following.map(|_| true),
        };
        active.save(root)?;
        File::create_new(opened(root, id))?;
        sync_dir(&dir)?;
        Ok(Self::new(active, policy))
    }

    pub fn save_commit(&mut self, root: &Path) -> io::Result<()> {
        self.active.saved = Some(self.commit());
        self.active.save(root)
    }

    pub fn select(&mut self, root: &Path, segment: &Segment) -> io::Result<()> {
        if self.active.site != segment.site || self.active.prefix != segment.prefix {
            self.active.site.clone_from(&segment.site);
            self.active.prefix.clone_from(&segment.prefix);
            self.active.start = self.length;
            self.active.save(root)?;
        }
        Ok(())
    }

    pub fn commit(&self) -> Commit {
        Commit {
            id: self.id,
            end: self.length,
            hash: *self.hash.finalize().as_bytes(),
        }
    }

    pub fn recover(
        root: &Path,
        policy: &ArchivePolicy,
        commits: &BTreeMap<u64, (Commit, Segment)>,
        paused: &mut BTreeMap<Segment, Option<String>>,
    ) -> io::Result<BTreeMap<u64, Self>> {
        let dir = root.join("archive");
        let mut writers = BTreeMap::new();
        if dir.try_exists()? {
            for entry in fs::read_dir(&dir).map_err(|e| crate::store::at_path(&dir, e))? {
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
                    .ok_or_else(|| {
                        corrupt(format!(
                            "{}: invalid open WARC name",
                            entry.path().display()
                        ))
                    })?;
                let active = match Active::load(root, id) {
                    Ok(active) => active,
                    Err(error) => {
                        let path = dir.join(format!("writer-{id}"));
                        let Some((_, segment)) = commits.get(&id) else {
                            return Err(crate::store::at_path(&path, error));
                        };
                        paused.insert(
                            segment.clone(),
                            Some(format!("{}: {error}", path.display())),
                        );
                        continue;
                    }
                };
                let mut writer = Self::new(active, policy);
                let segment = Segment {
                    site: writer.active.site.clone(),
                    prefix: writer.active.prefix.clone(),
                };
                if paused.keys().any(|s| s.site == segment.site) {
                    continue;
                }
                let latest = commits
                    .get(&id)
                    .map(|(commit, _)| *commit)
                    .into_iter()
                    .chain(writer.active.saved)
                    .max_by_key(|c| c.end);
                let head = root.join("parts").join(segment.dir());
                let result = Checkpoint::read(&head).and_then(|head| {
                    if !entry.file_type()?.is_file() {
                        return Err(corrupt("expected an open WARC file".into()));
                    }
                    head.ok_or_else(|| corrupt("missing site checkpoint".into()))?;
                    writer.resume(root, latest)
                });
                if let Err(error) = result {
                    paused.insert(
                        segment,
                        Some(format!("{}: {error}", entry.path().display())),
                    );
                    continue;
                }
                if writer.length == 0 {
                    fs::remove_file(entry.path())?;
                    writer.remove_state(root)?;
                } else if writer.active.segment_key.is_none()
                    || manifest(root, id).try_exists()?
                    || (writer.due((policy.now)()) && policy.can_seal())
                {
                    if let Err(error) = writer.seal(root, true) {
                        if error.kind() != io::ErrorKind::InvalidData {
                            return Err(error);
                        }
                        paused.insert(segment, Some(error.to_string()));
                    }
                } else {
                    writers.insert(id, writer);
                }
            }
        }
        Ok(writers)
    }

    pub fn segment_key(&self) -> &str {
        self.active.segment_key.as_deref().unwrap()
    }

    fn remove_state(&self, root: &Path) -> io::Result<()> {
        let name = if self.active.segment_key.is_some() {
            format!("writer-{}", self.id)
        } else {
            "writer".to_owned()
        };
        fs::remove_file(root.join("archive").join(name))
    }

    fn resume(&mut self, root: &Path, latest: Option<Commit>) -> io::Result<()> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(opened(root, self.id))?;
        self.length = latest.map_or(0, |c| c.end);
        if self.length < self.active.start || file.metadata()?.len() < self.length {
            return Err(corrupt("truncated WARC".into()));
        }
        self.hash.update_reader((&file).take(self.length))?;
        if latest.is_some_and(|last| last != self.commit()) {
            return Err(corrupt("open WARC does not match its checkpoint".into()));
        }
        if file.metadata()?.len() > self.length {
            file.set_len(self.length)?;
            file.sync_all()?;
        }
        let mut reader = BufReader::new(&file);
        reader.rewind()?;
        while reader.stream_position()? < self.length {
            let offset = reader.stream_position()?;
            match read_entry(&mut reader, None, Bodies::None, self.length)? {
                Entry::Capture(row) => {
                    self.pending.insert(row.capture_id);
                }
                Entry::Crawl => self.crawls.push(offset),
            }
        }
        Ok(())
    }

    pub fn append(
        &mut self,
        root: &Path,
        meta: &mut Metadata,
        record: &CaptureRecord,
        body: Option<&[u8]>,
        followed: Option<&[u8]>,
        file: Option<File>,
    ) -> io::Result<(Location, File)> {
        let mut file = match file {
            Some(file) => file,
            None => OpenOptions::new()
                .append(true)
                .open(opened(root, self.id))?,
        };
        let start = self.length;
        if let Some(bytes) = followed {
            file.write_all(bytes)?;
            self.hash.update(bytes);
        } else {
            meta.write(&mut file, &mut self.hash, record, body)?;
        }
        self.length = file.stream_position()?;
        self.pending.insert(meta.capture_id);
        Ok((
            Location {
                id: self.id,
                start,
                end: self.length,
            },
            file,
        ))
    }

    pub fn hash_after(&self, bytes: &[u8]) -> blake3::Hash {
        self.hash.clone().update(bytes).finalize()
    }

    pub fn following(&self) -> bool {
        self.active.following == Some(true)
    }

    pub fn due(&self, now: SystemTime) -> bool {
        !self.following()
            && self.length != 0
            && (self.length >= self.active.target || now >= self.deadline)
    }

    pub fn seal(&self, root: &Path, recovered: bool) -> io::Result<PathBuf> {
        let open = opened(root, self.id);
        match open.symlink_metadata() {
            Ok(meta) if meta.is_file() => (),
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(crate::store::at_path(&open, error));
            }
            _ => {
                return Err(corrupt(format!(
                    "expected an open WARC at {}",
                    open.display()
                )));
            }
        }
        let hash = self.hash.finalize();
        let path = sealed(root, self.id, hash);
        let day = path.parent().unwrap();
        make_dirs(day)?;
        make_dirs(&root.join("locations"))?;
        let folder = self
            .active
            .segment_key
            .as_ref()
            .map(|key| segment_dir(root, key));
        if let Some(dir) = &folder
            && let Err(error) = make_dirs(dir)
        {
            return Err(match error.kind() {
                io::ErrorKind::AlreadyExists | io::ErrorKind::NotADirectory => {
                    corrupt(format!("{}: {error}", dir.display()))
                }
                _ => error,
            });
        }
        if let Some(key) = &self.active.segment_key {
            let mut files = segment_files(root, key)?.into_iter();
            if let Some(same) = files.find(|file| file.hash == hash) {
                fs::rename(&open, &same.path)?;
                sync_dir(same.path.parent().unwrap())?;
                crate::store::remove_file(&takeover(root, self.id))?;
                crate::store::remove_file(&receipts(root, self.id))?;
                self.remove_state(root)?;
                sync_dir(&root.join("archive"))?;
                return Ok(same.path);
            }
        }
        let location = manifest(root, self.id);
        if !self.following() {
            let mut mark = File::create(written(root, self.id))?;
            if recovered {
                mark.write_all(hash.as_bytes())?;
            }
            mark.sync_all()?;
        }
        let mut map = File::create(&location)?;
        map.write_all(hash.as_bytes())?;
        map.sync_all()?;
        sync_dir(location.parent().unwrap())?;
        if let Some(dir) = folder {
            let mut offsets = File::create(dir.join(format!("{}-{hash}", self.id)))?;
            for offset in &self.crawls {
                offsets.write_all(&offset.to_le_bytes())?;
            }
            offsets.sync_all()?;
            sync_dir(&dir)?;
        }
        fs::rename(&open, &path)?;
        sync_dir(day)?;
        self.remove_state(root)?;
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
    assert_eq!(target((Some(u64::MAX), Some(0))), 1 << 20);
}
