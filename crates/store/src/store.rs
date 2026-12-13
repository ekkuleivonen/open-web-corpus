use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use minicbor::bytes::ByteArray;
use owc_keys::PeerKey;
use sha2::{Digest, Sha256};

use crate::archive::{Metadata, Records, decompress};
use crate::disk::{make_dirs, sync_dir};
use crate::part::Part;
use crate::record::{CaptureRecord, sha256, signed_message};
use crate::segment::{Archive, Checkpoint, SegmentName, archives_in, hex, open_path, segments_in};

pub const SEGMENT_DOCUMENT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kept {
    pub capture_id: [u8; 32],
    pub sequence: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored {
    pub sequence: u64,
    pub capture_id: [u8; 32],
    pub signature: [u8; 64],
    pub record: CaptureRecord,
    pub document: Option<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct PartSnapshot {
    part: Part,
    archives: Vec<Archive>,
}

impl PartSnapshot {
    pub fn each_record(&self, take: impl FnMut(Stored) -> io::Result<()>) -> io::Result<u64> {
        self.each_stored(false, take)
    }

    pub fn each_capture(&self, take: impl FnMut(Stored) -> io::Result<()>) -> io::Result<u64> {
        self.each_stored(true, take)
    }

    fn each_stored(
        &self,
        with_documents: bool,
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
            let mut records = Records::open(&self.part, archive, with_documents)?;
            while let Some(stored) = records.read()? {
                accept(stored)?;
            }
        }
        Ok(count)
    }
}

struct Writer {
    file: File,
    first: u64,
    hash: Sha256,
    bytes: u64,
}

struct PartState {
    next: u64,
    open: Option<Writer>,
}

pub struct Store {
    dir: PathBuf,
    key: PeerKey,
    lock: File,
    segment_bytes: u64,
    changed: Option<Sender<()>>,
    parts: BTreeMap<Part, PartState>,
    broken: bool,
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.lock.unlock();
    }
}

pub(crate) fn corrupt(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

pub(crate) fn parts_on_disk(dir: &Path) -> io::Result<Vec<Part>> {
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
    let mut records = Records::open(part, &Archive::sealed(segment)?, false)?;
    let mut all = Vec::new();
    while let Some(record) = records.read()? {
        all.push(record);
    }
    Ok(all)
}

impl Store {
    pub fn open(dir: &Path) -> io::Result<Store> {
        Store::open_with(dir, SEGMENT_DOCUMENT_BYTES)
    }

    pub fn open_with(dir: &Path, segment_bytes: u64) -> io::Result<Store> {
        Self::open_with_initial_key(dir, segment_bytes, || PeerKey::load_or_create(dir))
    }

    pub(crate) fn open_with_initial_key(
        dir: &Path,
        segment_bytes: u64,
        initial_key: impl FnOnce() -> io::Result<PeerKey>,
    ) -> io::Result<Store> {
        make_dirs(dir)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("lock"))?;
        lock.try_lock().map_err(|_| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "another program is using this store",
            )
        })?;
        let parts = parts_on_disk(dir)?;
        let key = if parts.is_empty() {
            initial_key()?
        } else {
            PeerKey::load(dir).map_err(|error| {
                corrupt(format!("cannot load the collection’s peer key: {error}"))
            })?
        };
        let mut store = Store {
            dir: dir.to_owned(),
            key,
            lock,
            segment_bytes,
            changed: None,
            parts: BTreeMap::new(),
            broken: false,
        };
        for part in parts {
            let state = store.recover(&part)?;
            store.parts.insert(part, state);
        }
        Ok(store)
    }

    pub fn peer(&self) -> [u8; 32] {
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
        let mut state = PartState { next, open: None };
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
            let mut records = Records::open(part, archive, true)?;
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
            state.open = Some(Writer {
                file,
                first: archive.name.first,
                hash: records.cursor.hash,
                bytes: records.cursor.bytes,
            });
        }
        Ok(state)
    }

    pub fn record(
        &mut self,
        part: &Part,
        record: CaptureRecord,
        document: Option<&[u8]>,
    ) -> io::Result<Kept> {
        self.record_response(part, record, None, document)
    }

    pub fn record_response(
        &mut self,
        part: &Part,
        mut record: CaptureRecord,
        body: Option<&[u8]>,
        document: Option<&[u8]>,
    ) -> io::Result<Kept> {
        if self.broken {
            return Err(io::Error::other(
                "an earlier write failed: the store must be opened again",
            ));
        }
        if let (Some(body), Some(document)) = (body, document)
            && decompress(&record, body)?.as_deref().unwrap_or(body) != document
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the response body does not yield the supplied document",
            ));
        }
        record.version = 1;
        record.peer = ByteArray::from(self.key.public());
        record.body_sha256 = body.map(|bytes| sha256(bytes).into());
        record.fingerprint = document.map(|bytes| sha256(bytes).into());
        if let Some(document) = document {
            record.byte_length = Some(document.len() as u64);
        }
        let encoded = record.encode();
        let meta = Metadata {
            part: part.to_string(),
            sequence: self.parts.get(part).map_or(1, |state| state.next),
            capture_id: sha256(&encoded),
            signature: self.key.sign(&signed_message(&encoded)),
            record: encoded,
            following: 0,
        };
        let kept = self.append(part, meta, &record, body.or(document));
        self.broken |= kept.is_err();
        kept
    }

    pub(crate) fn append(
        &mut self,
        part: &Part,
        mut meta: Metadata,
        record: &CaptureRecord,
        payload: Option<&[u8]>,
    ) -> io::Result<Kept> {
        let dir = self.part_dir(part);
        if !self.parts.contains_key(part) {
            make_dirs(&dir)?;
            self.parts.insert(
                part.clone(),
                PartState {
                    next: 1,
                    open: None,
                },
            );
        }
        let state = &self.parts[part];
        if state.next != meta.sequence {
            return Err(corrupt(format!(
                "{part} expected capture {}, got {}",
                state.next, meta.sequence
            )));
        }
        let size = record
            .byte_length
            .unwrap_or(0)
            .max(payload.map_or(0, |bytes| bytes.len() as u64));
        if let Some(open) = &state.open
            && state.next > open.first
            && open.bytes.saturating_add(size) > self.segment_bytes
        {
            self.try_seal(part)?;
        }
        let state = self.parts.get_mut(part).unwrap();
        if state.open.is_none() {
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
            }
            .publish(&dir)?;
            state.open = Some(Writer {
                file,
                first,
                hash: Sha256::new(),
                bytes: 0,
            });
        }
        let open = state.open.as_mut().unwrap();
        meta.write(&mut open.file, record, payload)?;
        open.file.sync_data()?;
        open.hash.update(meta.capture_id);
        let name = SegmentName {
            first: open.first,
            last: state.next,
            id: open.hash.clone().finalize().into(),
        };
        Checkpoint {
            name,
            length: open.file.stream_position()?,
        }
        .publish(&dir)?;
        state.next += 1;
        open.bytes += size;
        self.tell();
        Ok(Kept {
            capture_id: meta.capture_id,
            sequence: meta.sequence,
        })
    }

    pub fn seal(&mut self, part: &Part) -> io::Result<Option<String>> {
        if self.broken {
            return Err(io::Error::other(
                "an earlier write failed: the store must be opened again",
            ));
        }
        let sealed = self.try_seal(part);
        self.broken |= sealed.is_err();
        sealed
    }

    fn try_seal(&mut self, part: &Part) -> io::Result<Option<String>> {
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
        with_documents: bool,
        take: impl FnMut(Stored) -> io::Result<()>,
    ) -> io::Result<u64> {
        self.part_snapshot_existing(part)?
            .each_stored(with_documents, take)
    }

    pub fn each_record(
        &self,
        part: &Part,
        take: impl FnMut(Stored) -> io::Result<()>,
    ) -> io::Result<u64> {
        self.each_stored(part, false, take)
    }

    pub fn each_capture(
        &self,
        part: &Part,
        take: impl FnMut(Stored) -> io::Result<()>,
    ) -> io::Result<u64> {
        self.each_stored(part, true, take)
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
            let held = self.each_capture(part, |_| Ok(()))?;
            if held != state.next - 1 {
                return Err(corrupt(format!(
                    "{part} holds {held} captures, but {} were recorded",
                    state.next - 1
                )));
            }
            count += held;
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
    let record = |at| CaptureRecord::new("https://example.com/terms", at, "r1");
    let first = store.record(&part, record(1), Some(b"saved")).unwrap();
    store
        .parts
        .get_mut(&part)
        .unwrap()
        .open
        .as_mut()
        .unwrap()
        .file = OpenOptions::new().write(true).open("/dev/full").unwrap();
    let error = store.record(&part, record(2), Some(b"lost")).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    assert!(store.record(&part, record(3), None).is_err());
    drop(store);
    let mut store = Store::open(dir.path()).unwrap();
    assert_eq!(store.verify().unwrap(), 1);
    assert_eq!(
        store.captures(&part).unwrap()[0].capture_id,
        first.capture_id
    );
    assert_eq!(store.record(&part, record(3), None).unwrap().sequence, 2);
}
