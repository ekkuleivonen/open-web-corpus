use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use arrow_array::Array;
use minicbor::{Decode, Encode, bytes::ByteArray};
use owc_parse::{PARSER_VERSION, ParseProgram};
use url::Url;

use crate::disk::{make_dirs, sync_dir};
use crate::record::sha256;
use crate::rows_folder::{ids_of, parse_visit, stopped};
use crate::segment::Archive;
use crate::store::corrupt;
use crate::streams::{Streams, legacy_files, resume};
use crate::{Part, RowsFile, RowsPolicy, RowsTable, Stored, hex, read_rows_batches};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Encode, Decode)]
struct Key {
    #[n(0)]
    host: Vec<String>,
    #[n(1)]
    path: String,
    #[n(2)]
    query: Option<String>,
    #[n(3)]
    url: String,
    #[n(4)]
    visit: Option<(i64, ByteArray<32>)>,
}

impl Key {
    fn of(stored: &Stored) -> io::Result<Self> {
        let url = Url::parse(&stored.record.url).map_err(io::Error::other)?;
        Ok(Self {
            host: url
                .host_str()
                .unwrap_or_default()
                .rsplit('.')
                .map(String::from)
                .collect(),
            path: url.path().into(),
            query: url.query().map(String::from),
            url: stored.record.url.clone(),
            visit: Some((stored.record.observed_at, stored.capture_id.into())),
        })
    }
}

#[derive(Encode, Decode)]
struct Visit {
    #[n(0)]
    key: Key,
    #[n(1)]
    bytes: u64,
    #[n(2)]
    document: bool,
}

impl Visit {
    fn new(row: &Stored) -> io::Result<Self> {
        Ok(Self {
            key: Key::of(row)?,
            bytes: 0,
            document: row.record.fingerprint.is_some(),
        })
    }

    fn id(&self) -> io::Result<String> {
        self.key
            .visit
            .as_ref()
            .map(|(_, id)| hex(id.as_slice()))
            .ok_or_else(|| corrupt("missing capture id".into()))
    }
}

fn boundary(visits: &mut [&Visit]) -> io::Result<Key> {
    visits.sort_unstable_by_key(|v| &v.key);
    let history = visits[0].key.url == visits[visits.len() - 1].key.url;
    let total = visits.iter().map(|v| v.bytes).sum::<u64>();
    let mut left = 0;
    let mut best = None;
    for pair in visits.windows(2) {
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
        .ok_or_else(|| corrupt("no distinct visits to split".into()))?
        .1
        .clone();
    if !history {
        key.visit = None;
    }
    Ok(key)
}

#[derive(Encode, Decode)]
pub(crate) struct Piece {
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
}

impl Piece {
    fn folder(&self, root: &Path) -> PathBuf {
        root.join(self.id.to_string())
    }

    pub fn files(&self, root: &Path) -> io::Result<Vec<RowsFile>> {
        let folder = self.folder(root);
        let files = legacy_files(&folder)?;
        if files.iter().map(|f| f.bytes).sum::<u64>() != self.bytes {
            return Err(corrupt(format!("{} has changed size", folder.display())));
        }
        Ok(files)
    }

    fn visits(&self, root: &Path) -> io::Result<Vec<Visit>> {
        let folder = self.folder(root);
        let path = folder.join("visits");
        let visits: Vec<Visit> = minicbor::decode(&checked(&path)?).map_err(|_| damaged(&path))?;
        if visits.len() != self.count {
            return Err(corrupt(format!(
                "wrong visit count in {}",
                folder.display()
            )));
        }
        Ok(visits)
    }
}

#[derive(Default, Encode, Decode)]
pub(crate) struct Range {
    #[n(0)]
    lower: Option<Key>,
    #[n(1)]
    pub pieces: Vec<Piece>,
    #[n(2)]
    pub streams: Option<Streams>,
}

impl Range {
    fn full(&self, threshold: u64) -> bool {
        let bytes = self.pieces.iter().map(|p| p.bytes).sum::<u64>()
            + self.streams.as_ref().map_or(0, Streams::bytes);
        let count = self.pieces.iter().map(|p| p.count).sum::<usize>()
            + self.streams.as_ref().map_or(0, |s| s.count);
        bytes >= threshold && count > 1
    }
}

#[derive(Encode, Decode)]
#[cbor(map)]
pub(crate) struct Index {
    #[n(0)]
    next: u64,
    #[n(1)]
    pub ranges: Vec<Range>,
    #[n(2)]
    pub through: BTreeMap<u64, u64>,
    #[cbor(skip)]
    pub root: PathBuf,
    #[cbor(skip)]
    head: PathBuf,
}

fn damaged(path: &Path) -> io::Error {
    corrupt(format!("{} is a damaged parsed index", path.display()))
}

fn checked(path: &Path) -> io::Result<Vec<u8>> {
    let mut data = fs::read(path).map_err(|e| corrupt(format!("{}: {e}", path.display())))?;
    let end = data.len().saturating_sub(32);
    if sha256(&data[..end]) != data[end..] {
        return Err(damaged(path));
    }
    data.truncate(end);
    Ok(data)
}

fn write(path: &Path, value: impl Encode<()>) -> io::Result<()> {
    let bytes = minicbor::to_vec(value).map_err(io::Error::other)?;
    let mut file = File::create(path)?;
    file.write_all(&bytes)?;
    file.write_all(&sha256(&bytes))?;
    file.sync_all()
}

impl Index {
    pub fn load(dir: &Path, part: &Part) -> io::Result<Self> {
        let root = dir
            .join("index/parsed")
            .join(part.dir())
            .join(format!("v{PARSER_VERSION}"));
        let head = dir
            .join("parts")
            .join(part.dir())
            .join(format!("parsed-v{PARSER_VERSION}"));
        if !head.try_exists()? && !root.try_exists()? {
            return Ok(Self {
                next: 0,
                through: BTreeMap::new(),
                ranges: vec![Range::default()],
                root,
                head,
            });
        }
        let data = checked(&head)?;
        let mut index = match minicbor::decode::<Self>(&data) {
            Ok(index) => index,
            Err(_) => {
                let (next, ranges): (u64, Vec<Range>) =
                    minicbor::decode(&data).map_err(|_| damaged(&head))?;
                let mut through = BTreeMap::new();
                for piece in ranges.iter().flat_map(|range| &range.pieces) {
                    let last = through.entry(piece.archive).or_insert(0);
                    *last = piece.through.max(*last);
                }
                return Ok(Self {
                    next,
                    ranges,
                    through,
                    root,
                    head,
                });
            }
        };
        index.root = root;
        index.head = head;
        Ok(index)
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
            .flat_map(|r| &r.pieces)
            .map(|p| p.id)
            .collect();
        let mut unused = Vec::new();
        for range in &self.ranges {
            for piece in &range.pieces {
                piece.files(&self.root)?;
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

    pub fn previous_versions(&self, archives: &[Archive]) -> io::Result<Vec<PathBuf>> {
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
        for archive in archives.iter().filter(|a| a.length.is_none()) {
            let stem = archive.name.stem();
            for version in 0..=PARSER_VERSION {
                let folder = archive
                    .path
                    .with_file_name(format!("rows-v{version}-{stem}"));
                if folder.is_dir() {
                    old.push(folder);
                }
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
                        File::create_new(folder.join("visits"))?;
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

    pub fn append(
        &mut self,
        archive: u64,
        row: Stored,
        program: &ParseProgram,
        policy: &RowsPolicy,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        self.prepare()?;
        let through = row.sequence;
        let mut visit = Visit::new(&row)?;
        let at = self.route(&visit.key);
        let root = self.root.clone();
        let streams = self.streams(at)?;
        let folder = streams.folder(&root);
        parse_visit(row, program, stop, |table, batch| {
            visit.bytes += streams.append(&folder, table, &batch, archive, policy)?;
            Ok(())
        })?;
        streams.commit(&folder, &[(archive, visit)])?;
        self.through.insert(archive, through);
        self.publish()
    }

    pub fn import(
        &mut self,
        archive: u64,
        rows: &[Stored],
        source: &Path,
        policy: &RowsPolicy,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        self.prepare()?;
        let visits = rows
            .iter()
            .map(|row| Ok((archive, Visit::new(row)?)))
            .collect::<io::Result<_>>()?;
        self.distribute(visits, &legacy_files(source)?, policy, stop)?;
        self.through.insert(archive, rows.last().unwrap().sequence);
        self.publish()
    }

    fn distribute(
        &mut self,
        visits: Vec<(u64, Visit)>,
        files: &[RowsFile],
        policy: &RowsPolicy,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        let mut groups = BTreeMap::<usize, Vec<_>>::new();
        for (archive, mut visit) in visits {
            visit.bytes = 0;
            groups
                .entry(self.route(&visit.key))
                .or_default()
                .push((archive, visit));
        }
        let root = self.root.clone();
        let mut wanted = HashMap::new();
        for (&at, group) in &mut groups {
            self.streams(at)?;
            for (archive, visit) in group {
                if visit.document
                    && wanted
                        .insert(visit.id()?, (at, *archive, &mut visit.bytes, false))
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
                    let Some((at, archive, bytes, seen)) = wanted.get_mut(id) else {
                        return Err(corrupt(format!(
                            "unexpected capture in {}",
                            file.path.display()
                        )));
                    };
                    if file.table == RowsTable::Documents {
                        if *seen || end != first + 1 {
                            return Err(corrupt(format!(
                                "duplicate document in {}",
                                file.path.display()
                            )));
                        }
                        *seen = true;
                    }
                    let streams = self.streams(*at)?;
                    **bytes += streams.append(
                        &streams.folder(&root),
                        file.table,
                        &batch.slice(first, end - first),
                        *archive,
                        policy,
                    )?;
                    first = end;
                }
            }
        }
        if wanted.values().any(|(_, _, _, seen)| !seen) {
            return Err(corrupt("missing documents in parsed index".into()));
        }
        for (at, visits) in groups {
            let streams = self.streams(at)?;
            streams.commit(&streams.folder(&root), &visits)?;
        }
        Ok(())
    }

    pub fn deadline(&self, policy: &RowsPolicy) -> Option<Duration> {
        self.ranges
            .iter()
            .filter_map(|r| r.streams.as_ref()?.deadline(policy))
            .min()
    }

    pub fn maintain(&mut self, policy: &RowsPolicy, stop: &AtomicBool) -> io::Result<Vec<PathBuf>> {
        let mut retired = Vec::new();
        let mut changed = false;
        for range in &mut self.ranges {
            if let Some(streams) = &mut range.streams {
                changed |= streams.seal(&self.root, policy, stop, &mut retired)?;
            }
        }
        while let Some(at) = self
            .ranges
            .iter()
            .position(|range| range.full(policy.split_bytes))
        {
            if stop.load(Ordering::Relaxed) {
                return Err(stopped());
            }
            let range = self.ranges.remove(at);
            let mut visits = Vec::new();
            let mut files = Vec::new();
            for piece in range.pieces {
                visits.extend(
                    piece
                        .visits(&self.root)?
                        .into_iter()
                        .map(|v| (piece.archive, v)),
                );
                files.extend(piece.files(&self.root)?);
                retired.push(piece.folder(&self.root));
            }
            if let Some(streams) = range.streams {
                let folder = streams.folder(&self.root);
                visits.extend(streams.visits(&folder)?);
                for file in &streams.files {
                    files.push(file.snapshot(&folder)?);
                }
                retired.push(folder);
            }
            let cut = boundary(&mut visits.iter().map(|(_, v)| v).collect::<Vec<_>>())?;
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
            self.distribute(visits, &files, policy, stop)?;
            for range in &mut self.ranges[at..at + 2] {
                if let Some(streams) = &mut range.streams {
                    streams.seal(&self.root, policy, stop, &mut retired)?;
                }
            }
            changed = true;
        }
        if changed {
            self.publish()?;
        }
        Ok(retired)
    }
}

impl Streams {
    fn commit(&mut self, folder: &Path, visits: &[(u64, Visit)]) -> io::Result<()> {
        let bytes = minicbor::to_vec(visits).map_err(io::Error::other)?;
        let mut file = resume(&folder.join("visits"), self.visit_bytes)?;
        file.write_all(&bytes)?;
        file.write_all(&sha256(&bytes))?;
        file.sync_all()?;
        self.visit_bytes += bytes.len() as u64 + 32;
        self.count += visits.len();
        self.sync(folder)
    }

    fn visits(&self, folder: &Path) -> io::Result<Vec<(u64, Visit)>> {
        let path = folder.join("visits");
        let mut data = Vec::new();
        File::open(&path)?
            .take(self.visit_bytes)
            .read_to_end(&mut data)?;
        let error = || damaged(&path);
        let mut decoder = minicbor::Decoder::new(&data);
        let mut visits = Vec::new();
        while decoder.position() < data.len() {
            let start = decoder.position();
            let batch: Vec<(u64, Visit)> = decoder.decode().map_err(|_| error())?;
            let end = decoder.position();
            if data.get(end..end + 32) != Some(&sha256(&data[start..end])) {
                return Err(error());
            }
            decoder.set_position(end + 32);
            visits.extend(batch);
        }
        if visits.len() != self.count || data.len() as u64 != self.visit_bytes {
            return Err(error());
        }
        Ok(visits)
    }
}
