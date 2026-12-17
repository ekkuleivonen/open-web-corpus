use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Result, ensure};
use bytes::Bytes;
use futures::StreamExt;
use iroh::{EndpointAddr, EndpointId, Signature, TransportAddr};
use iroh_blobs::api::blobs::BlobStatus;
use iroh_blobs::api::remote::GetProgressItem;
use iroh_blobs::{Hash, HashAndFormat};
use iroh_gossip::{Event, TopicId};
use minicbor::bytes::{ByteArray, ByteVec};
use owc_pack::{
    DEFAULT_MAX_AGE_SECS, DEFAULT_MAX_BYTES, MAX_PACK_BLOB_BYTES, PackManifest, PeerRecord,
    holders, pack_tag,
};
use tokio::time::{MissedTickBehavior, timeout};

use super::contacts::Contacts;
use super::protocol::{
    ALPN, CatalogDelta, CatalogExchange, GossipMsg, MAX_REQ_BYTES, MAX_RESP_BYTES, RpcReply,
    RpcRequest, crawl_open_signing_bytes, read_msg, write_msg,
};
use super::{Mesh, now_secs};
use crate::contribution::{Capacity, Limits};
use crate::fleet::FleetUpdate;

const PEER_RECORD_VERSION: u32 = 1;
const MAX_ADDR_HINTS: usize = 4;

#[derive(Clone, Debug)]
pub struct MeshConfig {
    pub pack_seal_interval: Duration,
    pub pack_max_bytes: u64,
    pub pack_max_age_secs: u64,
    pub pull_gc_interval: Duration,
    pub reconcile_interval: Duration,
    pub peer_record_refresh_secs: u64,
    pub peer_ttl_secs: u64,
    pub gc_grace_secs: u64,
    pub replication_k: usize,
    pub lease_ttl_ms: u64,
    pub lease_wait: Duration,
    pub host_pace_ms: u64,
    pub blob_gc_interval: Duration,
    pub rpc_timeout: Duration,
}

impl Default for MeshConfig {
    fn default() -> Self {
        Self {
            pack_seal_interval: Duration::from_secs(DEFAULT_MAX_AGE_SECS),
            pack_max_bytes: DEFAULT_MAX_BYTES,
            pack_max_age_secs: DEFAULT_MAX_AGE_SECS,
            pull_gc_interval: Duration::from_secs(60),
            reconcile_interval: Duration::from_secs(300),
            peer_record_refresh_secs: 3600,
            peer_ttl_secs: 3 * 86_400,
            gc_grace_secs: 300,
            replication_k: 3,
            lease_ttl_ms: 60_000,
            lease_wait: Duration::from_millis(2_000),
            host_pace_ms: 200,
            blob_gc_interval: Duration::from_secs(300),
            rpc_timeout: Duration::from_secs(10),
        }
    }
}

struct SyncingPeerGuard(Arc<Mesh>, EndpointId);

impl Drop for SyncingPeerGuard {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().syncing_peers.remove(&self.1);
    }
}

fn encode_addrs(addr: &EndpointAddr) -> Vec<String> {
    addr.addrs
        .iter()
        .filter_map(|t| match t {
            TransportAddr::Ip(ip) => Some(format!("ip:{ip}")),
            TransportAddr::Relay(url) => Some(format!("relay:{url}")),
            _ => None,
        })
        .take(MAX_ADDR_HINTS)
        .collect()
}

fn decode_addrs(peer: EndpointId, raw: &[String]) -> Option<EndpointAddr> {
    let addrs: Vec<TransportAddr> = raw
        .iter()
        .take(MAX_ADDR_HINTS)
        .filter_map(|item| {
            if let Some(ip) = item.strip_prefix("ip:") {
                Some(TransportAddr::Ip(ip.parse().ok()?))
            } else if let Some(relay) = item.strip_prefix("relay:")
                && relay.len() <= 512
            {
                Some(TransportAddr::Relay(relay.parse().ok()?))
            } else {
                None
            }
        })
        .collect();
    (!addrs.is_empty()).then(|| EndpointAddr::from_parts(peer, addrs))
}

impl Mesh {
    pub async fn run(self: Arc<Self>) -> Result<()> {
        let topic = TopicId::from_bytes(self.network.topic);
        let mut bootstrap = Vec::new();
        let mut subscribe = async || {
            self.contacts.lock().await.seed(
                &self.network,
                &self.lookup,
                &mut bootstrap,
                &self.fleets,
            );
            self.gossip.subscribe(topic, bootstrap.clone()).await
        };
        let (sender, mut receiver) = subscribe().await?.split();
        *self.gossip_tx.lock().unwrap() = Some(sender);
        self.publish_own_peer_record(true).await;

        let mut seal_timer = tokio::time::interval(self.config.pack_seal_interval);
        seal_timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        seal_timer.tick().await;

        let mut pull_gc_timer = tokio::time::interval(self.config.pull_gc_interval);
        pull_gc_timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        pull_gc_timer.tick().await;

        let mut reconcile_timer = tokio::time::interval(self.config.reconcile_interval);
        reconcile_timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        reconcile_timer.tick().await;

        let mut shutdown = self.shutdown_tx.subscribe();
        loop {
            tokio::select! {
                _ = shutdown.changed() => if *shutdown.borrow() { break; },
                event = receiver.next() => {
                    let Some(event) = event else { break };
                    match event {
                        Ok(Event::NeighborUp(peer)) if self.fleets.has_authenticated(peer) => {
                            self.state.lock().unwrap().neighbours.insert(peer);
                            if self.peer_id() < peer {
                                self.spawn_sync_with_peer(peer);
                            }
                            self.publish_own_peer_record(false).await;
                        }
                        Ok(Event::NeighborDown(peer)) => {
                            self.state.lock().unwrap().neighbours.remove(&peer);
                            self.save_contacts_and_fleets().await;
                        }
                        Ok(Event::Received(msg)) if !self.fleets.removed(msg.delivered_from) => {
                            self.handle_gossip(msg.delivered_from, &msg.content).await;
                        }
                        Ok(Event::Lagged) => {
                            self.state.lock().unwrap().neighbours.clear();
                            if let Ok(sub) = subscribe().await {
                                let (tx, rx) = sub.split();
                                *self.gossip_tx.lock().unwrap() = Some(tx);
                                receiver = rx;
                            }
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                _ = self.sync_notify.notified() => self.trigger_pull_and_gc(),
                _ = self.fleets.changed.notified() => {
                    self.state.lock().unwrap().neighbours.retain(|id| !self.fleets.removed(*id));
                    self.prune_removed_peers();
                    self.save_contacts_and_fleets().await;
                    self.trigger_pull_and_gc();
                }
                _ = seal_timer.tick() => self.flush_due_packs().await,
                _ = pull_gc_timer.tick() => {
                    self.trigger_pull_and_gc();
                    self.save_contacts_and_fleets().await;
                }
                _ = reconcile_timer.tick() => {
                    self.publish_own_peer_record(false).await;
                    let peers: Vec<_> = self.state.lock().unwrap().neighbours.iter().copied().collect();
                    for peer in peers {
                        self.spawn_sync_with_peer(peer);
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn prune_removed_peers(&self) {
        let cat = self.catalog.lock().unwrap();
        for (peer, _, is_removed) in self.fleets.known_peers() {
            if is_removed {
                let _ = cat.delete_peer(peer);
            }
        }
    }

    pub(crate) fn spawn_sync_with_peer(self: &Arc<Self>, peer: EndpointId) {
        if peer == self.peer_id() || self.fleets.removed(peer) {
            return;
        }
        let Ok(permit) = Arc::clone(&self.sync_slots).try_acquire_owned() else {
            return;
        };
        if !self.state.lock().unwrap().syncing_peers.insert(peer) {
            return;
        }
        let mesh = Arc::clone(self);
        tokio::spawn(async move {
            let _permit = permit;
            let _guard = SyncingPeerGuard(Arc::clone(&mesh), peer);
            let _ = mesh.sync_with_peer(peer).await;
        });
    }

    pub(crate) async fn broadcast_gossip(&self, msg: &GossipMsg) -> Result<()> {
        let bytes = msg.encode()?;
        let sender = self.gossip_tx.lock().unwrap().clone();
        if let Some(tx) = sender {
            tx.broadcast(Bytes::from(bytes)).await?;
        }
        Ok(())
    }

    pub(crate) async fn publish_own_peer_record(&self, force: bool) {
        let now = now_secs();
        let due = force
            || now.saturating_sub(self.state.lock().unwrap().last_peer_refresh)
                >= self.config.peer_record_refresh_secs;
        if !due {
            return;
        }
        let offered = Limits::read(&self.dir)
            .ok()
            .and_then(|l| {
                Capacity::measure(&self.dir)
                    .contribution(&l, None)
                    .disk_bytes
            })
            .unwrap_or(0);
        let prev_seq = self
            .catalog
            .lock()
            .unwrap()
            .all_peers()
            .ok()
            .and_then(|ps| {
                ps.into_iter()
                    .find(|p| p.peer_id == self.peer_id())
                    .map(|p| p.seq)
            });
        let record = PeerRecord::sign(
            &self.key,
            self.network.network_id(),
            PeerRecord::next_seq(prev_seq, now),
            offered,
            PEER_RECORD_VERSION,
            now,
        );
        let _ = self.catalog.lock().unwrap().upsert_peer(&record);
        let addrs = encode_addrs(&self.endpoint.addr());
        {
            let mut state = self.state.lock().unwrap();
            state.last_peer_refresh = now;
            state.peer_addrs.insert(self.peer_id(), addrs.clone());
        }
        let encoded = ByteVec::from(record.encode());
        let msg = GossipMsg::Peer {
            record: encoded.clone(),
            addrs,
        };
        let msg = if msg.encode().is_ok() {
            msg
        } else {
            GossipMsg::Peer {
                record: encoded,
                addrs: Vec::new(),
            }
        };
        let _ = self.broadcast_gossip(&msg).await;
    }

    pub(crate) async fn publish_sealed_pack(&self, manifest: PackManifest) {
        if self
            .catalog
            .lock()
            .unwrap()
            .insert_pack(&manifest)
            .unwrap_or(false)
        {
            let _ = self
                .broadcast_gossip(&GossipMsg::Pack(ByteVec::from(manifest.encode())))
                .await;
            self.sync_notify.notify_one();
        }
    }

    pub(crate) async fn flush_due_packs(&self) {
        let manifests = self
            .pack_writer
            .lock()
            .await
            .flush_due(now_secs())
            .await
            .unwrap_or_default();
        for m in manifests {
            self.publish_sealed_pack(m).await;
        }
    }

    pub(crate) async fn flush_all_packs(&self) {
        let manifests = self
            .pack_writer
            .lock()
            .await
            .flush_all(now_secs())
            .await
            .unwrap_or_default();
        for m in manifests {
            self.publish_sealed_pack(m).await;
        }
    }

    pub(crate) async fn flush_pack_sites(&self, sites: Vec<String>) {
        if sites.is_empty() {
            return;
        }
        let manifests = self
            .pack_writer
            .lock()
            .await
            .flush_sites(sites, now_secs())
            .await
            .unwrap_or_default();
        for m in manifests {
            self.publish_sealed_pack(m).await;
        }
    }

    pub(crate) async fn handle_gossip(self: &Arc<Self>, from: EndpointId, raw: &[u8]) {
        self.gossip_msgs_received.fetch_add(1, Ordering::Relaxed);
        let Ok(msg) = GossipMsg::decode(raw) else {
            return;
        };
        let net_id = self.network.network_id();
        match msg {
            GossipMsg::Pack(bytes) => {
                let Ok(m) = PackManifest::decode(&bytes) else {
                    return;
                };
                if m.verify(net_id).is_err() {
                    return;
                }
                if self.fleets.fleet_id(m.author).is_none() {
                    self.spawn_sync_with_peer(from);
                    return;
                }
                if self
                    .catalog
                    .lock()
                    .unwrap()
                    .insert_pack(&m)
                    .unwrap_or(false)
                {
                    self.sync_notify.notify_one();
                }
            }
            GossipMsg::Peer { record, addrs } => {
                let Ok(rec) = PeerRecord::decode(&record) else {
                    return;
                };
                if rec.verify(net_id).is_err() || self.fleets.removed(rec.peer_id) {
                    return;
                }
                if self.fleets.fleet_id(rec.peer_id).is_none() {
                    self.spawn_sync_with_peer(from);
                    return;
                }
                self.remember_peer_addrs(rec.peer_id, addrs);
                if self
                    .catalog
                    .lock()
                    .unwrap()
                    .upsert_peer(&rec)
                    .unwrap_or(false)
                {
                    self.sync_notify.notify_one();
                }
            }
            GossipMsg::CrawlOpen {
                crawl_id,
                coordinator,
                signature,
            } => {
                if let Ok(coord) = EndpointId::from_bytes(&coordinator)
                    && self.fleets.is_admitted(coord)
                    && coord
                        .verify(
                            &crawl_open_signing_bytes(net_id, &crawl_id, coord),
                            &Signature::from_bytes(&signature),
                        )
                        .is_ok()
                {
                    self.spawn_remote_crawl_worker(crawl_id, coord);
                }
            }
            GossipMsg::Fleet(bytes) => {
                if let Ok(update) = FleetUpdate::decode(&bytes)
                    && self.fleets.learn(&[update], false).unwrap_or(false)
                {
                    self.prune_removed_peers();
                }
            }
        }
    }

    fn remember_peer_addrs(&self, peer: EndpointId, addrs: Vec<String>) {
        if peer != self.peer_id()
            && !self.fleets.removed(peer)
            && let Some(addr) = decode_addrs(peer, &addrs)
        {
            self.lookup.add_endpoint_info(addr);
            self.state.lock().unwrap().peer_addrs.insert(peer, addrs);
        }
    }

    fn build_delta(
        &self,
        pack_ids: &[Hash],
        peer_ids: &HashSet<EndpointId>,
        fleet_updates: Vec<FleetUpdate>,
    ) -> Result<CatalogDelta> {
        let cat = self.catalog.lock().unwrap();
        let manifests = cat
            .manifests_for(pack_ids)?
            .into_iter()
            .map(|m| ByteVec::from(m.encode()))
            .collect();
        let peers = cat
            .all_peers()?
            .into_iter()
            .filter(|p| peer_ids.contains(&p.peer_id))
            .map(|p| ByteVec::from(p.encode()))
            .collect();
        let peer_addrs = self
            .state
            .lock()
            .unwrap()
            .peer_addrs
            .iter()
            .map(|(&id, a)| (ByteArray::from(*id.as_bytes()), a.clone()))
            .collect();
        Ok(CatalogDelta {
            manifests,
            peers,
            peer_addrs,
            fleet_updates: fleet_updates
                .into_iter()
                .map(|u| ByteVec::from(u.encode()))
                .collect(),
        })
    }

    fn apply_delta(&self, delta: CatalogDelta) {
        let fleets: Vec<FleetUpdate> = delta
            .fleet_updates
            .into_iter()
            .filter_map(|b| FleetUpdate::decode(&b).ok())
            .collect();
        for chunk in fleets.chunks(256) {
            let _ = self.fleets.learn(chunk, false);
        }
        self.prune_removed_peers();
        for (raw_id, addrs) in delta.peer_addrs {
            if let Ok(peer) = EndpointId::from_bytes(&raw_id) {
                self.remember_peer_addrs(peer, addrs);
            }
        }
        let net_id = self.network.network_id();
        let mut changed = false;
        let cat = self.catalog.lock().unwrap();
        for raw in delta.peers {
            if let Ok(rec) = PeerRecord::decode(&raw)
                && rec.verify(net_id).is_ok()
                && self.fleets.is_admitted(rec.peer_id)
                && cat.upsert_peer(&rec).unwrap_or(false)
            {
                changed = true;
            }
        }
        for raw in delta.manifests {
            if let Ok(m) = PackManifest::decode(&raw)
                && m.verify(net_id).is_ok()
                && self.fleets.fleet_id(m.author).is_some()
                && cat.insert_pack(&m).unwrap_or(false)
            {
                changed = true;
            }
        }
        if changed {
            self.sync_notify.notify_one();
        }
    }

    pub(crate) async fn sync_with_peer(&self, peer: EndpointId) -> Result<()> {
        self.authenticate_and_sync(EndpointAddr::from(peer)).await
    }

    pub(crate) async fn authenticate_and_sync(&self, addr: EndpointAddr) -> Result<()> {
        let ttl = self.config.rpc_timeout;
        let conn = timeout(ttl, self.endpoint.connect(addr, ALPN)).await??;
        let (mut send, mut recv) = conn.open_bi().await?;
        timeout(
            ttl,
            self.fleets
                .authenticate(&conn, &mut send, &mut recv, &self.network.membership_key()),
        )
        .await??;
        let req = RpcRequest::CatalogSummary {
            hash: ByteArray::from(self.catalog.lock().unwrap().summary_hash()?),
            fleet_hash: ByteArray::from(self.fleets.summary_hash()),
        };
        timeout(ttl, write_msg(&mut send, &req, MAX_REQ_BYTES)).await??;
        if let RpcReply::CatalogNeedDiff {
            pack_ids,
            peer_seqs,
            fleet_peers,
        } = timeout(ttl, read_msg(&mut recv, MAX_RESP_BYTES)).await??
        {
            let remote_packs: Vec<Hash> =
                pack_ids.into_iter().map(|b| Hash::from_bytes(*b)).collect();
            let remote_seqs: HashMap<EndpointId, u64> = peer_seqs
                .into_iter()
                .filter_map(|(raw, seq)| Some((EndpointId::from_bytes(&raw).ok()?, seq)))
                .collect();
            let remote_fleets: Vec<([u8; 32], bool)> =
                fleet_peers.into_iter().map(|(raw, r)| (*raw, r)).collect();
            let (want_fleets, send_fleets) = self.fleets.missing_from(&remote_fleets);
            let (want_packs, send_packs, want_peers, send_peer_ids) = {
                let cat = self.catalog.lock().unwrap();
                let (wp, sp) = cat.diff_ids(&remote_packs)?;
                let local_peers: HashMap<EndpointId, u64> = cat
                    .all_peers()?
                    .into_iter()
                    .map(|p| (p.peer_id, p.seq))
                    .collect();
                let send_peer_ids: HashSet<EndpointId> = local_peers
                    .iter()
                    .filter(|(id, seq)| remote_seqs.get(*id).is_none_or(|r| **seq > *r))
                    .map(|(&id, _)| id)
                    .collect();
                let want_peers: Vec<ByteArray<32>> = remote_seqs
                    .iter()
                    .filter(|(id, r)| local_peers.get(*id).is_none_or(|l| **r > *l))
                    .map(|(id, _)| ByteArray::from(*id.as_bytes()))
                    .collect();
                (wp, sp, want_peers, send_peer_ids)
            };
            let exchange = CatalogExchange {
                delta: self.build_delta(&send_packs, &send_peer_ids, send_fleets)?,
                want_packs: want_packs
                    .into_iter()
                    .map(|h| ByteArray::from(*h.as_bytes()))
                    .collect(),
                want_peers,
                want_fleets: want_fleets.into_iter().map(ByteArray::from).collect(),
            };
            timeout(ttl, write_msg(&mut send, &exchange, MAX_REQ_BYTES)).await??;
            if let RpcReply::CatalogDelta(delta) =
                timeout(ttl, read_msg(&mut recv, MAX_RESP_BYTES)).await??
            {
                self.apply_delta(delta);
            }
        }
        let _ = send.finish();
        Ok(())
    }

    pub(crate) async fn handle_catalog_summary(
        &self,
        remote_hash: [u8; 32],
        remote_fleet_hash: [u8; 32],
        send: &mut iroh::endpoint::SendStream,
        recv: &mut iroh::endpoint::RecvStream,
    ) -> Result<()> {
        let local_hash = self.catalog.lock().unwrap().summary_hash()?;
        if remote_hash == local_hash && remote_fleet_hash == self.fleets.summary_hash() {
            return write_msg(send, &RpcReply::CatalogMatch, MAX_RESP_BYTES).await;
        }
        let need_diff = {
            let cat = self.catalog.lock().unwrap();
            RpcReply::CatalogNeedDiff {
                pack_ids: cat
                    .all_pack_ids()?
                    .into_iter()
                    .map(|h| ByteArray::from(*h.as_bytes()))
                    .collect(),
                peer_seqs: cat
                    .all_peers()?
                    .into_iter()
                    .map(|p| (ByteArray::from(*p.peer_id.as_bytes()), p.seq))
                    .collect(),
                fleet_peers: self
                    .fleets
                    .summary_entries()
                    .into_iter()
                    .map(|(id, rem)| (ByteArray::from(id), rem))
                    .collect(),
            }
        };
        write_msg(send, &need_diff, MAX_RESP_BYTES).await?;
        let ex: CatalogExchange = read_msg(recv, MAX_REQ_BYTES).await?;
        self.apply_delta(ex.delta);
        let want_packs: Vec<Hash> = ex
            .want_packs
            .into_iter()
            .map(|b| Hash::from_bytes(*b))
            .collect();
        let want_peers: HashSet<EndpointId> = ex
            .want_peers
            .into_iter()
            .filter_map(|b| EndpointId::from_bytes(&b).ok())
            .collect();
        let want_fleets: Vec<[u8; 32]> = ex.want_fleets.into_iter().map(|b| *b).collect();
        let delta = self.build_delta(
            &want_packs,
            &want_peers,
            self.fleets.updates_for(&want_fleets),
        )?;
        write_msg(send, &RpcReply::CatalogDelta(delta), MAX_RESP_BYTES).await
    }

    pub(crate) fn trigger_pull_and_gc(self: &Arc<Self>) {
        self.sync_dirty.store(true, Ordering::Release);
        if self.sync_running.swap(true, Ordering::AcqRel) {
            return;
        }
        let mesh = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                mesh.sync_dirty.store(false, Ordering::Release);
                mesh.run_pull_and_gc_once().await;
                if !mesh.sync_dirty.load(Ordering::Acquire) {
                    mesh.sync_running.store(false, Ordering::Release);
                    if !mesh.sync_dirty.load(Ordering::Acquire)
                        || mesh.sync_running.swap(true, Ordering::AcqRel)
                    {
                        break;
                    }
                }
            }
        });
    }

    async fn ensure_own_peer_fresh(&self) {
        let now = now_secs();
        let max_age = self
            .config
            .peer_record_refresh_secs
            .min(self.config.peer_ttl_secs / 2)
            .max(1);
        let stale = {
            let cat = self.catalog.lock().unwrap();
            cat.all_peers()
                .ok()
                .and_then(|ps| ps.into_iter().find(|p| p.peer_id == self.peer_id()))
                .is_none_or(|p| {
                    now.saturating_sub(p.updated_at) >= max_age
                        || p.updated_at < now.saturating_sub(self.config.peer_ttl_secs)
                })
        };
        if stale {
            self.publish_own_peer_record(true).await;
        }
    }

    pub async fn run_pull_and_gc_once(&self) {
        self.ensure_own_peer_fresh().await;
        let Ok(active) = self.active_peers() else {
            return;
        };
        let Ok(all_packs) = self.catalog.lock().unwrap().packs_for(None, None, None) else {
            return;
        };
        let local = self.peer_id();
        let net_id = self.network.network_id();
        let mut by_id = BTreeMap::new();
        for pack in all_packs {
            let site_holders = holders(&active, &pack.site, self.config.replication_k);
            if site_holders.contains(&local)
                && !self.state.lock().unwrap().bad_packs.contains(&pack.pack_id)
            {
                if pack.byte_size == 0 || pack.byte_size > MAX_PACK_BLOB_BYTES {
                    self.state.lock().unwrap().bad_packs.insert(pack.pack_id);
                    by_id.insert(pack.pack_id, pack);
                    continue;
                }
                if !self.has_local_pack(pack.pack_id).await {
                    let mut sources = Vec::new();
                    if pack.author != local && !self.fleets.removed(pack.author) {
                        sources.push(pack.author);
                    }
                    for &h in &site_holders {
                        if h != local && !sources.contains(&h) {
                            sources.push(h);
                        }
                    }
                    let _ = self.download_pack(&pack, &sources).await;
                }
                if self.has_local_pack(pack.pack_id).await
                    && !self.pack_index.has_index(pack.pack_id)
                    && let Err(err) = self
                        .pack_index
                        .ensure_indexed(&pack, net_id, &self.blobs, &self.parse_program)
                        .await
                    && err.kind() == std::io::ErrorKind::InvalidData
                {
                    self.state.lock().unwrap().bad_packs.insert(pack.pack_id);
                    let _ = self.pack_index.delete_pack(pack.pack_id, &self.blobs).await;
                }
            }
            by_id.insert(pack.pack_id, pack);
        }

        if !active.iter().any(|p| p.peer_id == local) {
            return;
        }
        let now = now_secs();
        for pack_id in self.local_pack_ids().await {
            let Some(pack) = by_id.get(&pack_id) else {
                continue;
            };
            let site_holders = holders(&active, &pack.site, self.config.replication_k);
            if site_holders.contains(&local)
                || site_holders.is_empty()
                || site_holders.len() < self.config.replication_k
                || now < pack.created_at.saturating_add(self.config.gc_grace_secs)
            {
                continue;
            }
            let mut all_confirmed = true;
            for &holder in &site_holders {
                let req = RpcRequest::HasBlob {
                    pack_id: ByteArray::from(*pack_id.as_bytes()),
                };
                if !matches!(
                    self.rpc(holder, req).await,
                    Ok(RpcReply::HasBlobReply { has: true })
                ) {
                    all_confirmed = false;
                    break;
                }
            }
            if all_confirmed {
                let _ = self.pack_index.delete_pack(pack_id, &self.blobs).await;
            }
        }
    }

    async fn download_pack(&self, manifest: &PackManifest, sources: &[EndpointId]) -> Result<()> {
        let pack_id = manifest.pack_id;
        ensure!(
            manifest.byte_size > 0 && manifest.byte_size <= MAX_PACK_BLOB_BYTES,
            "pack {} size out of bounds",
            pack_id.to_hex()
        );
        let _temp = self
            .blobs
            .tags()
            .temp_tag(HashAndFormat::raw(pack_id))
            .await?;
        for &source in sources {
            let conn = match timeout(
                self.config.rpc_timeout,
                self.endpoint.connect(source, iroh_blobs::ALPN),
            )
            .await
            {
                Ok(Ok(conn)) => conn,
                _ => {
                    if self.sync_with_peer(source).await.is_err() {
                        continue;
                    }
                    let Ok(Ok(conn)) = timeout(
                        self.config.rpc_timeout,
                        self.endpoint.connect(source, iroh_blobs::ALPN),
                    )
                    .await
                    else {
                        continue;
                    };
                    conn
                }
            };
            let stream = self
                .blobs
                .remote()
                .fetch(conn, HashAndFormat::raw(pack_id))
                .stream();
            tokio::pin!(stream);
            let mut finished = false;
            while let Some(item) = stream.next().await {
                match item {
                    GetProgressItem::Progress(bytes) if bytes > manifest.byte_size => break,
                    GetProgressItem::Progress(_) => {}
                    GetProgressItem::Done(_) => {
                        finished = true;
                        break;
                    }
                    GetProgressItem::Error(_) => break,
                }
            }
            if finished
                && matches!(
                    self.blobs.blobs().status(pack_id).await,
                    Ok(BlobStatus::Complete { size })
                        if size == manifest.byte_size && size <= MAX_PACK_BLOB_BYTES
                )
            {
                self.blobs
                    .tags()
                    .set(pack_tag(pack_id), HashAndFormat::raw(pack_id))
                    .await?;
                return Ok(());
            }
        }
        ensure!(
            self.has_local_pack(pack_id).await,
            "could not download pack {}",
            pack_id.to_hex()
        );
        Ok(())
    }

    pub(crate) async fn save_contacts_and_fleets(&self) {
        let ids: Vec<_> = self
            .state
            .lock()
            .unwrap()
            .neighbours
            .iter()
            .copied()
            .collect();
        let active = Contacts::active(&self.endpoint, ids).await;
        let _ = self
            .contacts
            .lock()
            .await
            .remember(&self.dir, active, &self.fleets);
        let _ = self.fleets.flush();
    }
}
