use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::SystemTime;

use iroh_base::{EndpointId, SecretKey};
use sha2::{Digest, Sha256};

use crate::SignedCapture;
use crate::archive::{Bodies, Records};
use crate::disk::{make_dirs, sync_dir};
use crate::part::Part;
use crate::record::{CaptureRecord, sha256};
use crate::segment::{Archive, Checkpoint, SegmentName, archives_in, hex, open_path, segments_in};

use crate::writer::{ArchivePolicy, Commit, Writer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kept {
    pub capture_id: [u8; 32],
    pub sequence: u64,
    pub warc_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored {
    pub sequence: u64,
    pub capture_id: [u8; 32],
    pub signature: [u8; 64],
    pub record: CaptureRecord,
    pub document: Option<Vec<u8>>,
    pub archived: bool,
}

#[derive(Clone, Debug)]
pub struct PartSnapshot {
    part: Part,
    archives: Vec<Archive>,
}

impl PartSnapshot {
    pub fn each_record(&self, take: impl FnMut(Stored) -> io::Result<()>) -> io::Result<u64> {
        self.each_stored(Bodies::None, take)
    }

    pub fn each_capture(&self, take: impl FnMut(Stored) -> io::Result<()>) -> io::Result<u64> {
        self.each_stored(Bodies::All, take)
    }

    fn each_stored(
        &self,
        bodies: Bodies,
        mut take: impl FnMut(Stored) -> io::Result<()>,
    ) -> io::Result<u64> {
        let mut seen = HashSet::new();
        let mut count = 0;
        let mut accept = |stored: Stored| {
            count += 1;
            if stored.sequence != count {
                return Err(corrupt(format!(
                    "{} holds capture {} where {count} belongs",
                    self.part, stored.sequence
                )));
            }
            if !seen.insert(stored.capture_id) {
                return Err(corrupt(format!(
                    "{} holds capture {} twice",
                    self.part,
                    hex(&stored.capture_id)
                )));
            }
            take(stored)
        };
        for archive in &self.archives {
            let mut records = Records::open(&self.part, archive, bodies)?;
            while let Some(stored) = records.read()? {
                accept(stored)?;
            }
        }
        Ok(count)
    }
}

struct Index {
    first: u64,
    hash: Sha256,
}

struct PartState {
    next: u64,
    open: Option<Index>,
    latest: Option<Commit>,
    newest: Option<i64>,
}

pub struct Store {
    dir: PathBuf,
    key: SecretKey,
    lock: File,
    policy: ArchivePolicy,
    writer: Option<Writer>,
    deadline: Option<Box<dyn Fn(Option<SystemTime>) + Send>>,
    changed: Option<Sender<()>>,
    parts: BTreeMap<Part, PartState>,
    broken: bool,
    unconfirmed: bool,
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.lock.unlock();
    }
}

pub(crate) fn corrupt(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

const RECEIVED: &str = "received";

fn received(site: &str) -> Part {
    Part {
        site: site.into(),
        prefix: RECEIVED.into(),
    }
}

pub(crate) fn parts_on_disk(dir: &Path) -> io::Result<Vec<Part>> {
    let mut parts = all_parts(dir)?;
    parts.retain(|part| part.prefix != RECEIVED);
    Ok(parts)
}

fn all_parts(dir: &Path) -> io::Result<Vec<Part>> {
    let root = dir.join("parts");
    let mut parts = Vec::new();
    if !root.is_dir() {
        return Ok(parts);
    }
    for site in fs::read_dir(&root)? {
        let site = site?.path();
        if !site.is_dir() {
            continue;
        }
        for prefix in fs::read_dir(&site)? {
            let prefix = prefix?.path();
            if !prefix.is_dir() {
                continue;
            }
            let name = |path: &Path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_owned)
            };
            let part = name(&site)
                .zip(name(&prefix))
                .and_then(|(site, prefix)| Part::from_dir(&site, &prefix))
                .ok_or_else(|| corrupt(format!("{} is not a part", prefix.display())))?;
            parts.push(part);
        }
    }
    Ok(parts)
}

pub fn sealed_segments(dir: &Path) -> io::Result<Vec<(Part, PathBuf)>> {
    let mut found = Vec::new();
    for part in parts_on_disk(dir)? {
        let part_dir = dir.join("parts").join(part.dir());
        for (_, path) in segments_in(&part_dir)? {
            found.push((part.clone(), path));
        }
    }
    Ok(found)
}

pub fn sealed_records(part: &Part, segment: &Path) -> io::Result<Vec<Stored>> {
    let mut records = Records::open(part, &Archive::sealed(segment)?, Bodies::None)?;
    let mut all = Vec::new();
    while let Some(record) = records.read()? {
        all.push(record);
    }
    Ok(all)
}

impl Store {
    pub fn open(dir: &Path) -> io::Result<Store> {
        Store::open_with(dir, ArchivePolicy::default())
    }

    pub fn open_with(dir: &Path, policy: ArchivePolicy) -> io::Result<Store> {
        make_dirs(dir)?;
        let lock_path = dir.join("lock");
        let key = match owc_keys::load(dir) {
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && !lock_path.try_exists()?
                    && !dir.join("parts").try_exists()? =>
            {
                owc_keys::create(dir)?
            }
            result => result.map_err(|error| {
                corrupt(format!("cannot load the collection’s peer key: {error}"))
            })?,
        };
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(lock_path)?;
        lock.try_lock().map_err(|_| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "another program is using this store",
            )
        })?;
        let parts = all_parts(dir)?;
        let mut store = Store {
            dir: dir.to_owned(),
            key,
            lock,
            writer: Writer::recover(dir, &policy)?,
            policy,
            deadline: None,
            changed: None,
            parts: BTreeMap::new(),
            broken: false,
            unconfirmed: false,
        };
        let mut latest: Option<Commit> = None;
        for part in parts {
            let state = store.recover(&part)?;
            if let Some(commit) = state.latest
                && store.writer.as_ref().is_some_and(|w| w.id == commit.id)
                && latest.is_none_or(|last| last.end < commit.end)
            {
                latest = Some(commit);
            }
            store.parts.insert(part, state);
        }
        if let Some(writer) = store.writer.as_mut() {
            writer.resume(latest)?;
            if writer.length == 0 {
                fs::remove_file(
                    dir.join("archive")
                        .join(format!("open-{}.warc.gz", writer.id)),
                )?;
                store.writer = None;
            } else {
                store.seal_due()?;
            }
        }
        Ok(store)
    }

    pub fn measure_resources(
        &mut self,
        read: impl Fn() -> (Option<u64>, Option<u64>) + Send + 'static,
    ) {
        self.policy.resources = Box::new(read);
    }

    pub fn on_deadline(&mut self, tell: impl Fn(Option<SystemTime>) + Send + 'static) {
        tell(self.writer.as_ref().map(|w| w.deadline));
        self.deadline = Some(Box::new(tell));
    }

    pub fn peer(&self) -> EndpointId {
        self.key.public()
    }

    pub fn tell_when_changed(&mut self, changed: Sender<()>) {
        self.changed = Some(changed);
    }

    fn tell(&self) {
        if let Some(changed) = &self.changed {
            let _ = changed.send(());
        }
    }

    pub fn parts(&self) -> Vec<Part> {
        self.parts.keys().cloned().collect()
    }

    pub fn unconfirmed(&self) -> bool {
        self.unconfirmed
    }

    pub fn is_broken(&self) -> bool {
        self.broken
    }

    fn part_dir(&self, part: &Part) -> PathBuf {
        self.dir.join("parts").join(part.dir())
    }

    fn recover(&self, part: &Part) -> io::Result<PartState> {
        let dir = self.part_dir(part);
        let archives = archives_in(&dir)?;
        let next = archives.last().map_or(1, |archive| archive.name.last + 1);
        let open = archives.last().filter(|archive| archive.length.is_some());
        let mut state = PartState {
            next,
            open: None,
            newest: None,
            latest: Checkpoint::read(&dir)?.and_then(|head| head.latest),
        };
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let file = entry.file_name();
            let file = file.to_string_lossy();
            if file.starts_with("open-") && open.is_none_or(|archive| archive.path != path) {
                if path == open_path(&dir, next) && entry.metadata()?.len() == 0 {
                    fs::remove_file(path)?;
                    continue;
                }
                return Err(corrupt(format!(
                    "{} is not in the checkpoint",
                    path.display()
                )));
            }
            if file == "head.tmp" {
                fs::remove_file(path)?;
            } else if file.starts_with("rows-v")
                && (file.contains("-piece-") || file.ends_with(".tmp"))
            {
                fs::remove_dir_all(path)?;
            }
        }
        if let Some(archive) = open {
            let mut records = Records::open(part, archive, Bodies::All)?;
            let mut seen = HashSet::new();
            while let Some(stored) = records.read()? {
                if !seen.insert(stored.capture_id) {
                    return Err(corrupt(format!(
                        "{part} holds capture {} twice",
                        hex(&stored.capture_id)
                    )));
                }
            }
            let file = OpenOptions::new().append(true).open(&archive.path)?;
            if file.metadata()?.len() != records.cursor.offset {
                file.set_len(records.cursor.offset)?;
                file.sync_all()?;
            }
            state.open = Some(Index {
                first: archive.name.first,
                hash: records.cursor.hash,
            });
        }
        Ok(state)
    }

    pub fn prepare<'a>(
        &self,
        record: CaptureRecord,
        body: Option<&'a [u8]>,
        document: Option<&'a [u8]>,
    ) -> io::Result<SignedCapture<'a>> {
        SignedCapture::prepare(&self.key, record, body, document)
    }

    pub fn record_response(
        &mut self,
        part: &Part,
        record: CaptureRecord,
        body: Option<&[u8]>,
        document: Option<&[u8]>,
    ) -> io::Result<Kept> {
        let signed = self.prepare(record, body, document)?;
        self.archive(part, &signed)
    }

    pub fn archive(&mut self, part: &Part, signed: &SignedCapture<'_>) -> io::Result<Kept> {
        self.commit(part, signed, true)
    }

    pub fn keep_rows(&mut self, part: &Part, signed: &SignedCapture<'_>) -> io::Result<Kept> {
        if *signed.record.peer != *self.peer().as_bytes()
            || signed.record.fingerprint.is_some() != signed.document.is_some()
        {
            return Err(corrupt("missing local SQL input".into()));
        }
        self.commit(part, signed, false)
    }

    pub fn has_received(&mut self, site: &str, peer: EndpointId, id: [u8; 32]) -> io::Result<bool> {
        if self.broken {
            return Err(io::Error::other("the store must be opened again"));
        }
        let part = received(site);
        if !self.parts.contains_key(&part) {
            return Ok(false);
        }
        let mut found = false;
        let mut newest = None;
        self.each_stored(&part, Bodies::Only(id), |stored| {
            if !stored.archived {
                return Err(corrupt("received visit has no archive".into()));
            }
            found |= stored.capture_id == id && *stored.record.peer == *peer.as_bytes();
            newest = newest.max(Some(stored.record.observed_at));
            Ok(())
        })?;
        self.parts.get_mut(&part).unwrap().newest = newest;
        Ok(found)
    }

    pub fn receive(&mut self, site: &str, signed: &SignedCapture<'_>) -> io::Result<u64> {
        let part = received(site);
        if part
            .dir()
            .components()
            .any(|name| name.as_os_str().len() > 255)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let at = signed.record.observed_at;
        if self
            .parts
            .get(&part)
            .is_some_and(|state| state.newest.is_none_or(|time| at <= time))
            && self.has_received(
                site,
                EndpointId::from_bytes(&signed.record.peer).map_err(io::Error::other)?,
                signed.id(),
            )?
        {
            return Ok(0);
        }
        Ok(self.archive(&part, signed)?.warc_bytes)
    }

    fn commit(
        &mut self,
        part: &Part,
        signed: &SignedCapture<'_>,
        archive: bool,
    ) -> io::Result<Kept> {
        if self.broken {
            return Err(io::Error::other(
                "an earlier write failed: the store must be opened again",
            ));
        }
        let kept = self.append(part, signed, archive);
        self.broken |= kept.is_err();
        kept
    }

    fn append(
        &mut self,
        part: &Part,
        signed: &SignedCapture<'_>,
        archive: bool,
    ) -> io::Result<Kept> {
        let dir = self.part_dir(part);
        if !self.parts.contains_key(part) {
            make_dirs(&dir)?;
            self.parts.insert(
                part.clone(),
                PartState {
                    next: 1,
                    open: None,
                    latest: None,
                    newest: None,
                },
            );
        }
        self.seal_due()?;
        let state = self.parts.get_mut(part).unwrap();
        let mut file = if let Some(index) = &state.open {
            OpenOptions::new()
                .append(true)
                .open(open_path(&dir, index.first))?
        } else {
            let first = state.next;
            let file = File::create_new(open_path(&dir, first))?;
            sync_dir(&dir)?;
            Checkpoint {
                name: SegmentName {
                    first,
                    last: first - 1,
                    id: sha256(&[]),
                },
                length: 0,
                latest: state.latest,
            }
            .publish(&dir)?;
            state.open = Some(Index {
                first,
                hash: Sha256::new(),
            });
            file
        };
        let mut meta = signed.meta.clone();
        meta.part = part.to_string();
        meta.sequence = state.next;
        let open = state.open.as_mut().unwrap();
        let warc_bytes = if archive {
            if self.writer.is_none() {
                let writer = Writer::start(&self.dir, &self.policy, part)?;
                if let Some(tell) = &self.deadline {
                    tell(Some(writer.deadline));
                }
                self.writer = Some(writer);
            }
            let writer = self.writer.as_mut().unwrap();
            writer.select(&self.dir, part)?;
            let position = writer.append(&mut meta, &signed.record, signed.body)?;
            position.write(&mut file)?;
            state.latest = Some(writer.commit());
            position.end - position.start
        } else {
            meta.write_rows(&mut file, signed.document)?;
            0
        };
        file.sync_data()?;
        open.hash.update(meta.capture_id);
        let name = SegmentName {
            first: open.first,
            last: state.next,
            id: open.hash.clone().finalize().into(),
        };
        self.unconfirmed = true;
        Checkpoint {
            name,
            latest: state.latest,
            length: file.stream_position()?,
        }
        .publish(&dir)?;
        state.newest = state.newest.max(Some(signed.record.observed_at));
        state.next += 1;
        if state.next - open.first >= 1024 {
            self.try_finish_index(part)?;
        }
        self.seal_due()?;
        self.unconfirmed = false;
        self.tell();
        Ok(Kept {
            capture_id: meta.capture_id,
            sequence: meta.sequence,
            warc_bytes,
        })
    }

    pub fn seal_due(&mut self) -> io::Result<()> {
        if self
            .writer
            .as_ref()
            .is_some_and(|w| w.due((self.policy.now)()))
        {
            self.seal()?;
        }
        Ok(())
    }

    pub fn seal(&mut self) -> io::Result<Option<PathBuf>> {
        if self.broken {
            return Err(io::Error::other("the store must be opened again"));
        }
        let Some(writer) = self.writer.take() else {
            return Ok(None);
        };
        let sealed = writer.seal(&self.dir);
        self.broken |= sealed.is_err();
        let path = sealed?;
        if let Some(tell) = &self.deadline {
            tell(None);
        }
        Ok(Some(path))
    }

    pub fn finish_index(&mut self, part: &Part) -> io::Result<Option<String>> {
        if self.broken {
            return Err(io::Error::other(
                "an earlier write failed: the store must be opened again",
            ));
        }
        let sealed = self.try_finish_index(part);
        self.broken |= sealed.is_err();
        sealed
    }

    fn try_finish_index(&mut self, part: &Part) -> io::Result<Option<String>> {
        let dir = self.part_dir(part);
        let Some(state) = self.parts.get_mut(part) else {
            return Ok(None);
        };
        let Some(open) = state.open.take() else {
            return Ok(None);
        };
        if state.next == open.first {
            state.open = Some(open);
            return Ok(None);
        }
        let name = SegmentName {
            first: open.first,
            last: state.next - 1,
            id: open.hash.finalize().into(),
        };
        fs::rename(open_path(&dir, name.first), dir.join(name.file_name()))?;
        sync_dir(&dir)?;
        self.tell();
        Ok(Some(name.file_name()))
    }

    fn part_snapshot_existing(&self, part: &Part) -> io::Result<PartSnapshot> {
        Ok(PartSnapshot {
            part: part.clone(),
            archives: archives_in(&self.part_dir(part))?,
        })
    }

    pub fn part_snapshot(&self, part: &Part) -> io::Result<Option<PartSnapshot>> {
        if !self.parts.contains_key(part) {
            return Ok(None);
        }
        self.part_snapshot_existing(part).map(Some)
    }

    fn each_stored(
        &self,
        part: &Part,
        bodies: Bodies,
        take: impl FnMut(Stored) -> io::Result<()>,
    ) -> io::Result<u64> {
        self.part_snapshot_existing(part)?.each_stored(bodies, take)
    }

    pub fn each_record(
        &self,
        part: &Part,
        take: impl FnMut(Stored) -> io::Result<()>,
    ) -> io::Result<u64> {
        self.each_stored(part, Bodies::None, take)
    }

    pub fn each_capture(
        &self,
        part: &Part,
        take: impl FnMut(Stored) -> io::Result<()>,
    ) -> io::Result<u64> {
        self.each_stored(part, Bodies::All, take)
    }

    pub fn records(&self, part: &Part) -> io::Result<Vec<Stored>> {
        let mut all = Vec::new();
        self.each_record(part, |stored| {
            all.push(stored);
            Ok(())
        })?;
        Ok(all)
    }

    pub fn captures(&self, part: &Part) -> io::Result<Vec<Stored>> {
        let mut all = Vec::new();
        self.each_capture(part, |stored| {
            all.push(stored);
            Ok(())
        })?;
        Ok(all)
    }

    pub fn verify(&self) -> io::Result<u64> {
        let mut count = 0;
        for (part, state) in &self.parts {
            let held = self.each_capture(part, |stored| {
                count += u64::from(stored.archived);
                Ok(())
            })?;
            if held != state.next - 1 {
                return Err(corrupt(format!(
                    "{part} holds {held} captures, but {} were recorded",
                    state.next - 1
                )));
            }
        }
        Ok(count)
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn a_full_disk_stops_recording_before_the_next_visit_is_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let part = Part::whole_site("example.com");
    let mut store = Store::open(dir.path()).unwrap();
    let record = |at| {
        let mut record = CaptureRecord::new("https://example.com/terms", at, "r1");
        record.http_status = Some(200);
        record
    };
    let first = store
        .record_response(&part, record(1), Some(b"saved"), Some(b"saved"))
        .unwrap();
    store.writer.as_mut().unwrap().file = OpenOptions::new().write(true).open("/dev/full").unwrap();
    let sender = tempfile::tempdir().unwrap();
    let fetcher = Store::open(sender.path()).unwrap();
    let lost = fetcher
        .prepare(record(2), Some(b"lost"), Some(b"lost"))
        .unwrap();
    let error = store.receive("example.com", &lost).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    assert!(!store.unconfirmed());
    assert!(store.record_response(&part, record(3), None, None).is_err());
    drop(store);
    let mut store = Store::open(dir.path()).unwrap();
    assert_eq!(store.verify().unwrap(), 1);
    assert!(
        !store
            .has_received("example.com", fetcher.peer(), lost.id())
            .unwrap()
    );
    assert_eq!(
        store.captures(&part).unwrap()[0].capture_id,
        first.capture_id
    );
    assert_eq!(
        store
            .record_response(&part, record(3), None, None)
            .unwrap()
            .sequence,
        2
    );
}
