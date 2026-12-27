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
    ArchiveChunk, CaptureRecord, FormerPeer, Segment, SignedCapture, scan_capture_ranges,
    signed_capture,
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
pub const PREVIOUS_DIR: &str = "previous-import";
const MANIFEST_FILE: &str = "solo-import.json";
const FOLLOWS_FILE: &str = "solo-follows.json";
const VIEWS_FILE: &str = "fleet-views.json";
const BOARD_WAIT: Duration = Duration::from_secs(3);
const MAX_VIEW_RETRIES: usize = 3;
const MAX_CAPTURE_ATTEMPTS: usize = 4;
const DEFERRED_CHUNK_PAUSE: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MoveManifest {
    pub source_peer: EndpointId,
    pub source_network_id: [u8; 32],
    #[serde(default)]
    pub source_fleet_id: Option<EndpointId>,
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

fn source_chain(staged: &Path) -> Vec<PathBuf> {
    let mut chain = Vec::new();
    let mut current = staged.to_path_buf();
    while current.exists() {
        chain.push(current.clone());
        current = current.join(PREVIOUS_DIR);
    }
    chain
}

fn dir_bytes(dir: &Path) -> u64 {
    sealed_warc_files(dir)
        .unwrap_or_default()
        .iter()
        .filter_map(|path| fs::metadata(path).ok().map(|m| m.len()))
        .sum()
}

pub fn disk_status(data: &Path) -> Option<MoveStatus> {
    let staged = staged_dir(data);
    if !staged.exists() {
        return None;
    }
    let chain = source_chain(&staged);
    let bytes_remaining: u64 = chain.iter().map(|dir| dir_bytes(dir)).sum();
    let mut imported = 0u64;
    let mut total = 0u64;
    let mut skipped_views = Vec::new();
    let mut error = None;
    for dir in &chain {
        match read_manifest(dir) {
            Ok(Some(manifest)) => {
                imported = imported.saturating_add(manifest.imported_captures);
                total = total.saturating_add(manifest.total_captures);
                skipped_views.extend(manifest.skipped_views);
            }
            Ok(None) => {
                error.get_or_insert_with(|| {
                    format!("{} is missing its moving manifest", dir.display())
                });
            }
            Err(err) => {
                error.get_or_insert(err);
            }
        }
    }
    Some(MoveStatus {
        imported,
        total,
        bytes_remaining,
        skipped_views,
        error,
    })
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

fn is_mine(record: &CaptureRecord, manifest: &MoveManifest) -> Result<bool, String> {
    if *record.network_id != manifest.source_network_id {
        return Err("the old archive contains a capture from a different network".into());
    }
    Ok(match manifest.source_fleet_id {
        Some(fleet) => *record.fleet_id == *fleet.as_bytes(),
        None => *record.peer == *manifest.source_peer.as_bytes(),
    })
}

struct FormerPeers {
    fleets: Arc<Fleets>,
    known: Mutex<BTreeMap<[u8; 32], Arc<FormerPeer>>>,
}

impl FormerPeers {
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

struct SameNetworkChunk {
    site: String,
    path: PathBuf,
    size: u64,
    chunk: ArchiveChunk,
    captures: u64,
}

struct SameNetworkInspection {
    items: Vec<Result<SameNetworkChunk, String>>,
    removed_bytes: u64,
    unique_captures: u64,
}

fn inspect_same_network_source(
    src_dir: &Path,
    own_network: [u8; 32],
    shutdown: &watch::Receiver<Signal>,
) -> Result<Option<SameNetworkInspection>, String> {
    let mut known_meta: BTreeMap<[u8; 32], (String, ArchiveChunk)> = BTreeMap::new();
    if let Ok((_, _, store)) = Membership::open_store(src_dir) {
        for segment in store.segments() {
            if let Ok(chunks) = store.sealed_chunks(&segment.site) {
                for chunk in chunks {
                    known_meta.insert(chunk.hash, (segment.site.clone(), chunk));
                }
            }
        }
    }
    let files = sealed_warc_files(src_dir)?;
    let mut items = Vec::with_capacity(files.len());
    let mut removed_bytes = 0u64;
    let mut seen_all = BTreeSet::new();
    for path in files {
        if is_shutdown(shutdown) {
            return Ok(None);
        }
        let inspected = (|| -> Result<Option<SameNetworkChunk>, String> {
            let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let size = bytes.len() as u64;
            verify_chunk_hash(&path, &bytes)?;
            let entries =
                scan_capture_ranges(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            if entries.is_empty() {
                let _ = fs::remove_file(&path);
                removed_bytes = removed_bytes.saturating_add(size);
                return Ok(None);
            }
            if !entries
                .iter()
                .all(|entry| *entry.record.network_id == own_network)
            {
                return Err("the old archive contains a capture from a different network".into());
            }
            let hash = *blake3::hash(&bytes).as_bytes();
            let (site, chunk) = match known_meta.get(&hash) {
                Some((site, chunk)) => (site.clone(), *chunk),
                None => {
                    let url = Url::parse(&entries[0].record.url)
                        .map_err(|e| format!("{}: {e}", path.display()))?;
                    let segment =
                        Segment::of(&url).map_err(|e| format!("{}: {e}", path.display()))?;
                    let id = entries[0].record.observed_at.max(0) as u64;
                    (
                        segment.site,
                        ArchiveChunk {
                            id,
                            end: size,
                            hash,
                        },
                    )
                }
            };
            let mut seen_in_chunk = BTreeSet::new();
            for entry in entries {
                seen_in_chunk.insert(entry.capture_id);
                seen_all.insert(entry.capture_id);
            }
            Ok(Some(SameNetworkChunk {
                site,
                path: path.clone(),
                size,
                chunk,
                captures: seen_in_chunk.len() as u64,
            }))
        })();
        match inspected {
            Ok(Some(chunk)) => items.push(Ok(chunk)),
            Ok(None) => {}
            Err(error) => items.push(Err(error)),
        }
    }
    Ok(Some(SameNetworkInspection {
        items,
        removed_bytes,
        unique_captures: seen_all.len() as u64,
    }))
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

type RemappedByNetwork = BTreeMap<[u8; 32], BTreeMap<[u8; 32], [u8; 32]>>;

fn build_plan(
    staged: &Path,
    manifest: &MoveManifest,
    own_network: [u8; 32],
    former: &FormerPeers,
    remapped_by_network: &RemappedByNetwork,
    persist_all_mappings: bool,
    shutdown: &watch::Receiver<Signal>,
) -> Result<Option<Plan>, String> {
    let saved_follows = load_follows_map(staged)?;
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

    let mut follows_map = BTreeMap::new();
    for (old_id, prev_mapped) in saved_follows {
        if records_by_id.contains_key(&old_id) {
            continue;
        }
        if manifest.target_network_id == own_network {
            follows_map.insert(old_id, prev_mapped);
        } else if let Some(next_mapped) = remapped_by_network
            .get(&manifest.target_network_id)
            .and_then(|map| map.get(&prev_mapped))
            .copied()
        {
            follows_map.insert(old_id, next_mapped);
        }
    }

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

    if persist_all_mappings {
        let all_ids: Vec<[u8; 32]> = records_by_id.keys().copied().collect();
        for id in all_ids {
            if is_shutdown(shutdown) {
                return Ok(None);
            }
            resolve_new_id(id, &records_by_id, former, &mut follows_map, &mut visiting)?;
        }
    }

    let persisted_follows: BTreeMap<[u8; 32], [u8; 32]> = if persist_all_mappings {
        follows_map
    } else {
        follows_map
            .into_iter()
            .filter(|(k, _)| referenced_follows.contains(k))
            .collect()
    };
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
    let new_id = former.of(record)?.capture_id(record, remapped_follows);
    map.insert(id, new_id);
    Ok(Some(new_id))
}

fn set_status(discovery: &Discovery, status: Option<MoveStatus>) {
    *discovery.moving.lock().unwrap() = status;
}

fn update_aggregate_status(
    discovery: &Discovery,
    manifests: &[(PathBuf, MoveManifest)],
    bytes_remaining: u64,
    error: Option<String>,
) {
    let imported = manifests
        .iter()
        .fold(0u64, |acc, (_, m)| acc.saturating_add(m.imported_captures));
    let total = manifests
        .iter()
        .fold(0u64, |acc, (_, m)| acc.saturating_add(m.total_captures));
    let skipped_views = manifests
        .iter()
        .flat_map(|(_, m)| m.skipped_views.iter().cloned())
        .collect();
    set_status(
        discovery,
        Some(MoveStatus {
            imported,
            total,
            bytes_remaining,
            skipped_views,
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
    manifests: &mut [(PathBuf, MoveManifest)],
    idx: usize,
    discovery: &Discovery,
    bytes_remaining: u64,
    shutdown: &mut watch::Receiver<Signal>,
) -> Option<String> {
    if manifests[idx].1.views_done {
        return None;
    }
    let views_path = manifests[idx].0.join(VIEWS_FILE);
    let views: Vec<StoredView> = match fs::read(&views_path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(views) => views,
            Err(error) => {
                let msg = format!("reading views: {error}");
                tracing::error!(error = %msg, "moving pages failed");
                update_aggregate_status(discovery, manifests, bytes_remaining, Some(msg.clone()));
                return Some(msg);
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => {
            let msg = format!("reading views: {error}");
            tracing::error!(error = %msg, "moving pages failed");
            update_aggregate_status(discovery, manifests, bytes_remaining, Some(msg.clone()));
            return Some(msg);
        }
    };
    let mut backoff = Duration::from_secs(1);
    for attempt in 0..MAX_VIEW_RETRIES {
        if is_shutdown(shutdown) || discovery.is_removed() {
            return None;
        }
        let outcome = tokio::select! {
            result = discovery.running_peer.import_views(views.clone()) => result,
            _ = shutdown.changed() => return None,
        };
        match outcome {
            Ok(skipped) => {
                manifests[idx].1.views_done = true;
                manifests[idx].1.skipped_views = skipped;
                let (dir, manifest) = &manifests[idx];
                if let Err(error) = write_manifest(dir, manifest) {
                    let msg = format!("saving moving state: {error}");
                    tracing::error!(error = %msg, "moving pages failed");
                    update_aggregate_status(
                        discovery,
                        manifests,
                        bytes_remaining,
                        Some(msg.clone()),
                    );
                    return Some(msg);
                }
                update_aggregate_status(discovery, manifests, bytes_remaining, None);
                return None;
            }
            Err(ViewError::Invalid(msg)) => {
                tracing::error!(error = %msg, "moving pages failed");
                update_aggregate_status(discovery, manifests, bytes_remaining, Some(msg.clone()));
                return Some(msg);
            }
            Err(ViewError::Internal(msg)) => {
                tracing::warn!(error = %msg, "moving pages failed; retrying");
                update_aggregate_status(discovery, manifests, bytes_remaining, Some(msg.clone()));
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
    manifests: &mut [(PathBuf, MoveManifest)],
    idx: usize,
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
            update_aggregate_status(
                ctx.discovery,
                manifests,
                bytes_remaining,
                Some(error.clone()),
            );
            return ChunkOutcome::PermanentFailure(error);
        }
        Err(error) => {
            let msg = error.to_string();
            tracing::error!(error = %msg, "moving pages failed");
            update_aggregate_status(ctx.discovery, manifests, bytes_remaining, Some(msg.clone()));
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
            let moved = chunk_former
                .of(original.record())?
                .sign(&original, remapped_follows)
                .map_err(|e| format!("signing a moved capture: {e}"))?;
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
                update_aggregate_status(
                    ctx.discovery,
                    manifests,
                    bytes_remaining,
                    Some(error.clone()),
                );
                return ChunkOutcome::PermanentFailure(error);
            }
            Err(error) => {
                let msg = error.to_string();
                tracing::error!(error = %msg, "moving pages failed");
                update_aggregate_status(
                    ctx.discovery,
                    manifests,
                    bytes_remaining,
                    Some(msg.clone()),
                );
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
                    manifests[idx].1.imported_captures =
                        manifests[idx].1.imported_captures.saturating_add(1);
                    update_aggregate_status(ctx.discovery, manifests, bytes_remaining, None);
                    delivered = true;
                    break;
                }
                Err(error) => {
                    last_error = error.to_string();
                    tracing::warn!(error = %last_error, "moving pages failed; retrying");
                    update_aggregate_status(
                        ctx.discovery,
                        manifests,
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

async fn adopt_same_network_source(
    discovery: &Discovery,
    manifests: &mut [(PathBuf, MoveManifest)],
    idx: usize,
    own_network: [u8; 32],
    bytes_remaining: &mut u64,
    view_error: Option<&str>,
    shutdown: &mut watch::Receiver<Signal>,
) -> Result<(usize, Option<String>), ()> {
    let src_dir = manifests[idx].0.clone();
    let inspect_shutdown = shutdown.clone();
    let Some(inspection) = (match tokio::task::spawn_blocking(move || {
        inspect_same_network_source(&src_dir, own_network, &inspect_shutdown)
    })
    .await
    {
        Ok(Ok(Some(inspection))) => Some(inspection),
        Ok(Ok(None)) => return Err(()),
        Ok(Err(error)) => {
            tracing::error!(error = %error, "moving pages failed");
            update_aggregate_status(discovery, manifests, *bytes_remaining, Some(error.clone()));
            return Ok((1, Some(error)));
        }
        Err(error) => {
            let message = error.to_string();
            tracing::error!(error = %message, "moving pages failed");
            update_aggregate_status(
                discovery,
                manifests,
                *bytes_remaining,
                Some(message.clone()),
            );
            return Ok((1, Some(message)));
        }
    }) else {
        return Err(());
    };

    *bytes_remaining = bytes_remaining.saturating_sub(inspection.removed_bytes);
    if manifests[idx].1.total_captures
        < manifests[idx].1.imported_captures + inspection.unique_captures
    {
        manifests[idx].1.total_captures =
            manifests[idx].1.imported_captures + inspection.unique_captures;
        let (dir, manifest) = &manifests[idx];
        if let Err(error) = write_manifest(dir, manifest) {
            let msg = format!("saving moving state: {error}");
            tracing::error!(error = %msg, "moving pages failed");
            update_aggregate_status(discovery, manifests, *bytes_remaining, Some(msg.clone()));
            return Ok((1, Some(msg)));
        }
    }
    update_aggregate_status(
        discovery,
        manifests,
        *bytes_remaining,
        view_error.map(str::to_owned),
    );

    let mut permanent_failures = 0usize;
    let mut chunk_error: Option<String> = None;
    for item in inspection.items {
        if is_shutdown(shutdown) || discovery.is_removed() {
            return Err(());
        }
        let item = match item {
            Ok(item) => item,
            Err(error) => {
                tracing::error!(error = %error, "moving pages failed");
                chunk_error = Some(error.clone());
                permanent_failures += 1;
                update_aggregate_status(discovery, manifests, *bytes_remaining, Some(error));
                continue;
            }
        };
        let read_path = item.path.clone();
        let bytes = match tokio::task::spawn_blocking(move || {
            let bytes =
                fs::read(&read_path).map_err(|e| format!("{}: {e}", read_path.display()))?;
            verify_chunk_hash(&read_path, &bytes)?;
            Ok::<_, String>(bytes)
        })
        .await
        {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(error)) => {
                tracing::error!(error = %error, "moving pages failed");
                chunk_error = Some(error.clone());
                permanent_failures += 1;
                update_aggregate_status(discovery, manifests, *bytes_remaining, Some(error));
                continue;
            }
            Err(error) => {
                let msg = error.to_string();
                tracing::error!(error = %msg, "moving pages failed");
                chunk_error = Some(msg.clone());
                permanent_failures += 1;
                update_aggregate_status(discovery, manifests, *bytes_remaining, Some(msg));
                continue;
            }
        };
        let outcome = tokio::select! {
            result = discovery.running_peer.adopt_sealed_chunk(&item.site, item.chunk, bytes) => result,
            _ = shutdown.changed() => return Err(()),
        };
        if let Err(error) = outcome {
            let msg = format!("{}: {error}", item.path.display());
            tracing::error!(error = %msg, "moving pages failed");
            chunk_error = Some(msg.clone());
            permanent_failures += 1;
            update_aggregate_status(discovery, manifests, *bytes_remaining, Some(msg));
            continue;
        }
        if let Err(error) = fs::remove_file(&item.path) {
            let msg = format!("removing moved chunk {}: {error}", item.path.display());
            tracing::error!(error = %msg, "moving pages failed");
            chunk_error = Some(msg.clone());
            permanent_failures += 1;
            update_aggregate_status(discovery, manifests, *bytes_remaining, Some(msg));
            continue;
        }
        if let Some(parent) = item.path.parent() {
            let _ = File::open(parent).and_then(|dir| dir.sync_all());
        }
        manifests[idx].1.imported_captures = manifests[idx]
            .1
            .imported_captures
            .saturating_add(item.captures);
        *bytes_remaining = bytes_remaining.saturating_sub(item.size);
        let (dir, manifest) = &manifests[idx];
        if let Err(error) = write_manifest(dir, manifest) {
            let msg = format!("saving moving state: {error}");
            tracing::error!(error = %msg, "moving pages failed");
            chunk_error = Some(msg);
        }
        update_aggregate_status(
            discovery,
            manifests,
            *bytes_remaining,
            chunk_error
                .clone()
                .or_else(|| view_error.map(str::to_owned)),
        );
    }

    Ok((permanent_failures, chunk_error))
}

#[allow(clippy::too_many_arguments)]
async fn import_different_network_source(
    discovery: &Discovery,
    manifests: &mut [(PathBuf, MoveManifest)],
    idx: usize,
    own_network: [u8; 32],
    former: &Arc<FormerPeers>,
    remapped_by_network: &mut RemappedByNetwork,
    bytes_remaining: &mut u64,
    view_error: Option<&str>,
    shutdown: &mut watch::Receiver<Signal>,
) -> Result<(usize, Option<String>), ()> {
    let src_dir = manifests[idx].0.clone();
    let src_manifest = manifests[idx].1.clone();
    let persist_all_mappings = idx + 1 < manifests.len();
    let source_bytes_before = dir_bytes(&src_dir);
    let plan_former = Arc::clone(former);
    let plan_remapped = remapped_by_network.clone();
    let plan_shutdown = shutdown.clone();
    let Some(plan) = (match tokio::task::spawn_blocking(move || {
        build_plan(
            &src_dir,
            &src_manifest,
            own_network,
            &plan_former,
            &plan_remapped,
            persist_all_mappings,
            &plan_shutdown,
        )
    })
    .await
    {
        Ok(Ok(Some(plan))) => Some(plan),
        Ok(Ok(None)) => return Err(()),
        Ok(Err(error)) => {
            tracing::error!(error = %error, "moving pages failed");
            update_aggregate_status(discovery, manifests, *bytes_remaining, Some(error.clone()));
            return Ok((1, Some(error)));
        }
        Err(error) => {
            let message = error.to_string();
            tracing::error!(error = %message, "moving pages failed");
            update_aggregate_status(
                discovery,
                manifests,
                *bytes_remaining,
                Some(message.clone()),
            );
            return Ok((1, Some(message)));
        }
    }) else {
        return Err(());
    };

    let dropped_bytes = source_bytes_before.saturating_sub(plan.total_bytes);
    *bytes_remaining = bytes_remaining.saturating_sub(dropped_bytes);
    let follows_map = plan.follows_map;
    if !follows_map.is_empty() {
        let entry = remapped_by_network
            .entry(manifests[idx].1.source_network_id)
            .or_default();
        for (&old_id, &new_id) in follows_map.iter() {
            entry.insert(old_id, new_id);
        }
    }
    if manifests[idx].1.total_captures < manifests[idx].1.imported_captures + plan.unique_captures {
        manifests[idx].1.total_captures = manifests[idx].1.imported_captures + plan.unique_captures;
        let (dir, manifest) = &manifests[idx];
        if let Err(error) = write_manifest(dir, manifest) {
            let msg = format!("saving moving state: {error}");
            tracing::error!(error = %msg, "moving pages failed");
            update_aggregate_status(discovery, manifests, *bytes_remaining, Some(msg.clone()));
            return Ok((1, Some(msg)));
        }
    }
    update_aggregate_status(
        discovery,
        manifests,
        *bytes_remaining,
        view_error.map(str::to_owned),
    );

    let ctx = ImportContext {
        former,
        follows_map: &follows_map,
        discovery,
    };
    let mut delivered_ids = BTreeSet::new();
    let mut pending = plan.chunks;
    let mut permanent_failures = 0usize;
    let mut chunk_error: Option<String> = None;
    loop {
        let mut deferred = Vec::new();
        for chunk in pending {
            if is_shutdown(shutdown) || discovery.is_removed() {
                return Err(());
            }
            match import_chunk(
                &ctx,
                &chunk,
                manifests,
                idx,
                &mut delivered_ids,
                *bytes_remaining,
                shutdown,
            )
            .await
            {
                ChunkOutcome::Done => {
                    if let Err(error) = fs::remove_file(&chunk.path) {
                        let msg = format!("removing moved chunk {}: {error}", chunk.path.display());
                        tracing::error!(error = %msg, "moving pages failed");
                        chunk_error = Some(msg.clone());
                        permanent_failures += 1;
                        update_aggregate_status(discovery, manifests, *bytes_remaining, Some(msg));
                        continue;
                    }
                    if let Some(parent) = chunk.path.parent() {
                        let _ = File::open(parent).and_then(|dir| dir.sync_all());
                    }
                    *bytes_remaining = bytes_remaining.saturating_sub(chunk.size);
                    let (dir, manifest) = &manifests[idx];
                    if let Err(error) = write_manifest(dir, manifest) {
                        let msg = format!("saving moving state: {error}");
                        tracing::error!(error = %msg, "moving pages failed");
                        chunk_error = Some(msg);
                    }
                    update_aggregate_status(
                        discovery,
                        manifests,
                        *bytes_remaining,
                        chunk_error
                            .clone()
                            .or_else(|| view_error.map(str::to_owned)),
                    );
                }
                ChunkOutcome::Shutdown => return Err(()),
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
            _ = shutdown.changed() => return Err(()),
        }
        chunk_error = None;
    }

    Ok((permanent_failures, chunk_error))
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
    let chain = source_chain(&staged);
    let mut manifests = Vec::with_capacity(chain.len());
    for dir in &chain {
        match read_manifest(dir) {
            Ok(Some(manifest)) => manifests.push((dir.clone(), manifest)),
            Ok(None) => {
                let msg = format!("{} is missing its moving manifest", dir.display());
                tracing::error!(error = %msg, "moving pages failed");
                set_status(&discovery, disk_status(&data_dir));
                return;
            }
            Err(error) => {
                tracing::error!(error = %error, "moving pages failed");
                set_status(&discovery, disk_status(&data_dir));
                return;
            }
        }
    }

    let own_peer = discovery.running_peer.fleets.own.peer;
    let own_network = discovery.running_peer.fleets.own.binding.network_id;
    let own_fleet = discovery.running_peer.fleets.own.binding.fleet_id;
    if manifests[0].1.target_peer != own_peer
        || manifests[0].1.target_network_id != own_network
        || manifests[0].1.target_fleet_id != own_fleet
    {
        let msg = "staged move belongs to a different peer or network".to_owned();
        tracing::error!(error = %msg, "moving pages failed");
        update_aggregate_status(&discovery, &manifests, 0, Some(msg));
        return;
    }

    let mut bytes_remaining: u64 = chain.iter().map(|dir| dir_bytes(dir)).sum();
    update_aggregate_status(&discovery, &manifests, bytes_remaining, None);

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

    let former = Arc::new(FormerPeers {
        fleets: discovery.running_peer.fleets.clone(),
        known: Mutex::default(),
    });
    let mut remapped_by_network: RemappedByNetwork = BTreeMap::new();
    let mut source_ok = vec![false; manifests.len()];
    let mut last_error: Option<String> = None;

    for idx in 0..manifests.len() {
        if is_shutdown(&shutdown) || discovery.is_removed() {
            return;
        }
        let view_error = migrate_views(
            &mut manifests,
            idx,
            &discovery,
            bytes_remaining,
            &mut shutdown,
        )
        .await;
        if is_shutdown(&shutdown) || discovery.is_removed() {
            return;
        }
        let outcome = if manifests[idx].1.source_network_id == own_network {
            adopt_same_network_source(
                &discovery,
                &mut manifests,
                idx,
                own_network,
                &mut bytes_remaining,
                view_error.as_deref(),
                &mut shutdown,
            )
            .await
        } else {
            import_different_network_source(
                &discovery,
                &mut manifests,
                idx,
                own_network,
                &former,
                &mut remapped_by_network,
                &mut bytes_remaining,
                view_error.as_deref(),
                &mut shutdown,
            )
            .await
        };
        let Ok((permanent_failures, chunk_error)) = outcome else {
            return;
        };
        let src_error = chunk_error.or(view_error);
        source_ok[idx] =
            manifests[idx].1.views_done && permanent_failures == 0 && src_error.is_none();
        if let Some(error) = src_error {
            last_error = Some(error);
        }
    }

    for idx in (0..manifests.len()).rev() {
        if !source_ok[idx] {
            break;
        }
        let dir = &manifests[idx].0;
        if dir.join(PREVIOUS_DIR).exists() {
            break;
        }
        if let Err(error) = fs::remove_dir_all(dir) {
            let msg = format!("removing staged folder: {error}");
            tracing::error!(error = %msg, "moving pages failed");
            last_error = Some(msg);
            break;
        }
        if let Some(parent) = dir.parent() {
            let _ = File::open(parent).and_then(|d| d.sync_all());
        }
    }

    if staged.exists() {
        update_aggregate_status(&discovery, &manifests, bytes_remaining, last_error);
        return;
    }

    set_status(&discovery, None);
    let imported: u64 = manifests
        .iter()
        .fold(0u64, |acc, (_, m)| acc.saturating_add(m.imported_captures));
    let skipped: Vec<&str> = manifests
        .iter()
        .flat_map(|(_, m)| m.skipped_views.iter().map(String::as_str))
        .collect();
    let skipped_views = (!skipped.is_empty()).then(|| skipped.join(", "));
    tracing::info!(imported, skipped_views, "moved pages");
}
