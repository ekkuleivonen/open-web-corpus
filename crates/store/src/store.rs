mod index;
mod takeover;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::Sender;
use std::time::SystemTime;

use bytes::Bytes;
use iroh_base::{EndpointId, SecretKey};
use parquet::bloom_filter::Sbbf;
use sha2::{Digest, Sha256};

use crate::SignedCapture;
use crate::archive::{Bodies, Records};
use crate::disk::{make_dirs, sync_dir};
use crate::fingerprint::{self, Builder, Evidence};
use crate::part::Part;
use crate::record::{CaptureRecord, sha256};
use crate::segment::{Archive, Checkpoint, SegmentName, archives_in, hex, open_path};

use crate::writer::{ArchivePolicy, Commit, Writer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kept {
    pub archive_end: Option<(u64, u64)>,
    pub capture_id: [u8; 32],
    pub sequence: u64,
    pub warc_bytes: u64,
    pub input_bytes: u64,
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
    fn open(dir: &Path, part: &Part) -> io::Result<Self> {
        Ok(Self {
            part: part.clone(),
            archives: archives_in(&dir.join("parts").join(part.dir()))?,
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
                    input_bytes: 0,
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
        let part = &self.part;
        let mut seen = HashSet::new();
        let mut sequence = 0;
        for archive in &self.archives {
            let mut records = Records::open(part, archive, bodies)?;
            while let Some(stored) = records.read()? {
                sequence += 1;
                if stored.sequence != sequence {
                    return Err(corrupt(format!(
                        "{part} holds capture {} where {sequence} belongs",
                        stored.sequence
                    )));
                }
                if !seen.insert(stored.capture_id) {
                    return Err(corrupt(format!(
                        "{part} holds capture {} twice",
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
    part: Part,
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
            && !crate::parsed::Index::load(&self.dir, &self.part)?.writable(self.peer)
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
            let snapshot = PartSnapshot::open(&self.dir, &self.part)?;
            let mut filter = Sbbf::new_with_num_of_bytes(256 << 10);
            (existing, self.newest) =
                snapshot.find(peer, signed.id(), |id| filter.insert(id.as_slice()))?;
            scanned = Some(filter);
        }
        let text = if existing.is_none() && signed.reference(&self.part, self.peer).is_none() {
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

struct Index {
    first: u64,
    hash: Sha256,
}

struct PartState {
    inputs: Option<Evidence>,
    sites: Option<BTreeSet<String>>,
    next: u64,
    open: Option<Index>,
    latest: Option<Commit>,
    newest: Option<i64>,
    writable: bool,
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
    pieces: BTreeMap<String, u64>,
    deadline: Option<ArchiveDeadline>,
    changed: Option<Sender<()>>,
    publications: Option<Arc<crate::Readers>>,
    parts: BTreeMap<Part, PartState>,
    clocks: BTreeMap<String, Arc<AtomicI64>>,
    replay_filter: Option<(Part, Sbbf)>,
    broken: bool,
    broken_rows: BTreeSet<Part>,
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

pub(crate) fn received(site: &str) -> Part {
    Part {
        site: site.into(),
        prefix: RECEIVED.into(),
    }
}

fn sql_input(part: &Part) -> bool {
    part.prefix != RECEIVED
}

fn parsed(part: &Part) -> bool {
    sql_input(part) && part.parser().is_none_or(|v| v == owc_parse::PARSER_VERSION)
}

fn offsets(dir: &Path) -> io::Result<u64> {
    let mut size = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.path().extension().is_some_and(|ext| ext == "offsets") {
            size += entry.metadata()?.len();
        }
    }
    Ok(size)
}

pub fn index_input_bytes(dir: &Path) -> io::Result<u64> {
    let root = dir.join("parts");
    let mut size = 0;
    for part in parts_in(&root)?.into_iter().filter(sql_input) {
        size += offsets(&root.join(part.dir()))? + fingerprint::INPUT_BYTES;
    }
    Ok(size)
}

pub fn discovery_parts(dir: &Path) -> io::Result<BTreeSet<Part>> {
    let mut parts: BTreeSet<_> = parts_in(&dir.join("parts"))?.into_iter().collect();
    parts.extend(parts_in(&dir.join("index/parsed"))?);
    parts.retain(parsed);
    Ok(parts)
}

pub(crate) fn parts_on_disk(dir: &Path) -> io::Result<Vec<Part>> {
    let indexed = parts_in(&dir.join("index/parsed"))?;
    let mut parts = parts_in(&dir.join("parts"))?;
    parts.retain(parsed);
    let present: HashSet<_> = parts.iter().collect();
    if let Some(missing) = indexed
        .iter()
        .find(|part| parsed(part) && !present.contains(part))
    {
        return Err(corrupt(format!("missing archive for {missing}")));
    }
    Ok(parts)
}

fn parts_in(root: &Path) -> io::Result<Vec<Part>> {
    let mut parts = Vec::new();
    if !root.try_exists()? {
        return Ok(parts);
    }
    for site in fs::read_dir(root)? {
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

fn finish_retirement(dir: &Path) -> io::Result<()> {
    let marker = dir.join("retiring");
    if !marker.try_exists()? {
        return Ok(());
    }
    let site: String =
        minicbor::decode(&crate::parsed::checked(&marker)?).map_err(io::Error::other)?;
    let part = Part::whole_site(&site);
    for root in ["index/parsed", "parts"] {
        let path = dir.join(root).join(part.dir());
        if path.try_exists()? {
            fs::remove_dir_all(&path)?;
            sync_dir(path.parent().unwrap())?;
        }
    }
    for file in crate::writer::piece_files(dir, &site)? {
        for path in [
            file.path,
            crate::writer::manifest(dir, file.id),
            crate::writer::written(dir, file.id),
            crate::writer::receipts(dir, file.id),
            crate::writer::takeover(dir, file.id),
            file.location,
        ] {
            if path.try_exists()? {
                fs::remove_file(&path)?;
                sync_dir(path.parent().unwrap())?;
            }
        }
    }
    fs::remove_file(marker)?;
    sync_dir(dir)
}

impl Store {
    pub fn open(dir: &Path) -> io::Result<Store> {
        Store::open_with(dir, ArchivePolicy::default())
    }

    pub fn open_with(dir: &Path, policy: ArchivePolicy) -> io::Result<Store> {
        let key = owc_keys::load(dir)
            .map_err(|error| corrupt(format!("cannot load the collection’s peer key: {error}")))?;
        let fleet = owc_keys::FleetSecret::load(dir)?.bind(key.public());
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
        finish_retirement(dir)?;
        index::finish(dir)?;
        takeover::finish(dir)?;
        let parts = parts_in(&dir.join("parts"))?;
        let mut store = Store {
            archive_sites: BTreeSet::new(),
            dir: dir.to_owned(),
            fleet,
            key,
            lock,
            writers: BTreeMap::new(),
            pieces: BTreeMap::new(),
            policy,
            deadline: None,
            changed: None,
            publications: None,
            parts: BTreeMap::new(),
            clocks: BTreeMap::new(),
            replay_filter: None,
            broken: false,
            broken_rows: BTreeSet::new(),
            unconfirmed: false,
        };
        let mut latest = BTreeMap::new();
        for part in parts {
            if store
                .part_dir(&part)
                .with_file_name("captures-only")
                .try_exists()?
            {
                store.archive_sites.insert(part.site.clone());
            }
            let state = store.recover(&part)?;
            if let Some(commit) = state.latest {
                let last = latest.entry(commit.id).or_insert(commit);
                if last.end < commit.end {
                    *last = commit;
                }
            }
            store.parts.insert(part, state);
        }
        store.writers = Writer::recover(dir, &store.policy, &latest)?;
        for (&id, writer) in &store.writers {
            if store.pieces.insert(writer.piece().to_owned(), id).is_some() {
                return Err(corrupt("multiple open WARCs for one piece".into()));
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
                self.writers.values().next().map(|w| w.deadline),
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
        self.publications = Some(readers);
    }

    fn tell(&self) {
        if let Some(changed) = &self.changed {
            let _ = changed.send(());
        }
    }

    pub fn archive_sites(&self) -> &BTreeSet<String> {
        &self.archive_sites
    }

    pub fn require_captures(&mut self, site: &str) -> io::Result<()> {
        if !self.archive_sites.contains(site) {
            if !self.want_records(site)?.is_empty() {
                return Err(corrupt("combined crawl still active".into()));
            }
            let marker = self
                .part_dir(&Part::whole_site(site))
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

    pub fn has_site(&self, site: &str) -> bool {
        self.parts.contains_key(&Part::whole_site(site))
    }

    pub fn parts(&self) -> Vec<Part> {
        self.parts.keys().cloned().collect()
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

    fn part_dir(&self, part: &Part) -> PathBuf {
        self.dir.join("parts").join(part.dir())
    }

    fn recover(&self, part: &Part) -> io::Result<PartState> {
        let dir = self.part_dir(part);
        let archives = archives_in(&dir)?;
        let next = archives.last().map_or(1, |archive| archive.name.last + 1);
        let open = archives.last().filter(|archive| archive.length.is_some());
        let checkpoint = Checkpoint::read(&dir)?;
        let mut state = PartState {
            inputs: checkpoint.as_ref().and_then(|head| head.inputs.clone()),
            sites: checkpoint.as_ref().and_then(|head| head.sites.clone()),
            next,
            open: None,
            newest: None,
            writable: false,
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
            } else if file.starts_with("rows-v")
                && (file.contains("-piece-") || file.ends_with(".tmp"))
            {
                fs::remove_dir_all(path)?;
            }
        }
        let mut rebuild =
            (parsed(part) && next > 1 && state.inputs.is_none()).then(Builder::default);
        if let Some(inputs) = &mut rebuild {
            for archive in archives.iter().filter(|a| a.length.is_none()) {
                let mut records = Records::open(part, archive, Bodies::None)?;
                while let Some(row) = records.read()? {
                    inputs.record(part, &row.record, row.capture_id);
                }
            }
        }
        if let Some(archive) = open {
            let mut records = Records::open(part, archive, Bodies::All)?;
            let mut seen = HashSet::new();
            while let Some(stored) = records.read()? {
                if let Some(inputs) = &mut rebuild {
                    inputs.record(part, &stored.record, stored.capture_id);
                }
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
        if let Some(inputs) = rebuild {
            let mut head = checkpoint.ok_or_else(|| corrupt("missing checkpoint".into()))?;
            state.inputs = Some(inputs.finish());
            head.inputs.clone_from(&state.inputs);
            head.publish(&dir)?;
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
        part: &Part,
        record: CaptureRecord,
        body: Option<&[u8]>,
        document: Option<&[u8]>,
    ) -> io::Result<Kept> {
        let signed = self.prepare(record, body, document)?;
        self.archive(part, &signed)
    }

    pub fn archive(&mut self, part: &Part, signed: &SignedCapture) -> io::Result<Kept> {
        self.seal_due()?;
        self.commit(part, signed, Write::Original, &mut Group::default(), true)
    }

    fn already_stored<'a>(
        &mut self,
        part: &Part,
        captures: impl Iterator<Item = &'a SignedCapture>,
    ) -> io::Result<HashSet<[u8; 32]>> {
        let mut possible = HashSet::new();
        if let Some(state) = self.parts.get(part) {
            for capture in captures {
                if state
                    .newest
                    .is_none_or(|time| capture.record.observed_at <= time)
                    && self.plan_rows(part, capture).possible_replay
                {
                    possible.insert(capture.id());
                }
            }
        }
        let mut seen = HashSet::new();
        if !possible.is_empty() {
            let mut filter = Sbbf::new_with_num_of_bytes(256 << 10);
            let mut newest = None;
            self.part_snapshot_existing(part)?.each_record(|row| {
                filter.insert(row.capture_id.as_slice());
                if possible.contains(&row.capture_id) {
                    seen.insert(row.capture_id);
                }
                newest = newest.max(Some(row.record.observed_at));
                Ok(())
            })?;
            self.parts.get_mut(part).unwrap().newest = newest;
            self.replay_filter = Some((part.clone(), filter));
        }
        Ok(seen)
    }

    pub fn archive_group(&mut self, captures: &[SignedCapture]) -> io::Result<Vec<Kept>> {
        let Some(first) = captures.first() else {
            return Ok(Vec::new());
        };
        let part = first.part()?;
        if captures
            .iter()
            .any(|capture| capture.part().as_ref().ok() != Some(&part))
        {
            return Err(corrupt("a group must belong to one piece".into()));
        }
        self.check_writer(&part.site, None)?;
        self.seal_due()?;
        let mut seen = self.already_stored(&part, captures.iter())?;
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
                    &part,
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

    pub fn plan_rows<'a>(&self, part: &Part, signed: &'a SignedCapture) -> RowPlan<'a> {
        let state = self.parts.get(part);
        RowPlan {
            dir: self.dir.clone(),
            peer: self.peer(),
            part: part.clone(),
            signed,
            next: state.map_or(1, |s| s.next),
            newest: state.and_then(|s| s.newest),
            check_origin: state.is_some_and(|s| !s.writable),
            possible_replay: self.replay_filter.as_ref().is_none_or(|(cached, filter)| {
                cached != part || filter.check(signed.id().as_slice())
            }),
        }
    }

    pub fn commit_rows(&mut self, rows: PreparedRows<'_>) -> io::Result<Kept> {
        let plan = rows.plan;
        let state = self.parts.get_mut(&plan.part);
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
            self.replay_filter = Some((plan.part.clone(), filter));
        }
        if let Some(existing) = rows.existing {
            return Ok(existing);
        }
        self.commit(
            &plan.part,
            plan.signed,
            Write::Rows(&rows.text),
            &mut Group::default(),
            true,
        )
    }

    pub fn keep_rows(&mut self, part: &Part, signed: &SignedCapture) -> io::Result<Kept> {
        self.commit_rows(self.plan_rows(part, signed).prepare()?)
    }

    fn commit(
        &mut self,
        part: &Part,
        signed: &SignedCapture,
        write: Write<'_>,
        group: &mut Group,
        last: bool,
    ) -> io::Result<Kept> {
        if part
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
        self.unconfirmed = false;
        if self.broken_rows.contains(part) {
            return Err(io::Error::other(
                "reopen the store before indexing more captures here",
            ));
        }
        let kept = self.append(part, signed, write, group, last);
        if kept.is_err() {
            if matches!(write, Write::Rows(_)) && parsed(part) {
                self.broken_rows.insert(part.clone());
            } else {
                self.broken = true;
            }
        }
        kept
    }

    fn offset_file(&mut self, part: &Part, group: &mut Group) -> io::Result<(PathBuf, File)> {
        let dir = self.part_dir(part);
        if !self.parts.contains_key(part) {
            make_dirs(&dir)?;
            self.parts.insert(
                part.clone(),
                PartState {
                    inputs: None,
                    sites: Some(BTreeSet::new()),
                    next: 1,
                    open: None,
                    latest: None,
                    newest: None,
                    writable: true,
                },
            );
        }
        let state = self.parts.get_mut(part).unwrap();
        let file = if let Some(file) = group.offsets.take() {
            file
        } else if let Some(index) = &state.open {
            OpenOptions::new()
                .append(true)
                .open(open_path(&dir, index.first))?
        } else {
            let first = state.next;
            let file = File::create_new(open_path(&dir, first))?;
            sync_dir(&dir)?;
            Checkpoint {
                inputs: state.inputs.clone(),
                name: SegmentName {
                    first,
                    last: first - 1,
                    id: sha256(&[]),
                },
                length: 0,
                sites: state.sites.clone(),
                latest: state.latest,
            }
            .publish(&dir)?;
            state.open = Some(Index {
                first,
                hash: Sha256::new(),
            });
            file
        };
        Ok((dir, file))
    }

    pub fn site_clock(&mut self, site: &str) -> io::Result<Arc<AtomicI64>> {
        if let Some(clock) = self.clocks.get(site) {
            return Ok(clock.clone());
        }
        let part = Part::whole_site(site);
        let mut newest = 0;
        if let Some(state) = self.parts.get(&part) {
            if let Some(date) = state.newest {
                newest = date;
            } else if state.next > 1 {
                self.each_record(&part, |row| {
                    newest = newest.max(row.record.observed_at);
                    Ok(())
                })?;
            }
            for record in self.want_records(site)? {
                newest = newest.max(record.date());
            }
        }
        let clock = Arc::new(AtomicI64::new(newest));
        self.clocks.insert(site.into(), clock.clone());
        Ok(clock)
    }

    pub fn wants(&self, site: &str) -> io::Result<Vec<(crate::SavedWant, Option<crate::EndNote>)>> {
        let mut starts = BTreeMap::new();
        let mut ends = BTreeMap::new();
        for record in self.want_records(site)? {
            match record {
                crate::WantRecord::Start(want) => {
                    starts.insert((want.name.clone(), want.began), want);
                }
                crate::WantRecord::End(note) => {
                    let entry = ends
                        .entry((note.name.clone(), note.began))
                        .or_insert_with(|| note.clone());
                    if (note.ended, note.capped) > (entry.ended, entry.capped) {
                        *entry = note;
                    }
                }
            }
        }
        Ok(starts
            .into_iter()
            .map(|(key, want)| (want, ends.remove(&key)))
            .collect())
    }

    fn want_records(&self, site: &str) -> io::Result<Vec<crate::WantRecord>> {
        let mut wants = Vec::new();
        let mut read = |path: PathBuf, offsets: &[u64]| -> io::Result<()> {
            if offsets.is_empty() {
                return Ok(());
            }
            let mut file = io::BufReader::new(File::open(path)?);
            for &offset in offsets {
                file.seek(io::SeekFrom::Start(offset))?;
                let want = crate::WantRecord::read(&mut file)?;
                if want.site()? != site {
                    return Err(corrupt("wrong site for want".into()));
                }
                wants.push(want);
            }
            Ok(())
        };
        if let Some(&id) = self.pieces.get(site) {
            read(
                crate::writer::opened(&self.dir, id),
                &self.writers[&id].wants,
            )?;
        }
        for piece in crate::writer::piece_files(&self.dir, site)? {
            let bytes = fs::read(piece.location)?;
            let (offsets, trailing) = bytes.as_chunks::<8>();
            if !trailing.is_empty() {
                return Err(corrupt("invalid want offsets".into()));
            }
            let offsets: Vec<_> = offsets.iter().copied().map(u64::from_le_bytes).collect();
            read(piece.path, &offsets)?;
        }
        Ok(wants)
    }

    pub fn save_want(&mut self, want: &crate::WantRecord) -> io::Result<crate::ArchiveFile> {
        let site = want.site()?;
        if self.archive_sites.contains(&site) {
            return Err(corrupt("want in capture archive".into()));
        }
        self.check_writer(&site, None)?;
        self.append_want(&site, None, &want.encode()?, want.date())
    }

    fn append_want(
        &mut self,
        site: &str,
        following: Option<u64>,
        bytes: &[u8],
        date: i64,
    ) -> io::Result<crate::ArchiveFile> {
        if self.broken {
            return Err(io::Error::other("the store must be opened again"));
        }
        let part = Part::whole_site(site);
        let result = (|| {
            let id = if let Some(&id) = self.pieces.get(site) {
                id
            } else {
                self.offset_file(&part, &mut Group::default())?;
                let writer = Writer::start(&self.dir, &self.policy, &part, site, following)?;
                let id = writer.id;
                self.pieces.insert(site.into(), id);
                self.writers.insert(id, writer);
                id
            };
            self.writers
                .get_mut(&id)
                .unwrap()
                .append_want(&self.dir, bytes)?;
            if let Some(clock) = self.clocks.get(site) {
                clock.fetch_max(date, Ordering::Relaxed);
            }
            let file = self.open_archive(site).unwrap();
            self.notify_deadline(None);
            if following.is_none() {
                self.seal_due()?;
            }
            Ok(file)
        })();
        self.broken |= result.is_err();
        result
    }

    fn append(
        &mut self,
        part: &Part,
        signed: &SignedCapture,
        write: Write<'_>,
        group: &mut Group,
        last: bool,
    ) -> io::Result<Kept> {
        let (dir, mut file) = self.offset_file(part, group)?;
        let piece = url::Url::parse(&signed.record.url)
            .ok()
            .and_then(|url| url.host_str().and_then(owc_address::site));

        let state = self.parts.get_mut(part).unwrap();
        let mut meta = signed.meta.clone();
        meta.part = part.to_string();
        meta.sequence = state.next;
        let open = state.open.as_mut().unwrap();
        let mut input_bytes = 0;
        let mut appended = None;
        let warc_bytes = if let Write::Rows(text) = write {
            let before = file.metadata()?.len();
            if let Some((sequence, location)) = signed.reference(part, self.key.public()) {
                location.reference(&mut file, sequence)?;
            } else {
                meta.write_rows(&mut file, text)?;
            }
            input_bytes = file.stream_position()? - before;
            if state.next == 1 {
                input_bytes += fingerprint::INPUT_BYTES;
            }
            0
        } else {
            let piece = piece
                .as_ref()
                .ok_or_else(|| corrupt("capture has no site".into()))?;
            let followed = match write {
                Write::Follow(id, bytes, ..) => Some((id, bytes)),
                _ => None,
            };
            let id = if let Some(&id) = self.pieces.get(piece) {
                if self.writers[&id].following() != followed.is_some()
                    || followed.is_some_and(|(expected, _)| expected != id)
                {
                    return Err(corrupt("different open archive file".into()));
                }
                id
            } else {
                let writer =
                    Writer::start(&self.dir, &self.policy, part, piece, followed.map(|v| v.0))?;
                let id = writer.id;
                self.pieces.insert(piece.clone(), id);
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
            writer.select(&self.dir, part)?;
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
                    input_bytes: 0,
                });
            }
            state.latest = Some(writer.commit());
            appended = Some((position, warc));
            if let Write::Follow(_, _, _, Some(text)) = write {
                let before = file.metadata()?.len();
                meta.write_rows(&mut file, text)?;
                input_bytes = file.stream_position()? - before;
                if state.next == 1 {
                    input_bytes += fingerprint::INPUT_BYTES;
                }
            } else if let Write::Follow(_, _, Some(sequence), _) = write {
                position.followed(&mut file, sequence)?;
            } else {
                position.write(&mut file)?;
            }
            position.end - position.start
        };
        let finish = state.next + 1 - open.first >= 1024;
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
        open.hash.update(meta.capture_id);
        let name = SegmentName {
            first: open.first,
            last: state.next,
            id: open.hash.clone().finalize().into(),
        };
        if parsed(part)
            && let Some(sites) = &mut state.sites
            && let Some(site) = piece
            && site != part.site
        {
            sites.insert(site);
            if sites.len() > 128 {
                state.sites = None;
            }
        }
        if parsed(part) {
            let mut inputs = match &state.inputs {
                Some(previous) if previous.count == state.next - 1 => previous.resume()?,
                None if state.next == 1 => Builder::default(),
                _ => return Err(corrupt("wrong committed capture count".into())),
            };
            inputs.record(part, &signed.record, meta.capture_id);
            state.inputs = Some(inputs.finish());
        }
        if confirm {
            self.unconfirmed = true;
            Checkpoint {
                inputs: state.inputs.clone(),
                name,
                sites: state.sites.clone(),
                latest: state.latest,
                length: file.stream_position()?,
            }
            .publish(&dir)?;
        }
        if state.next == 1 || state.newest.is_some() {
            state.newest = state.newest.max(Some(signed.record.observed_at));
        }
        if let Some(clock) = self.clocks.get(&part.site) {
            clock.fetch_max(signed.record.observed_at, Ordering::Relaxed);
        }
        state.next += 1;
        if let Some((cached, filter)) = &mut self.replay_filter
            && cached == part
        {
            filter.insert(signed.id().as_slice());
        }
        if finish {
            self.try_finish_index(part)?;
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
        if confirm && parsed(part) {
            self.tell();
        }
        Ok(Kept {
            archive_end,
            capture_id: meta.capture_id,
            sequence: meta.sequence,
            warc_bytes,
            input_bytes,
        })
    }

    fn check_writer(&self, site: &str, followed: Option<u64>) -> io::Result<()> {
        if let Some(id) = self.pieces.get(site) {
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

    pub fn open_archive(&self, site: &str) -> Option<crate::ArchiveFile> {
        let id = self.pieces.get(site)?;
        let commit = self.writers[id].commit();
        Some(crate::ArchiveFile {
            id: *id,
            end: commit.end,
            hash: commit.hash,
        })
    }

    pub fn open_bytes(&self, site: &str) -> io::Result<Option<(crate::ArchiveFile, File)>> {
        if self.broken {
            return Err(io::Error::other("the store must be opened again"));
        }
        self.open_archive(site)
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
        file: crate::ArchiveFile,
        offset: u64,
        bytes: &[u8],
    ) -> io::Result<u64> {
        let id = file.id;
        self.check_writer(site, Some(id))?;
        if bytes.is_empty()
            || offset.checked_add(bytes.len() as u64) != Some(file.end)
            || id > i64::MAX as u64
            || self
                .open_archive(site)
                .map(|file| (file.id, file.end))
                .unwrap_or((id, 0))
                != (id, offset)
        {
            return Err(corrupt("wrong archive file or offset".into()));
        }
        let hash = match self.writers.get(&id) {
            Some(writer) if writer.following() && writer.piece() == site => {
                writer.hash_after(bytes)
            }
            Some(_) => return Err(corrupt("different open archive file".into())),
            None if crate::writer::manifest(&self.dir, id).try_exists()? => {
                return Err(corrupt("archive file already sealed".into()));
            }
            None => blake3::hash(bytes),
        };
        if hash.as_bytes() != &file.hash {
            return Err(corrupt("wrong archive hash".into()));
        }
        let part = Part::whole_site(site);

        let transient = self.transient(site);
        let mut cursor = io::Cursor::new(bytes);
        let mut captures = Vec::new();
        let mut wants = std::collections::VecDeque::new();
        while cursor.position() < bytes.len() as u64 {
            let start = cursor.position() as usize;
            let entry = crate::archive::read_entry(
                &mut cursor,
                Some((&part, None)),
                Bodies::All,
                bytes.len() as u64,
            )?;
            let stored = match entry {
                crate::archive::Entry::Capture(stored) => stored,
                crate::archive::Entry::Want(date) => {
                    if self.archive_sites.contains(site) {
                        return Err(corrupt("want in capture archive".into()));
                    }
                    wants.push_back((
                        captures.len(),
                        &bytes[start..cursor.position() as usize],
                        date,
                    ));
                    continue;
                }
            };
            let signed = SignedCapture {
                meta: crate::archive::Metadata::signed(stored.record.encode(), stored.signature),
                record: stored.record,
                original: None,
                body: None,
                document: None,
            };
            if *signed.record.network_id != self.fleet.network_id || signed.part()? != part {
                return Err(corrupt("wrong network or piece".into()));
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
        let mut seen = self.already_stored(&part, captures.iter().map(|(capture, ..)| capture))?;
        let mut group = Group::default();
        for (capture, _, sequence, _) in &mut captures {
            if !seen.insert(capture.id()) {
                *sequence = None;
            }
        }
        let last_new = captures
            .iter()
            .rposition(|(_, _, sequence, _)| sequence.is_some());
        let mut inputs = 0;
        for (i, (capture, raw, sequence, text)) in captures.iter().enumerate() {
            while wants.front().is_some_and(|(at, _, _)| *at == i) {
                let (_, raw, date) = wants.pop_front().unwrap();
                self.append_want(site, Some(id), raw, date)?;
            }
            inputs += self
                .commit(
                    &part,
                    capture,
                    Write::Follow(id, raw, *sequence, text.as_deref()),
                    &mut group,
                    i + 1 == captures.len()
                        || last_new == Some(i)
                        || wants.front().is_some_and(|(at, _, _)| *at == i + 1),
                )?
                .input_bytes;
        }
        for (_, raw, date) in wants {
            self.append_want(site, Some(id), raw, date)?;
        }
        Ok(inputs)
    }

    pub fn receive_sealed(
        &mut self,
        site: &str,
        mut file: crate::ArchiveFile,
        bytes: &[u8],
    ) -> io::Result<u64> {
        file.id = self.free_archive_id(file.id)?;
        let inputs = self.follow(site, file, 0, bytes)?;
        self.seal_followed(site, file)?;
        Ok(inputs)
    }

    fn free_archive_id(&self, mut id: u64) -> io::Result<u64> {
        const DAY: u64 = 86_400_000_000_000;
        let day = id / DAY * DAY;
        while crate::writer::manifest(&self.dir, id).try_exists()? || self.writers.contains_key(&id)
        {
            id = if id == i64::MAX as u64 || id + 1 == day + DAY {
                day
            } else {
                id + 1
            };
        }
        Ok(id)
    }

    pub fn recovered_seal(&self, file: crate::ArchiveFile) -> io::Result<bool> {
        Self::marked(crate::writer::written(&self.dir, file.id), file)
    }

    pub fn took_over(&self, file: crate::ArchiveFile) -> io::Result<bool> {
        Self::marked(crate::writer::takeover(&self.dir, file.id), file)
    }

    fn marked(path: PathBuf, file: crate::ArchiveFile) -> io::Result<bool> {
        match fs::read(path) {
            Ok(hash) => Ok(hash == file.hash),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn seal_site(&mut self, site: &str) -> io::Result<()> {
        if let Some(file) = self.open_archive(site) {
            if self.following(site) {
                takeover::mark(&self.dir, file.id, &file.hash)?;
                self.seal_followed(site, file)?;
            } else {
                self.seal_writer(file.id)?;
            }
        }
        Ok(())
    }

    pub fn seal_followed(&mut self, site: &str, file: crate::ArchiveFile) -> io::Result<PathBuf> {
        if self.open_archive(site) != Some(file) || !self.writers[&file.id].following() {
            return Err(corrupt("wrong archive end or hash".into()));
        }
        let mut hash = blake3::Hasher::new();
        hash.update_reader(File::open(crate::writer::opened(&self.dir, file.id))?)?;
        if hash.finalize().as_bytes() != &file.hash {
            return Err(corrupt("followed archive hash mismatch".into()));
        }
        let path = self.seal_writer(file.id)?;
        if self.transient(site) {
            let part = Part::whole_site(site);
            let dir = self.part_dir(&part);
            crate::parsed::write(
                &dir.join(format!("through-{}", hex(&file.hash))),
                self.parts[&part].next - 1,
            )?;
            sync_dir(&dir)?;
        }
        Ok(path)
    }

    pub fn sealed_archives(&self, site: &str) -> io::Result<Vec<crate::ArchiveFile>> {
        let mut files = Vec::new();
        for file in crate::writer::piece_files(&self.dir, site)? {
            files.push(crate::ArchiveFile {
                id: file.id,
                end: file.path.metadata()?.len(),
                hash: *file.hash.as_bytes(),
            });
        }
        files.sort_by_key(|file| file.id);
        Ok(files)
    }

    pub fn sealed_files(&self, piece: &str) -> io::Result<Vec<PathBuf>> {
        Ok(crate::writer::piece_files(&self.dir, piece)?
            .into_iter()
            .map(|file| file.path)
            .collect())
    }

    pub fn delete_sealed_files(&mut self, piece: &str) -> io::Result<()> {
        if self.broken {
            return Err(io::Error::other("the store must be opened again"));
        }
        for crate::writer::PieceFile { path, location, .. } in
            crate::writer::piece_files(&self.dir, piece)?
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

    pub fn following(&self, site: &str) -> bool {
        self.pieces
            .get(site)
            .is_some_and(|id| self.writers[id].following())
    }

    pub fn let_go(&mut self, site: &str, confirmed: &[crate::ArchiveFile]) -> io::Result<u64> {
        if self.broken {
            return Err(io::Error::other("the store must be opened again"));
        }
        if (confirmed.is_empty() && !self.transient(site))
            || self.open_archive(site).is_some()
            || self.sealed_archives(site)? != confirmed
        {
            return Ok(0);
        }
        let part = Part::whole_site(site);
        let work = || {
            let tmp = self.dir.join("retiring.tmp");
            crate::parsed::write(&tmp, site)?;
            fs::rename(tmp, self.dir.join("retiring"))?;
            sync_dir(&self.dir)?;
            finish_retirement(&self.dir)
        };
        let result = match &self.publications {
            Some(readers) => readers.while_free(work).ok_or(io::ErrorKind::WouldBlock)?,
            None => work(),
        };
        self.broken |= result.is_err();
        result?;
        self.parts.remove(&part);
        self.clocks.remove(site);
        self.broken_rows.remove(&part);
        self.replay_filter = None;
        Ok(confirmed.iter().map(|f| f.end).sum())
    }

    pub fn followed_due(&self) -> Vec<(String, crate::ArchiveFile)> {
        let now = (self.policy.now)();
        self.writers
            .values()
            .take_while(|w| w.deadline <= now)
            .filter(|w| w.following())
            .filter_map(|w| Some((w.piece().to_owned(), self.open_archive(w.piece())?)))
            .collect()
    }

    pub fn seal_due(&mut self) -> io::Result<()> {
        let now = (self.policy.now)();
        while let Some((&id, writer)) = self.writers.iter().find(|(_, w)| !w.following())
            && writer.due(now)
        {
            self.seal_writer(id)?;
        }
        Ok(())
    }

    pub fn seal(&mut self) -> io::Result<Option<PathBuf>> {
        let Some((&id, _)) = self.writers.iter().find(|(_, w)| !w.following()) else {
            return Ok(None);
        };
        self.seal_writer(id).map(Some)
    }

    fn seal_writer(&mut self, id: u64) -> io::Result<PathBuf> {
        if self.broken {
            return Err(io::Error::other("the store must be opened again"));
        }
        let writer = self.writers.remove(&id).unwrap();
        self.pieces.remove(writer.piece());
        let sealed = writer.seal(&self.dir, false);
        self.broken |= sealed.is_err();
        let path = sealed?;
        self.notify_deadline((!writer.following()).then_some(writer.piece()));
        Ok(path)
    }

    pub fn finish_index(&mut self, part: &Part) -> io::Result<Option<String>> {
        if self.broken_rows.contains(part) {
            return Ok(None);
        }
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
        PartSnapshot::open(&self.dir, part)
    }

    pub fn original(&mut self, part: &Part, signed: &mut SignedCapture) -> io::Result<Kept> {
        let archive = received(&part.site);
        let kept = self.archive(&archive, signed)?;
        let commit = self.parts[&archive].latest.unwrap();
        let location = crate::writer::Location {
            id: commit.id,
            start: commit.end - kept.warc_bytes,
            end: commit.end,
        };
        signed.original = Some((part.site.clone(), kept.sequence, location));
        Ok(kept)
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

    pub fn part_check(&self, part: &Part) -> io::Result<Option<PartCheck>> {
        let Some(state) = self.parts.get(part) else {
            return Ok(None);
        };
        if self.part_dir(part).join("indexed").is_dir() {
            self.known_inputs(&part.site)?;
        }
        Ok(Some(PartCheck {
            part: part.clone(),
            snapshot: self.part_snapshot_existing(part)?,
            archive: (self.archive_sites.contains(&part.site) && !self.transient(&part.site))
                .then(|| self.dir.clone()),
            recorded: state.next - 1,
        }))
    }

    pub fn part_checks(&self) -> io::Result<Vec<PartCheck>> {
        self.parts
            .keys()
            .filter_map(|part| self.part_check(part).transpose())
            .collect()
    }

    pub fn verify(&self) -> io::Result<u64> {
        let mut count = 0;
        for check in self.part_checks()? {
            count += check.run()?;
        }
        Ok(count)
    }
}

pub struct PartCheck {
    part: Part,
    snapshot: PartSnapshot,
    archive: Option<PathBuf>,
    recorded: u64,
}

impl PartCheck {
    pub fn part(&self) -> &Part {
        &self.part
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
            for file in crate::writer::piece_files(root, &self.part.site)? {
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
                self.part,
                rows.len()
            )));
        }
        if held != self.recorded {
            return Err(corrupt(format!(
                "{} holds {held} captures, but {} were recorded",
                self.part, self.recorded
            )));
        }
        Ok(count)
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn a_full_disk_stops_recording_before_the_next_capture_is_confirmed() {
    let dir = crate::test_peer::folder().unwrap();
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
    let id = store.pieces["example.com"];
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
    assert!(store.record_response(&part, record(3), None, None).is_err());
    drop(store);
    let mut store = Store::open(dir.path()).unwrap();
    assert_eq!(store.verify().unwrap(), 1);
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

#[cfg(test)]
#[test]
fn reopening_an_old_part_rebuilds_committed_inputs_once_across_sealed_and_open_offsets()
-> io::Result<()> {
    let dir = crate::test_peer::folder()?;
    let mut store = Store::open(dir.path())?;
    let part = Part::whole_site("example.com");
    let root = store.part_dir(&part);
    let mut sizes = Vec::new();
    for n in 1..=2 {
        let capture = store.prepare(
            CaptureRecord::new("https://example.com/", n, "1p1"),
            None,
            None,
        )?;
        sizes.push(store.keep_rows(&part, &capture)?.input_bytes);
        if n == 1 {
            store.finish_index(&part)?;
        }
    }
    assert_eq!(sizes[0], sizes[1] + fingerprint::INPUT_BYTES);
    drop(store);
    let mut old = Checkpoint::read(&root)?.unwrap();
    let expected = old.inputs.take().unwrap();
    old.publish(&root)?;
    let restored = Store::open(dir.path())?;
    assert_eq!(restored.records(&part)?.len(), 2);
    assert_eq!(Checkpoint::read(&root)?.unwrap().inputs, Some(expected));
    Ok(())
}

#[cfg(test)]
#[test]
fn older_rows_share_one_replay_scan_but_a_racing_or_repeated_capture_still_checks_the_id() {
    let folder = crate::test_peer::folder().unwrap();
    let mut store = Store::open(folder.path()).unwrap();
    let part = Part::whole_site("example.com");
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
        let prepared = store.plan_rows(&part, capture).prepare().unwrap();
        scans += usize::from(prepared.scanned.is_some());
        assert!(store.commit_rows(prepared).unwrap().input_bytes > 0);
    }
    assert!(scans < 3, "{scans} full replay scans");
    let late = store
        .prepare(
            CaptureRecord::new("https://example.com/terms", -1, "crawl"),
            None,
            None,
        )
        .unwrap();
    let stalled = store.plan_rows(&part, &late).prepare().unwrap();
    store.keep_rows(&part, &late).unwrap();
    assert_eq!(
        store.commit_rows(stalled).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    for capture in [&captures[0], &captures[63], &late] {
        assert_eq!(store.keep_rows(&part, capture).unwrap().input_bytes, 0);
    }
    assert_eq!(store.records(&part).unwrap().len(), captures.len() + 1);
}

#[cfg(test)]
#[test]
fn a_want_survives_following_and_sealing_without_becoming_a_capture() -> io::Result<()> {
    let a = crate::test_peer::folder()?;
    let b = crate::test_peer::folder()?;
    let site = "example.com";
    let part = Part::whole_site(site);
    let want = crate::SavedWant {
        name: "news".into(),
        pattern: "example.com/news*".into(),
        from: "https://example.com/".into(),
        limit: 5,
        began: 42,
    };
    let mut writer = Store::open(a.path())?;
    let file = writer.save_want(&crate::WantRecord::Start(want.clone()))?;
    drop(writer);
    let mut writer = Store::open(a.path())?;
    assert_eq!(writer.wants(site)?, [(want.clone(), None)]);
    let mut holder = Store::open(b.path())?;
    let bytes = fs::read(crate::writer::opened(a.path(), file.id))?;
    assert!(holder.follow("example.org", file, 0, &bytes).is_err());
    holder.follow(site, file, 0, &bytes)?;
    assert_eq!(holder.verify()?, 0);
    let capture = writer.prepare(
        CaptureRecord::new("https://example.com/news", 45, ""),
        None,
        None,
    )?;
    writer.archive(&part, &capture)?;
    writer.save_want(&crate::WantRecord::Start(crate::SavedWant {
        name: "more".into(),
        ..want.clone()
    }))?;
    let next = writer.open_archive(site).unwrap();
    let bytes = fs::read(crate::writer::opened(a.path(), file.id))?;
    holder.follow(site, next, file.end, &bytes[file.end as usize..])?;
    let path = holder.seal_followed(site, next)?;
    drop(holder);
    let holder = Store::open(b.path())?;
    assert_eq!(holder.wants(site)?, writer.wants(site)?);
    assert_eq!(holder.verify()?, 1);
    let mut ids = Vec::new();
    crate::read_warc(&path, |row, _| {
        ids.push(row.capture_id);
        Ok(())
    })?;
    assert_eq!(ids, [capture.id()]);
    Ok(())
}
