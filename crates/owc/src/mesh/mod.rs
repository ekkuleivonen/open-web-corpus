mod contacts;
pub mod crawl;
pub mod protocol;
pub mod query;
pub mod sync;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use futures::StreamExt;
use iroh::address_lookup::memory::MemoryLookup;
use iroh::endpoint::{BindError, Builder, Connection, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointId, SecretKey};
use iroh_blobs::store::fs::FsStore;
use iroh_blobs::{BlobsProtocol, Hash};
use iroh_gossip::{Gossip, GossipSender};
use owc_control::{Contribution, PROTOCOL_VERSION, StatusInfo};
use owc_logs::Logs;
use owc_pack::{
    Catalog, PackIndex, PackWriter, PackWriterConfig, PeerRecord, holders, open_blob_store,
    pack_tag,
};
use owc_parse::ParseProgram;
use tokio::sync::{Notify, Semaphore, watch};
use tokio::time::timeout;

const MAX_CONCURRENT_STREAMS: usize = 64;
const MAX_CONCURRENT_SYNCS: usize = 16;

use self::contacts::Contacts;
use self::crawl::{CrawlEngine, PageFetcher};
use self::protocol::{
    ALPN, GossipMsg, MAX_REQ_BYTES, MAX_RESP_BYTES, RpcReply, RpcRequest, read_msg, write_msg,
};
pub use self::sync::MeshConfig;
use crate::contribution::{self, Capacity, Limits};
use crate::fleet::{Admission, Fleets, GOSSIP_ALPN};
use crate::network::Network;

pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Default)]
pub(crate) struct PeerState {
    pub(crate) neighbours: BTreeSet<EndpointId>,
    pub(crate) peer_addrs: BTreeMap<EndpointId, Vec<String>>,
    pub(crate) syncing_peers: HashSet<EndpointId>,
    pub(crate) bad_packs: HashSet<Hash>,
    pub(crate) last_peer_refresh: u64,
}

#[derive(Clone, Default, Debug)]
struct MeshHandler(Arc<OnceLock<Weak<Mesh>>>);

impl ProtocolHandler for MeshHandler {
    async fn accept(&self, conn: Connection) -> std::result::Result<(), AcceptError> {
        let Some(mesh) = self.0.get().and_then(Weak::upgrade) else {
            return Ok(());
        };
        while let Ok((mut send, mut recv)) = conn.accept_bi().await {
            let Ok(permit) = Arc::clone(&mesh.stream_slots).acquire_owned().await else {
                break;
            };
            let (mesh, conn) = (Arc::clone(&mesh), conn.clone());
            tokio::spawn(async move {
                let _permit = permit;
                let _ = mesh.handle_stream(conn, &mut send, &mut recv).await;
            });
        }
        Ok(())
    }
}

pub struct Mesh {
    pub(crate) dir: PathBuf,
    pub(crate) network: Network,
    pub(crate) key: SecretKey,
    pub(crate) fleets: Arc<Fleets>,
    pub(crate) config: MeshConfig,
    pub(crate) endpoint: Endpoint,
    pub(crate) router: Router,
    pub(crate) gossip: Gossip,
    pub(crate) lookup: MemoryLookup,
    pub(crate) blobs: FsStore,
    pub(crate) catalog: Mutex<Catalog>,
    pub(crate) pack_index: PackIndex,
    pub(crate) pack_writer: tokio::sync::Mutex<PackWriter>,
    pub(crate) parse_program: ParseProgram,
    pub(crate) fetcher: Arc<dyn PageFetcher>,
    pub(crate) logs: Logs,
    pub(crate) crawl: CrawlEngine,
    pub(crate) state: Mutex<PeerState>,
    pub(crate) gossip_tx: Mutex<Option<GossipSender>>,
    contacts: tokio::sync::Mutex<Contacts>,
    pub(crate) sync_notify: Notify,
    pub(crate) sync_running: AtomicBool,
    pub(crate) sync_dirty: AtomicBool,
    pub(crate) stream_slots: Arc<Semaphore>,
    pub(crate) sync_slots: Arc<Semaphore>,
    pub(crate) query_rpcs_handled: AtomicU64,
    pub(crate) alpn_rpcs_handled: AtomicU64,
    pub(crate) gossip_msgs_received: AtomicU64,
    pub(crate) shutdown_tx: watch::Sender<bool>,
}

async fn bind(dir: &Path, builder: impl Fn() -> Builder) -> Result<Endpoint, String> {
    let path = dir.join("iroh-ports.json");
    let saved = fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<[u16; 2]>(&b).ok());
    let [v4, v6] = saved.unwrap_or_default();
    let mut preferred = [[v4, v6], [0, v6], [v4, 0]].into_iter();
    let endpoint = loop {
        let [v4, v6] = preferred.next().unwrap_or_default();
        let mut b = builder();
        if v4 != 0 {
            b = b
                .bind_addr((Ipv4Addr::UNSPECIFIED, v4))
                .map_err(|e| e.to_string())?;
        }
        if v6 != 0 {
            b = b
                .bind_addr((Ipv6Addr::UNSPECIFIED, v6))
                .map_err(|e| e.to_string())?;
        }
        match b.bind().await {
            Ok(ep) if saved.is_some() => return Ok(ep),
            Ok(ep) => break ep,
            Err(BindError::Sockets { .. }) if v4 != 0 || v6 != 0 => continue,
            Err(e) => return Err(format!("binding peer endpoint: {e}")),
        }
    };
    let mut ports = [0; 2];
    for s in endpoint.bound_sockets() {
        ports[usize::from(s.is_ipv6())] = s.port();
    }
    if let Ok(f) = tempfile::NamedTempFile::new_in(dir)
        && serde_json::to_writer(&f, &ports).is_ok()
        && f.as_file().sync_all().is_ok()
    {
        let _ = f.persist_noclobber(path);
    }
    Ok(endpoint)
}

impl Mesh {
    pub async fn start(
        dir: PathBuf,
        network: Network,
        key: SecretKey,
        fetcher: Arc<dyn PageFetcher>,
        parse_program: ParseProgram,
        logs: Logs,
        config: MeshConfig,
    ) -> Result<Arc<Self>, String> {
        let direct_only = std::env::var("OWC_DIRECT_ONLY").as_deref() == Ok("1");
        let admission = Admission::default();
        let lookup = MemoryLookup::new();
        let endpoint = bind(&dir, || {
            let b = if direct_only {
                Endpoint::builder(presets::Minimal)
            } else {
                Endpoint::builder(presets::N0)
            };
            b.hooks(admission.clone())
                .address_lookup(lookup.clone())
                .secret_key(key.clone())
        })
        .await?;
        Self::from_endpoint(
            dir,
            network,
            key,
            endpoint,
            lookup,
            admission,
            fetcher,
            parse_program,
            logs,
            config,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn from_endpoint(
        dir: PathBuf,
        network: Network,
        key: SecretKey,
        endpoint: Endpoint,
        lookup: MemoryLookup,
        admission: Admission,
        fetcher: Arc<dyn PageFetcher>,
        parse_program: ParseProgram,
        logs: Logs,
        config: MeshConfig,
    ) -> Result<Arc<Self>, String> {
        let network_id = network.network_id();
        let fleets = Fleets::open(&dir, network_id, &key).map_err(|e| e.to_string())?;
        let blobs = open_blob_store(&dir.join("blobs"), config.blob_gc_interval)
            .await
            .map_err(|e| format!("opening blob store: {e}"))?;
        let catalog = Catalog::open(&dir.join("catalog.sqlite"), network_id)
            .map_err(|e| format!("opening catalog: {e}"))?;
        let pack_writer = PackWriter::new(
            key.clone(),
            network_id,
            dir.join("pack-tmp"),
            blobs.clone(),
            PackWriterConfig {
                max_bytes: config.pack_max_bytes,
                max_age_secs: config.pack_max_age_secs,
            },
        )
        .map_err(|e| format!("creating pack writer: {e}"))?;
        let contacts = Contacts::load(&dir, &network, endpoint.id());
        let gossip = Gossip::builder().alpn(GOSSIP_ALPN).spawn(endpoint.clone());
        let handler = MeshHandler::default();
        let router = Router::builder(endpoint.clone())
            .accept(GOSSIP_ALPN, gossip.clone())
            .accept(iroh_blobs::ALPN, BlobsProtocol::new(&blobs, None))
            .accept(ALPN, handler.clone())
            .spawn();
        let (shutdown_tx, _) = watch::channel(false);
        let mesh = Arc::new(Self {
            pack_index: PackIndex::new(&dir),
            dir,
            network,
            key,
            fleets,
            config,
            endpoint,
            router,
            gossip,
            lookup,
            blobs,
            catalog: Mutex::new(catalog),
            pack_writer: tokio::sync::Mutex::new(pack_writer),
            parse_program,
            fetcher,
            logs,
            crawl: CrawlEngine::default(),
            state: Mutex::new(PeerState::default()),
            gossip_tx: Mutex::new(None),
            contacts: tokio::sync::Mutex::new(contacts),
            sync_notify: Notify::new(),
            sync_running: AtomicBool::new(false),
            sync_dirty: AtomicBool::new(false),
            stream_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_STREAMS)),
            sync_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_SYNCS)),
            query_rpcs_handled: AtomicU64::new(0),
            alpn_rpcs_handled: AtomicU64::new(0),
            gossip_msgs_received: AtomicU64::new(0),
            shutdown_tx,
        });
        admission.attach(&mesh);
        let _ = handler.0.set(Arc::downgrade(&mesh));
        if let Err(error) = Limits::read(&mesh.dir) {
            eprintln!("owc: {error}; no roles enabled");
        }
        mesh.prune_removed_peers();
        mesh.publish_own_peer_record(true).await;
        Ok(mesh)
    }

    pub fn peer_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn catalog_summary_hash(&self) -> std::io::Result<[u8; 32]> {
        self.catalog.lock().unwrap().summary_hash()
    }

    pub fn catalog_packs(&self) -> std::io::Result<Vec<owc_pack::PackManifest>> {
        self.catalog.lock().unwrap().packs_for(None, None, None)
    }

    pub fn has_pack_index(&self, pack_id: Hash) -> bool {
        self.pack_index.has_index(pack_id)
    }

    pub fn query_rpcs_handled(&self) -> u64 {
        self.query_rpcs_handled.load(Ordering::Relaxed)
    }

    pub fn alpn_rpcs_handled(&self) -> u64 {
        self.alpn_rpcs_handled.load(Ordering::Relaxed)
    }

    pub fn gossip_msgs_received(&self) -> u64 {
        self.gossip_msgs_received.load(Ordering::Relaxed)
    }

    pub fn invite(&self) -> String {
        self.network.invite(&self.endpoint)
    }

    pub fn contribution(&self) -> Contribution {
        Limits::read(&self.dir).map_or_else(
            |_| Contribution::default(),
            |l| {
                Capacity::measure(&self.dir)
                    .contribution(&l, contribution::country(&self.endpoint.addr()))
            },
        )
    }

    pub fn status(&self) -> StatusInfo {
        let mut fleet_ids = BTreeMap::new();
        let mut removed = Vec::new();
        for (peer, fleet, is_removed) in self.fleets.known_peers() {
            let id = peer.to_string();
            if is_removed {
                removed.push(id.clone());
            }
            fleet_ids.insert(id, fleet.to_string());
        }
        let records: BTreeMap<_, _> = self
            .catalog
            .lock()
            .unwrap()
            .all_peers()
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.peer_id, p))
            .collect();
        let roles = || {
            [
                "compute:crawl",
                "compute:sql",
                "compute:parse",
                "storage:archive",
                "storage:index",
            ]
            .map(String::from)
            .to_vec()
        };
        let neighbours = self
            .state
            .lock()
            .unwrap()
            .neighbours
            .iter()
            .map(|id| {
                (
                    id.to_string(),
                    records.get(id).map(|rec| Contribution {
                        roles: roles(),
                        disk_bytes: Some(rec.offered_bytes),
                        ..Default::default()
                    }),
                )
            })
            .collect();
        StatusInfo {
            peer_id: self.peer_id().to_string(),
            fleet_id: self.fleets.own.binding.fleet_id.to_string(),
            fleet_ids,
            removed,
            protocol_version: PROTOCOL_VERSION,
            active_crawls: self.crawl.active_count(),
            pid: Some(std::process::id()),
            network_id: self.network.id(),
            name: self.network.name.clone(),
            contribution: self.contribution(),
            archives: None,
            parsed: None,
            sql: None,
            neighbours,
        }
    }

    pub fn network_view(&self) -> owc_control::reports::NetworkView {
        let reports = self
            .active_peers()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| {
                Some(owc_control::reports::ContributionReport {
                    peer_id: p.peer_id.to_string(),
                    fleet_id: self.fleets.fleet_id(p.peer_id)?.to_string(),
                    published: p.updated_at,
                    contribution: if p.peer_id == self.peer_id() {
                        self.contribution()
                    } else {
                        Contribution {
                            disk_bytes: Some(p.offered_bytes),
                            ..Default::default()
                        }
                    },
                    usage: owc_control::reports::Usage::default(),
                })
            })
            .collect();
        owc_control::reports::NetworkView {
            connected_peer: self.peer_id().to_string(),
            neighbours: !self.state.lock().unwrap().neighbours.is_empty(),
            catching_up: false,
            reports,
        }
    }

    pub async fn remove_peer(&self, peer_id: EndpointId) -> Result<()> {
        let update = self.fleets.remove(peer_id)?;
        self.prune_removed_peers();
        let _ = self
            .broadcast_gossip(&GossipMsg::Fleet(minicbor::bytes::ByteVec::from(
                update.encode(),
            )))
            .await;
        Ok(())
    }

    pub fn active_peers(&self) -> std::io::Result<Vec<PeerRecord>> {
        let mut peers = self
            .catalog
            .lock()
            .unwrap()
            .active_peers(now_secs(), self.config.peer_ttl_secs)?;
        peers.retain(|p| !self.fleets.removed(p.peer_id));
        Ok(peers)
    }

    pub async fn has_local_pack(&self, pack_id: Hash) -> bool {
        self.blobs
            .tags()
            .get(pack_tag(pack_id))
            .await
            .ok()
            .flatten()
            .is_some()
            && self.blobs.blobs().has(pack_id).await.unwrap_or(false)
    }

    pub async fn local_pack_ids(&self) -> HashSet<Hash> {
        let mut out = HashSet::new();
        let Ok(stream) = self.blobs.tags().list_prefix(b"owc:pack:").await else {
            return out;
        };
        tokio::pin!(stream);
        while let Some(Ok(tag)) = stream.next().await {
            if self.blobs.blobs().has(tag.hash).await.unwrap_or(false) {
                out.insert(tag.hash);
            }
        }
        out
    }

    pub(crate) async fn rpc(&self, peer: EndpointId, req: RpcRequest) -> Result<RpcReply> {
        let ttl = self.config.rpc_timeout;
        let conn = timeout(ttl, self.endpoint.connect(peer, ALPN)).await??;
        let (mut send, mut recv) = conn.open_bi().await?;
        timeout(
            ttl,
            self.fleets
                .authenticate(&conn, &mut send, &mut recv, &self.network.membership_key()),
        )
        .await??;
        timeout(ttl, write_msg(&mut send, &req, MAX_REQ_BYTES)).await??;
        let reply: RpcReply = timeout(ttl, read_msg(&mut recv, MAX_RESP_BYTES)).await??;
        let _ = send.finish();
        Ok(reply)
    }

    async fn handle_stream(
        &self,
        conn: Connection,
        send: &mut iroh::endpoint::SendStream,
        recv: &mut iroh::endpoint::RecvStream,
    ) -> Result<()> {
        let ttl = self.config.rpc_timeout;
        timeout(
            ttl,
            self.fleets
                .authenticate(&conn, send, recv, &self.network.membership_key()),
        )
        .await??;
        self.alpn_rpcs_handled.fetch_add(1, Ordering::Relaxed);
        let reply = match timeout(ttl, read_msg::<RpcRequest>(recv, MAX_REQ_BYTES)).await?? {
            RpcRequest::CatalogSummary { hash, fleet_hash } => {
                self.handle_catalog_summary(*hash, *fleet_hash, send, recv)
                    .await?;
                let _ = send.finish();
                return Ok(());
            }
            RpcRequest::HasBlob { pack_id } => RpcReply::HasBlobReply {
                has: self.confirms_holding_pack(Hash::from_bytes(*pack_id)).await,
            },
            RpcRequest::CrawlLease { crawl_id, max_urls } => {
                match self.crawl.coordinator(&crawl_id) {
                    Some(coord) => coord.lease(conn.remote_id(), max_urls).await,
                    None => RpcReply::CrawlLeaseReply {
                        urls: Vec::new(),
                        pattern: String::new(),
                        done: true,
                    },
                }
            }
            RpcRequest::CrawlComplete { crawl_id, outcomes } => {
                match self.crawl.coordinator(&crawl_id) {
                    Some(coord) => coord.complete(conn.remote_id(), outcomes),
                    None => RpcReply::CrawlCompleteAck { done: true },
                }
            }
            RpcRequest::QueryRunSql { pack_ids, sql } => {
                self.handle_query_run_sql(pack_ids, sql).await
            }
            RpcRequest::QueryScanTable {
                table,
                pack_ids,
                projection,
                filter_sql,
                limit,
            } => {
                self.handle_query_scan_table(table, pack_ids, projection, filter_sql, limit)
                    .await
            }
        };
        write_msg(send, &reply, MAX_RESP_BYTES).await?;
        let _ = send.finish();
        Ok(())
    }

    async fn confirms_holding_pack(&self, pack_id: Hash) -> bool {
        if !self.has_local_pack(pack_id).await {
            return false;
        }
        let Ok(Some(pack)) = self.catalog.lock().unwrap().manifest(pack_id) else {
            return false;
        };
        let Ok(active) = self.active_peers() else {
            return false;
        };
        holders(&active, &pack.site, self.config.replication_k).contains(&self.peer_id())
    }

    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        self.flush_all_packs().await;
        self.save_contacts_and_fleets().await;
        let _ = self.router.shutdown().await;
        let _ = self.blobs.shutdown().await;
    }

    pub(crate) async fn manage_local(
        &self,
        peer: EndpointId,
        operation: owc_control::fleet::Operation,
    ) -> owc_control::fleet::Reply {
        use owc_control::fleet::{Details, Operation, Profile, Reply};
        if peer != self.peer_id() {
            return Reply::Unreachable;
        }
        let profile_path = self.dir.join("profile.json");
        let capacity = Capacity::measure(&self.dir);
        let recommended = capacity.contribution(&Limits::default(), None);
        let local_ids = self.local_pack_ids().await;
        let stored_bytes: u64 = self
            .catalog
            .lock()
            .unwrap()
            .packs_for(None, None, None)
            .unwrap_or_default()
            .iter()
            .filter(|m| local_ids.contains(&m.pack_id))
            .map(|m| m.byte_size)
            .sum();
        match operation {
            Operation::Inspect => {}
            Operation::Rename(profile) => {
                if !profile.valid() {
                    return Reply::Failed("invalid peer name".into());
                }
                if let Err(e) = owc_keys::save_private(
                    &profile_path,
                    &serde_json::to_vec(&profile).unwrap_or_default(),
                ) {
                    return Reply::Failed(e.to_string());
                }
            }
            Operation::Edit {
                cpu_millicores,
                memory_bytes,
                disk_bytes,
            } => {
                let mut limits = match Limits::read(&self.dir) {
                    Ok(l) => l,
                    Err(e) => return Reply::Failed(e),
                };
                if let Err(e) = limits.edit(
                    &recommended,
                    stored_bytes,
                    cpu_millicores,
                    memory_bytes,
                    disk_bytes,
                ) {
                    return Reply::Failed(e);
                }
                let path = self.dir.join("contribution.json");
                let res = if limits == Limits::default() {
                    fs::remove_file(&path).or_else(|e| {
                        (e.kind() == std::io::ErrorKind::NotFound)
                            .then_some(())
                            .ok_or(e)
                    })
                } else {
                    limits.save(&self.dir)
                };
                if let Err(e) = res {
                    return Reply::Failed(e.to_string());
                }
                self.publish_own_peer_record(true).await;
            }
        }
        let (cap, available) = capacity.readings(&self.dir);
        let patterns = self.crawl.active_patterns();
        Reply::Details(Box::new(Details {
            peer_id: self.peer_id().to_string(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            profile: fs::read(&profile_path)
                .ok()
                .and_then(|b| serde_json::from_slice::<Profile>(&b).ok())
                .unwrap_or_default(),
            capacity: cap,
            available,
            limits: Limits::read(&self.dir).ok().map(|l| l.amounts()),
            recommended,
            contribution: self.contribution(),
            active_crawls: patterns.len() as u32,
            patterns,
            logs: None,
            stored_bytes,
        }))
    }

    pub(crate) fn check_sqlite_files(&self) -> Result<(u64, Vec<owc_control::Problem>)> {
        let mut count = 0u64;
        let mut problems = Vec::new();
        for name in ["catalog.sqlite", "fleets.sqlite"] {
            let path = self.dir.join(name);
            if !path.exists() {
                continue;
            }
            count += 1;
            let detail = rusqlite::Connection::open(&path)
                .and_then(|c| c.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)))
                .map_or_else(
                    |e| Some(e.to_string()),
                    |ok| (!ok.eq_ignore_ascii_case("ok")).then_some(ok),
                );
            if let Some(detail) = detail {
                problems.push(owc_control::Problem {
                    what: path.display().to_string(),
                    detail,
                    next: "keep the data folder and make a backup before repairing".into(),
                });
            }
        }
        Ok((count, problems))
    }
}
