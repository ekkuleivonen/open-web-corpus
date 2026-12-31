mod index;
mod takeover;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::SystemTime;

use bytes::Bytes;
use iroh_base::{EndpointId, SecretKey};
use parquet::bloom_filter::Sbbf;
use sha2::digest::common::hazmat::SerializableState;
use sha2::{Digest, Sha256};

use crate::SignedCapture;
use crate::archive::{Bodies, Records};
use crate::chunk::{Checkpoint, ChunkName, IndexChunk, hex, index_chunks_in, open_path};
use crate::disk::{make_dirs, sync_dir};
use crate::fingerprint::{Evidence, Fingerprint};
use crate::record::{CaptureRecord, sha256};
use crate::segment::Segment;

use crate::writer::{ArchivePolicy, Commit, Writer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kept {
    pub archive_end: Option<(u64, u64)>,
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
pub struct SegmentSnapshot {
    segment: Segment,
    archives: Vec<IndexChunk>,
}

impl SegmentSnapshot {
    fn open(dir: &Path, segment: &Segment) -> io::Result<Self> {
        Ok(Self {
            segment: segment.clone(),
            archives: index_chunks_in(&dir.join("parts").join(segment.dir()))?,
        })
    }

    fn find(
        &self,
        peer: EndpointId,
        id: [u8; 32],
        mut observe: impl FnMut(&[u8; 32]),
    ) -> io::Result<(Option<Kept>, Option<i64>)> {
        let mut found = None;
        let mut newest = None;
        self.each_stored(Bodies::Only(id), |stored| {
            observe(&stored.capture_id);
            if stored.capture_id == id && *stored.record.peer == *peer.as_bytes() {
                found = Some(Kept {
                    archive_end: None,
                    capture_id: id,
                    sequence: stored.sequence,
                    warc_bytes: 0,
                });
            }
            newest = newest.max(Some(stored.record.observed_at));
            Ok(())
        })?;
        Ok((found, newest))
    }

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
        let mut count = 0;
        let segment = &self.segment;
        let mut seen = HashSet::new();
        let mut sequence = 0;
        for archive in &self.archives {
            let mut records = Records::open(segment, archive, bodies)?;
            while let Some(stored) = records.read()? {
                sequence += 1;
                if stored.sequence != sequence {
                    return Err(corrupt(format!(
                        "{segment} holds capture {} where {sequence} belongs",
                        stored.sequence
                    )));
                }
                if !seen.insert(stored.capture_id) {
                    return Err(corrupt(format!(
                        "{segment} holds capture {} twice",
                        hex(&stored.capture_id)
                    )));
                }
                count += 1;
                take(stored)?;
            }
        }
        Ok(count)
    }
}

pub struct RowPlan<'a> {
    dir: PathBuf,
    peer: EndpointId,
    segment: Segment,
    signed: &'a SignedCapture,
    next: u64,
    newest: Option<i64>,
    check_origin: bool,
    possible_replay: bool,
}

pub struct PreparedRows<'a> {
    plan: RowPlan<'a>,
    existing: Option<Kept>,
    scanned: Option<Sbbf>,
    text: Vec<u8>,
}

impl<'a> RowPlan<'a> {
    pub fn prepare(mut self) -> io::Result<PreparedRows<'a>> {
        let signed = self.signed;
        if signed.record.fingerprint.is_some() != signed.document.is_some() {
            return Err(corrupt("missing verified SQL input".into()));
        }
        if self.check_origin
            && !crate::parsed::Index::load(&self.dir, &self.segment)?.writable(self.peer)
        {
            return Err(io::Error::other("cannot write to a parsed replica"));
        }
        let mut existing = None;
        let mut scanned = None;
        if self.possible_replay
            && self.next > 1
            && self
                .newest
                .is_none_or(|time| signed.record.observed_at <= time)
        {
            let peer = EndpointId::from_bytes(&signed.record.peer).map_err(io::Error::other)?;
            let snapshot = SegmentSnapshot::open(&self.dir, &self.segment)?;
            let mut filter = Sbbf::new_with_num_of_bytes(256 << 10);
            (existing, self.newest) =
                snapshot.find(peer, signed.id(), |id| filter.insert(id.as_slice()))?;
            scanned = Some(filter);
        }
        let text = if existing.is_none() && signed.reference(&self.segment, self.peer).is_none() {
            signed.compress()?
        } else {
            Vec::new()
        };
        Ok(PreparedRows {
            plan: self,
            existing,
            scanned,
            text,
        })
    }
}

enum Index {
    Writing { first: u64, hash: Sha256 },
    Previous(ChunkName),
}

impl Index {
    fn resume(head: &Checkpoint) -> Self {
        let first = head.name.first;
        if head.name.last < first {
            return Self::Writing {
                first,
                hash: Sha256::new(),
            };
        }
        if let Some(bytes) = &head.hash
            && let Ok(saved) = bytes.as_slice().try_into()
            && let Ok(hash) = Sha256::deserialize(&saved)
            && hash.clone().finalize().as_slice() == head.name.id
        {
            return Self::Writing { first, hash };
        }
        Self::Previous(head.name.clone())
    }
}

struct SegmentState {
    inputs: Option<Evidence>,
    sites: Option<BTreeSet<String>>,
    next: u64,
    open: Option<Index>,
    latest: Option<Commit>,
    newest: Option<i64>,
    writable: bool,
    unchecked: bool,
}

type ArchiveDeadline = Box<dyn Fn(Option<SystemTime>, u64, Option<&str>) + Send>;

#[derive(Default)]
struct Group {
    offsets: Option<File>,
    warc: Option<File>,
}

#[derive(Clone, Copy)]
enum Write<'a> {
    Original,
    Replay,
    Rows(&'a [u8]),
    Follow(u64, &'a [u8], Option<u64>, Option<&'a [u8]>),
}

pub struct Store {
    archive_sites: BTreeSet<String>,
    dir: PathBuf,
    key: SecretKey,
    fleet: owc_keys::FleetBinding,
    lock: File,
    policy: ArchivePolicy,
    writers: BTreeMap<u64, Writer>,
    open_writers: BTreeMap<String, u64>,
    deadline: Option<ArchiveDeadline>,
    changed: Option<Sender<()>>,
    publications: Option<Arc<crate::Readers>>,
    segments: BTreeMap<Segment, SegmentState>,
    replay_filter: Option<(Segment, Sbbf)>,
    broken: bool,
    broken_rows: BTreeMap<Segment, Option<String>>,
    damage: Arc<crate::readers::Damage>,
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

pub(crate) fn at_path(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

pub struct KeptFile {
    site: String,
    path: PathBuf,
    location: PathBuf,
}

pub fn kept_file(dir: &Path, segments: Vec<Segment>, path: &Path) -> Option<KeptFile> {
    segments.into_iter().find_map(|Segment { site, .. }| {
        let files = crate::writer::segment_files(dir, &site).ok()?;
        let crate::writer::SegmentFile { path, location, .. } =
            files.into_iter().find(|file| file.path == path)?;
        Some(KeptFile {
            site,
            path,
            location,
        })
    })
}

#[derive(Debug)]
struct Unchecked;

impl std::error::Error for Unchecked {}

impl std::fmt::Display for Unchecked {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a damaged file hides which captures are already here")
    }
}

pub fn is_unchecked(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|error| error.is::<Unchecked>())
}

pub(crate) fn damaged_file(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData
    )
}

const RECEIVED: &str = "received";

pub(crate) fn received(site: &str) -> Segment {
    Segment {
        site: site.into(),
        prefix: RECEIVED.into(),
    }
}

fn sql_input(segment: &Segment) -> bool {
    segment.prefix != RECEIVED
}

fn parsed(segment: &Segment) -> bool {
    sql_input(segment)
        && segment
            .parser()
            .is_none_or(|v| v == crate::segment::INPUT_VERSION)
}

pub fn discovery_segments(dir: &Path) -> io::Result<BTreeSet<Segment>> {
    let mut fail = |_: &Segment, _: &Path, error| Err(error);
    let mut segments: BTreeSet<_> = segments_in(&dir.join("parts"), &mut fail)?
        .into_iter()
        .collect();
    segments.extend(segments_in(&dir.join("index/parsed"), &mut fail)?);
    segments.retain(parsed);
    Ok(segments)
}

pub(crate) fn segments_on_disk(dir: &Path) -> io::Result<Vec<Segment>> {
    let mut segments = scan(dir, |_, _, error| Err(error))?;
    segments.retain(parsed);
    Ok(segments)
}

pub(crate) fn segments_to_build(
    dir: &Path,
    readers: &crate::Readers,
    report: &mut dyn FnMut(io::Error),
) -> io::Result<(Vec<Segment>, bool)> {
    let mut complete = true;
    let mut segments = scan(dir, |segment, path, error| {
        complete = false;
        if damaged_file(&error) {
            readers
                .damage
                .record_file(&segment.site, path, crate::Stamp::read(path).ok());
        }
        report(error);
        Ok(())
    })?;
    segments.retain(parsed);
    Ok((segments, complete))
}

fn scan(
    dir: &Path,
    mut report: impl FnMut(&Segment, &Path, io::Error) -> io::Result<()>,
) -> io::Result<Vec<Segment>> {
    let indexed = segments_in(&dir.join("index/parsed"), &mut report)?;
    let root = dir.join("parts");
    let segments = segments_in(&root, &mut report)?;
    let present: HashSet<_> = segments.iter().collect();
    for missing in indexed
        .iter()
        .filter(|segment| parsed(segment) && !present.contains(segment))
    {
        let path = root.join(missing.dir());
        let error = match path.try_exists() {
            Err(e) => at_path(&path, e),
            Ok(_) => corrupt(format!("missing archive for {missing}: {}", path.display())),
        };
        report(missing, &path, error)?;
    }
    Ok(segments)
}

fn segments_in(
    root: &Path,
    report: &mut impl FnMut(&Segment, &Path, io::Error) -> io::Result<()>,
) -> io::Result<Vec<Segment>> {
    let mut segments = Vec::new();
    if !root.try_exists()? {
        return Ok(segments);
    }
    for site in fs::read_dir(root).map_err(|e| at_path(root, e))? {
        let site = site.map_err(|e| at_path(root, e))?;
        if !site.file_type()?.is_dir() {
            continue;
        }
        let site = site.path();
        let name = site.file_name().unwrap().to_string_lossy();
        let start = segments.len();
        let mut visit = || -> io::Result<()> {
            for prefix in fs::read_dir(&site)? {
                let prefix = prefix?;
                if !prefix.file_type()?.is_dir() {
                    continue;
                }
                let prefix = prefix.path();
                let segment = prefix
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|prefix| Segment::from_dir(&name, prefix))
                    .ok_or_else(|| corrupt(format!("{} is not a segment", prefix.display())))?;
                segments.push(segment);
            }
            Ok(())
        };
        if let Err(error) = visit() {
            segments.truncate(start);
            let segment = Segment::from_dir(&name, "-").unwrap_or_else(|| Segment::from_key(&name));
            report(
                &Segment::from_key(&segment.site),
                &site,
                at_path(&site, error),
            )?;
        }
    }
    Ok(segments)
}

fn finish_retirement(dir: &Path) -> io::Result<()> {
    let marker = dir.join("retiring");
    if !marker.try_exists()? {
        return Ok(());
    }
    let site: String =
        minicbor::decode(&crate::parsed::checked(&marker)?).map_err(io::Error::other)?;
    let segment = Segment::from_key(&site);
    for root in ["index/parsed", "parts"] {
        remove_dir(&dir.join(root).join(segment.dir()))?;
    }
    for file in crate::writer::segment_files(dir, &site)? {
        remove_file(&file.path)?;
        forget(dir, file.id, &file.location)?;
    }
    fs::remove_file(marker)?;
    sync_dir(dir)
}

pub(crate) fn remove_file(path: &Path) -> io::Result<()> {
    removed(path, fs::remove_file(path))
}

fn remove_dir(path: &Path) -> io::Result<()> {
    removed(path, fs::remove_dir_all(path))
}

fn removed(path: &Path, result: io::Result<()>) -> io::Result<()> {
    match result {
        Ok(()) => sync_dir(path.parent().unwrap()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn install(source: &Path, target: &Path) -> io::Result<()> {
    if source.try_exists()? {
        make_dirs(target.parent().unwrap())?;
        fs::rename(source, target)?;
        sync_dir(target.parent().unwrap())?;
        sync_dir(source.parent().unwrap())?;
    } else if !target.try_exists()? {
        return Err(corrupt("missing staged takeover file".into()));
    }
    Ok(())
}

fn forget(root: &Path, id: u64, location: &Path) -> io::Result<()> {
    remove_file(&crate::writer::manifest(root, id))?;
    remove_file(&crate::writer::written(root, id))?;
    remove_file(&crate::writer::takeover(root, id))?;
    remove_file(&crate::writer::receipts(root, id))?;
    remove_file(location)
}

fn install_archive(stage: &Path, root: &Path, site: &str, file: Commit) -> io::Result<()> {
    let hash = file.hash.into();
    install(
        &crate::writer::sealed(stage, file.id, hash),
        &crate::writer::sealed(root, file.id, hash),
    )?;
    install(
        &crate::writer::manifest(stage, file.id),
        &crate::writer::manifest(root, file.id),
    )?;
    install(
        &takeover::location(stage, site, file),
        &takeover::location(root, site, file),
    )
}

fn install_rows(root: &Path, segment: &Path, rows: &Path) -> io::Result<()> {
    if rows.try_exists()? {
        let target = root.join("parts").join(segment);
        remove_dir(&root.join("index/parsed").join(segment))?;
        remove_dir(&target)?;
        install(rows, &target)?;
    }
    Ok(())
}

fn when_free<T>(readers: Option<&crate::Readers>, work: impl FnOnce() -> T) -> io::Result<T> {
    match readers {
        Some(readers) => readers
            .while_free(work)
            .ok_or_else(|| io::ErrorKind::WouldBlock.into()),
        None => Ok(work()),
    }
}

impl Store {
    pub fn open(dir: &Path) -> io::Result<Store> {
        Store::open_with(dir, ArchivePolicy::default())
    }

    pub fn open_with(dir: &Path, policy: ArchivePolicy) -> io::Result<Store> {
        let key = owc_keys::load(dir)
            .map_err(|error| corrupt(format!("cannot load the collection’s peer key: {error}")))?;
        let fleet = owc_keys::FleetSecret::load(dir)?.bind(key.public());
        Self::open_bound(dir, policy, key, fleet)
    }

    fn open_bound(
        dir: &Path,
        policy: ArchivePolicy,
        key: SecretKey,
        fleet: owc_keys::FleetBinding,
    ) -> io::Result<Store> {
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
        finish_retirement(dir).map_err(|e| at_path(&dir.join("retiring"), e))?;
        index::finish(dir).map_err(|e| at_path(&dir.join("dropping-input"), e))?;
        takeover::finish(dir).map_err(|e| at_path(&dir.join("takeover"), e))?;
        let unfinished = dir.join("compacting");
        if unfinished.try_exists()? {
            let error = corrupt("version 0.1.31 stopped while splitting a site. Start 0.1.31 with this folder once so that it can finish, then update".into());
            return Err(at_path(&unfinished, error));
        }
        let mut broken_rows = BTreeMap::new();
        let segments = scan(dir, |segment, _, error| {
            broken_rows.insert(segment.clone(), Some(error.to_string()));
            Ok(())
        })?;
        let mut store = Store {
            archive_sites: BTreeSet::new(),
            dir: dir.to_owned(),
            fleet,
            key,
            lock,
            writers: BTreeMap::new(),
            open_writers: BTreeMap::new(),
            policy,
            deadline: None,
            changed: None,
            publications: None,
            segments: BTreeMap::new(),
            replay_filter: None,
            broken: false,
            broken_rows,
            damage: Arc::default(),
            unconfirmed: false,
        };
        let mut latest = BTreeMap::new();
        for segment in segments {
            let marker = store.segment_dir(&segment).with_file_name("captures-only");
            match marker.try_exists() {
                Ok(true) => {
                    store.archive_sites.insert(segment.site.clone());
                }
                Ok(false) => {}
                Err(error) => {
                    store
                        .broken_rows
                        .insert(segment, Some(format!("{}: {error}", marker.display())));
                    continue;
                }
            }
            let state = match store.recover(&segment) {
                Ok(state) => state,
                Err(error) if error.kind() == io::ErrorKind::Unsupported => return Err(error),
                Err(error) => {
                    store.broken_rows.insert(segment, Some(error.to_string()));
                    continue;
                }
            };
            if let Some(commit) = state.latest {
                let last = latest
                    .entry(commit.id)
                    .or_insert_with(|| (commit, segment.clone()));
                if last.0.end < commit.end {
                    *last = (commit, segment.clone());
                }
            }
            store.segments.insert(segment, state);
        }
        store.writers = Writer::recover(dir, &store.policy, &latest, &mut store.broken_rows)?;
        for (&id, writer) in &store.writers {
            if store
                .open_writers
                .insert(writer.segment_key().to_owned(), id)
                .is_some()
            {
                return Err(corrupt(format!(
                    "{}: multiple open WARCs for one segment",
                    crate::writer::opened(dir, id).display()
                )));
            }
        }
        store.seal_due()?;
        Ok(store)
    }

    pub fn measure_resources(
        &mut self,
        read: impl Fn() -> (Option<u64>, Option<u64>) + Send + 'static,
    ) {
        self.policy.resources = Box::new(read);
    }

    pub fn on_deadline(
        &mut self,
        tell: impl Fn(Option<SystemTime>, u64, Option<&str>) + Send + 'static,
    ) {
        self.deadline = Some(Box::new(tell));
        self.notify_deadline(None);
    }

    fn notify_deadline(&self, sealed: Option<&str>) {
        if let Some(tell) = &self.deadline {
            tell(
                self.writers
                    .values()
                    .find(|w| !self.open_damaged(w.id))
                    .map(|w| w.deadline),
                self.writers.len() as u64,
                sealed,
            );
        }
    }

    pub fn peer(&self) -> EndpointId {
        self.key.public()
    }

    pub fn fleet_binding(&self) -> owc_keys::FleetBinding {
        self.fleet
    }

    pub fn tell_when_changed(&mut self, changed: Sender<()>) {
        self.changed = Some(changed);
    }

    pub fn track_publications(&mut self, readers: Arc<crate::Readers>) {
        self.damage = readers.damage.under_store_lock();
        self.publications = Some(readers);
    }

    fn tell(&self) {
        if let Some(changed) = &self.changed {
            let _ = changed.send(());
        }
    }

    fn require_captures(&mut self, site: &str) -> io::Result<()> {
        if !self.archive_sites.contains(site) {
            if self.historical_metadata(site)? {
                return Err(corrupt(
                    "historical crawl metadata in archive; keep the original files".into(),
                ));
            }
            let marker = self
                .segment_dir(&Segment::from_key(site))
                .with_file_name("captures-only");
            let dir = marker.parent().unwrap();
            let result = (|| {
                make_dirs(dir)?;
                File::create(marker.as_path())?.sync_all()?;
                sync_dir(dir)
            })();
            self.broken |= result.is_err();
            result?;
            self.archive_sites.insert(site.to_owned());
        }
        Ok(())
    }

    pub fn damaged_files(&self) -> Vec<(String, String)> {
        let mut warnings: Vec<_> = self
            .broken_rows
            .iter()
            .filter_map(|(segment, reason)| {
                Some((
                    segment.site.clone(),
                    format!(
                        "{}. Restore the file and restart the peer.",
                        reason.as_deref()?
                    ),
                ))
            })
            .collect();
        for (site, path) in self.damage.files() {
            let path = path.display().to_string();
            if !warnings
                .iter()
                .any(|(name, detail)| name == &site && detail.contains(&path))
            {
                warnings.push((site, path));
            }
        }
        warnings
    }

    pub fn damaged_chunks(&self) -> Vec<(String, PathBuf)> {
        let mut files = self.damage.files();
        files.retain(|(_, path)| path.starts_with(self.dir.join("archive")));
        files
    }

    pub fn damaged(&self, site: &str) -> bool {
        self.paused(site).is_some() || self.damage.at(site)
    }

    pub fn file_damaged(&self, path: &Path) -> bool {
        self.damage.contains(path)
    }

    pub fn refuses(&self, site: &str) -> bool {
        let state = self.segments.get(&Segment::from_key(site));
        state.is_some_and(|state| state.unchecked)
    }

    pub fn good_twin(&self, site: &str, path: &Path) -> Option<PathBuf> {
        let files = crate::writer::segment_files(&self.dir, site).ok()?;
        let mut twins = files.into_iter().map(|file| file.path);
        twins.find(|twin| {
            twin != path
                && twin.file_name() == path.file_name()
                && twin.is_file()
                && !self.damage.contains(twin)
        })
    }

    pub fn mend(&mut self, path: &Path, good: &Path) -> io::Result<()> {
        File::options().write(true).open(good)?.sync_all()?;
        fs::rename(good, path)?;
        sync_dir(path.parent().unwrap())?;
        self.report_intact(path);
        Ok(())
    }

    pub fn report_intact(&mut self, path: &Path) {
        if self.damage.clear(path) {
            let states = self.segments.values_mut();
            states.for_each(|state| state.unchecked = false);
            self.tell();
        }
    }

    pub fn report_damage(&self, kept: &KeptFile, stamp: Option<crate::Stamp>) {
        if kept.location.is_file() {
            self.damage.record_file(&kept.site, &kept.path, stamp);
        }
    }

    pub fn open_hash(&self, id: u64) -> Option<[u8; 32]> {
        self.writers.get(&id).map(|w| w.commit().hash)
    }

    fn open_damaged(&self, id: u64) -> bool {
        self.damage
            .check(&crate::writer::opened(&self.dir, id), || {
                self.open_hash(id).map(Into::into)
            })
    }

    pub fn paused(&self, site: &str) -> Option<&str> {
        self.broken_rows
            .iter()
            .find_map(|(s, reason)| (s.site == site).then_some(reason.as_deref()?))
            .or_else(|| {
                self.open_damaged(*self.open_writers.get(site)?)
                    .then_some("the open WARC is damaged")
            })
    }

    pub fn has_site(&self, site: &str) -> bool {
        self.segments.contains_key(&Segment::from_key(site)) || self.paused(site).is_some()
    }

    pub fn segments(&self) -> Vec<Segment> {
        self.segments
            .keys()
            .chain(
                self.broken_rows
                    .keys()
                    .filter(|s| !self.segments.contains_key(*s)),
            )
            .cloned()
            .collect()
    }

    pub fn pending(&self, id: [u8; 32]) -> Option<bool> {
        (!self.broken).then(|| self.writers.values().any(|w| w.pending.contains(&id)))
    }

    pub fn unconfirmed(&self) -> bool {
        self.unconfirmed
    }

    pub fn is_broken(&self) -> bool {
        self.broken
    }

    fn segment_dir(&self, segment: &Segment) -> PathBuf {
        self.dir.join("parts").join(segment.dir())
    }

    fn recover(&self, segment: &Segment) -> io::Result<SegmentState> {
        let dir = self.segment_dir(segment);
        let archives = index_chunks_in(&dir)?;
        let next = archives.last().map_or(1, |archive| archive.name.last + 1);
        let open = archives.last().filter(|archive| archive.length.is_some());
        let checkpoint = Checkpoint::read(&dir)?;
        let mut state = SegmentState {
            inputs: checkpoint.as_ref().and_then(|head| head.inputs.clone()),
            sites: checkpoint.as_ref().and_then(|head| head.sites.clone()),
            next,
            open: None,
            newest: None,
            writable: false,
            unchecked: false,
            latest: checkpoint.as_ref().and_then(|head| head.latest),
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
            }
        }
        if let Some(archive) = open {
            let head = checkpoint.as_ref().unwrap();
            let file = OpenOptions::new()
                .append(true)
                .open(&archive.path)
                .map_err(|error| corrupt(format!("{}: {error}", archive.path.display())))?;
            let length = file.metadata()?.len();
            if length < head.length {
                return Err(corrupt(format!(
                    "{} is shorter than its checkpoint",
                    archive.path.display()
                )));
            }
            if length > head.length {
                file.set_len(head.length)?;
                file.sync_all()?;
            }
            state.open = Some(Index::resume(head));
        }
        Ok(state)
    }

    pub fn prepare(
        &self,
        record: CaptureRecord,
        body: Option<&[u8]>,
        document: Option<&[u8]>,
    ) -> io::Result<SignedCapture> {
        self.prepare_bytes(
            record,
            body.map(Bytes::copy_from_slice),
            document.map(Bytes::copy_from_slice),
        )
    }

    pub fn prepare_bytes(
        &self,
        mut record: CaptureRecord,
        body: Option<Bytes>,
        document: Option<Bytes>,
    ) -> io::Result<SignedCapture> {
        record.fleet_id = (*self.fleet.fleet_id.as_bytes()).into();
        record.network_id = self.fleet.network_id.into();
        record.fleet_signature = self.fleet.signature.to_bytes().into();
        SignedCapture::prepare(&self.key, record, body, document)
    }

    pub fn record_response(
        &mut self,
        segment: &Segment,
        record: CaptureRecord,
        body: Option<&[u8]>,
        document: Option<&[u8]>,
    ) -> io::Result<Kept> {
        let number = owc_ranking::split_segment_key(&segment.site).map_or(0, |(_, number)| number);
        let signed = self.prepare(record.in_segment(number), body, document)?;
        self.seal_due()?;
        self.commit(
            segment,
            &signed,
            Write::Original,
            &mut Group::default(),
            true,
        )
    }

    pub fn archive(&mut self, segment: &Segment, signed: &SignedCapture) -> io::Result<Kept> {
        if segment.parser().is_some() && !signed.is_from_site_of(segment)? {
            return Err(corrupt("capture belongs to a different site".into()));
        }
        self.seal_due()?;
        self.commit(
            segment,
            signed,
            Write::Original,
            &mut Group::default(),
            true,
        )
    }

    fn already_stored<'a>(
        &mut self,
        segment: &Segment,
        captures: impl Iterator<Item = &'a SignedCapture>,
    ) -> io::Result<HashSet<[u8; 32]>> {
        let mut possible = HashSet::new();
        if let Some(state) = self.segments.get(segment) {
            for capture in captures {
                if state
                    .newest
                    .is_none_or(|time| capture.record.observed_at <= time)
                    && self.plan_rows(segment, capture).possible_replay
                {
                    possible.insert(capture.id());
                }
            }
        }
        let mut seen = HashSet::new();
        let mut unchecked = false;
        if !possible.is_empty() {
            let mut filter = Sbbf::new_with_num_of_bytes(256 << 10);
            let mut newest = None;
            let mut observe = |id: [u8; 32], at: i64| {
                filter.insert(id.as_slice());
                if possible.contains(&id) {
                    seen.insert(id);
                }
                newest = newest.max(Some(at));
                Ok(())
            };
            let _guard = self.publications.as_ref().map(|readers| readers.enter());
            let index = crate::parsed::Index::load(&self.dir, segment)?;
            index.each_id(&mut observe)?;
            for archive in self.segment_snapshot_existing(segment)?.archives {
                let through = index.through.get(&archive.name.first).copied().unwrap_or(0);
                if through < archive.name.last {
                    let records = Records::open(segment, &archive, Bodies::None)?;
                    let hidden = records.unpublished_ids(through, &mut observe)?;
                    unchecked |= hidden;
                    if hidden && archive.length.is_some() {
                        self.finish_index(segment)?;
                    }
                }
            }
            let state = self.segments.get_mut(segment).unwrap();
            state.unchecked = unchecked;
            if unchecked && possible == seen {
                return Ok(seen);
            } else if unchecked {
                return Err(io::Error::new(io::ErrorKind::InvalidData, Unchecked));
            }
            state.newest = newest;
            self.replay_filter = Some((segment.clone(), filter));
        }
        Ok(seen)
    }

    pub fn archive_group(&mut self, captures: &[SignedCapture]) -> io::Result<Vec<Kept>> {
        let Some(first) = captures.first() else {
            return Ok(Vec::new());
        };
        self.archive_group_in(&first.segment()?.site, captures)
    }

    pub fn archive_group_in<'a>(
        &mut self,
        site: &str,
        captures: impl IntoIterator<Item = &'a SignedCapture>,
    ) -> io::Result<Vec<Kept>> {
        let segment = Segment::from_key(site);
        let captures: Vec<_> = captures.into_iter().collect();
        for capture in &captures {
            if !capture.is_from_site_of(&segment)? {
                return Err(corrupt("a group must belong to one site".into()));
            }
        }
        self.check_writer(&segment.site, None)?;
        self.seal_due()?;
        let mut seen = self.already_stored(&segment, captures.iter().copied())?;
        let fresh: Vec<_> = captures
            .iter()
            .map(|capture| seen.insert(capture.id()))
            .collect();
        let last_new = fresh.iter().rposition(|&new| new);
        let mut group = Group::default();
        captures
            .iter()
            .enumerate()
            .map(|(i, capture)| {
                self.commit(
                    &segment,
                    capture,
                    if fresh[i] {
                        Write::Original
                    } else {
                        Write::Replay
                    },
                    &mut group,
                    i + 1 == captures.len() || Some(i) == last_new,
                )
            })
            .collect()
    }

    pub fn plan_rows<'a>(&self, segment: &Segment, signed: &'a SignedCapture) -> RowPlan<'a> {
        let state = self.segments.get(segment);
        RowPlan {
            dir: self.dir.clone(),
            peer: self.peer(),
            segment: segment.clone(),
            signed,
            next: state.map_or(1, |s| s.next),
            newest: state.and_then(|s| s.newest),
            check_origin: state.is_some_and(|s| !s.writable),
            possible_replay: self.replay_filter.as_ref().is_none_or(|(cached, filter)| {
                cached != segment || filter.check(signed.id().as_slice())
            }),
        }
    }

    pub fn commit_rows(&mut self, rows: PreparedRows<'_>) -> io::Result<Kept> {
        let plan = rows.plan;
        let state = self.segments.get_mut(&plan.segment);
        if self.broken
            || self.dir != plan.dir
            || self.key.public() != plan.peer
            || state.as_ref().map_or(1, |s| s.next) != plan.next
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "the writer changed during the replay check",
            ));
        }
        if let Some(state) = state {
            state.writable = true;
            state.newest = plan.newest;
        }
        if let Some(filter) = rows.scanned {
            self.replay_filter = Some((plan.segment.clone(), filter));
        }
        if let Some(existing) = rows.existing {
            return Ok(existing);
        }
        self.commit(
            &plan.segment,
            plan.signed,
            Write::Rows(&rows.text),
            &mut Group::default(),
            true,
        )
    }

    pub fn keep_rows(&mut self, segment: &Segment, signed: &SignedCapture) -> io::Result<Kept> {
        self.commit_rows(self.plan_rows(segment, signed).prepare()?)
    }

    fn commit(
        &mut self,
        segment: &Segment,
        signed: &SignedCapture,
        write: Write<'_>,
        group: &mut Group,
        last: bool,
    ) -> io::Result<Kept> {
        if segment
            .dir()
            .components()
            .any(|name| name.as_os_str().len() > 255)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if self.broken {
            return Err(io::Error::other(
                "an earlier write failed: the store must be opened again",
            ));
        }
        if (segment.site.contains('/') || self.archive_sites.contains(&segment.site))
            && !signed.is_from_site_of(segment)?
        {
            return Err(corrupt("capture belongs to a different site".into()));
        }
        self.unconfirmed = false;
        if let Some(reason) = self.paused(&segment.site) {
            return Err(corrupt(reason.into()));
        }
        if self.broken_rows.contains_key(segment) {
            return Err(io::Error::other(
                "reopen the store before indexing more captures here",
            ));
        }
        if let Some(state) = self.segments.get(segment) {
            if parsed(segment) && state.next > 1 && state.inputs.is_none() {
                let mut inputs = Fingerprint::default();
                self.each_record(segment, |row| {
                    inputs.record(segment, &row.record, row.capture_id);
                    Ok(())
                })?;
                self.segments.get_mut(segment).unwrap().inputs = Some(inputs.finish());
            }
            if matches!(self.segments[segment].open, Some(Index::Previous(_)))
                || (self.segments[segment].open.is_some()
                    && group.offsets.is_none()
                    && !matches!(write, Write::Rows(_))
                    && !self.open_writers.contains_key(&segment.site)
                    && self.damage.at(&segment.site))
            {
                self.try_finish_index(segment)?;
            }
        }
        let key = url::Url::parse(&signed.record.url)
            .ok()
            .and_then(|url| url.host_str().and_then(owc_address::site));
        if !matches!(write, Write::Rows(_)) && group.warc.is_none() {
            let site = if segment.site.contains('/') {
                Some(&segment.site)
            } else {
                key.as_ref()
            };
            if let Some(id) = site.and_then(|site| self.open_writers.get(site)) {
                let path = crate::writer::opened(&self.dir, *id);
                group.warc = Some(OpenOptions::new().append(true).open(&path).map_err(
                    |error| {
                        if damaged_file(&error) {
                            self.damage.record_file(&segment.site, &path, None);
                        }
                        at_path(&path, error)
                    },
                )?);
            }
        }
        let kept = self.append(segment, signed, write, group, last, key);
        if kept.is_err() && self.paused(&segment.site).is_none() {
            if matches!(write, Write::Rows(_)) && parsed(segment) {
                self.broken_rows.insert(segment.clone(), None);
            } else {
                self.broken = true;
            }
        }
        kept
    }

    fn offset_file(&mut self, segment: &Segment, group: &mut Group) -> io::Result<(PathBuf, File)> {
        let dir = self.segment_dir(segment);
        if !self.segments.contains_key(segment) {
            make_dirs(&dir)?;
            self.segments.insert(
                segment.clone(),
                SegmentState {
                    inputs: None,
                    sites: Some(BTreeSet::new()),
                    next: 1,
                    open: None,
                    latest: None,
                    newest: None,
                    writable: true,
                    unchecked: false,
                },
            );
        }
        let state = self.segments.get_mut(segment).unwrap();
        let file = if let Some(file) = group.offsets.take() {
            file
        } else if let Some(Index::Writing { first, .. }) = &state.open {
            OpenOptions::new()
                .append(true)
                .open(open_path(&dir, *first))?
        } else {
            let first = state.next;
            let file = File::create_new(open_path(&dir, first))?;
            sync_dir(&dir)?;
            Checkpoint {
                inputs: state.inputs.clone(),
                name: ChunkName {
                    first,
                    last: first - 1,
                    id: sha256(&[]),
                },
                length: 0,
                hash: None,
                sites: state.sites.clone(),
                latest: state.latest,
            }
            .publish(&dir)?;
            state.open = Some(Index::Writing {
                first,
                hash: Sha256::new(),
            });
            file
        };
        Ok((dir, file))
    }

    fn historical_metadata(&self, site: &str) -> io::Result<bool> {
        if self
            .open_writers
            .get(site)
            .is_some_and(|id| !self.writers[id].crawls.is_empty())
        {
            return Ok(true);
        }
        for key in crate::writer::segment_files(&self.dir, site)? {
            if fs::metadata(key.location)?.len() != 0 {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn append(
        &mut self,
        segment: &Segment,
        signed: &SignedCapture,
        write: Write<'_>,
        group: &mut Group,
        last: bool,
        key: Option<String>,
    ) -> io::Result<Kept> {
        let (dir, mut file) = self.offset_file(segment, group)?;

        let state = self.segments.get_mut(segment).unwrap();
        let mut meta = signed.meta.clone();
        meta.segment = segment.to_string();
        meta.sequence = state.next;
        let Some(Index::Writing { first, hash }) = state.open.as_mut() else {
            unreachable!()
        };
        let mut appended = None;
        let warc_bytes = if let Write::Rows(text) = write {
            if let Some((sequence, location)) = signed.reference(segment, self.key.public()) {
                location.reference(&mut file, sequence)?;
            } else {
                meta.write_rows(&mut file, text)?;
            }
            0
        } else {
            let key = if segment.site.contains('/') {
                &segment.site
            } else {
                key.as_ref()
                    .ok_or_else(|| corrupt("capture has no site".into()))?
            };
            let followed = match write {
                Write::Follow(id, bytes, ..) => Some((id, bytes)),
                _ => None,
            };
            let id = if let Some(&id) = self.open_writers.get(key) {
                if self.writers[&id].following() != followed.is_some()
                    || followed.is_some_and(|(expected, _)| expected != id)
                {
                    return Err(corrupt("different open chunk file".into()));
                }
                id
            } else {
                let writer =
                    Writer::start(&self.dir, &self.policy, segment, key, followed.map(|v| v.0))?;
                let id = writer.id;
                self.open_writers.insert(key.clone(), id);
                self.writers.insert(id, writer);
                id
            };
            if let Some(previous) = state.latest
                && previous.id != id
                && let Some(writer) = self.writers.get_mut(&previous.id)
            {
                writer.save_commit(&self.dir)?;
            }
            let writer = self.writers.get_mut(&id).unwrap();
            writer.select(&self.dir, segment)?;
            let (position, warc) = writer.append(
                &self.dir,
                &mut meta,
                &signed.record,
                signed.body.as_deref(),
                followed.map(|v| v.1),
                group.warc.take(),
            )?;
            if let Write::Follow(_, _, None, _) | Write::Replay = write {
                if last {
                    warc.sync_data()?;
                    writer.save_commit(&self.dir)?;
                } else {
                    group.warc = Some(warc);
                    group.offsets = Some(file);
                }
                return Ok(Kept {
                    archive_end: Some((position.id, position.end)),
                    capture_id: meta.capture_id,
                    sequence: 0,
                    warc_bytes: position.end - position.start,
                });
            }
            state.latest = Some(writer.commit());
            appended = Some((position, warc));
            if let Write::Follow(_, _, _, Some(text)) = write {
                meta.write_rows(&mut file, text)?;
            } else if let Write::Follow(_, _, Some(sequence), _) = write {
                position.followed(&mut file, sequence)?;
            } else {
                position.write(&mut file)?;
            }
            position.end - position.start
        };
        let finish = state.next + 1 - *first >= 1024;
        let seal = appended
            .as_ref()
            .is_some_and(|(position, _)| self.writers[&position.id].due((self.policy.now)()));
        let confirm = last || finish || seal;
        if confirm {
            if let Some((_, warc)) = &appended {
                warc.sync_data()?;
            }
            file.sync_data()?;
        }
        hash.update(meta.capture_id);
        if parsed(segment)
            && let Some(sites) = &mut state.sites
            && let Some(site) = key
            && site != segment.site
        {
            sites.insert(site);
            if sites.len() > 128 {
                state.sites = None;
            }
        }
        if parsed(segment) {
            let mut inputs = match &state.inputs {
                Some(previous) if previous.count == state.next - 1 => previous.resume()?,
                None if state.next == 1 => Fingerprint::default(),
                _ => return Err(corrupt("wrong committed capture count".into())),
            };
            inputs.record(segment, &signed.record, meta.capture_id);
            state.inputs = Some(inputs.finish());
        }
        if confirm {
            self.unconfirmed = true;
            Checkpoint {
                inputs: state.inputs.clone(),
                name: ChunkName {
                    first: *first,
                    last: state.next,
                    id: hash.clone().finalize().into(),
                },
                hash: Some(hash.serialize().to_vec().into()),
                sites: state.sites.clone(),
                latest: state.latest,
                length: file.stream_position()?,
            }
            .publish(&dir)?;
        }
        if state.next == 1 || state.newest.is_some() {
            state.newest = state.newest.max(Some(signed.record.observed_at));
        }
        state.next += 1;
        if let Some((cached, filter)) = &mut self.replay_filter
            && cached == segment
        {
            filter.insert(signed.id().as_slice());
        }
        if finish {
            self.try_finish_index(segment)?;
        }
        let archive_end = appended.as_ref().map(|(p, _)| (p.id, p.end));
        if let Some((position, warc)) = appended {
            if !confirm {
                group.offsets = Some(file);
                group.warc = Some(warc);
            }
            if position.start == 0 {
                self.notify_deadline(None);
            }
            if seal {
                self.seal_writer(position.id)?;
            }
            if last {
                self.seal_due()?;
            }
        }
        self.unconfirmed = false;
        if confirm && parsed(segment) {
            self.tell();
        }
        Ok(Kept {
            archive_end,
            capture_id: meta.capture_id,
            sequence: meta.sequence,
            warc_bytes,
        })
    }

    fn check_writer(&self, site: &str, followed: Option<u64>) -> io::Result<()> {
        if let Some(reason) = self.paused(site) {
            return Err(corrupt(reason.into()));
        }
        if let Some(id) = self.open_writers.get(site) {
            let writer = &self.writers[id];
            if writer.following().then_some(*id) != followed {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("a different archive file is open for {site}"),
                ));
            }
        }
        Ok(())
    }

    pub fn open_chunk(&self, site: &str) -> Option<crate::ArchiveChunk> {
        let id = self.open_writers.get(site)?;
        if self.open_damaged(*id) {
            return None;
        }
        let commit = self.writers[id].commit();
        Some(crate::ArchiveChunk {
            id: *id,
            end: commit.end,
            hash: commit.hash,
        })
    }

    pub fn open_bytes(&self, site: &str) -> io::Result<Option<(crate::ArchiveChunk, File)>> {
        if self.broken {
            return Err(io::Error::other("the store must be opened again"));
        }
        self.open_chunk(site)
            .map(|archive| {
                Ok((
                    archive,
                    File::open(crate::writer::opened(&self.dir, archive.id))?,
                ))
            })
            .transpose()
    }

    pub fn follow(
        &mut self,
        site: &str,
        file: crate::ArchiveChunk,
        offset: u64,
        bytes: &[u8],
    ) -> io::Result<()> {
        let id = file.id;
        self.check_writer(site, Some(id))?;
        if bytes.is_empty()
            || offset.checked_add(bytes.len() as u64) != Some(file.end)
            || id > i64::MAX as u64
            || self
                .open_chunk(site)
                .map(|file| (file.id, file.end))
                .unwrap_or((id, 0))
                != (id, offset)
        {
            return Err(corrupt("wrong archive file or offset".into()));
        }
        let hash = match self.writers.get(&id) {
            Some(writer) if writer.following() && writer.segment_key() == site => {
                writer.hash_after(bytes)
            }
            Some(_) => return Err(corrupt("different open chunk file".into())),
            None if crate::writer::manifest(&self.dir, id).try_exists()? => {
                return Err(corrupt("archive file already sealed".into()));
            }
            None => blake3::hash(bytes),
        };
        if hash.as_bytes() != &file.hash {
            return Err(corrupt("wrong archive hash".into()));
        }
        let segment = Segment::from_key(site);

        let transient = self.transient(site);
        let mut cursor = io::Cursor::new(bytes);
        let mut captures = Vec::new();
        while cursor.position() < bytes.len() as u64 {
            let start = cursor.position() as usize;
            let entry = crate::archive::read_entry(
                &mut cursor,
                Some((&segment, None)),
                Bodies::All,
                bytes.len() as u64,
            )?;
            let stored = match entry {
                crate::archive::Entry::Capture(stored) => stored,
                crate::archive::Entry::Crawl => {
                    return Err(corrupt("crawl in capture archive".into()));
                }
            };
            let signed = SignedCapture {
                meta: crate::archive::Metadata::signed(stored.record.encode(), stored.signature),
                record: stored.record,
                original: None,
                body: None,
                document: None,
            };
            if *signed.record.network_id != self.fleet.network_id
                || !signed.is_from_site_of(&segment)?
            {
                return Err(corrupt("wrong network or site".into()));
            }
            captures.push((
                signed,
                &bytes[start..cursor.position() as usize],
                Some(stored.sequence),
                transient
                    .then(|| crate::archive::compress(stored.document.as_deref()))
                    .transpose()?,
            ));
        }
        let mut seen =
            self.already_stored(&segment, captures.iter().map(|(capture, ..)| capture))?;
        let mut group = Group::default();
        for (capture, _, sequence, _) in &mut captures {
            if !seen.insert(capture.id()) {
                *sequence = None;
            }
        }
        let last_new = captures
            .iter()
            .rposition(|(_, _, sequence, _)| sequence.is_some());
        for (i, (capture, raw, sequence, text)) in captures.iter().enumerate() {
            self.commit(
                &segment,
                capture,
                Write::Follow(id, raw, *sequence, text.as_deref()),
                &mut group,
                i + 1 == captures.len() || last_new == Some(i),
            )?;
        }
        Ok(())
    }

    pub fn receive_sealed(
        &mut self,
        site: &str,
        mut file: crate::ArchiveChunk,
        bytes: &[u8],
    ) -> io::Result<u64> {
        if self.broken {
            return Err(io::Error::other("the store must be opened again"));
        }
        let good = bytes.len() as u64 == file.end && blake3::hash(bytes).as_bytes() == &file.hash;
        if good
            && (if self.transient(site) {
                self.known_inputs(site)?
            } else {
                self.sealed_chunks(site)?
            })
            .iter()
            .any(|f| f.hash == file.hash)
        {
            return Ok(0);
        }
        let files = crate::writer::segment_files(&self.dir, site)?;
        let damaged = files
            .into_iter()
            .find(|kept| kept.hash.as_bytes() == &file.hash && self.damage.contains(&kept.path));
        if let Some(damaged) = damaged {
            if !good {
                return Err(corrupt(format!("keeping damaged files for {site}")));
            }
            let replaced = damaged.path.metadata().map_or(0, |file| file.len());
            let copy = self.dir.join("mending.tmp");
            fs::write(&copy, bytes)?;
            self.mend(&damaged.path, &copy)?;
            return Ok(replaced);
        }
        file.id = self.free_archive_id(file.id)?;
        self.follow(site, file, 0, bytes)?;
        self.seal_followed(site, file)?;
        Ok(0)
    }

    pub fn receive_chunk(
        &mut self,
        site: &str,
        file: crate::ArchiveChunk,
        bytes: &[u8],
        takeover: bool,
    ) -> io::Result<u64> {
        if takeover && self.free_archive_id(file.id)? == file.id {
            self.follow(site, file, 0, bytes)?;
            self.seal_site(site)?;
            return Ok(0);
        }
        self.receive_sealed(site, file, bytes)
    }

    fn free_archive_id(&self, mut id: u64) -> io::Result<u64> {
        const DAY: u64 = 86_400_000_000_000;
        let day = id / DAY * DAY;
        while crate::writer::manifest(&self.dir, id).try_exists()?
            || crate::writer::opened(&self.dir, id).try_exists()?
        {
            id = if id == i64::MAX as u64 || id + 1 == day + DAY {
                day
            } else {
                id + 1
            };
        }
        Ok(id)
    }

    pub fn recovered_seal(&self, file: crate::ArchiveChunk) -> io::Result<bool> {
        Self::marked(crate::writer::written(&self.dir, file.id), file)
    }

    pub fn took_over(&self, file: crate::ArchiveChunk) -> io::Result<bool> {
        Self::marked(crate::writer::takeover(&self.dir, file.id), file)
    }

    fn marked(path: PathBuf, file: crate::ArchiveChunk) -> io::Result<bool> {
        match fs::read(path) {
            Ok(hash) => Ok(hash == file.hash),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn seal_site(&mut self, site: &str) -> io::Result<()> {
        if let Some(file) = self.open_chunk(site) {
            if self.following(site) {
                takeover::mark(&self.dir, file.id, &file.hash)?;
                self.seal_followed(site, file)?;
            } else {
                self.seal_writer(file.id)?;
            }
        }
        Ok(())
    }

    pub fn seal_open(&mut self, site: &str) -> io::Result<()> {
        match self.open_chunk(site) {
            Some(file) if self.following(site) => self.seal_followed(site, file).map(drop),
            _ => self.seal_site(site),
        }
    }

    pub fn seal_followed(&mut self, site: &str, file: crate::ArchiveChunk) -> io::Result<PathBuf> {
        if self.open_chunk(site) != Some(file) || !self.writers[&file.id].following() {
            return Err(corrupt("wrong archive end or hash".into()));
        }
        let mut hash = blake3::Hasher::new();
        let path = crate::writer::opened(&self.dir, file.id);
        let source = File::open(&path)?;
        let stamp = crate::Stamp::of(&source.metadata()?);
        hash.update_reader(source)?;
        if hash.finalize().as_bytes() != &file.hash {
            self.damage.record(site, &path, stamp);
            return Err(corrupt("followed archive hash mismatch".into()));
        }
        let path = self.seal_writer(file.id)?;
        if self.transient(site) {
            let segment = Segment::from_key(site);
            let dir = self.segment_dir(&segment);
            crate::parsed::write(
                &dir.join(format!("through-{}", hex(&file.hash))),
                self.segments[&segment].next - 1,
            )?;
            sync_dir(&dir)?;
        }
        Ok(path)
    }

    pub fn sealed_chunks(&self, site: &str) -> io::Result<Vec<crate::ArchiveChunk>> {
        let (mut files, mut seen) = (Vec::new(), HashSet::new());
        for file in crate::writer::segment_files(&self.dir, site)? {
            if self.damage.contains(&file.path) || !seen.insert(file.hash) {
                continue;
            }
            let Ok(found) = file.path.metadata() else {
                self.damage.record_file(site, &file.path, None);
                continue;
            };
            files.push(crate::ArchiveChunk {
                id: file.id,
                end: found.len(),
                hash: *file.hash.as_bytes(),
            });
        }
        files.sort_by_key(|file| file.id);
        Ok(files)
    }

    pub fn sealed_chunk_bytes(&self, site: &str) -> io::Result<u64> {
        Ok(self.sealed_chunks(site)?.iter().map(|f| f.end).sum())
    }

    pub fn archive_bytes(&self, site: &str) -> io::Result<u64> {
        if self.transient(site) {
            return Ok(0);
        }
        let open = self.open_chunk(site);
        let files = self.sealed_chunks(site)?.into_iter().chain(open);
        Ok(files.map(|file| file.end).sum())
    }

    pub fn hashes_to_keep(&self, site: &str) -> io::Result<Vec<[u8; 32]>> {
        Ok(crate::writer::segment_files(&self.dir, site)?
            .into_iter()
            .map(|file| *file.hash.as_bytes())
            .collect())
    }

    pub fn archived_hashes(&self, site: &str) -> io::Result<BTreeSet<[u8; 32]>> {
        Ok(crate::writer::segment_files(&self.dir, site)?
            .into_iter()
            .filter(|file| file.path.is_file() && !self.damage.contains(&file.path))
            .map(|file| *file.hash.as_bytes())
            .collect())
    }

    pub fn sealed_files(&self, key: &str) -> io::Result<Vec<PathBuf>> {
        Ok(crate::writer::segment_files(&self.dir, key)?
            .into_iter()
            .filter(|file| !self.damage.contains(&file.path))
            .map(|file| file.path)
            .collect())
    }

    pub fn delete_sealed_files(&mut self, key: &str) -> io::Result<()> {
        if self.damaged(key) {
            return Err(corrupt(format!("keeping damaged files for {key}")));
        }
        if self.broken {
            return Err(io::Error::other("the store must be opened again"));
        }
        for crate::writer::SegmentFile { path, location, .. } in
            crate::writer::segment_files(&self.dir, key)?
        {
            match fs::remove_file(&path) {
                Ok(()) => sync_dir(path.parent().unwrap())?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
            }
            fs::remove_file(&location)?;
            sync_dir(location.parent().unwrap())?;
        }
        Ok(())
    }

    pub fn holds_archive(&self) -> bool {
        self.archive_sites
            .iter()
            .any(|site| self.has_site(site) && !self.transient(site))
    }

    pub fn holds_index(&self) -> bool {
        self.segments
            .keys()
            .chain(self.broken_rows.keys())
            .any(|segment| self.indexed(&segment.site))
    }

    pub fn sites_held(&self) -> usize {
        self.archive_sites
            .iter()
            .filter(|site| self.has_site(site) && !self.transient(site))
            .count()
    }

    pub fn following(&self, site: &str) -> bool {
        self.open_writers
            .get(site)
            .is_some_and(|id| self.writers[id].following())
    }

    pub fn let_go(&mut self, site: &str, confirmed: &[crate::ArchiveChunk]) -> io::Result<u64> {
        if self.broken {
            return Err(io::Error::other("the store must be opened again"));
        }
        if self.damaged(site)
            || (confirmed.is_empty() && !self.transient(site))
            || self.open_chunk(site).is_some()
            || self.sealed_chunks(site)? != confirmed
            || self.historical_metadata(site)?
        {
            return Ok(0);
        }
        let segment = Segment::from_key(site);
        let work = || {
            let tmp = self.dir.join("retiring.tmp");
            crate::parsed::write(&tmp, site)?;
            fs::rename(tmp, self.dir.join("retiring"))?;
            sync_dir(&self.dir)?;
            finish_retirement(&self.dir)
        };
        let result = when_free(self.publications.as_deref(), work)?;
        self.broken |= result.is_err();
        result?;
        self.segments.remove(&segment);
        self.broken_rows.remove(&segment);
        self.replay_filter = None;
        Ok(confirmed.iter().map(|f| f.end).sum())
    }

    pub fn followed_due(&self) -> Vec<(String, crate::ArchiveChunk)> {
        let now = (self.policy.now)();
        self.writers
            .values()
            .take_while(|w| w.deadline <= now && self.policy.can_seal())
            .filter(|w| w.following())
            .filter_map(|w| {
                Some((
                    w.segment_key().to_owned(),
                    self.open_chunk(w.segment_key())?,
                ))
            })
            .collect()
    }

    pub fn seal_due(&mut self) -> io::Result<()> {
        let now = (self.policy.now)();
        while let Some((&id, writer)) = self
            .writers
            .iter()
            .find(|(_, w)| !w.following() && !self.open_damaged(w.id))
            && writer.due(now)
            && self.policy.can_seal()
        {
            if let Err(error) = self.seal_writer(id)
                && self.broken
            {
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn seal(&mut self) -> io::Result<Option<PathBuf>> {
        let Some((&id, _)) = self
            .writers
            .iter()
            .find(|(_, w)| !w.following() && !self.open_damaged(w.id))
        else {
            return Ok(None);
        };
        self.seal_writer(id).map(Some)
    }

    fn seal_writer(&mut self, id: u64) -> io::Result<PathBuf> {
        if self.broken {
            return Err(io::Error::other("the store must be opened again"));
        }
        let writer = self.writers.remove(&id).unwrap();
        self.open_writers.remove(writer.segment_key());
        let path = match writer.seal(&self.dir, false) {
            Ok(path) => path,
            Err(error) => {
                if error.kind() == io::ErrorKind::InvalidData {
                    self.broken_rows.insert(
                        Segment::from_key(writer.segment_key()),
                        Some(error.to_string()),
                    );
                    self.notify_deadline(None);
                } else {
                    self.broken = true;
                }
                return Err(error);
            }
        };
        self.notify_deadline((!writer.following()).then_some(writer.segment_key()));
        Ok(path)
    }

    pub fn finish_index(&mut self, segment: &Segment) -> io::Result<Option<String>> {
        if self.broken_rows.contains_key(segment) || self.paused(&segment.site).is_some() {
            return Ok(None);
        }
        if self.broken {
            return Err(io::Error::other(
                "an earlier write failed: the store must be opened again",
            ));
        }
        let sealed = self.try_finish_index(segment);
        self.broken |= sealed.is_err();
        sealed
    }

    fn try_finish_index(&mut self, segment: &Segment) -> io::Result<Option<String>> {
        let dir = self.segment_dir(segment);
        let Some(state) = self.segments.get_mut(segment) else {
            return Ok(None);
        };
        let Some(open) = state.open.take() else {
            return Ok(None);
        };
        let name = match open {
            Index::Previous(name) => name,
            Index::Writing { first, .. } if state.next == first => {
                state.open = Some(open);
                return Ok(None);
            }
            Index::Writing { first, hash } => ChunkName {
                first,
                last: state.next - 1,
                id: hash.finalize().into(),
            },
        };
        fs::rename(open_path(&dir, name.first), dir.join(name.file_name()))?;
        sync_dir(&dir)?;
        self.tell();
        Ok(Some(name.file_name()))
    }

    fn segment_snapshot_existing(&self, segment: &Segment) -> io::Result<SegmentSnapshot> {
        let mut snapshot = SegmentSnapshot::open(&self.dir, segment)?;
        for archive in &mut snapshot.archives {
            archive.damage = Some(self.damage.clone());
        }
        Ok(snapshot)
    }

    pub fn original(&mut self, segment: &Segment, signed: &mut SignedCapture) -> io::Result<Kept> {
        let archive = received(&segment.site);
        let kept = self.archive(&archive, signed)?;
        let commit = self.segments[&archive].latest.unwrap();
        let location = crate::writer::Location {
            id: commit.id,
            start: commit.end - kept.warc_bytes,
            end: commit.end,
        };
        signed.original = Some((segment.site.clone(), kept.sequence, location));
        Ok(kept)
    }

    pub fn segment_snapshot(&self, segment: &Segment) -> io::Result<Option<SegmentSnapshot>> {
        if !self.segments.contains_key(segment) {
            return Ok(None);
        }
        self.segment_snapshot_existing(segment).map(Some)
    }

    fn each_stored(
        &self,
        segment: &Segment,
        bodies: Bodies,
        take: impl FnMut(Stored) -> io::Result<()>,
    ) -> io::Result<u64> {
        self.segment_snapshot_existing(segment)?
            .each_stored(bodies, take)
    }

    pub fn each_record(
        &self,
        segment: &Segment,
        take: impl FnMut(Stored) -> io::Result<()>,
    ) -> io::Result<u64> {
        self.each_stored(segment, Bodies::None, take)
    }

    pub fn each_capture(
        &self,
        segment: &Segment,
        take: impl FnMut(Stored) -> io::Result<()>,
    ) -> io::Result<u64> {
        self.each_stored(segment, Bodies::All, take)
    }

    pub fn records(&self, segment: &Segment) -> io::Result<Vec<Stored>> {
        let mut all = Vec::new();
        self.each_record(segment, |stored| {
            all.push(stored);
            Ok(())
        })?;
        Ok(all)
    }

    pub fn captures(&self, segment: &Segment) -> io::Result<Vec<Stored>> {
        let mut all = Vec::new();
        self.each_capture(segment, |stored| {
            all.push(stored);
            Ok(())
        })?;
        Ok(all)
    }

    pub fn segment_check(&self, segment: &Segment) -> io::Result<Option<SegmentCheck>> {
        let Some(state) = self.segments.get(segment) else {
            return Ok(None);
        };
        if self.segment_dir(segment).join("indexed").is_dir() {
            self.known_inputs(&segment.site)?;
        }
        Ok(Some(SegmentCheck {
            segment: segment.clone(),
            snapshot: self.segment_snapshot_existing(segment)?,
            archive: (self.archive_sites.contains(&segment.site) && !self.transient(&segment.site))
                .then(|| self.dir.clone()),
            recorded: state.next - 1,
        }))
    }

    pub fn segment_checks(&self) -> io::Result<Vec<SegmentCheck>> {
        self.segments
            .keys()
            .filter_map(|segment| self.segment_check(segment).transpose())
            .collect()
    }

    pub fn verify(&self) -> io::Result<u64> {
        if let Some(reason) = self.broken_rows.values().flatten().next() {
            return Err(corrupt(reason.clone()));
        }
        let mut count = 0;
        for check in self.segment_checks()? {
            count += check.run()?;
        }
        Ok(count)
    }
}

pub struct SegmentCheck {
    segment: Segment,
    snapshot: SegmentSnapshot,
    archive: Option<PathBuf>,
    recorded: u64,
}

impl SegmentCheck {
    pub fn segment(&self) -> &Segment {
        &self.segment
    }

    pub fn run(&self) -> io::Result<u64> {
        let mut count = 0;
        let mut rows = HashSet::new();
        let held = self.snapshot.each_capture(|stored| {
            if stored.archived {
                count += 1;
            } else if self.archive.is_some() {
                rows.insert(stored.capture_id);
            }
            Ok(())
        })?;
        if !rows.is_empty()
            && let Some(root) = &self.archive
        {
            for file in crate::writer::segment_files(root, &self.segment.site)? {
                crate::scan_warc(&file.path, 0, Bodies::None, |row, _| {
                    count += u64::from(rows.remove(&row.capture_id));
                    Ok(!rows.is_empty())
                })?;
                if rows.is_empty() {
                    break;
                }
            }
        }
        if !rows.is_empty() {
            return Err(corrupt(format!(
                "{}: missing archive copies for {} signed captures",
                self.segment,
                rows.len()
            )));
        }
        if held != self.recorded {
            return Err(corrupt(format!(
                "{} holds {held} captures, but {} were recorded",
                self.segment, self.recorded
            )));
        }
        Ok(count)
    }
}

#[cfg(all(test, target_os = "linux"))]
#[cfg(unix)]
#[test]
fn a_full_disk_stops_recording_before_the_next_capture_is_confirmed() {
    let dir = crate::test_peer::folder().unwrap();
    let segment = Segment::from_key("example.com");
    let mut store = Store::open(dir.path()).unwrap();
    let record = |at| {
        let mut record = CaptureRecord::new("https://example.com/terms", at, "r1");
        record.http_status = Some(200);
        record
    };
    let first = store
        .record_response(&segment, record(1), Some(b"saved"), Some(b"saved"))
        .unwrap();
    let id = store.open_writers["example.com"];
    let path = dir.path().join(format!("archive/open-{id}.warc.gz"));
    let saved = path.with_extension("saved");
    fs::rename(&path, &saved).unwrap();
    std::os::unix::fs::symlink("/dev/full", &path).unwrap();
    let sender = crate::test_peer::folder().unwrap();
    let fetcher = Store::open(sender.path()).unwrap();
    let lost = fetcher
        .prepare(record(2), Some(b"lost"), Some(b"lost"))
        .unwrap();
    let error = store.archive_group(&[lost]).unwrap_err();
    fs::rename(saved, path).unwrap();
    assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    assert!(!store.unconfirmed());
    assert!(
        store
            .record_response(&segment, record(3), None, None)
            .is_err()
    );
    drop(store);
    let mut store = Store::open(dir.path()).unwrap();
    assert_eq!(store.verify().unwrap(), 1);
    assert_eq!(
        store.captures(&segment).unwrap()[0].capture_id,
        first.capture_id
    );
    assert_eq!(
        store
            .record_response(&segment, record(3), None, None)
            .unwrap()
            .sequence,
        2
    );
}

#[cfg(test)]
#[test]
fn appending_to_an_old_segment_rebuilds_committed_inputs_across_sealed_and_open_offsets()
-> io::Result<()> {
    let dir = crate::test_peer::folder()?;
    let mut store = Store::open(dir.path())?;
    let segment = Segment::from_key("example.com");
    let root = store.segment_dir(&segment);
    for n in 1..=2 {
        let capture = store.prepare(
            CaptureRecord::new("https://example.com/", n, "1p1"),
            None,
            None,
        )?;
        store.keep_rows(&segment, &capture)?;
        if n == 1 {
            store.finish_index(&segment)?;
        }
    }
    drop(store);
    let mut old = Checkpoint::read(&root)?.unwrap();
    let mut expected = old.inputs.take().unwrap().resume()?;
    old.publish(&root)?;
    let mut restored = Store::open(dir.path())?;
    assert_eq!(restored.records(&segment)?.len(), 2);
    let capture = restored.prepare(
        CaptureRecord::new("https://example.com/", 3, "1p1"),
        None,
        None,
    )?;
    expected.record(&segment, &capture.record, capture.id());
    restored.keep_rows(&segment, &capture)?;
    assert_eq!(
        Checkpoint::read(&root)?.unwrap().inputs,
        Some(expected.finish())
    );
    Ok(())
}

#[cfg(test)]
#[test]
fn older_rows_share_one_replay_scan_but_a_racing_or_repeated_capture_still_checks_the_id() {
    let folder = crate::test_peer::folder().unwrap();
    let mut store = Store::open(folder.path()).unwrap();
    let segment = Segment::from_key("example.com");
    let captures = (0..128)
        .rev()
        .map(|at| {
            store
                .prepare(
                    CaptureRecord::new("https://example.com/terms", at, "crawl"),
                    None,
                    None,
                )
                .unwrap()
        })
        .collect::<Vec<_>>();
    let mut scans = 0;
    for capture in &captures {
        let prepared = store.plan_rows(&segment, capture).prepare().unwrap();
        scans += usize::from(prepared.scanned.is_some());
        store.commit_rows(prepared).unwrap();
    }
    assert!(scans < 3, "{scans} full replay scans");
    let late = store
        .prepare(
            CaptureRecord::new("https://example.com/terms", -1, "crawl"),
            None,
            None,
        )
        .unwrap();
    let stalled = store.plan_rows(&segment, &late).prepare().unwrap();
    store.keep_rows(&segment, &late).unwrap();
    assert_eq!(
        store.commit_rows(stalled).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    for capture in [&captures[0], &captures[63], &late] {
        store.keep_rows(&segment, capture).unwrap();
    }
    assert_eq!(store.records(&segment).unwrap().len(), captures.len() + 1);
}

#[cfg(test)]
#[test]
fn retirement_interrupted_after_any_metadata_removal_finishes_on_reopen() -> io::Result<()> {
    let names = ["manifest", "written", "takeover", "receipts"];
    for stuck in names {
        let dir = crate::test_peer::folder()?;
        let site = "example.com";
        let segment = Segment::from_key(site);
        let mut store = Store::open(dir.path())?;
        store.record_response(
            &segment,
            CaptureRecord::new("https://example.com/", 1, "crawl"),
            None,
            None,
        )?;
        store.seal()?;
        let files = store.sealed_chunks(site)?;
        let [file] = files[..] else {
            panic!("expected one sealed file");
        };
        let root = dir.path();
        let paths = [
            crate::writer::manifest(root, file.id),
            crate::writer::written(root, file.id),
            crate::writer::takeover(root, file.id),
            crate::writer::receipts(root, file.id),
        ];
        let location = crate::writer::segment_files(root, site)?.remove(0).location;
        let blocked = &paths[names.iter().position(|n| *n == stuck).unwrap()];
        remove_file(blocked)?;
        fs::create_dir(blocked)?;
        fs::write(blocked.join("entry"), b"")?;
        assert!(store.let_go(site, &files).is_err(), "{stuck}");
        drop(store);
        assert!(location.exists(), "{stuck}");
        fs::remove_dir_all(blocked)?;
        fs::write(blocked, b"")?;
        let store = Store::open(root)?;
        for path in paths.iter().chain([&location]) {
            assert!(!path.exists(), "{stuck}: {} survived", path.display());
        }
        assert!(store.sealed_chunks(site)?.is_empty());
        assert!(!root.join("retiring").exists());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn an_unusable_saved_hash_closes_only_the_previous_offsets() -> io::Result<()> {
    for saved in [
        None,
        Some(vec![1].into()),
        Some(Sha256::new().serialize().to_vec().into()),
    ] {
        let dir = crate::test_peer::folder()?;
        let segment = Segment::from_key("example.com");
        let mut store = Store::open(dir.path())?;
        let record = |n| CaptureRecord::new("https://example.com/", n, "r1");
        store.record_response(&segment, record(1), None, None)?;
        let root = store.segment_dir(&segment);
        drop(store);
        let mut head = Checkpoint::read(&root)?.unwrap();
        head.hash = saved;
        head.publish(&root)?;
        let mut store = Store::open(dir.path())?;
        store.record_response(&segment, record(2), None, None)?;
        assert!(root.join(head.name.file_name()).exists());
        assert_eq!(store.verify()?, 2);
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn a_full_disk_puts_off_sealing_until_there_is_space_even_after_a_restart() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;
    let dir = crate::test_peer::folder().unwrap();
    let free = Arc::new(AtomicU64::new(0));
    let policy = |hours: u64| {
        let free = Arc::clone(&free);
        ArchivePolicy {
            now: Box::new(move || SystemTime::UNIX_EPOCH + Duration::from_hours(hours)),
            resources: Box::new(move || (None, Some(free.load(Ordering::Relaxed)))),
            ..ArchivePolicy::default()
        }
    };
    let segment = Segment::from_key("example.com");
    let mut store = Store::open_with(dir.path(), policy(1)).unwrap();
    let record = CaptureRecord::new("https://example.com/terms", 1, "r1");
    store.record_response(&segment, record, None, None).unwrap();
    store.policy = policy(30);
    store.seal_due().unwrap();
    assert!(store.open_chunk("example.com").is_some());
    drop(store);
    let mut store = Store::open_with(dir.path(), policy(30)).unwrap();
    assert!(store.open_chunk("example.com").is_some());
    free.store(1 << 20, Ordering::Relaxed);
    store.seal_due().unwrap();
    assert!(store.open_chunk("example.com").is_none());
    assert_eq!(store.sealed_chunks("example.com").unwrap().len(), 1);
    assert_eq!(store.verify().unwrap(), 1);
}
