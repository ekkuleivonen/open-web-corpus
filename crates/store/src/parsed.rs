use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use arrow_array::{Array, RecordBatch};
use arrow_select::concat::concat_batches;
use minicbor::{Decode, Encode, bytes::ByteArray};
use owc_parse::PARSER_VERSION;
use url::Url;

use crate::disk::{make_dirs, sync_dir};
use crate::fingerprint::{self, Evidence};
use crate::record::sha256;
use crate::rows_folder::{
    ALL_TABLES, MAX_BATCH_OUTPUT_BYTES, captures_batch, ids_of, parse_batch, stopped,
};
use crate::store::corrupt;
use crate::streams::{CAPTURE_FILE, Streams, batch_files, resume};
use crate::{RowsFile, RowsFormat, RowsPolicy, RowsTable, Segment, Stored, hex, read_rows_batches};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Encode, Decode)]
pub struct Key {
    #[n(0)]
    host: Vec<String>,
    #[n(1)]
    path: String,
    #[n(2)]
    query: Option<String>,
    #[n(3)]
    pub url: String,
    #[n(4)]
    pub capture: Option<(i64, ByteArray<32>)>,
}

impl Key {
    pub fn new(address: &str, capture: Option<(i64, [u8; 32])>) -> io::Result<Self> {
        let url = Url::parse(address).map_err(io::Error::other)?;
        Ok(Self {
            host: url
                .host_str()
                .unwrap_or_default()
                .rsplit('.')
                .map(String::from)
                .collect(),
            path: url.path().into(),
            query: url.query().map(String::from),
            url: address.into(),
            capture: capture.map(|(at, id)| (at, id.into())),
        })
    }

    pub fn host(&self) -> &[String] {
        &self.host
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }
}

#[derive(Encode, Decode)]
struct Capture {
    #[n(0)]
    key: Key,
    #[n(1)]
    bytes: u64,
    #[n(2)]
    document: bool,
}

impl Capture {
    fn new(row: &Stored) -> io::Result<Self> {
        Ok(Self {
            key: Key::new(
                &row.record.url,
                Some((row.record.observed_at, row.capture_id)),
            )?,
            bytes: 0,
            document: row.record.fingerprint.is_some(),
        })
    }

    fn id(&self) -> io::Result<String> {
        self.key
            .capture
            .as_ref()
            .map(|(_, id)| hex(id.as_slice()))
            .ok_or_else(|| corrupt("missing capture id".into()))
    }
}

fn boundary(captures: &mut [&Capture]) -> io::Result<Key> {
    captures.sort_unstable_by_key(|v| &v.key);
    let history = captures[0].key.url == captures[captures.len() - 1].key.url;
    let total = captures.iter().map(|v| v.bytes).sum::<u64>();
    let mut left = 0;
    let mut best = None;
    for pair in captures.windows(2) {
        left += pair[0].bytes;
        if pair[0].key == pair[1].key {
            return Err(corrupt("duplicate capture in parsed index".into()));
        }
        if history || pair[0].key.url != pair[1].key.url {
            let difference = left.abs_diff(total - left);
            if best.is_none_or(|(d, _)| difference < d) {
                best = Some((difference, &pair[1].key));
            }
        }
    }
    let mut key = best
        .ok_or_else(|| corrupt("no distinct captures to split".into()))?
        .1
        .clone();
    if !history {
        key.capture = None;
    }
    Ok(key)
}

#[derive(Encode, Decode)]
pub(crate) struct Summary {
    #[n(0)]
    pub first: Key,
    #[n(1)]
    pub last: Key,
    #[n(2)]
    sites: BTreeSet<String>,
    #[n(3)]
    digest: ByteArray<32>,
}

impl Summary {
    fn extend<'a>(
        prior: Option<Self>,
        captures: impl Iterator<Item = &'a Capture>,
    ) -> io::Result<Self> {
        let mut digest = blake3::Hasher::new();
        let mut summary = prior;
        if let Some(previous) = &summary {
            digest.update(previous.digest.as_slice());
        }
        for capture in captures {
            let key = &capture.key;
            let (_, id) = key
                .capture
                .ok_or_else(|| corrupt("missing capture id".into()))?;
            digest.update(id.as_slice());
            let current = summary.get_or_insert_with(|| Self {
                first: key.clone(),
                last: key.clone(),
                sites: BTreeSet::new(),
                digest: [0; 32].into(),
            });
            if key < &current.first {
                current.first = key.clone();
            }
            if key > &current.last {
                current.last = key.clone();
            }
            if let Some(host) = Url::parse(&key.url).map_err(io::Error::other)?.host_str()
                && let Some(site) = owc_address::site(host)
            {
                current.sites.insert(site);
            }
        }
        let mut summary = summary.ok_or_else(|| corrupt("empty parsed segment".into()))?;
        summary.digest = (*digest.finalize().as_bytes()).into();
        Ok(summary)
    }
}

#[derive(Encode, Decode)]
pub(crate) struct Batch {
    #[n(0)]
    id: u64,
    #[n(1)]
    pub archive: u64,
    #[n(2)]
    through: u64,
    #[n(3)]
    count: usize,
    #[n(4)]
    pub bytes: u64,
    #[n(5)]
    pub summary: Option<Summary>,
}

impl Batch {
    pub(crate) fn folder(&self, root: &Path) -> PathBuf {
        root.join(self.id.to_string())
    }

    pub fn files(&self, root: &Path) -> io::Result<Vec<RowsFile>> {
        let folder = self.folder(root);
        let files = batch_files(&folder)?;
        if files.iter().map(|f| f.bytes).sum::<u64>() != self.bytes {
            return Err(corrupt(format!("{} has changed size", folder.display())));
        }
        Ok(files)
    }

    fn captures(&self, root: &Path) -> io::Result<Vec<Capture>> {
        let folder = self.folder(root);
        let path = folder.join(CAPTURE_FILE);
        let captures: Vec<Capture> =
            minicbor::decode(&checked(&path)?).map_err(|_| damaged(&path))?;
        if captures.len() != self.count {
            return Err(corrupt(format!(
                "wrong capture count in {}",
                folder.display()
            )));
        }
        Ok(captures)
    }
}

#[derive(Default, Encode, Decode)]
pub(crate) struct Range {
    #[n(0)]
    lower: Option<Key>,
    #[n(1)]
    pub batches: Vec<Batch>,
    #[n(2)]
    pub streams: Option<Streams>,
}

impl Range {
    pub fn check_files(&self, root: &Path) -> io::Result<()> {
        for batch in &self.batches {
            let path = batch.folder(root).join(CAPTURE_FILE);
            if fs::metadata(&path)?.len() < 32 {
                return Err(damaged(&path));
            }
            batch.files(root)?;
        }
        if let Some(streams) = &self.streams {
            let folder = streams.folder(root);
            let path = folder.join(CAPTURE_FILE);
            if fs::metadata(&path)?.len() < streams.capture_bytes {
                return Err(damaged(&path));
            }
            for file in &streams.files {
                file.snapshot(&folder)?;
            }
        }
        Ok(())
    }

    pub fn count(&self) -> usize {
        self.batches.iter().map(|p| p.count).sum::<usize>()
            + self.streams.as_ref().map_or(0, |s| s.count)
    }

    fn bytes(&self) -> u64 {
        self.batches.iter().map(|p| p.bytes).sum::<u64>()
            + self.streams.as_ref().map_or(0, Streams::bytes)
    }
}

#[derive(Decode)]
struct ParquetIndex {
    #[n(0)]
    next: u64,
    #[n(1)]
    ranges: Vec<Range>,
    #[n(2)]
    origin: Option<ByteArray<32>>,
}

#[derive(Encode, Decode)]
#[cbor(map)]
pub(crate) struct Index {
    #[n(0)]
    next: u64,
    #[n(1)]
    pub ranges: Vec<Range>,
    #[n(2)]
    origin: Option<ByteArray<32>>,
    #[n(3)]
    pub through: BTreeMap<u64, u64>,
    #[n(4)]
    inputs: Option<Evidence>,
    #[cbor(skip)]
    pub root: PathBuf,
    #[cbor(skip)]
    head: PathBuf,
}

fn damaged(path: &Path) -> io::Error {
    corrupt(format!("{} is a damaged parsed index", path.display()))
}

const MAX_CONCAT_BYTES: usize = 256 << 20;

fn append_table(
    streams: &mut Streams,
    folder: &Path,
    table: RowsTable,
    batches: Vec<RecordBatch>,
    archive: u64,
    format: RowsFormat,
) -> io::Result<u64> {
    let mut added = 0u64;
    let mut pending = Vec::new();
    let mut pending_bytes = 0usize;
    let flush = |streams: &mut Streams, pending: &mut Vec<RecordBatch>| -> io::Result<u64> {
        if pending.is_empty() {
            return Ok(0);
        }
        let combined = if pending.len() == 1 {
            pending.pop().unwrap()
        } else {
            let combined =
                concat_batches(&table.schema(), pending.iter()).map_err(io::Error::other)?;
            pending.clear();
            combined
        };
        streams.append(folder, table, &combined, archive, format)
    };
    for batch in batches {
        let size = batch.get_array_memory_size();
        if !pending.is_empty() && pending_bytes.saturating_add(size) > MAX_CONCAT_BYTES {
            added += flush(streams, &mut pending)?;
            pending_bytes = 0;
        }
        pending_bytes = pending_bytes.saturating_add(size);
        pending.push(batch);
    }
    added += flush(streams, &mut pending)?;
    Ok(added)
}

pub(crate) fn checked(path: &Path) -> io::Result<Vec<u8>> {
    let mut data = fs::read(path).map_err(|e| corrupt(format!("{}: {e}", path.display())))?;
    let end = data.len().saturating_sub(32);
    let digest = sha256(&data[..end]);
    if digest != data[end..] {
        return Err(damaged(path));
    }
    data.truncate(end);
    Ok(data)
}

pub(crate) fn write(path: &Path, value: impl Encode<()>) -> io::Result<()> {
    let bytes = minicbor::to_vec(value).map_err(io::Error::other)?;
    let mut file = File::create(path)?;
    file.write_all(&bytes)?;
    file.write_all(&sha256(&bytes))?;
    file.sync_all()
}

impl Index {
    pub fn load(dir: &Path, segment: &Segment) -> io::Result<Self> {
        let root = dir
            .join("index/parsed")
            .join(segment.dir())
            .join(format!("v{PARSER_VERSION}"));
        let head = dir
            .join("parts")
            .join(segment.dir())
            .join(format!("parsed-v{PARSER_VERSION}"));
        if !head.try_exists()? && !root.try_exists()? {
            return Ok(Self {
                next: 0,
                origin: None,
                through: BTreeMap::new(),
                inputs: None,
                ranges: vec![Range::default()],
                root,
                head,
            });
        }
        let data = checked(&head)?;
        let mut index = match minicbor::decode::<Self>(&data) {
            Ok(index) => index,
            Err(_) => {
                let ParquetIndex {
                    next,
                    ranges,
                    origin,
                } = minicbor::decode(&data).map_err(|_| damaged(&head))?;
                let mut through = BTreeMap::new();
                for batch in ranges.iter().flat_map(|range| &range.batches) {
                    let last = through.entry(batch.archive).or_insert(0);
                    *last = batch.through.max(*last);
                }
                return Ok(Self {
                    next,
                    origin,
                    ranges,
                    through,
                    inputs: None,
                    root,
                    head,
                });
            }
        };
        index.root = root;
        index.head = head;
        Ok(index)
    }

    pub(crate) fn writable(&self, peer: iroh_base::EndpointId) -> bool {
        self.origin.is_none_or(|id| *id == *peer.as_bytes())
    }

    pub fn describe(
        &mut self,
        dir: &Path,
        segment: &Segment,
        stop: &AtomicBool,
    ) -> io::Result<bool> {
        if self.origin.is_some() && (self.inputs.is_some() || self.through.is_empty()) {
            return Ok(false);
        }
        if self.origin.is_none() {
            self.origin = Some((*owc_keys::load(dir)?.public().as_bytes()).into());
            for batch in self.ranges.iter_mut().flat_map(|r| &mut r.batches) {
                batch.summary = Some(Summary::extend(None, batch.captures(&self.root)?.iter())?);
            }
        }
        if self.next != 0 {
            if self.inputs.is_none() {
                self.inputs = Some(self.ready(segment, stop)?.finish());
            }
            self.publish()?;
        }
        Ok(self.next != 0)
    }

    pub(crate) fn each_id(
        &self,
        mut take: impl FnMut([u8; 32]) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut record = |capture: Capture| {
            let (_, id) = capture
                .key
                .capture
                .ok_or_else(|| corrupt("missing capture id".into()))?;
            take(*id)
        };
        for range in &self.ranges {
            range.check_files(&self.root)?;
            for batch in &range.batches {
                let captures = batch.captures(&self.root)?;
                let summary = Summary::extend(None, captures.iter())?;
                if batch
                    .summary
                    .as_ref()
                    .is_none_or(|s| s.digest != summary.digest)
                {
                    return Err(damaged(&batch.folder(&self.root).join(CAPTURE_FILE)));
                }
                for capture in captures {
                    record(capture)?;
                }
            }
            if let Some(streams) = &range.streams {
                streams.each_capture(&streams.folder(&self.root), |_, capture| record(capture))?;
            }
        }
        Ok(())
    }

    fn publish(&self) -> io::Result<()> {
        let tmp = self.head.with_extension("tmp");
        write(&tmp, self)?;
        if self.next > 0 {
            sync_dir(&self.root)?;
        }
        fs::rename(tmp, &self.head)?;
        sync_dir(self.head.parent().unwrap())
    }

    pub fn recover(&self) -> io::Result<Vec<PathBuf>> {
        if self.next == 0 && !self.root.try_exists()? {
            return Ok(Vec::new());
        }
        sync_dir(self.head.parent().unwrap())?;
        let mut live: HashSet<_> = self
            .ranges
            .iter()
            .flat_map(|r| &r.batches)
            .map(|p| p.id)
            .collect();
        let mut unused = Vec::new();
        for range in &self.ranges {
            for batch in &range.batches {
                batch.files(&self.root)?;
            }
            if let Some(streams) = &range.streams {
                live.insert(streams.id);
                streams.recover(&self.root, &mut unused)?;
            }
        }
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if let Ok(id) = entry.file_name().to_string_lossy().parse::<u64>()
                && !live.contains(&id)
                && entry.file_type()?.is_dir()
            {
                unused.push(entry.path());
            }
        }
        Ok(unused)
    }

    pub fn previous_versions(&self) -> io::Result<Vec<PathBuf>> {
        let mut old = Vec::new();
        for version in 0..PARSER_VERSION {
            let folder = self.root.with_file_name(format!("v{version}"));
            let head = self.head.with_file_name(format!("parsed-v{version}"));
            if folder.is_dir() {
                old.push(folder);
            }
            if head.is_file() {
                old.push(head);
            }
        }
        if !old.is_empty() {
            old.extend(self.recover()?);
        }
        Ok(old)
    }

    fn streams(&mut self, at: usize) -> io::Result<&mut Streams> {
        let range = &mut self.ranges[at];
        if range.streams.is_none() {
            loop {
                let id = self.next;
                self.next += 1;
                let folder = self.root.join(id.to_string());
                match fs::create_dir(&folder) {
                    Ok(()) => {
                        File::create_new(folder.join(CAPTURE_FILE))?;
                        range.streams = Some(Streams::new(id));
                        break;
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(range.streams.as_mut().unwrap())
    }

    fn route(&self, key: &Key) -> usize {
        self.ranges
            .partition_point(|range| range.lower.as_ref().is_none_or(|lower| lower <= key))
            - 1
    }

    fn prepare(&self) -> io::Result<()> {
        if self.next == 0 {
            self.publish()?;
            make_dirs(&self.root)?;
        }
        Ok(())
    }

    fn ready(&self, segment: &Segment, stop: &AtomicBool) -> io::Result<fingerprint::Builder> {
        if let Some(evidence) = &self.inputs {
            return evidence.resume();
        }
        let mut inputs = fingerprint::Builder::default();
        if !self.through.is_empty() {
            let mut visits = fingerprint::Fingerprint::default();
            self.each_id(|id| {
                if stop.load(Ordering::Relaxed) {
                    return Err(stopped());
                }
                visits.insert([0; 32], id);
                Ok(())
            })?;
            let mut archived = fingerprint::Fingerprint::default();
            for archive in crate::chunk::index_chunks_in(self.head.parent().unwrap())? {
                let Some(&through) = self.through.get(&archive.name.first) else {
                    continue;
                };
                let mut records = crate::Records::open(segment, &archive, crate::Bodies::None)?;
                while records.cursor.next <= through {
                    if stop.load(Ordering::Relaxed) {
                        return Err(stopped());
                    }
                    let row = records.read()?.ok_or_else(|| damaged(&archive.path))?;
                    archived.insert([0; 32], row.capture_id);
                    inputs.record(segment, &row.record, row.capture_id);
                }
            }
            if visits != archived {
                return Err(damaged(&self.head));
            }
        }
        Ok(inputs)
    }

    pub fn append_batch(
        &mut self,
        segment: &Segment,
        archive: u64,
        mut rows: Vec<Stored>,
        policy: &RowsPolicy,
        stop: &AtomicBool,
    ) -> io::Result<Vec<Stored>> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        self.prepare()?;
        if let Some(pause) = &policy.pause_indexing {
            while pause.load(Ordering::Relaxed) {
                if stop.load(Ordering::Relaxed) {
                    return Err(stopped());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let mut inputs = self.ready(segment, stop)?;
        let max_output_bytes = MAX_BATCH_OUTPUT_BYTES.min(
            usize::try_from(policy.stream_bytes.min(policy.split_bytes))
                .unwrap_or(MAX_BATCH_OUTPUT_BYTES)
                .max(1),
        );
        let built = parse_batch(&rows, policy.parse_limits, max_output_bytes, stop)?;
        let leftover = rows.split_off(built.len());
        struct Group {
            captures: Vec<(Capture, u64)>,
            rows: Vec<Stored>,
            tables: [Vec<RecordBatch>; ALL_TABLES.len()],
        }
        let mut groups: BTreeMap<usize, Group> = BTreeMap::new();
        let mut through = 0;
        for (row, built) in rows.into_iter().zip(built) {
            through = row.sequence;
            inputs.record(segment, &row.record, row.capture_id);
            let capture = Capture::new(&row)?;
            let at = self.route(&capture.key);
            let group = groups.entry(at).or_insert_with(|| Group {
                captures: Vec::new(),
                rows: Vec::new(),
                tables: Default::default(),
            });
            let mut weight = 256u64;
            if let Some(built) = built {
                weight = weight.saturating_add(built.weight);
                for (table, batch) in built.batches {
                    group.tables[table as usize].push(batch);
                }
            }
            group.captures.push((capture, weight));
            group.rows.push(row);
        }
        let root = self.root.clone();
        for (at, mut group) in groups {
            let refs: Vec<&Stored> = group.rows.iter().collect();
            group.tables[RowsTable::Captures as usize].push(captures_batch(segment, &refs)?);
            let streams = self.streams(at)?;
            let folder = streams.folder(&root);
            let mut added = 0u64;
            for table in ALL_TABLES {
                let batches = std::mem::take(&mut group.tables[table as usize]);
                if batches.is_empty() {
                    continue;
                }
                added += append_table(
                    streams,
                    &folder,
                    table,
                    batches,
                    archive,
                    RowsFormat::Open(policy.time()),
                )?;
            }
            let total_weight: u64 = group.captures.iter().map(|(_, w)| *w).sum();
            let mut remaining = added;
            let last_weighted = group.captures.iter().rposition(|(_, w)| *w > 0);
            let committed: Vec<(u64, Capture)> = group
                .captures
                .into_iter()
                .enumerate()
                .map(|(index, (mut capture, weight))| {
                    if weight > 0 {
                        let share = if Some(index) == last_weighted {
                            remaining
                        } else {
                            let part = ((u128::from(added) * u128::from(weight))
                                / u128::from(total_weight))
                                as u64;
                            part.min(remaining)
                        };
                        remaining -= share;
                        capture.bytes = share;
                    }
                    (archive, capture)
                })
                .collect();
            streams.commit(&folder, &committed)?;
        }
        self.inputs = Some(inputs.finish());
        self.through.insert(archive, through);
        self.publish()?;
        Ok(leftover)
    }

    fn distribute(
        &mut self,
        captures: Vec<(u64, Capture)>,
        files: &[RowsFile],
        stop: &AtomicBool,
    ) -> io::Result<()> {
        let mut groups = BTreeMap::<usize, Vec<_>>::new();
        for (archive, mut capture) in captures {
            capture.bytes = 0;
            groups
                .entry(self.route(&capture.key))
                .or_default()
                .push((archive, capture));
        }
        let root = self.root.clone();
        let mut wanted = HashMap::new();
        for (&at, group) in &mut groups {
            self.streams(at)?;
            for (archive, capture) in group {
                if wanted
                    .insert(
                        capture.id()?,
                        (
                            at,
                            *archive,
                            &mut capture.bytes,
                            capture.document,
                            false,
                            false,
                        ),
                    )
                    .is_some()
                {
                    return Err(corrupt("duplicate capture in parsed index".into()));
                }
            }
        }
        for file in files {
            for batch in read_rows_batches(file, None, 8192)? {
                if stop.load(Ordering::Relaxed) {
                    return Err(stopped());
                }
                let batch = batch?;
                let ids = ids_of(&batch)?;
                let mut first = 0;
                while first < ids.len() {
                    let id = ids.value(first);
                    let mut end = first + 1;
                    while end < ids.len() && ids.value(end) == id {
                        end += 1;
                    }
                    let Some((at, archive, bytes, has_doc, seen_capture, seen_doc)) =
                        wanted.get_mut(id)
                    else {
                        return Err(corrupt(format!(
                            "unexpected capture in {}",
                            file.path.display()
                        )));
                    };
                    if file.table == RowsTable::Captures {
                        if *seen_capture || end != first + 1 {
                            return Err(corrupt(format!(
                                "duplicate capture in {}",
                                file.path.display()
                            )));
                        }
                        *seen_capture = true;
                    }
                    if file.table == RowsTable::Documents {
                        if !*has_doc || *seen_doc || end != first + 1 {
                            return Err(corrupt(format!(
                                "duplicate document in {}",
                                file.path.display()
                            )));
                        }
                        *seen_doc = true;
                    }
                    let streams = self.streams(*at)?;
                    **bytes += streams.append(
                        &streams.folder(&root),
                        file.table,
                        &batch.slice(first, end - first),
                        *archive,
                        file.format,
                    )?;
                    first = end;
                }
            }
        }
        if wanted
            .values()
            .any(|(_, _, _, has_doc, seen_capture, seen_doc)| {
                !seen_capture || (*has_doc && !seen_doc)
            })
        {
            return Err(corrupt(
                "missing captures or documents in parsed index".into(),
            ));
        }
        for (at, captures) in groups {
            let streams = self.streams(at)?;
            streams.commit(&streams.folder(&root), &captures)?;
        }
        Ok(())
    }

    pub fn deadline(&self, policy: &RowsPolicy) -> Option<Duration> {
        self.ranges
            .iter()
            .filter_map(|r| r.streams.as_ref()?.deadline(policy))
            .min()
    }

    pub fn seal(
        &mut self,
        policy: &RowsPolicy,
        stop: &AtomicBool,
    ) -> io::Result<Option<Vec<PathBuf>>> {
        let mut retired = Vec::new();
        let mut changed = false;
        for range in &mut self.ranges {
            if let Some(streams) = &mut range.streams {
                changed |= streams.seal(&self.root, policy, stop, &mut retired)?;
            }
        }
        if !changed {
            return Ok(None);
        }
        self.publish()?;
        Ok(Some(retired))
    }

    pub fn split(&mut self, policy: &RowsPolicy, stop: &AtomicBool) -> io::Result<Vec<PathBuf>> {
        let mut retired = Vec::new();
        while let Some(at) = self
            .ranges
            .iter()
            .position(|range| range.bytes() >= policy.split_bytes && range.count() > 1)
        {
            if stop.load(Ordering::Relaxed) {
                return Err(stopped());
            }
            let range = self.ranges.remove(at);
            let mut captures = Vec::new();
            let mut files = Vec::new();
            for batch in range.batches {
                captures.extend(
                    batch
                        .captures(&self.root)?
                        .into_iter()
                        .map(|v| (batch.archive, v)),
                );
                files.extend(batch.files(&self.root)?);
                retired.push(batch.folder(&self.root));
            }
            if let Some(streams) = range.streams {
                let folder = streams.folder(&self.root);
                streams.each_capture(&folder, |archive, capture| {
                    captures.push((archive, capture));
                    Ok(())
                })?;
                for file in &streams.files {
                    files.push(file.snapshot(&folder)?);
                }
                retired.push(folder);
            }
            let cut = boundary(&mut captures.iter().map(|(_, v)| v).collect::<Vec<_>>())?;
            self.ranges.splice(
                at..at,
                [
                    Range {
                        lower: range.lower,
                        ..Default::default()
                    },
                    Range {
                        lower: Some(cut),
                        ..Default::default()
                    },
                ],
            );
            self.distribute(captures, &files, stop)?;
            for range in &mut self.ranges[at..at + 2] {
                if let Some(streams) = &mut range.streams {
                    streams.seal(&self.root, policy, stop, &mut retired)?;
                }
            }
        }
        if !retired.is_empty() {
            self.publish()?;
        }
        Ok(retired)
    }
}

impl Streams {
    fn commit(&mut self, folder: &Path, captures: &[(u64, Capture)]) -> io::Result<()> {
        self.summary = Some(Summary::extend(
            self.summary.take(),
            captures.iter().map(|(_, capture)| capture),
        )?);
        let bytes = minicbor::to_vec(captures).map_err(io::Error::other)?;
        let mut file = resume(&folder.join(CAPTURE_FILE), self.capture_bytes)?;
        file.write_all(&bytes)?;
        file.write_all(&sha256(&bytes))?;
        file.sync_all()?;
        self.capture_bytes += bytes.len() as u64 + 32;
        self.count += captures.len();
        self.sync(folder)
    }

    fn each_capture(
        &self,
        folder: &Path,
        mut take: impl FnMut(u64, Capture) -> io::Result<()>,
    ) -> io::Result<()> {
        let path = folder.join(CAPTURE_FILE);
        let mut data = Vec::new();
        File::open(&path)?
            .take(self.capture_bytes)
            .read_to_end(&mut data)?;
        let error = || damaged(&path);
        let mut decoder = minicbor::Decoder::new(&data);
        let mut count = 0;
        let mut digest: Option<[u8; 32]> = None;
        while decoder.position() < data.len() {
            let start = decoder.position();
            let batch: Vec<(u64, Capture)> = decoder.decode().map_err(|_| error())?;
            let end = decoder.position();
            if data.get(end..end + 32) != Some(&sha256(&data[start..end])) {
                return Err(error());
            }
            decoder.set_position(end + 32);
            count += batch.len();
            let mut hash = blake3::Hasher::new();
            if let Some(previous) = digest {
                hash.update(&previous);
            }
            for (archive, capture) in batch {
                let (_, id) = capture.key.capture.ok_or_else(error)?;
                hash.update(id.as_slice());
                take(archive, capture)?;
            }
            digest = Some(*hash.finalize().as_bytes());
        }
        if count != self.count
            || data.len() as u64 != self.capture_bytes
            || digest != self.summary.as_ref().map(|s| *s.digest)
        {
            return Err(error());
        }
        Ok(())
    }
}

pub fn parsed_source(origin: &[u8; 32], scope: &[u8; 32]) -> [u8; 32] {
    *blake3::keyed_hash(origin, scope).as_bytes()
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct ParsedRange {
    #[n(0)]
    pub id: [u8; 32],
    #[n(1)]
    pub version: [u8; 32],
    #[n(2)]
    pub first: Key,
    #[n(3)]
    pub last: Key,
    #[n(4)]
    pub sites: BTreeSet<String>,
    #[n(5)]
    pub bytes: u64,
    #[n(6)]
    pub captures: u64,
}

pub struct Published {
    pub inputs: Option<(Evidence, Evidence)>,
    pub source: [u8; 32],
    pub origin: [u8; 32],
    pub scope: [u8; 32],
    pub pending_sites: Option<BTreeSet<String>>,
    pub segment: Segment,
    pub committed: u64,
    pub ready: u64,
    pub ranges: Vec<ParsedRange>,
}

impl Index {
    pub fn published(
        &self,
        dir: &Path,
        segment: &Segment,
        committed: u64,
        ready: u64,
    ) -> io::Result<Published> {
        let origin = match self.origin {
            Some(id) => *id,
            None => *owc_keys::load(dir)?.public().as_bytes(),
        };
        let scope = sha256(
            &minicbor::to_vec(("owc:parsed:origin:v1", &segment.site, &segment.prefix))
                .map_err(io::Error::other)?,
        );
        let source = parsed_source(&origin, &scope);
        let head = crate::chunk::Checkpoint::read(self.head.parent().unwrap())?;
        let inputs = match (head.as_ref().and_then(|h| h.inputs.as_ref()), &self.inputs) {
            (Some(all), Some(parsed)) if all.count == committed => {
                if parsed.count != ready || (ready == committed && all != parsed) {
                    return Err(damaged(&self.head));
                }
                Some((all.clone(), parsed.clone()))
            }
            (Some(all), None) if ready == 0 && all.count == committed => {
                Some((all.clone(), fingerprint::Builder::default().finish()))
            }
            _ => None,
        };
        let pending_sites = if ready < committed {
            head.and_then(|head| head.sites)
        } else {
            Some(BTreeSet::new())
        };
        let mut ranges = Vec::new();
        for (i, range) in self.ranges.iter().enumerate() {
            if range.count() == 0 {
                continue;
            }
            let mut sites = BTreeSet::from([segment.site.clone()]);
            let mut version = blake3::Hasher::new();
            version.update(&PARSER_VERSION.to_be_bytes());
            let mut bounds = None;
            let summaries = range
                .batches
                .iter()
                .map(|p| &p.summary)
                .chain(range.streams.iter().map(|s| &s.summary));
            for summary in summaries {
                let summary = summary
                    .as_ref()
                    .ok_or_else(|| corrupt("parsed descriptions not built".into()))?;
                let (first, last) = bounds.get_or_insert((&summary.first, &summary.last));
                *first = (*first).min(&summary.first);
                *last = (*last).max(&summary.last);
                sites.extend(summary.sites.iter().cloned());
                version.update(summary.digest.as_slice());
            }
            if let Some(streams) = &range.streams {
                version.update(&minicbor::to_vec(&streams.files).map_err(io::Error::other)?);
            }
            let (first, last) = bounds.unwrap();
            let upper = self.ranges.get(i + 1).and_then(|r| r.lower.as_ref());
            let id =
                sha256(&minicbor::to_vec((source, &range.lower, upper)).map_err(io::Error::other)?);
            ranges.push(ParsedRange {
                id,
                version: *version.finalize().as_bytes(),
                first: first.clone(),
                last: last.clone(),
                sites,
                bytes: range.bytes(),
                captures: range.count() as u64,
            });
        }
        if ranges.iter().map(|r| r.captures).sum::<u64>() != ready {
            return Err(corrupt(format!("wrong parsed coverage for {segment}")));
        }
        Ok(Published {
            inputs,
            source,
            origin,
            scope,
            pending_sites,
            segment: segment.clone(),
            committed,
            ready,
            ranges,
        })
    }
}
