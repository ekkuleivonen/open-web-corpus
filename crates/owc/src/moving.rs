use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::EndpointId;
use owc_control::MoveStatus;
use owc_crawl::Signal;
use owc_keys::replace_private;
use owc_store::{
    CaptureRecord, FormerPeer, Segment, SignedCapture, scan_capture_ranges, signed_capture,
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::time::{sleep, timeout};
use url::Url;

use crate::discovery::Discovery;
use crate::network::Membership;
use crate::running_peer::fleet::Fleets;
use crate::running_peer::fleet_views::{StoredView, ViewError};

pub const STAGED_DIR: &str = "solo-import";
const MANIFEST_FILE: &str = "solo-import.json";
const FOLLOWS_FILE: &str = "solo-follows.json";
const VIEWS_FILE: &str = "fleet-views.json";
const BOARD_WAIT: Duration = Duration::from_secs(3);
const MAX_VIEW_RETRIES: usize = 3;
const MAX_CAPTURE_ATTEMPTS: usize = 4;
const DEFERRED_CHUNK_PAUSE: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveSource {
    pub source_peer: EndpointId,
    pub source_network_id: [u8; 32],
    #[serde(default)]
    pub source_fleet_id: Option<EndpointId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MoveManifest {
    pub source_peer: EndpointId,
    pub source_network_id: [u8; 32],
    #[serde(default)]
    pub source_fleet_id: Option<EndpointId>,
    #[serde(default)]
    pub extra_sources: Vec<MoveSource>,
    pub target_peer: EndpointId,
    pub target_network_id: [u8; 32],
    pub target_fleet_id: EndpointId,
    #[serde(default)]
    pub views_done: bool,
    #[serde(default)]
    pub skipped_views: Vec<String>,
    #[serde(default)]
    pub total_captures: u64,
    #[serde(default)]
    pub imported_captures: u64,
}

pub fn staged_dir(data: &Path) -> PathBuf {
    data.join(STAGED_DIR)
}

pub fn write_manifest(dir: &Path, manifest: &MoveManifest) -> Result<(), String> {
    let bytes = serde_json::to_vec(manifest).map_err(|e| e.to_string())?;
    replace_private(&dir.join(MANIFEST_FILE), &bytes).map_err(|e| e.to_string())
}

pub fn remove_manifest(dir: &Path) -> Result<(), String> {
    match fs::remove_file(dir.join(MANIFEST_FILE)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

pub fn read_manifest(dir: &Path) -> Result<Option<MoveManifest>, String> {
    let path = dir.join(MANIFEST_FILE);
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

pub fn seal_store(peer_dir: &Path) -> Result<(), String> {
    let (_, _, mut store) = Membership::open_store(peer_dir)?;
    for segment in store.segments() {
        store.seal_site(&segment.site).map_err(|e| e.to_string())?;
    }
    while store.seal().map_err(|e| e.to_string())?.is_some() {}
    Ok(())
}

pub fn disk_status(data: &Path) -> Option<MoveStatus> {
    let staged = staged_dir(data);
    if !staged.exists() {
        return None;
    }
    let files = sealed_warc_files(&staged).unwrap_or_default();
    let bytes_remaining = files
        .iter()
        .filter_map(|path| fs::metadata(path).ok().map(|m| m.len()))
        .sum();
    match read_manifest(&staged) {
        Ok(Some(manifest)) => Some(MoveStatus {
            imported: manifest.imported_captures,
            total: manifest.total_captures,
            bytes_remaining,
            skipped_views: manifest.skipped_views,
            error: None,
        }),
        Ok(None) => Some(MoveStatus {
            imported: 0,
            total: 0,
            bytes_remaining,
            skipped_views: Vec::new(),
            error: Some(format!(
                "{} is missing its moving manifest",
                staged.display()
            )),
        }),
        Err(error) => Some(MoveStatus {
            imported: 0,
            total: 0,
            bytes_remaining,
            skipped_views: Vec::new(),
            error: Some(error),
        }),
    }
}

fn sealed_warc_files(staged: &Path) -> Result<Vec<PathBuf>, String> {
    let archive = staged.join("archive");
    if !archive.try_exists().map_err(|e| e.to_string())? {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    collect_warcs(&archive, &mut files)?;
    files.sort();
    Ok(files)
}

fn collect_warcs(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.is_dir() {
            collect_warcs(&path, out)?;
        } else if meta.is_file() && path.to_string_lossy().ends_with(".warc.gz") {
            out.push(path);
        }
    }
    Ok(())
}

fn load_follows_map(staged: &Path) -> Result<BTreeMap<[u8; 32], [u8; 32]>, String> {
    let path = staged.join(FOLLOWS_FILE);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let raw: BTreeMap<String, String> =
        serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut map = BTreeMap::new();
    for (k, v) in raw {
        let kb = decode_hex_32(&k).map_err(|e| format!("{}: {e}", path.display()))?;
        let vb = decode_hex_32(&v).map_err(|e| format!("{}: {e}", path.display()))?;
        map.insert(kb, vb);
    }
    Ok(map)
}

fn save_follows_map(staged: &Path, map: &BTreeMap<[u8; 32], [u8; 32]>) -> Result<(), String> {
    let encoded: BTreeMap<String, String> = map
        .iter()
        .map(|(k, v)| (encode_hex(k), encode_hex(v)))
        .collect();
    let bytes = serde_json::to_vec(&encoded).map_err(|e| e.to_string())?;
    replace_private(&staged.join(FOLLOWS_FILE), &bytes).map_err(|e| e.to_string())
}

fn encode_hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn decode_hex_32(text: &str) -> Result<[u8; 32], &'static str> {
    if !text.is_ascii() || text.len() != 64 {
        return Err("invalid capture ID");
    }
    let mut out = [0u8; 32];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)
            .map_err(|_| "invalid hex capture ID")?;
    }
    Ok(out)
}

fn verify_chunk_hash(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".warc.gz"))
        .ok_or_else(|| format!("unexpected archive filename {}", path.display()))?;
    let expected = blake3::Hash::from_hex(stem)
        .map_err(|_| format!("invalid archive hash filename {}", path.display()))?;
    if blake3::hash(bytes) != expected {
        return Err(format!("damaged old archive chunk {}", path.display()));
    }
    Ok(())
}

pub fn merge_staged(staged: &Path, folder: &Path) -> Result<Vec<MoveSource>, String> {
    let prev = read_manifest(staged)?
        .ok_or_else(|| format!("{} is missing its moving manifest", staged.display()))?;
    let mut sources = vec![MoveSource {
        source_peer: prev.source_peer,
        source_network_id: prev.source_network_id,
        source_fleet_id: prev.source_fleet_id,
    }];
    for extra in prev.extra_sources {
        if !sources.contains(&extra) {
            sources.push(extra);
        }
    }
    let staged_archive = staged.join("archive");
    let target_archive = folder.join("archive");
    for src in sealed_warc_files(staged)? {
        let rel = src
            .strip_prefix(&staged_archive)
            .map_err(|e| format!("{}: {e}", src.display()))?;
        let dest = target_archive.join(rel);
        if dest.try_exists().map_err(|e| e.to_string())? {
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        if fs::hard_link(&src, &dest).is_err() {
            fs::copy(&src, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        }
        if let Some(parent) = dest.parent() {
            let _ = File::open(parent).and_then(|dir| dir.sync_all());
        }
    }
    if !prev.views_done {
        let staged_views_path = staged.join(VIEWS_FILE);
        let staged_views: Vec<StoredView> = match fs::read(&staged_views_path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| format!("{}: {e}", staged_views_path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(format!("{}: {error}", staged_views_path.display())),
        };
        let staged_active: Vec<StoredView> = staged_views
            .into_iter()
            .filter(|entry| !entry.deleted)
            .collect();
        if !staged_active.is_empty() {
            let folder_views_path = folder.join(VIEWS_FILE);
            let mut merged: Vec<StoredView> = match fs::read(&folder_views_path) {
                Ok(bytes) => serde_json::from_slice(&bytes)
                    .map_err(|e| format!("{}: {e}", folder_views_path.display()))?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(error) => return Err(format!("{}: {error}", folder_views_path.display())),
            };
            let existing: BTreeSet<String> = merged.iter().map(|v| v.name.clone()).collect();
            for view in staged_active {
                if !existing.contains(&view.name) {
                    merged.push(view);
                }
            }
            let bytes = serde_json::to_vec(&merged).map_err(|e| e.to_string())?;
            replace_private(&folder_views_path, &bytes).map_err(|e| e.to_string())?;
        }
    }
    match fs::remove_file(folder.join(FOLLOWS_FILE)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    Ok(sources)
}

pub fn carry_same_network_chunks(
    from_peer: &Path,
    to_peer: &Path,
    target_network_id: [u8; 32],
) -> Result<(), String> {
    let (_, _, mut target_store) = Membership::open_store(to_peer)?;
    let mut known_meta: BTreeMap<[u8; 32], (String, owc_store::ArchiveChunk)> = BTreeMap::new();
    if let Ok((_, _, from_store)) = Membership::open_store(from_peer) {
        for segment in from_store.segments() {
            if let Ok(chunks) = from_store.sealed_chunks(&segment.site) {
                for chunk in chunks {
                    known_meta.insert(chunk.hash, (segment.site.clone(), chunk));
                }
            }
        }
    }
    for src in sealed_warc_files(from_peer)? {
        let bytes = fs::read(&src).map_err(|e| format!("{}: {e}", src.display()))?;
        verify_chunk_hash(&src, &bytes)?;
        let entries = scan_capture_ranges(&bytes).map_err(|e| format!("{}: {e}", src.display()))?;
        if entries.is_empty()
            || !entries
                .iter()
                .all(|entry| *entry.record.network_id == target_network_id)
        {
            continue;
        }
        let hash = *blake3::hash(&bytes).as_bytes();
        let (site, chunk) = match known_meta.get(&hash) {
            Some((site, chunk)) => (site.clone(), *chunk),
            None => {
                let url = Url::parse(&entries[0].record.url)
                    .map_err(|e| format!("{}: {e}", src.display()))?;
                let segment = Segment::of(&url).map_err(|e| format!("{}: {e}", src.display()))?;
                let id = entries[0].record.observed_at.max(0) as u64;
                (
                    segment.site,
                    owc_store::ArchiveChunk {
                        id,
                        end: bytes.len() as u64,
                        hash,
                    },
                )
            }
        };
        target_store
            .receive_sealed(&site, chunk, &bytes)
            .map_err(|e| format!("{}: {e}", src.display()))?;
        fs::remove_file(&src).map_err(|e| format!("{}: {e}", src.display()))?;
    }
    Ok(())
}

fn is_mine(record: &CaptureRecord, manifest: &MoveManifest) -> Result<bool, String> {
    let primary = MoveSource {
        source_peer: manifest.source_peer,
        source_network_id: manifest.source_network_id,
        source_fleet_id: manifest.source_fleet_id,
    };
    let mut matched_network = false;
    for source in std::iter::once(&primary).chain(&manifest.extra_sources) {
        if *record.network_id != source.source_network_id {
            continue;
        }
        matched_network = true;
        if source.source_network_id == manifest.target_network_id {
            return Ok(true);
        }
        let mine = match source.source_fleet_id {
            Some(fleet) => *record.fleet_id == *fleet.as_bytes(),
            None => *record.peer == *source.source_peer.as_bytes(),
        };
        if mine {
            return Ok(true);
        }
    }
    if !matched_network {
        return Err("the old archive contains a capture from a different network".into());
    }
    Ok(false)
}

struct FormerPeers {
    target_network_id: [u8; 32],
    fleets: Arc<Fleets>,
    known: Mutex<BTreeMap<[u8; 32], Arc<FormerPeer>>>,
}

impl FormerPeers {
    fn keeps_original(&self, record: &CaptureRecord) -> bool {
        *record.network_id == self.target_network_id
    }

    fn of(&self, record: &CaptureRecord) -> Result<Arc<FormerPeer>, String> {
        let mut known = self.known.lock().unwrap();
        if let Some(former) = known.get(&*record.peer) {
            return Ok(former.clone());
        }
        let peer = EndpointId::from_bytes(&record.peer).map_err(|e| e.to_string())?;
        let former = Arc::new(self.fleets.former_peer(peer).map_err(|e| e.to_string())?);
        known.insert(*record.peer, former.clone());
        Ok(former)
    }
}

struct PlannedChunk {
    site: String,
    path: PathBuf,
    size: u64,
    captures: Vec<([u8; 32], std::ops::Range<u64>)>,
}

struct Plan {
    chunks: Vec<PlannedChunk>,
    total_bytes: u64,
    unique_captures: u64,
    follows_map: Arc<BTreeMap<[u8; 32], [u8; 32]>>,
}

fn build_plan(
    staged: &Path,
    manifest: &MoveManifest,
    former: &FormerPeers,
    shutdown: &watch::Receiver<Signal>,
) -> Result<Option<Plan>, String> {
    let mut follows_map = load_follows_map(staged)?;
    let files = sealed_warc_files(staged)?;
    let mut records_by_id: BTreeMap<[u8; 32], CaptureRecord> = BTreeMap::new();
    let mut seen_all = BTreeSet::new();
    let mut chunks = Vec::with_capacity(files.len());
    let mut total_bytes = 0u64;

    for path in files {
        if is_shutdown(shutdown) {
            return Ok(None);
        }
        let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        verify_chunk_hash(&path, &bytes)?;
        let size = bytes.len() as u64;
        let scanned =
            scan_capture_ranges(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut seen_in_chunk = BTreeSet::new();
        let mut captures = Vec::new();
        let mut site = String::new();
        for entry in scanned {
            if !is_mine(&entry.record, manifest)? {
                continue;
            }
            if !seen_in_chunk.insert(entry.capture_id) {
                continue;
            }
            seen_all.insert(entry.capture_id);
            if site.is_empty()
                && let Ok(url) = Url::parse(&entry.record.url)
                && let Ok(segment) = Segment::of(&url)
            {
                site = segment.site;
            }
            records_by_id
                .entry(entry.capture_id)
                .or_insert(entry.record);
            captures.push((entry.capture_id, entry.range));
        }
        if captures.is_empty() {
            let _ = fs::remove_file(&path);
            continue;
        }
        total_bytes = total_bytes.saturating_add(size);
        chunks.push(PlannedChunk {
            site,
            path,
            size,
            captures,
        });
    }

    chunks.sort_by(|a, b| a.site.cmp(&b.site).then_with(|| a.path.cmp(&b.path)));

    let mut referenced_follows = BTreeSet::new();
    for record in records_by_id.values() {
        if let Some(prev) = record.follows {
            referenced_follows.insert(*prev);
        }
    }

    let mut visiting = BTreeSet::new();
    for &id in &referenced_follows {
        if is_shutdown(shutdown) {
            return Ok(None);
        }
        resolve_new_id(id, &records_by_id, former, &mut follows_map, &mut visiting)?;
    }

    let persisted_follows: BTreeMap<[u8; 32], [u8; 32]> = follows_map
        .into_iter()
        .filter(|(k, _)| referenced_follows.contains(k))
        .collect();
    if !persisted_follows.is_empty() {
        save_follows_map(staged, &persisted_follows)?;
    }

    Ok(Some(Plan {
        chunks,
        total_bytes,
        unique_captures: seen_all.len() as u64,
        follows_map: Arc::new(persisted_follows),
    }))
}

fn resolve_new_id(
    id: [u8; 32],
    records: &BTreeMap<[u8; 32], CaptureRecord>,
    former: &FormerPeers,
    map: &mut BTreeMap<[u8; 32], [u8; 32]>,
    visiting: &mut BTreeSet<[u8; 32]>,
) -> Result<Option<[u8; 32]>, String> {
    if let Some(&existing) = map.get(&id) {
        return Ok(Some(existing));
    }
    let Some(record) = records.get(&id) else {
        return Ok(None);
    };
    if !visiting.insert(id) {
        return Err("redirect cycle in old archive".into());
    }
    let remapped_follows = match record.follows {
        Some(prev) => {
            let prev = *prev;
            if let Some(&mapped) = map.get(&prev) {
                Some(mapped)
            } else {
                resolve_new_id(prev, records, former, map, visiting)?
            }
        }
        None => None,
    };
    visiting.remove(&id);
    let new_id = if former.keeps_original(record) {
        id
    } else {
        former.of(record)?.capture_id(record, remapped_follows)
    };
    map.insert(id, new_id);
    Ok(Some(new_id))
}

fn set_status(discovery: &Discovery, status: Option<MoveStatus>) {
    *discovery.moving.lock().unwrap() = status;
}

fn update_status(
    discovery: &Discovery,
    manifest: &MoveManifest,
    bytes_remaining: u64,
    error: Option<String>,
) {
    set_status(
        discovery,
        Some(MoveStatus {
            imported: manifest.imported_captures,
            total: manifest.total_captures,
            bytes_remaining,
            skipped_views: manifest.skipped_views.clone(),
            error,
        }),
    );
}

fn is_shutdown(shutdown: &watch::Receiver<Signal>) -> bool {
    *shutdown.borrow() != Signal::Running
}

async fn wait_backoff(backoff: &mut Duration, shutdown: &mut watch::Receiver<Signal>) -> bool {
    let wait = *backoff;
    *backoff = (*backoff * 2).min(Duration::from_secs(30));
    tokio::select! {
        _ = sleep(wait) => !is_shutdown(shutdown),
        _ = shutdown.changed() => false,
    }
}

async fn migrate_views(
    staged: &Path,
    manifest: &mut MoveManifest,
    discovery: &Discovery,
    bytes_remaining: u64,
    shutdown: &mut watch::Receiver<Signal>,
) -> Option<String> {
    if manifest.views_done {
        return None;
    }
    let views_path = staged.join(VIEWS_FILE);
    let views: Vec<StoredView> = match fs::read(&views_path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(views) => views,
            Err(error) => {
                let msg = format!("reading views: {error}");
                tracing::error!(error = %msg, "moving pages failed");
                update_status(discovery, manifest, bytes_remaining, Some(msg.clone()));
                return Some(msg);
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => {
            let msg = format!("reading views: {error}");
            tracing::error!(error = %msg, "moving pages failed");
            update_status(discovery, manifest, bytes_remaining, Some(msg.clone()));
            return Some(msg);
        }
    };
    let mut backoff = Duration::from_secs(1);
    for attempt in 0..MAX_VIEW_RETRIES {
        if is_shutdown(shutdown) {
            return None;
        }
        let outcome = tokio::select! {
            result = discovery.running_peer.import_views(views.clone()) => result,
            _ = shutdown.changed() => return None,
        };
        match outcome {
            Ok(skipped) => {
                manifest.views_done = true;
                manifest.skipped_views = skipped;
                if let Err(error) = write_manifest(staged, manifest) {
                    let msg = format!("saving moving state: {error}");
                    tracing::error!(error = %msg, "moving pages failed");
                    update_status(discovery, manifest, bytes_remaining, Some(msg.clone()));
                    return Some(msg);
                }
                update_status(discovery, manifest, bytes_remaining, None);
                return None;
            }
            Err(ViewError::Invalid(msg)) => {
                tracing::error!(error = %msg, "moving pages failed");
                update_status(discovery, manifest, bytes_remaining, Some(msg.clone()));
                return Some(msg);
            }
            Err(ViewError::Internal(msg)) => {
                tracing::warn!(error = %msg, "moving pages failed; retrying");
                update_status(discovery, manifest, bytes_remaining, Some(msg.clone()));
                if attempt + 1 == MAX_VIEW_RETRIES {
                    return Some(msg);
                }
                if !wait_backoff(&mut backoff, shutdown).await {
                    return None;
                }
            }
        }
    }
    None
}

enum ChunkOutcome {
    Done,
    Shutdown,
    Deferred(String),
    PermanentFailure(String),
}

struct ImportContext<'a> {
    former: &'a Arc<FormerPeers>,
    follows_map: &'a Arc<BTreeMap<[u8; 32], [u8; 32]>>,
    discovery: &'a Discovery,
}

async fn import_chunk(
    ctx: &ImportContext<'_>,
    chunk: &PlannedChunk,
    manifest: &mut MoveManifest,
    delivered_ids: &mut BTreeSet<[u8; 32]>,
    bytes_remaining: u64,
    shutdown: &mut watch::Receiver<Signal>,
) -> ChunkOutcome {
    let chunk_path = chunk.path.clone();
    let chunk_bytes = match tokio::task::spawn_blocking(move || {
        let bytes = fs::read(&chunk_path).map_err(|e| format!("{}: {e}", chunk_path.display()))?;
        verify_chunk_hash(&chunk_path, &bytes)?;
        Ok::<_, String>(Arc::new(bytes))
    })
    .await
    {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(error)) => {
            tracing::error!(error = %error, "moving pages failed");
            update_status(
                ctx.discovery,
                manifest,
                bytes_remaining,
                Some(error.clone()),
            );
            return ChunkOutcome::PermanentFailure(error);
        }
        Err(error) => {
            let msg = error.to_string();
            tracing::error!(error = %msg, "moving pages failed");
            update_status(ctx.discovery, manifest, bytes_remaining, Some(msg.clone()));
            return ChunkOutcome::PermanentFailure(msg);
        }
    };

    for (old_id, range) in &chunk.captures {
        if delivered_ids.contains(old_id) {
            continue;
        }
        if is_shutdown(shutdown) {
            return ChunkOutcome::Shutdown;
        }
        let old_id = *old_id;
        let range = range.clone();
        let bytes = Arc::clone(&chunk_bytes);
        let chunk_path = chunk.path.clone();
        let chunk_former = Arc::clone(ctx.former);
        let chunk_follows = Arc::clone(ctx.follows_map);
        let capture = match tokio::task::spawn_blocking(move || {
            let slice = bytes
                .get(range.start as usize..range.end as usize)
                .ok_or_else(|| format!("{}: capture range out of bounds", chunk_path.display()))?;
            let original = signed_capture(slice, old_id)
                .map_err(|e| format!("{}: {e}", chunk_path.display()))?;
            let remapped_follows = original
                .record()
                .follows
                .and_then(|prev| chunk_follows.get(&*prev).copied());
            let moved = if chunk_former.keeps_original(original.record()) {
                original
            } else {
                chunk_former
                    .of(original.record())?
                    .sign(&original, remapped_follows)
                    .map_err(|e| format!("signing a moved capture: {e}"))?
            };
            if let Some(&expected_id) = chunk_follows.get(&old_id)
                && moved.id() != expected_id
            {
                return Err("moved capture ID did not match follows map".into());
            }
            SignedCapture::space_for(moved.encoded().len(), moved.body().len())
                .map_err(|e| format!("moved capture cannot be stored: {e}"))?;
            moved
                .segment()
                .map_err(|e| format!("moved capture has an invalid address: {e}"))?;
            Ok::<_, String>(moved)
        })
        .await
        {
            Ok(Ok(capture)) => capture,
            Ok(Err(error)) => {
                tracing::error!(error = %error, "moving pages failed");
                update_status(
                    ctx.discovery,
                    manifest,
                    bytes_remaining,
                    Some(error.clone()),
                );
                return ChunkOutcome::PermanentFailure(error);
            }
            Err(error) => {
                let msg = error.to_string();
                tracing::error!(error = %msg, "moving pages failed");
                update_status(ctx.discovery, manifest, bytes_remaining, Some(msg.clone()));
                return ChunkOutcome::PermanentFailure(msg);
            }
        };

        let mut backoff = Duration::from_secs(1);
        let mut last_error = String::new();
        let mut delivered = false;
        for attempt in 0..MAX_CAPTURE_ATTEMPTS {
            if is_shutdown(shutdown) || ctx.discovery.is_removed() {
                return ChunkOutcome::Shutdown;
            }
            let outcome = tokio::select! {
                result = ctx.discovery.running_peer.deliver_capture(&capture) => result,
                _ = shutdown.changed() => return ChunkOutcome::Shutdown,
            };
            match outcome {
                Ok(_) => {
                    delivered_ids.insert(old_id);
                    manifest.imported_captures = manifest.imported_captures.saturating_add(1);
                    update_status(ctx.discovery, manifest, bytes_remaining, None);
                    delivered = true;
                    break;
                }
                Err(error) => {
                    last_error = error.to_string();
                    tracing::warn!(error = %last_error, "moving pages failed; retrying");
                    update_status(
                        ctx.discovery,
                        manifest,
                        bytes_remaining,
                        Some(last_error.clone()),
                    );
                    if attempt + 1 < MAX_CAPTURE_ATTEMPTS
                        && !wait_backoff(&mut backoff, shutdown).await
                    {
                        return ChunkOutcome::Shutdown;
                    }
                }
            }
        }
        if !delivered {
            return ChunkOutcome::Deferred(last_error);
        }
    }

    ChunkOutcome::Done
}

pub(crate) async fn run(
    data_dir: PathBuf,
    discovery: Arc<Discovery>,
    has_bootstrap: bool,
    mut shutdown: watch::Receiver<Signal>,
) {
    let staged = staged_dir(&data_dir);
    if !staged.exists() || discovery.is_removed() {
        return;
    }
    let mut manifest = match read_manifest(&staged) {
        Ok(Some(manifest)) => manifest,
        Ok(None) => {
            let msg = format!("{} is missing its moving manifest", staged.display());
            tracing::error!(error = %msg, "moving pages failed");
            set_status(&discovery, disk_status(&data_dir));
            return;
        }
        Err(error) => {
            tracing::error!(error = %error, "moving pages failed");
            set_status(&discovery, disk_status(&data_dir));
            return;
        }
    };
    let own_peer = discovery.running_peer.fleets.own.peer;
    let own_network = discovery.running_peer.fleets.own.binding.network_id;
    let own_fleet = discovery.running_peer.fleets.own.binding.fleet_id;
    if manifest.target_peer != own_peer
        || manifest.target_network_id != own_network
        || manifest.target_fleet_id != own_fleet
    {
        let msg = "staged move belongs to a different peer or network".to_owned();
        tracing::error!(error = %msg, "moving pages failed");
        update_status(&discovery, &manifest, 0, Some(msg));
        return;
    }

    let former = Arc::new(FormerPeers {
        target_network_id: manifest.target_network_id,
        fleets: discovery.running_peer.fleets.clone(),
        known: Mutex::default(),
    });
    let plan_former = Arc::clone(&former);
    let plan_staged = staged.clone();
    let plan_manifest = manifest.clone();
    let plan_shutdown = shutdown.clone();
    let Some(plan) = (match tokio::task::spawn_blocking(move || {
        build_plan(&plan_staged, &plan_manifest, &plan_former, &plan_shutdown)
    })
    .await
    {
        Ok(Ok(Some(plan))) => Some(plan),
        Ok(Ok(None)) => return,
        Ok(Err(error)) => {
            tracing::error!(error = %error, "moving pages failed");
            update_status(&discovery, &manifest, 0, Some(error));
            return;
        }
        Err(error) => {
            let message = error.to_string();
            tracing::error!(error = %message, "moving pages failed");
            update_status(&discovery, &manifest, 0, Some(message));
            return;
        }
    }) else {
        return;
    };

    let mut bytes_remaining = plan.total_bytes;
    let follows_map = plan.follows_map;
    if manifest.total_captures < manifest.imported_captures + plan.unique_captures {
        manifest.total_captures = manifest.imported_captures + plan.unique_captures;
        if let Err(error) = write_manifest(&staged, &manifest) {
            let msg = format!("saving moving state: {error}");
            tracing::error!(error = %msg, "moving pages failed");
            update_status(&discovery, &manifest, bytes_remaining, Some(msg));
            return;
        }
    }
    update_status(&discovery, &manifest, bytes_remaining, None);

    if has_bootstrap && discovery.running_peer.board_peers() <= 1 && !is_shutdown(&shutdown) {
        let notified = discovery.running_peer.board_matched.notified();
        tokio::select! {
            _ = timeout(BOARD_WAIT, notified) => {}
            _ = shutdown.changed() => return,
        }
    }

    if is_shutdown(&shutdown) || discovery.is_removed() {
        return;
    }

    let view_error = migrate_views(
        &staged,
        &mut manifest,
        &discovery,
        bytes_remaining,
        &mut shutdown,
    )
    .await;
    if is_shutdown(&shutdown) || discovery.is_removed() {
        return;
    }

    let ctx = ImportContext {
        former: &former,
        follows_map: &follows_map,
        discovery: &discovery,
    };
    let mut delivered_ids = BTreeSet::new();
    let mut pending = plan.chunks;
    let mut permanent_failures = 0usize;
    let mut chunk_error: Option<String> = None;
    loop {
        let mut deferred = Vec::new();
        for chunk in pending {
            if is_shutdown(&shutdown) || discovery.is_removed() {
                return;
            }
            match import_chunk(
                &ctx,
                &chunk,
                &mut manifest,
                &mut delivered_ids,
                bytes_remaining,
                &mut shutdown,
            )
            .await
            {
                ChunkOutcome::Done => {
                    if let Err(error) = fs::remove_file(&chunk.path) {
                        let msg = format!("removing moved chunk {}: {error}", chunk.path.display());
                        tracing::error!(error = %msg, "moving pages failed");
                        chunk_error = Some(msg.clone());
                        permanent_failures += 1;
                        update_status(&discovery, &manifest, bytes_remaining, Some(msg));
                        continue;
                    }
                    if let Some(parent) = chunk.path.parent() {
                        let _ = File::open(parent).and_then(|dir| dir.sync_all());
                    }
                    bytes_remaining = bytes_remaining.saturating_sub(chunk.size);
                    if let Err(error) = write_manifest(&staged, &manifest) {
                        let msg = format!("saving moving state: {error}");
                        tracing::error!(error = %msg, "moving pages failed");
                        chunk_error = Some(msg.clone());
                    }
                    update_status(
                        &discovery,
                        &manifest,
                        bytes_remaining,
                        chunk_error.clone().or_else(|| view_error.clone()),
                    );
                }
                ChunkOutcome::Shutdown => return,
                ChunkOutcome::Deferred(error) => {
                    chunk_error = Some(error);
                    deferred.push(chunk);
                }
                ChunkOutcome::PermanentFailure(error) => {
                    chunk_error = Some(error);
                    permanent_failures += 1;
                }
            }
        }
        if deferred.is_empty() {
            break;
        }
        pending = deferred;
        tokio::select! {
            _ = sleep(DEFERRED_CHUNK_PAUSE) => {}
            _ = shutdown.changed() => return,
        }
        chunk_error = None;
    }

    let final_error = chunk_error.or(view_error);
    if permanent_failures > 0 || final_error.is_some() || !manifest.views_done {
        update_status(&discovery, &manifest, bytes_remaining, final_error);
        return;
    }

    if let Err(error) = fs::remove_dir_all(&staged) {
        let msg = format!("removing staged folder: {error}");
        tracing::error!(error = %msg, "moving pages failed");
        update_status(&discovery, &manifest, 0, Some(msg));
        return;
    }
    let _ = File::open(&data_dir).and_then(|dir| dir.sync_all());
    set_status(&discovery, None);
    let skipped_views =
        (!manifest.skipped_views.is_empty()).then(|| manifest.skipped_views.join(", "));
    tracing::info!(
        imported = manifest.imported_captures,
        skipped_views,
        "moved pages"
    );
}
