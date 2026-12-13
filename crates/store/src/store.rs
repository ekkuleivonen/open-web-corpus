use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::{SystemTime, UNIX_EPOCH};

use minicbor::bytes::ByteArray;
use sha2::{Digest, Sha256};

use crate::disk::{make_dirs, sync_dir};
use crate::open::{Ending, OpenFile, read_open_file};
use crate::part::Part;
use crate::record::{CaptureRecord, sha256, signed_message};
use crate::rows::{Row, RowRef, from_batch};
use crate::segment::{
    SegmentName, default_compression, hex, read_segment, segment_reader, segments_in, write_segment,
};
use crate::snapshot::OpenRecords;
use iroh_base::{EndpointId, SecretKey, Signature};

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
    pub record: CaptureRecord,
    pub document: Option<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct PartSnapshot {
    part: Part,
    segments: Vec<(SegmentName, PathBuf)>,
    open: Vec<(PathBuf, u64)>,
}

const STREAM_RECORD_BATCH: usize = 1024;
const STREAM_CAPTURE_BATCH: usize = 16;

fn stream_segment(
    path: &Path,
    name: &SegmentName,
    part: &Part,
    with_documents: bool,
    accept: &mut impl FnMut(Stored) -> io::Result<()>,
) -> io::Result<()> {
    let batch_size = if with_documents {
        STREAM_CAPTURE_BATCH
    } else {
        STREAM_RECORD_BATCH
    };
    let mut reader = segment_reader(path, with_documents, batch_size)?;
    let mut sequence = name.first;
    let mut hasher = Sha256::new();
    loop {
        let next = catch_unwind(AssertUnwindSafe(|| reader.next()))
            .map_err(|_| corrupt(format!("{} is too damaged to read", path.display())))?;
        let Some(batch) = next else {
            break;
        };
        let batch = batch.map_err(io::Error::other)?;
        let rows = from_batch(&batch)
            .ok_or_else(|| corrupt(format!("{} is malformed", path.display())))?;
        for row in rows {
            let record = check_row(&row, part, sequence, with_documents).map_err(corrupt)?;
            hasher.update(row.capture_id);
            sequence += 1;
            accept(Stored {
                sequence: row.sequence,
                capture_id: row.capture_id,
                record,
                document: row.document,
            })?;
        }
    }
    if sequence.checked_sub(1) != Some(name.last)
        || hasher.finalize().as_slice() != name.id.as_slice()
    {
        return Err(corrupt(format!(
            "{} does not hold the captures its name says",
            path.display()
        )));
    }
    Ok(())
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
        for (name, path) in &self.segments {
            stream_segment(path, name, &self.part, with_documents, &mut accept)?;
        }
        for (path, length) in &self.open {
            let mut records = OpenRecords::open(&self.part, path, Some(*length), with_documents)?;
            while let Some(message) = records.next_message()? {
                message.into_iter().try_for_each(&mut accept)?;
            }
            if !records.is_whole() {
                return Err(corrupt(format!(
                    "{} does not read back whole",
                    path.display()
                )));
            }
        }
        Ok(count)
    }
}

struct PartState {
    next: u64,
    open: Option<(OpenFile<File>, PathBuf)>,
    open_bytes: u64,
}

pub struct Store {
    dir: PathBuf,
    key: SecretKey,
    lock: File,
    run: String,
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

fn check_record_ref(row: RowRef<'_>, part: &Part, sequence: u64) -> Result<CaptureRecord, String> {
    let at = format!("{part} capture {}", row.sequence);
    if row.part != part.to_string() {
        return Err(format!("{at} names the part {}", row.part));
    }
    if row.sequence != sequence {
        return Err(format!("{at} stands where capture {sequence} belongs"));
    }
    if sha256(row.record) != *row.capture_id {
        return Err(format!("{at} does not match its capture id"));
    }
    let record = CaptureRecord::decode(row.record).ok_or(format!("{at} cannot be read"))?;
    if record.encode() != row.record {
        return Err(format!("{at} is not in its one encoding"));
    }
    if record.version != 1 {
        return Err(format!(
            "{at} is version {}, which this program cannot read",
            record.version
        ));
    }
    Ok(record)
}

fn check_record(row: &Row, part: &Part, sequence: u64) -> Result<CaptureRecord, String> {
    check_record_ref(row.as_ref(), part, sequence)
}

pub(crate) fn check_row_ref(
    row: RowRef<'_>,
    part: &Part,
    sequence: u64,
    with_document: bool,
) -> Result<CaptureRecord, String> {
    let at = format!("{part} capture {}", row.sequence);
    let record = check_record_ref(row, part, sequence)?;
    if !EndpointId::from_bytes(&record.peer).is_ok_and(|peer| {
        peer.verify(
            &signed_message(row.record),
            &Signature::from_bytes(row.signature),
        )
        .is_ok()
    }) {
        return Err(format!("{at} has a signature that does not hold"));
    }
    if with_document {
        let held = row
            .document
            .map(|document| ByteArray::from(sha256(document)));
        if held != record.fingerprint {
            return Err(format!(
                "{at} has a document that does not match its fingerprint"
            ));
        }
    }
    Ok(record)
}

pub(crate) fn check_row(
    row: &Row,
    part: &Part,
    sequence: u64,
    with_document: bool,
) -> Result<CaptureRecord, String> {
    check_row_ref(row.as_ref(), part, sequence, with_document)
}

fn open_file_name(first: u64, run: &str, carries_through: u64) -> String {
    format!("open-{first:020}-{run}-{carries_through:020}.arrows")
}

pub(crate) fn carries_through(path: &Path) -> io::Result<u64> {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".arrows"))
        .and_then(|name| name.rsplit('-').next())
        .and_then(|number| number.parse().ok())
        .ok_or_else(|| corrupt(format!("{} is not an open file's name", path.display())))
}

pub(crate) fn open_file_first(path: &Path) -> Option<u64> {
    path.file_name()?
        .to_str()?
        .strip_prefix("open-")?
        .split('-')
        .next()?
        .parse()
        .ok()
        .filter(|&first| first > 0)
}

pub(crate) fn live_open_files(dir: &Path, sealed_through: u64) -> io::Result<Vec<PathBuf>> {
    Ok(open_files_in(dir)?
        .into_iter()
        .filter(|path| open_file_first(path).is_some_and(|first| first > sealed_through))
        .collect())
}

pub(crate) fn is_piece(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("rows-v") && name.contains("-piece-"))
}

pub(crate) fn open_files_in(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("open-") && name.ends_with(".arrows"))
        })
        .collect();
    found.sort();
    Ok(found)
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
    let name = segment
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(SegmentName::parse)
        .ok_or_else(|| corrupt(format!("{} is not a segment", segment.display())))?;
    let rows = read_segment(segment, false)?;
    if SegmentName::of(&rows).as_ref() != Some(&name) {
        return Err(corrupt(format!(
            "{} does not hold the captures its name says",
            segment.display()
        )));
    }
    rows.into_iter()
        .zip(name.first..)
        .map(|(row, sequence)| {
            let record = check_record(&row, part, sequence).map_err(corrupt)?;
            Ok(Stored {
                sequence: row.sequence,
                capture_id: row.capture_id,
                record,
                document: None,
            })
        })
        .collect()
}

impl Store {
    pub fn open(dir: &Path) -> io::Result<Store> {
        Store::open_with(dir, SEGMENT_DOCUMENT_BYTES)
    }

    pub fn open_with(dir: &Path, segment_bytes: u64) -> io::Result<Store> {
        make_dirs(dir)?;
        let existing = dir.join("lock").try_exists()?;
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
        let key = match owc_keys::load(dir) {
            Err(error) if !existing && error.kind() == io::ErrorKind::NotFound => {
                owc_keys::create(dir)?
            }
            result => result?,
        };
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let mut store = Store {
            dir: dir.to_owned(),
            key,
            lock,
            run: format!("{:x}p{}", started.as_nanos(), std::process::id()),
            segment_bytes,
            changed: None,
            parts: BTreeMap::new(),
            broken: false,
        };
        for part in parts_on_disk(dir)? {
            let state = store.recover(&part)?;
            store.parts.insert(part, state);
        }
        Ok(store)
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

    pub fn is_broken(&self) -> bool {
        self.broken
    }

    fn part_dir(&self, part: &Part) -> PathBuf {
        self.dir.join("parts").join(part.dir())
    }

    fn recover(&self, part: &Part) -> io::Result<PartState> {
        let dir = self.part_dir(part);
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|extension| extension == "tmp") || is_piece(&path) {
                if path.is_dir() {
                    fs::remove_dir_all(path)?;
                } else {
                    fs::remove_file(path)?;
                }
            }
        }
        let segments = segments_in(&dir)?;
        let mut sealed_through = 0;
        for (name, _) in &segments {
            if name.first != sealed_through + 1 || name.last < name.first {
                return Err(corrupt(format!(
                    "{part} has a gap or overlap before capture {}",
                    name.first
                )));
            }
            sealed_through = name.last;
        }
        let mut sealed_ids: HashMap<u64, [u8; 32]> = HashMap::new();
        let mut loaded: HashSet<usize> = HashSet::new();
        let mut kept: Vec<Row> = Vec::new();
        let leftovers = open_files_in(&dir)?;
        let mut damaged: Option<String> = None;
        for path in &leftovers {
            let contents = read_open_file(path)?;
            if let Ending::Damaged(what) = &contents.ending {
                return Err(corrupt(format!("{}: {what}", path.display())));
            }
            let promised = carries_through(path)?;
            let first = open_file_first(path)
                .ok_or_else(|| corrupt(format!("{} is not an open file's name", path.display())))?;
            let mut reached = 0;
            let final_batch = contents.batches.len().saturating_sub(1);
            let nothing_after_final = contents.ending == Ending::Whole;
            let rows = contents
                .batches
                .iter()
                .enumerate()
                .flat_map(|(index, batch)| batch.iter().map(move |row| (index, row)));
            for ((batch_index, row), in_file) in rows.zip(first..) {
                if check_row(row, part, in_file, true).is_err() {
                    if batch_index != final_batch || !nothing_after_final {
                        return Err(corrupt(format!(
                            "{} has a damaged capture {} that is not the last thing written",
                            path.display(),
                            row.sequence
                        )));
                    }
                    damaged.get_or_insert_with(|| {
                        format!("{} capture {}", path.display(), row.sequence)
                    });
                    continue;
                }
                let expected = sealed_through + kept.len() as u64 + 1;
                if row.sequence < expected {
                    let known = if row.sequence <= sealed_through {
                        let at = segments.partition_point(|(name, _)| name.last < row.sequence);
                        if loaded.insert(at) {
                            let (name, path) = segments.get(at).ok_or_else(|| {
                                corrupt(format!(
                                    "{part} has no segment for capture {}",
                                    row.sequence
                                ))
                            })?;
                            sealed_ids.extend(Store::checked_segment_ids(part, name, path)?);
                        }
                        sealed_ids.get(&row.sequence).copied()
                    } else {
                        kept.get((row.sequence - sealed_through - 1) as usize)
                            .map(|kept| kept.capture_id)
                    };
                    if known != Some(row.capture_id) {
                        return Err(corrupt(format!(
                            "{part} has two different captures {}",
                            row.sequence
                        )));
                    }
                    reached = reached.max(row.sequence);
                } else if row.sequence > expected {
                    return Err(corrupt(format!(
                        "{part} jumps from capture {} to capture {}",
                        expected - 1,
                        row.sequence
                    )));
                } else if let Some(at) = &damaged {
                    return Err(corrupt(format!(
                        "{at} is damaged, and capture {} was written after it",
                        row.sequence
                    )));
                } else if kept
                    .iter()
                    .any(|earlier| earlier.capture_id == row.capture_id)
                    || sealed_ids.values().any(|id| *id == row.capture_id)
                {
                    return Err(corrupt(format!(
                        "{part} holds capture {} twice",
                        hex(&row.capture_id)
                    )));
                } else {
                    reached = row.sequence;
                    kept.push(row.clone());
                }
            }
            if reached < promised {
                return Err(corrupt(format!(
                    "{} was written whole through capture {promised} but reads only to capture {reached}",
                    path.display()
                )));
            }
        }
        let mut state = PartState {
            next: sealed_through + kept.len() as u64 + 1,
            open: None,
            open_bytes: 0,
        };
        if let Some(first) = kept.first() {
            let carried = kept.last().map_or(0, |row| row.sequence);
            let path = dir.join(open_file_name(first.sequence, &self.run, carried));
            let unfinished = path.with_extension("arrows.tmp");
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&unfinished)?;
            let mut open = OpenFile::start(file)?;
            open.append(&kept)?;
            fs::rename(&unfinished, &path)?;
            sync_dir(&dir)?;
            state.open_bytes = kept
                .iter()
                .map(|row| row.document.as_ref().map_or(0, Vec::len) as u64)
                .sum();
            state.open = Some((open, path));
        }
        for path in leftovers {
            fs::remove_file(path)?;
        }
        sync_dir(&dir)?;
        Ok(state)
    }

    fn checked_segment_ids(
        part: &Part,
        name: &SegmentName,
        path: &Path,
    ) -> io::Result<Vec<(u64, [u8; 32])>> {
        let rows = read_segment(path, true)?;
        if SegmentName::of(&rows).as_ref() != Some(name) {
            return Err(corrupt(format!(
                "{} does not hold the captures its name says",
                path.display()
            )));
        }
        rows.iter()
            .enumerate()
            .map(|(offset, row)| {
                check_row(row, part, name.first + offset as u64, true).map_err(corrupt)?;
                Ok((row.sequence, row.capture_id))
            })
            .collect()
    }

    pub fn record(
        &mut self,
        part: &Part,
        record: CaptureRecord,
        document: Option<&[u8]>,
    ) -> io::Result<Kept> {
        if self.broken {
            return Err(io::Error::other(
                "an earlier write failed: the store must be opened again",
            ));
        }
        let kept = self.try_record(part, record, document);
        self.broken |= kept.is_err();
        kept
    }

    fn try_record(
        &mut self,
        part: &Part,
        mut record: CaptureRecord,
        document: Option<&[u8]>,
    ) -> io::Result<Kept> {
        if !self.parts.contains_key(part) {
            make_dirs(&self.part_dir(part))?;
            self.parts.insert(
                part.clone(),
                PartState {
                    next: 1,
                    open: None,
                    open_bytes: 0,
                },
            );
        }
        let size = document.map_or(0, <[u8]>::len) as u64;
        let state = &self.parts[part];
        if state.open_bytes > 0 && state.open_bytes + size > self.segment_bytes {
            self.try_seal(part)?;
        }
        record.version = 1;
        record.peer = ByteArray::from(*self.key.public().as_bytes());
        record.fingerprint = document.map(|document| ByteArray::from(sha256(document)));
        if document.is_some() {
            record.byte_length = Some(size);
        }
        let encoded = record.encode();
        let dir = self.part_dir(part);
        let signature = self.key.sign(&signed_message(&encoded)).to_bytes();
        let run = self.run.clone();
        let state = self.parts.get_mut(part).expect("the part was added above");
        let row = Row {
            part: part.to_string(),
            sequence: state.next,
            capture_id: sha256(&encoded),
            record: encoded,
            signature,
            document: document.map(<[u8]>::to_vec),
        };
        if state.open.is_none() {
            let path = dir.join(open_file_name(state.next, &run, 0));
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?;
            let open = OpenFile::start(file)?;
            sync_dir(&dir)?;
            state.open = Some((open, path));
        }
        let (open, _) = state.open.as_mut().expect("an open file was made above");
        open.append(std::slice::from_ref(&row))?;
        state.next += 1;
        state.open_bytes += size;
        self.tell();
        Ok(Kept {
            capture_id: row.capture_id,
            sequence: row.sequence,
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
        let Some((open, path)) = state.open.take() else {
            return Ok(None);
        };
        open.finish()?;
        let contents = read_open_file(&path)?;
        if contents.ending != Ending::Finished {
            return Err(corrupt(format!("{} cannot be read back", path.display())));
        }
        let rows = contents.rows();
        let name = write_segment(&dir, &rows, default_compression())?;
        state.open_bytes = 0;
        self.tell();
        Ok(Some(name.file_name()))
    }

    fn part_snapshot_existing(&self, part: &Part) -> io::Result<PartSnapshot> {
        let dir = self.part_dir(part);
        let segments = segments_in(&dir)?;
        let sealed_through = segments.last().map_or(0, |(name, _)| name.last);
        let mut open = Vec::new();
        for path in live_open_files(&dir, sealed_through)? {
            let length = fs::metadata(&path)?.len();
            open.push((path, length));
        }
        Ok(PartSnapshot {
            part: part.clone(),
            segments,
            open,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn signed(key: &SecretKey, record: &CaptureRecord) -> (Vec<u8>, [u8; 64]) {
        let encoded = record.encode();
        let signature = key.sign(&signed_message(&encoded)).to_bytes();
        (encoded, signature)
    }

    fn good_row(key: &SecretKey) -> (Part, Row) {
        let part = Part::whole_site("example.com");
        let document = b"<p>hello</p>".to_vec();
        let mut record = CaptureRecord::new("https://example.com/", 1, "r1");
        record.peer = ByteArray::from(*key.public().as_bytes());
        record.fingerprint = Some(ByteArray::from(sha256(&document)));
        let (encoded, signature) = signed(key, &record);
        let row = Row {
            part: part.to_string(),
            sequence: 1,
            capture_id: sha256(&encoded),
            record: encoded,
            signature,
            document: Some(document),
        };
        (part, row)
    }

    #[test]
    fn every_kind_of_damage_is_caught() {
        let key = SecretKey::generate();
        let other = SecretKey::generate();
        let (part, good) = good_row(&key);
        let mut changed_document = good.clone();
        changed_document.document = Some(b"<p>jello</p>".to_vec());
        let mut changed_record = good.clone();
        let last = changed_record.record.len() - 1;
        changed_record.record[last] ^= 1;
        changed_record.capture_id = sha256(&changed_record.record);
        let mut changed_signature = good.clone();
        changed_signature.signature[0] ^= 1;
        let mut signed_by_another = good.clone();
        signed_by_another.signature = other.sign(&signed_message(&good.record)).to_bytes();
        let mut lost_document = good.clone();
        lost_document.document = None;
        let mut empty_for_absent = good.clone();
        let mut record = CaptureRecord::decode(&good.record).unwrap();
        record.fingerprint = None;
        let (encoded, signature) = signed(&key, &record);
        empty_for_absent.capture_id = sha256(&encoded);
        empty_for_absent.record = encoded;
        empty_for_absent.signature = signature;
        empty_for_absent.document = Some(Vec::new());
        let mut unknown_version = good.clone();
        let mut record = CaptureRecord::decode(&good.record).unwrap();
        record.version = 7;
        let (encoded, signature) = signed(&key, &record);
        unknown_version.capture_id = sha256(&encoded);
        unknown_version.record = encoded;
        unknown_version.signature = signature;
        let mut padded = good.clone();
        padded.record.push(0);
        padded.capture_id = sha256(&padded.record);
        padded.signature = key.sign(&signed_message(&padded.record)).to_bytes();
        let mut wrong_part = good.clone();
        wrong_part.part = "example.org/".to_owned();
        for (name, row, sequence) in [
            ("changed document", &changed_document, 1),
            ("changed record with its id redone", &changed_record, 1),
            ("changed signature", &changed_signature, 1),
            ("signed by another key", &signed_by_another, 1),
            ("lost document", &lost_document, 1),
            ("empty document where none was kept", &empty_for_absent, 1),
            ("unknown version", &unknown_version, 1),
            ("extra bytes, signed", &padded, 1),
            ("wrong part", &wrong_part, 1),
            ("wrong place", &good, 2),
        ] {
            assert!(check_row(row, &part, sequence, true).is_err(), "{name}");
        }
    }
}
