use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use iroh::EndpointId;
use owc_control::SoloImportStatus;
use owc_crawl::{CrawlStore, Signal};
use owc_keys::replace_private;
use owc_logs::{Line, Logs};
use owc_store::{CaptureRecord, Segment, scan_capture_ranges, signed_capture};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::time::{sleep, timeout};
use url::Url;

use crate::discovery::Discovery;
use crate::network::Membership;
use crate::replication::fleet_views::StoredView;

pub const STAGED_DIR: &str = "solo-import";
const MANIFEST_FILE: &str = "solo-import.json";
const FOLLOWS_FILE: &str = "solo-follows.json";
const VIEWS_FILE: &str = "fleet-views.json";
const BOARD_WAIT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SoloImportManifest {
    pub source_peer: EndpointId,
    pub source_network_id: [u8; 32],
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

pub fn write_manifest(dir: &Path, manifest: &SoloImportManifest) -> Result<(), String> {
    let bytes = serde_json::to_vec(manifest).map_err(|e| e.to_string())?;
    replace_private(&dir.join(MANIFEST_FILE), &bytes).map_err(|e| e.to_string())
}

pub fn read_manifest(dir: &Path) -> Result<Option<SoloImportManifest>, String> {
    let path = dir.join(MANIFEST_FILE);
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

pub fn seal_solo_store(peer_dir: &Path) -> Result<(), String> {
    let (_, _, mut store) = Membership::open_store(peer_dir)?;
    while store.seal().map_err(|e| e.to_string())?.is_some() {}
    Ok(())
}

pub fn disk_status(data: &Path) -> Option<SoloImportStatus> {
    let staged = staged_dir(data);
    let manifest = read_manifest(&staged).ok()??;
    let files = sealed_warc_files(&staged).unwrap_or_default();
    let bytes_remaining = files
        .iter()
        .filter_map(|path| fs::metadata(path).ok().map(|m| m.len()))
        .sum();
    Some(SoloImportStatus {
        imported: manifest.imported_captures,
        total: manifest.total_captures,
        bytes_remaining,
        skipped_views: manifest.skipped_views,
        error: None,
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

fn load_follows_map(staged: &Path) -> BTreeMap<[u8; 32], [u8; 32]> {
    let path = staged.join(FOLLOWS_FILE);
    let Ok(bytes) = fs::read(path) else {
        return BTreeMap::new();
    };
    let Ok(raw) = serde_json::from_slice::<BTreeMap<String, String>>(&bytes) else {
        return BTreeMap::new();
    };
    let mut map = BTreeMap::new();
    for (k, v) in raw {
        if let (Ok(kb), Ok(vb)) = (decode_hex_32(&k), decode_hex_32(&v)) {
            map.insert(kb, vb);
        }
    }
    map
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

fn decode_hex_32(text: &str) -> Result<[u8; 32], ()> {
    if text.len() != 64 {
        return Err(());
    }
    let mut out = [0u8; 32];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).map_err(|_| ())?;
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
        return Err(format!("damaged solo archive chunk {}", path.display()));
    }
    Ok(())
}

fn verify_source(record: &CaptureRecord, manifest: &SoloImportManifest) -> Result<(), String> {
    if *record.peer != *manifest.source_peer.as_bytes()
        || *record.network_id != manifest.source_network_id
    {
        return Err("solo archive contains a capture from a different peer or network".into());
    }
    Ok(())
}

struct PlannedChunk {
    site: String,
    path: PathBuf,
    size: u64,
    captures: Vec<([u8; 32], std::ops::Range<u64>)>,
}

fn build_plan(
    staged: &Path,
    manifest: &SoloImportManifest,
    crawl_store: &CrawlStore,
    follows_map: &mut BTreeMap<[u8; 32], [u8; 32]>,
) -> Result<(Vec<PlannedChunk>, u64), String> {
    let files = sealed_warc_files(staged)?;
    let mut records_by_id: BTreeMap<[u8; 32], CaptureRecord> = BTreeMap::new();
    let mut chunks = Vec::with_capacity(files.len());
    let mut total_bytes = 0u64;

    for path in files {
        let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        verify_chunk_hash(&path, &bytes)?;
        let size = bytes.len() as u64;
        let scanned =
            scan_capture_ranges(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut seen_in_chunk = BTreeSet::new();
        let mut captures = Vec::new();
        let mut site = String::new();
        for entry in scanned {
            verify_source(&entry.record, manifest)?;
            if !seen_in_chunk.insert(entry.capture_id) {
                continue;
            }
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
    let ids: Vec<[u8; 32]> = records_by_id.keys().copied().collect();
    for id in ids {
        resolve_new_id(id, &records_by_id, crawl_store, follows_map, &mut visiting);
    }

    let persisted_follows: BTreeMap<[u8; 32], [u8; 32]> = follows_map
        .iter()
        .filter(|(k, _)| referenced_follows.contains(*k))
        .map(|(&k, &v)| (k, v))
        .collect();
    if !persisted_follows.is_empty() {
        save_follows_map(staged, &persisted_follows)?;
    }

    Ok((chunks, total_bytes))
}

fn resolve_new_id(
    id: [u8; 32],
    records: &BTreeMap<[u8; 32], CaptureRecord>,
    crawl_store: &CrawlStore,
    map: &mut BTreeMap<[u8; 32], [u8; 32]>,
    visiting: &mut BTreeSet<[u8; 32]>,
) -> Option<[u8; 32]> {
    if let Some(&existing) = map.get(&id) {
        return Some(existing);
    }
    let record = records.get(&id)?;
    if !visiting.insert(id) {
        return None;
    }
    let remapped_follows = record.follows.and_then(|prev| {
        let prev = *prev;
        if let Some(&mapped) = map.get(&prev) {
            Some(mapped)
        } else {
            resolve_new_id(prev, records, crawl_store, map, visiting)
        }
    });
    visiting.remove(&id);
    let new_id =
        crawl_store.with_store(|store| store.imported_capture_id(record, remapped_follows));
    map.insert(id, new_id);
    Some(new_id)
}

fn set_status(discovery: &Discovery, status: Option<SoloImportStatus>) {
    *discovery.solo_import.lock().unwrap() = status;
}

fn update_status(
    discovery: &Discovery,
    manifest: &SoloImportManifest,
    bytes_remaining: u64,
    error: Option<String>,
) {
    set_status(
        discovery,
        Some(SoloImportStatus {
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

pub(crate) async fn run(
    data_dir: PathBuf,
    discovery: Arc<Discovery>,
    crawl_store: Arc<CrawlStore>,
    has_bootstrap: bool,
    logs: Logs,
    mut shutdown: watch::Receiver<Signal>,
) {
    let staged = staged_dir(&data_dir);
    if !staged.exists() {
        return;
    }
    let mut manifest = match read_manifest(&staged) {
        Ok(Some(manifest)) => manifest,
        Ok(None) => return,
        Err(error) => {
            logs.write(Line::new("solo_import_failed").text("error", &error));
            return;
        }
    };
    let own_peer = discovery.replication.fleets.own.peer;
    let own_network = discovery.replication.fleets.own.binding.network_id;
    let own_fleet = discovery.replication.fleets.own.binding.fleet_id;
    if manifest.target_peer != own_peer
        || manifest.target_network_id != own_network
        || manifest.target_fleet_id != own_fleet
    {
        return;
    }

    let mut follows_map = load_follows_map(&staged);
    let plan_store = Arc::clone(&crawl_store);
    let plan_staged = staged.clone();
    let plan_manifest = manifest.clone();
    let (chunks, mut bytes_remaining, follows_map) = match tokio::task::spawn_blocking(move || {
        let result = build_plan(&plan_staged, &plan_manifest, &plan_store, &mut follows_map);
        result.map(|(chunks, bytes)| (chunks, bytes, follows_map))
    })
    .await
    {
        Ok(Ok(planned)) => planned,
        Ok(Err(error)) => {
            logs.write(Line::new("solo_import_failed").text("error", &error));
            update_status(&discovery, &manifest, 0, Some(error));
            return;
        }
        Err(error) => {
            let message = error.to_string();
            logs.write(Line::new("solo_import_failed").text("error", &message));
            update_status(&discovery, &manifest, 0, Some(message));
            return;
        }
    };

    let remaining_captures: u64 = chunks.iter().map(|c| c.captures.len() as u64).sum();
    if manifest.total_captures < manifest.imported_captures + remaining_captures {
        manifest.total_captures = manifest.imported_captures + remaining_captures;
        let _ = write_manifest(&staged, &manifest);
    }
    update_status(&discovery, &manifest, bytes_remaining, None);

    if has_bootstrap && discovery.replication.board_peers() <= 1 && !is_shutdown(&shutdown) {
        let notified = discovery.replication.board_matched.notified();
        tokio::select! {
            _ = timeout(BOARD_WAIT, notified) => {}
            _ = shutdown.changed() => return,
        }
    }

    if !manifest.views_done {
        let views_path = staged.join(VIEWS_FILE);
        let views: Vec<StoredView> = match fs::read(&views_path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(views) => views,
                Err(error) => {
                    let msg = format!("reading solo views: {error}");
                    logs.write(Line::new("solo_import_failed").text("error", &msg));
                    update_status(&discovery, &manifest, bytes_remaining, Some(msg));
                    return;
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => {
                let msg = format!("reading solo views: {error}");
                logs.write(Line::new("solo_import_failed").text("error", &msg));
                update_status(&discovery, &manifest, bytes_remaining, Some(msg));
                return;
            }
        };
        let mut backoff = Duration::from_secs(1);
        loop {
            if is_shutdown(&shutdown) {
                return;
            }
            match discovery.replication.import_solo_views(views.clone()).await {
                Ok(skipped) => {
                    manifest.views_done = true;
                    manifest.skipped_views = skipped;
                    let _ = write_manifest(&staged, &manifest);
                    update_status(&discovery, &manifest, bytes_remaining, None);
                    break;
                }
                Err(error) => {
                    let msg = error.to_string();
                    logs.write(Line::new("solo_import_retry").text("error", &msg));
                    update_status(&discovery, &manifest, bytes_remaining, Some(msg));
                    if !wait_backoff(&mut backoff, &mut shutdown).await {
                        return;
                    }
                }
            }
        }
    }

    for chunk in chunks {
        if is_shutdown(&shutdown) {
            return;
        }
        let chunk_path = chunk.path.clone();
        let chunk_captures = chunk.captures;
        let chunk_manifest = manifest.clone();
        let chunk_store = Arc::clone(&crawl_store);
        let chunk_follows = follows_map.clone();
        let prepared = match tokio::task::spawn_blocking(move || {
            let bytes =
                fs::read(&chunk_path).map_err(|e| format!("{}: {e}", chunk_path.display()))?;
            verify_chunk_hash(&chunk_path, &bytes)?;
            let mut signed_list = Vec::with_capacity(chunk_captures.len());
            for (old_id, range) in chunk_captures {
                let slice = &bytes[range.start as usize..range.end as usize];
                let original = signed_capture(slice, old_id)
                    .map_err(|e| format!("{}: {e}", chunk_path.display()))?;
                verify_source(original.record(), &chunk_manifest)?;
                let remapped_follows = original
                    .record()
                    .follows
                    .and_then(|prev| chunk_follows.get(&*prev).copied());
                let re_signed = chunk_store
                    .with_store(|store| store.re_sign_capture(&original, remapped_follows))
                    .map_err(|e| format!("re-signing solo capture: {e}"))?;
                signed_list.push(re_signed);
            }
            Ok::<_, String>(signed_list)
        })
        .await
        {
            Ok(Ok(list)) => list,
            Ok(Err(error)) => {
                logs.write(Line::new("solo_import_failed").text("error", &error));
                update_status(&discovery, &manifest, bytes_remaining, Some(error));
                return;
            }
            Err(error) => {
                let msg = error.to_string();
                logs.write(Line::new("solo_import_failed").text("error", &msg));
                update_status(&discovery, &manifest, bytes_remaining, Some(msg));
                return;
            }
        };

        for capture in prepared {
            let mut backoff = Duration::from_secs(1);
            loop {
                if is_shutdown(&shutdown) {
                    return;
                }
                match discovery.replication.deliver_capture(&capture).await {
                    Ok(_) => {
                        manifest.imported_captures = manifest.imported_captures.saturating_add(1);
                        update_status(&discovery, &manifest, bytes_remaining, None);
                        break;
                    }
                    Err(error) => {
                        let msg = error.to_string();
                        logs.write(Line::new("solo_import_retry").text("error", &msg));
                        update_status(&discovery, &manifest, bytes_remaining, Some(msg));
                        if !wait_backoff(&mut backoff, &mut shutdown).await {
                            return;
                        }
                    }
                }
            }
        }

        if let Err(error) = fs::remove_file(&chunk.path) {
            let msg = format!(
                "removing imported solo chunk {}: {error}",
                chunk.path.display()
            );
            logs.write(Line::new("solo_import_failed").text("error", &msg));
            update_status(&discovery, &manifest, bytes_remaining, Some(msg));
            return;
        }
        if let Some(parent) = chunk.path.parent() {
            let _ = File::open(parent).and_then(|dir| dir.sync_all());
        }
        bytes_remaining = bytes_remaining.saturating_sub(chunk.size);
        let _ = write_manifest(&staged, &manifest);
        update_status(&discovery, &manifest, bytes_remaining, None);
    }

    if let Err(error) = fs::remove_dir_all(&staged) {
        let msg = format!("removing staged solo folder: {error}");
        logs.write(Line::new("solo_import_failed").text("error", &msg));
        update_status(&discovery, &manifest, 0, Some(msg));
        return;
    }
    let _ = File::open(&data_dir).and_then(|dir| dir.sync_all());
    set_status(&discovery, None);
    logs.write(
        Line::new("solo_import_completed").text("imported", manifest.imported_captures.to_string()),
    );
}
