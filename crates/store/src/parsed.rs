use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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
use crate::{Part, RowsFile, RowsFormat, RowsPolicy, RowsTable, Stored, hex, read_rows_batches};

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
    pub visit: Option<(i64, ByteArray<32>)>,
}

impl Key {
    pub fn new(address: &str, visit: Option<(i64, [u8; 32])>) -> io::Result<Self> {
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
            visit: visit.map(|(at, id)| (at, id.into())),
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
pub(crate) struct Summary {
    #[n(0)]
    first: Key,
    #[n(1)]
    last: Key,
    #[n(2)]
    sites: BTreeSet<String>,
    #[n(3)]
    digest: ByteArray<32>,
}

impl Summary {
    fn extend<'a>(
        prior: Option<Self>,
        visits: impl Iterator<Item = &'a Visit>,
    ) -> io::Result<Self> {
        let mut digest = blake3::Hasher::new();
        let mut summary = prior;
        if let Some(previous) = &summary {
            digest.update(previous.digest.as_slice());
        }
        for visit in visits {
            let key = &visit.key;
            let (_, id) = key
                .visit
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
        let mut summary = summary.ok_or_else(|| corrupt("empty parsed part".into()))?;
        summary.digest = (*digest.finalize().as_bytes()).into();
        Ok(summary)
    }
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
    #[n(5)]
    summary: Option<Summary>,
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
        let visits: Vec<Visit> =
            minicbor::decode(&checked(&path)?.0).map_err(|_| damaged(&path))?;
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
    pub fn check_files(&self, root: &Path) -> io::Result<()> {
        for piece in &self.pieces {
            piece.files(root)?;
        }
        if let Some(streams) = &self.streams {
            let folder = streams.folder(root);
            for file in &streams.files {
                file.snapshot(&folder)?;
            }
        }
        Ok(())
    }

    pub fn count(&self) -> usize {
        self.pieces.iter().map(|p| p.count).sum::<usize>()
            + self.streams.as_ref().map_or(0, |s| s.count)
    }

    fn bytes(&self) -> u64 {
        self.pieces.iter().map(|p| p.bytes).sum::<u64>()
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
    #[cbor(skip)]
    pub root: PathBuf,
    #[cbor(skip)]
    head: PathBuf,
    #[cbor(skip)]
    digest: [u8; 32],
}

fn damaged(path: &Path) -> io::Error {
    corrupt(format!("{} is a damaged parsed index", path.display()))
}

pub(crate) fn checked(path: &Path) -> io::Result<(Vec<u8>, [u8; 32])> {
    let mut data = fs::read(path).map_err(|e| corrupt(format!("{}: {e}", path.display())))?;
    let end = data.len().saturating_sub(32);
    let digest = sha256(&data[..end]);
    if digest != data[end..] {
        return Err(damaged(path));
    }
    data.truncate(end);
    Ok((data, digest))
}

pub(crate) fn write(path: &Path, value: impl Encode<()>) -> io::Result<()> {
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
                origin: None,
                digest: [0; 32],
                through: BTreeMap::new(),
                ranges: vec![Range::default()],
                root,
                head,
            });
        }
        let (data, digest) = checked(&head)?;
        let mut index = match minicbor::decode::<Self>(&data) {
            Ok(index) => index,
            Err(_) => {
                let ParquetIndex {
                    next,
                    ranges,
                    origin,
                } = minicbor::decode(&data).map_err(|_| damaged(&head))?;
                let mut through = BTreeMap::new();
                for piece in ranges.iter().flat_map(|range| &range.pieces) {
                    let last = through.entry(piece.archive).or_insert(0);
                    *last = piece.through.max(*last);
                }
                return Ok(Self {
                    next,
                    origin,
                    digest,
                    ranges,
                    through,
                    root,
                    head,
                });
            }
        };
        index.digest = digest;
        index.root = root;
        index.head = head;
        Ok(index)
    }

    pub(crate) fn writable(&self, peer: iroh_base::EndpointId) -> bool {
        self.origin.is_none_or(|id| *id == *peer.as_bytes())
    }

    pub fn describe(&mut self, dir: &Path) -> io::Result<bool> {
        if self.origin.is_some() {
            return Ok(false);
        }
        self.origin = Some((*owc_keys::load(dir)?.public().as_bytes()).into());
        if self.next != 0 {
            for piece in self.ranges.iter_mut().flat_map(|r| &mut r.pieces) {
                piece.summary = Some(Summary::extend(None, piece.visits(&self.root)?.iter())?);
            }
            self.publish()?;
        }
        Ok(self.next != 0)
    }

    pub(crate) fn outcomes(
        &self,
        wanted: &HashSet<[u8; 32]>,
        found: &mut HashMap<[u8; 32], bool>,
    ) -> io::Result<()> {
        let mut record = |visit: Visit| {
            let (_, id) = visit
                .key
                .visit
                .ok_or_else(|| corrupt("missing capture id".into()))?;
            if wanted.contains(&*id) {
                found.insert(*id, true);
            }
            Ok(())
        };
        for range in &self.ranges {
            range.check_files(&self.root)?;
            for piece in &range.pieces {
                let visits = piece.visits(&self.root)?;
                let summary = Summary::extend(None, visits.iter())?;
                if piece
                    .summary
                    .as_ref()
                    .is_none_or(|s| s.digest != summary.digest)
                {
                    return Err(damaged(&piece.folder(&self.root).join("visits")));
                }
                for visit in visits {
                    record(visit)?;
                }
            }
            if let Some(streams) = &range.streams {
                streams.each_visit(&streams.folder(&self.root), |_, visit| record(visit))?;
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
            visit.bytes += streams.append(
                &folder,
                table,
                &batch,
                archive,
                RowsFormat::Open(policy.time()),
            )?;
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
        stop: &AtomicBool,
    ) -> io::Result<()> {
        self.prepare()?;
        let visits = rows
            .iter()
            .map(|row| Ok((archive, Visit::new(row)?)))
            .collect::<io::Result<_>>()?;
        self.distribute(visits, &legacy_files(source)?, stop)?;
        self.through.insert(archive, rows.last().unwrap().sequence);
        self.publish()
    }

    fn distribute(
        &mut self,
        visits: Vec<(u64, Visit)>,
        files: &[RowsFile],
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
                        file.format,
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
                streams.each_visit(&folder, |archive, visit| {
                    visits.push((archive, visit));
                    Ok(())
                })?;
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
            self.distribute(visits, &files, stop)?;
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
    fn commit(&mut self, folder: &Path, visits: &[(u64, Visit)]) -> io::Result<()> {
        self.summary = Some(Summary::extend(
            self.summary.take(),
            visits.iter().map(|(_, visit)| visit),
        )?);
        let bytes = minicbor::to_vec(visits).map_err(io::Error::other)?;
        let mut file = resume(&folder.join("visits"), self.visit_bytes)?;
        file.write_all(&bytes)?;
        file.write_all(&sha256(&bytes))?;
        file.sync_all()?;
        self.visit_bytes += bytes.len() as u64 + 32;
        self.count += visits.len();
        self.sync(folder)
    }

    fn each_visit(
        &self,
        folder: &Path,
        mut take: impl FnMut(u64, Visit) -> io::Result<()>,
    ) -> io::Result<()> {
        let path = folder.join("visits");
        let mut data = Vec::new();
        File::open(&path)?
            .take(self.visit_bytes)
            .read_to_end(&mut data)?;
        let error = || damaged(&path);
        let mut decoder = minicbor::Decoder::new(&data);
        let mut count = 0;
        let mut digest: Option<[u8; 32]> = None;
        while decoder.position() < data.len() {
            let start = decoder.position();
            let batch: Vec<(u64, Visit)> = decoder.decode().map_err(|_| error())?;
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
            for (archive, visit) in batch {
                let (_, id) = visit.key.visit.ok_or_else(error)?;
                hash.update(id.as_slice());
                take(archive, visit)?;
            }
            digest = Some(*hash.finalize().as_bytes());
        }
        if count != self.count
            || data.len() as u64 != self.visit_bytes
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
    pub visits: u64,
}

pub struct Published {
    pub source: [u8; 32],
    pub origin: [u8; 32],
    pub manifest: [u8; 32],
    pub scope: [u8; 32],
    pub pending_sites: Option<BTreeSet<String>>,
    pub part: Part,
    pub committed: u64,
    pub ready: u64,
    pub ranges: Vec<ParsedRange>,
}

impl Index {
    pub fn published(
        &self,
        dir: &Path,
        part: &Part,
        committed: u64,
        ready: u64,
    ) -> io::Result<Published> {
        let origin = match self.origin {
            Some(id) => *id,
            None => *owc_keys::load(dir)?.public().as_bytes(),
        };
        let scope = sha256(
            &minicbor::to_vec(("owc:parsed:origin:v1", &part.site, &part.prefix))
                .map_err(io::Error::other)?,
        );
        let source = parsed_source(&origin, &scope);
        let pending_sites = if ready < committed {
            crate::segment::Checkpoint::read(self.head.parent().unwrap())?
                .and_then(|head| head.sites)
        } else {
            Some(BTreeSet::new())
        };
        let mut ranges = Vec::new();
        for (i, range) in self.ranges.iter().enumerate() {
            if range.count() == 0 {
                continue;
            }
            let mut sites = BTreeSet::from([part.site.clone()]);
            let mut version = blake3::Hasher::new();
            version.update(&PARSER_VERSION.to_be_bytes());
            let mut bounds = None;
            let summaries = range
                .pieces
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
                visits: range.count() as u64,
            });
        }
        if ranges.iter().map(|r| r.visits).sum::<u64>() != ready {
            return Err(corrupt(format!("wrong parsed coverage for {part}")));
        }
        Ok(Published {
            source,
            origin,
            manifest: self.digest,
            scope,
            pending_sites,
            part: part.clone(),
            committed,
            ready,
            ranges,
        })
    }
}

#[path = "sealed.rs"]
pub mod sealed;
