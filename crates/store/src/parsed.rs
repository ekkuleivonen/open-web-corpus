use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use minicbor::{Decode, Encode, bytes::ByteArray};
use owc_parse::{PARSER_VERSION, ParseProgram};
use url::Url;

use crate::disk::{make_dirs, sync_dir};
use crate::record::sha256;
use crate::rows_folder::{ALL_TABLES, Tables, check_ids, stopped};
use crate::segment::Archive;
use crate::store::corrupt;
use crate::{Part, Stored, hex};

pub(crate) const SPLIT_BYTES: u64 = 256 << 20;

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
struct Summary {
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
    fn of(visits: &[Visit]) -> io::Result<Self> {
        let mut digest = blake3::Hasher::new();
        let mut sites = BTreeSet::new();
        for visit in visits {
            let key = &visit.key;
            let (_, id) = key
                .visit
                .ok_or_else(|| corrupt("missing capture id".into()))?;
            digest.update(id.as_slice());
            if let Some(host) = Url::parse(&key.url).map_err(io::Error::other)?.host_str()
                && let Some(site) = owc_address::site(host)
            {
                sites.insert(site);
            }
        }
        Ok(Self {
            first: visits
                .first()
                .ok_or_else(|| corrupt("empty parsed piece".into()))?
                .key
                .clone(),
            last: visits.last().unwrap().key.clone(),
            sites,
            digest: (*digest.finalize().as_bytes()).into(),
        })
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
    pub fn folder(&self, root: &Path) -> io::Result<PathBuf> {
        let folder = root.join(self.id.to_string());
        if size(&folder)? != self.bytes {
            return Err(corrupt(format!("{} has changed size", folder.display())));
        }
        Ok(folder)
    }

    fn visits(&self, root: &Path) -> io::Result<Vec<Visit>> {
        let folder = self.folder(root)?;
        let visits: Vec<Visit> = read(&folder.join("visits"))?;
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
}

impl Range {
    fn full(&self, threshold: u64) -> bool {
        self.pieces.iter().map(|p| p.bytes).sum::<u64>() >= threshold
            && self.pieces.iter().map(|p| p.count).sum::<usize>() > 1
    }
}

#[derive(Encode, Decode)]
pub(crate) struct Index {
    #[n(0)]
    next: u64,
    #[n(1)]
    pub ranges: Vec<Range>,
    #[n(2)]
    origin: Option<ByteArray<32>>,
    #[cbor(skip)]
    pub root: PathBuf,
    #[cbor(skip)]
    head: PathBuf,
    #[cbor(skip)]
    digest: [u8; 32],
}

fn read<T: for<'a> Decode<'a, ()>>(path: &Path) -> io::Result<T> {
    checked(path).map(|(value, _)| value)
}

fn checked<T: for<'a> Decode<'a, ()>>(path: &Path) -> io::Result<(T, [u8; 32])> {
    let data = fs::read(path)?;
    let (bytes, digest) = data.split_at(data.len().saturating_sub(32));
    if sha256(bytes) == digest
        && let Ok(value) = minicbor::decode(bytes)
    {
        return Ok((value, digest.try_into().unwrap()));
    }
    Err(corrupt(format!(
        "{} is a damaged parsed index",
        path.display()
    )))
}

fn write(path: &Path, value: impl Encode<()>) -> io::Result<()> {
    let bytes = minicbor::to_vec(value).map_err(io::Error::other)?;
    let mut file = File::create(path)?;
    file.write_all(&bytes)?;
    file.write_all(&sha256(&bytes))?;
    file.sync_all()
}

pub(crate) fn size(folder: &Path) -> io::Result<u64> {
    ALL_TABLES.iter().try_fold(0, |sum, table| {
        let path = folder.join(format!("{}.parquet", table.name()));
        let bytes = fs::metadata(&path)
            .map_err(|e| corrupt(format!("{}: {e}", path.display())))?
            .len();
        Ok(sum + bytes)
    })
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
                ranges: vec![Range::default()],
                origin: None,
                digest: [0; 32],
                root,
                head,
            });
        }
        let (mut index, digest) =
            checked::<Self>(&head).map_err(|e| corrupt(format!("{}: {e}", head.display())))?;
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
                piece.summary = Some(Summary::of(&piece.visits(&self.root)?)?);
            }
            self.publish()?;
        }
        Ok(self.next != 0)
    }

    pub fn coverage(&self) -> BTreeMap<u64, u64> {
        let mut ready = BTreeMap::new();
        for piece in self.ranges.iter().flat_map(|range| &range.pieces) {
            let last = ready.entry(piece.archive).or_insert(0);
            *last = piece.through.max(*last);
        }
        ready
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

    pub fn unused(&self) -> io::Result<Vec<PathBuf>> {
        if !self.root.try_exists()? {
            return Ok(Vec::new());
        }
        sync_dir(self.head.parent().unwrap())?;
        let live: HashSet<_> = self
            .ranges
            .iter()
            .flat_map(|r| &r.pieces)
            .map(|p| p.id)
            .collect();
        let mut unused = Vec::new();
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
            for piece in self.ranges.iter().flat_map(|r| &r.pieces) {
                piece.folder(&self.root)?;
            }
            sync_dir(self.head.parent().unwrap())?;
        }
        Ok(old)
    }

    fn piece(
        &mut self,
        archive: u64,
        through: u64,
        mut visits: Vec<Visit>,
        fill: impl FnOnce(&mut Tables, &mut [Visit]) -> io::Result<()>,
    ) -> io::Result<Piece> {
        let (id, folder) = loop {
            let id = self.next;
            self.next += 1;
            let folder = self.root.join(id.to_string());
            match fs::create_dir(&folder) {
                Ok(()) => break (id, folder),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };
        let mut tables = Tables::start(&folder)?;
        fill(&mut tables, &mut visits)?;
        tables.finish()?;
        let bytes = size(&folder)?;
        let overhead =
            bytes.saturating_sub(visits.iter().map(|v| v.bytes).sum()) / visits.len() as u64;
        for visit in &mut visits {
            visit.bytes += overhead;
        }
        write(&folder.join("visits"), &visits)?;
        sync_dir(&folder)?;
        Ok(Piece {
            id,
            archive,
            through,
            count: visits.len(),
            bytes,
            summary: Some(Summary::of(&visits)?),
        })
    }

    fn copy(
        &mut self,
        from: &Path,
        archive: u64,
        through: u64,
        visits: Vec<Visit>,
        stop: &AtomicBool,
    ) -> io::Result<Piece> {
        self.piece(archive, through, visits, |tables, visits| {
            let mut wanted = HashMap::new();
            for visit in visits {
                visit.bytes = 0;
                if visit.document {
                    wanted.insert(visit.id()?, &mut visit.bytes);
                }
            }
            tables.copy(from, &mut wanted, stop)
        })
    }

    pub fn append(
        &mut self,
        archive: u64,
        rows: Vec<Stored>,
        source: Option<&Path>,
        program: &ParseProgram,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        if self.next == 0 {
            self.publish()?;
            make_dirs(&self.root)?;
        }
        if let Some(source) = source {
            let ids = rows
                .iter()
                .filter(|row| row.record.fingerprint.is_some())
                .map(|row| hex(&row.capture_id))
                .collect();
            check_ids(source, ids, stop)?;
        }
        let through = rows.last().unwrap().sequence;
        let mut groups = BTreeMap::<usize, Vec<_>>::new();
        for row in rows {
            let key = Key::new(
                &row.record.url,
                Some((row.record.observed_at, row.capture_id)),
            )?;
            let at = self
                .ranges
                .partition_point(|range| range.lower.as_ref().is_none_or(|lower| lower <= &key))
                - 1;
            groups.entry(at).or_default().push((key, row));
        }
        for (at, mut group) in groups {
            group.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            let (visits, rows): (Vec<_>, Vec<_>) = group
                .into_iter()
                .map(|(key, row)| {
                    (
                        Visit {
                            key,
                            bytes: 0,
                            document: row.record.fingerprint.is_some(),
                        },
                        row,
                    )
                })
                .unzip();
            let piece = match source {
                Some(source) => self.copy(source, archive, through, visits, stop)?,
                None => self.piece(archive, through, visits, |tables, visits| {
                    for (row, visit) in rows.into_iter().zip(visits) {
                        visit.bytes = tables.parse(row, program, stop)?;
                    }
                    Ok(())
                })?,
            };
            self.ranges[at].pieces.push(piece);
        }
        self.publish()
    }

    pub fn split(&mut self, threshold: u64, stop: &AtomicBool) -> io::Result<Vec<PathBuf>> {
        let mut retired = Vec::new();
        let mut changed = false;
        while let Some(at) = self.ranges.iter().position(|range| range.full(threshold)) {
            if stop.load(Ordering::Relaxed) {
                return Err(stopped());
            }
            let range = self.ranges.remove(at);
            let visits = range
                .pieces
                .iter()
                .map(|piece| piece.visits(&self.root))
                .collect::<io::Result<Vec<_>>>()?;
            let cut = boundary(&mut visits.iter().flatten().collect::<Vec<_>>())?;
            let mut left = Range {
                lower: range.lower,
                pieces: Vec::new(),
            };
            let mut right = Range::default();
            for (piece, visits) in range.pieces.into_iter().zip(visits) {
                let (a, b): (Vec<_>, Vec<_>) = visits.into_iter().partition(|v| v.key < cut);
                if b.is_empty() {
                    left.pieces.push(piece);
                } else if a.is_empty() {
                    right.pieces.push(piece);
                } else {
                    let from = piece.folder(&self.root)?;
                    let ids = a
                        .iter()
                        .chain(&b)
                        .filter(|v| v.document)
                        .map(Visit::id)
                        .collect::<io::Result<_>>()?;
                    check_ids(&from, ids, stop)?;
                    left.pieces
                        .push(self.copy(&from, piece.archive, piece.through, a, stop)?);
                    right
                        .pieces
                        .push(self.copy(&from, piece.archive, piece.through, b, stop)?);
                    retired.push(from);
                }
            }
            right.lower = Some(cut);
            self.ranges.splice(at..at, [left, right]);
            changed = true;
        }
        if changed {
            self.publish()?;
        }
        Ok(retired)
    }
}

pub fn parsed_source(origin: &[u8; 32], scope: &[u8; 32]) -> [u8; 32] {
    *blake3::keyed_hash(origin, scope).as_bytes()
}

pub struct ParsedRange {
    pub id: [u8; 32],
    pub version: [u8; 32],
    pub first: Key,
    pub last: Key,
    pub sites: BTreeSet<String>,
    pub bytes: u64,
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
            if range.pieces.is_empty() {
                continue;
            }
            let mut sites = BTreeSet::from([part.site.clone()]);
            let mut version = blake3::Hasher::new();
            version.update(&PARSER_VERSION.to_be_bytes());
            let mut bounds = None;
            let mut bytes = 0;
            let mut visits = 0;
            for piece in &range.pieces {
                let summary = piece
                    .summary
                    .as_ref()
                    .ok_or_else(|| corrupt("parsed descriptions not built".into()))?;
                let (first, last) = bounds.get_or_insert((&summary.first, &summary.last));
                *first = (*first).min(&summary.first);
                *last = (*last).max(&summary.last);
                sites.extend(summary.sites.iter().cloned());
                version.update(summary.digest.as_slice());
                bytes += piece.bytes;
                visits += piece.count as u64;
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
                bytes,
                visits,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CaptureRecord, Store, build_missing_rows, published_part};

    #[test]
    fn an_existing_manifest_gets_descriptions_without_rebuilding_its_rows() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let dir = dir.path();
        let part = Part::whole_site("example.com");
        let mut store = Store::open(dir)?;
        let record = CaptureRecord::new("https://example.com/terms", 7, "crawl-1");
        let id = store.record_response(&part, record, None, None)?.capture_id;
        let program = ParseProgram::new("unused", Default::default());
        let stop = AtomicBool::new(false);
        build_missing_rows(dir, &program, &stop)?;
        let index = Index::load(dir, &part)?;
        let piece = &index.ranges[0].pieces[0];
        let old = (
            piece.id,
            piece.archive,
            piece.through,
            piece.count,
            piece.bytes,
        );
        write(&index.head, (index.next, [(None::<Key>, [old])]))?;
        assert_eq!(build_missing_rows(dir, &program, &stop)?, 0);
        let before = published_part(dir, &part, |_| true)?.unwrap();
        fs::remove_file(piece.folder(&index.root)?.join("visits"))?;
        let after = published_part(dir, &part, |_| false)?.unwrap();
        assert_eq!(after.source, before.source);
        assert_eq!(after.ranges[0].version, before.ranges[0].version);
        assert_eq!(after.ranges[0].first.visit, Some((7, id.into())));
        Ok(())
    }
}
