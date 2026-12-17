mod contacts;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, SecretKey, Watcher,
    address_lookup::memory::MemoryLookup,
    endpoint::{BindError, Builder, presets},
    protocol::Router,
};
use iroh_gossip::{DeliveryScope, Event, Gossip, TopicId};
use owc_control::{Contribution, PROTOCOL_VERSION, StatusInfo};
use tokio::time::{Instant, interval, sleep_until};

use self::contacts::Contacts;
use crate::contribution::{self, Limits};
use crate::network::Network;
use crate::replication::{
    self, Replication,
    fleet::{Admission, Fleets, GOSSIP_ALPN},
    management,
};

pub(crate) const LIFETIME: Duration = Duration::from_secs(180);

#[derive(Default)]
pub(crate) struct Neighbours {
    direct: BTreeMap<EndpointId, Option<(Instant, Contribution)>>,
    pub(crate) recommended: BTreeMap<EndpointId, Candidate>,
}

#[derive(Clone)]
pub(crate) struct Candidate {
    pub addr: EndpointAddr,
    pub contribution: Contribution,
    pub expires: Instant,
}

impl Neighbours {
    #[cfg(test)]
    pub(crate) fn set_contribution(&mut self, id: EndpointId, contribution: Contribution) {
        self.recommended.remove(&id);
        self.direct.insert(id, Some((Instant::now(), contribution)));
    }

    fn receive(
        &mut self,
        from: EndpointId,
        scope: DeliveryScope,
        bytes: &[u8],
        now: Instant,
    ) -> bool {
        if scope == DeliveryScope::Neighbors
            && let Some(entry) = self.direct.get_mut(&from)
            && let Some(contribution) = contribution::decode(bytes)
        {
            return entry.replace((now, contribution)).is_none();
        }
        false
    }

    fn expire(&mut self, now: Instant) {
        self.recommended.retain(|_, c| c.expires > now);
        for entry in self.direct.values_mut() {
            if entry
                .as_ref()
                .is_some_and(|(when, _)| now.duration_since(*when) >= LIFETIME)
            {
                *entry = None;
            }
        }
    }

    fn current(&mut self, now: Instant) -> BTreeMap<String, Option<Contribution>> {
        self.expire(now);
        self.direct
            .iter()
            .map(|(id, entry)| {
                (
                    id.to_string(),
                    entry.as_ref().map(|(_, contribution)| contribution.clone()),
                )
            })
            .collect()
    }

    pub(crate) fn direct_ids(&self) -> impl Iterator<Item = EndpointId> + Clone + '_ {
        self.direct.keys().copied()
    }

    pub(crate) fn direct(&self, id: &EndpointId) -> bool {
        self.direct.contains_key(id)
    }

    pub(crate) fn contacts(&mut self) -> impl Iterator<Item = EndpointAddr> + '_ {
        self.expire(Instant::now());
        self.direct
            .keys()
            .copied()
            .map(Into::into)
            .chain(self.recommended.values().map(|c| c.addr.clone()))
    }

    pub(crate) fn candidates(&mut self, role: &str) -> impl Iterator<Item = Candidate> {
        self.expire(Instant::now());
        self.direct
            .iter()
            .filter_map(|(&id, entry)| {
                let (seen, contribution) = entry.as_ref()?;
                Some(Candidate {
                    addr: id.into(),
                    contribution: contribution.clone(),
                    expires: *seen + LIFETIME,
                })
            })
            .chain(self.recommended.values().cloned())
            .filter(move |c| c.contribution.roles.iter().any(|s| s == role))
    }

    pub(crate) fn unheard(&self) -> impl Iterator<Item = EndpointId> + '_ {
        self.direct
            .iter()
            .filter_map(|(id, contribution)| contribution.is_none().then_some(*id))
    }

    pub(crate) fn contributions(&mut self) -> BTreeMap<EndpointId, Contribution> {
        self.expire(Instant::now());
        self.direct
            .iter()
            .filter_map(|(id, entry)| Some((*id, entry.as_ref()?.1.clone())))
            .collect()
    }
}

pub(crate) struct Discovery {
    network: Network,
    pub replication: Arc<Replication>,
    pub(crate) indexing: Mutex<tokio::task::JoinSet<()>>,
    router: Router,
    gossip: Gossip,
    contacts: Arc<tokio::sync::Mutex<Contacts>>,
    initial_limits: Result<Limits, String>,
    own: Mutex<Contribution>,
}

fn next_refresh() -> Instant {
    Instant::now() + Duration::from_secs(rand::random_range(55..=65))
}

async fn bind(dir: &Path, builder: impl Fn() -> Builder) -> Result<Endpoint, String> {
    let path = dir.join("iroh-ports.json");
    let saved = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<[u16; 2]>(&bytes).ok());
    let [v4, v6] = saved.unwrap_or_default();
    let mut preferred = [[v4, v6], [0, v6], [v4, 0]].into_iter();
    let endpoint = loop {
        let [v4, v6] = preferred.next().unwrap_or_default();
        let mut builder = builder();
        if v4 != 0 {
            builder = builder
                .bind_addr((Ipv4Addr::UNSPECIFIED, v4))
                .map_err(|e| e.to_string())?;
        }
        if v6 != 0 {
            builder = builder
                .bind_addr((Ipv6Addr::UNSPECIFIED, v6))
                .map_err(|e| e.to_string())?;
        }
        match builder.bind().await {
            Ok(endpoint) if saved.is_some() => {
                if saved != Some([v4, v6]) {
                    eprintln!(
                        "owc: the previous UDP ports were unavailable; offline neighbours may not reconnect"
                    );
                }
                return Ok(endpoint);
            }
            Ok(endpoint) => break endpoint,
            Err(BindError::Sockets { .. }) if v4 != 0 || v6 != 0 => continue,
            Err(error) => return Err(format!("binding peer endpoint: {error}")),
        }
    };
    let mut ports = [0; 2];
    for socket in endpoint.bound_sockets() {
        ports[usize::from(socket.is_ipv6())] = socket.port();
    }
    if let Err(error) = tempfile::NamedTempFile::new_in(dir).and_then(|file| {
        serde_json::to_writer(&file, &ports)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(path)?;
        Ok(())
    }) {
        eprintln!("owc: cannot save UDP ports for offline reconnection: {error}");
    }
    Ok(endpoint)
}

impl Discovery {
    pub async fn start(dir: &Path, network: Network, key: SecretKey) -> Result<Self, String> {
        let fleets = Fleets::open(dir, network.network_id(), &key).map_err(|e| e.to_string())?;
        let direct_only = std::env::var("OWC_DIRECT_ONLY").as_deref() == Ok("1");
        let admission = Admission::default();
        let endpoint = bind(dir, || {
            let builder = if direct_only {
                Endpoint::builder(presets::Minimal)
            } else {
                Endpoint::builder(presets::N0)
            };
            builder.hooks(admission.clone()).secret_key(key.clone())
        })
        .await?;
        Self::run(dir, network, endpoint, fleets, admission)
    }

    #[cfg(test)]
    pub(crate) async fn with_builder(
        dir: &Path,
        network: Network,
        builder: Builder,
    ) -> Result<Self, String> {
        let key = if dir.join("peer.key").exists() {
            owc_keys::load(dir).unwrap()
        } else {
            owc_keys::create(dir, &owc_keys::FleetSecret::generate(network.network_id())).unwrap()
        };
        let fleets = Fleets::open(dir, network.network_id(), &key).unwrap();
        let admission = Admission::default();
        let endpoint = builder
            .secret_key(key)
            .hooks(admission.clone())
            .bind()
            .await
            .unwrap();
        Self::run(dir, network, endpoint, fleets, admission)
    }

    fn run(
        dir: &Path,
        network: Network,
        endpoint: Endpoint,
        fleets: Arc<Fleets>,
        admission: Admission,
    ) -> Result<Self, String> {
        let replication = Arc::new(
            Replication::open(dir, &network, endpoint.clone(), fleets)
                .map_err(|e| e.to_string())?,
        );
        admission.attach(&replication);
        let limits = Limits::read(dir);
        if let Err(error) = &limits {
            eprintln!("owc: {error}; no roles enabled");
        }
        let own = replication.local_contribution(
            &limits.clone().map(|l| l.after_storing(replication.used())),
            contribution::country(&endpoint.addr()),
        );
        let contacts = Contacts::load(dir, &network, endpoint.id());
        let gossip = Gossip::builder().alpn(GOSSIP_ALPN).spawn(endpoint.clone());
        let router = Router::builder(endpoint)
            .accept(GOSSIP_ALPN, gossip.clone())
            .accept(replication::ALPN, replication.clone())
            .accept(
                management::ALPN,
                management::Management(replication.clone()),
            )
            .spawn();
        Ok(Self {
            network,
            replication,
            indexing: Mutex::default(),
            router,
            gossip,
            contacts: Arc::new(tokio::sync::Mutex::new(contacts)),
            initial_limits: limits,
            own: Mutex::new(own),
        })
    }

    pub fn invite(&self) -> String {
        self.network.invite(self.router.endpoint())
    }

    pub fn status(&self, active_crawls: u32) -> StatusInfo {
        let mut fleet_ids = BTreeMap::new();
        let mut removed = Vec::new();
        for (peer, fleet, is_removed) in self.replication.fleets.known_peers() {
            let id = peer.to_string();
            if is_removed {
                removed.push(id.clone());
            }
            fleet_ids.insert(id, fleet.to_string());
        }
        StatusInfo {
            peer_id: self.router.endpoint().id().to_string(),
            fleet_id: self.replication.fleets.own.binding.fleet_id.to_string(),
            fleet_ids,
            removed,
            protocol_version: PROTOCOL_VERSION,
            active_crawls,
            pid: Some(std::process::id()),
            network_id: self.network.id(),
            name: self.network.name.clone(),
            contribution: self.contribution(),
            archives: self.replication.status(Instant::now()),
            parsed: self.replication.parsed_status(Instant::now()),
            sql: Some(self.replication.sql_status()),
            neighbours: self.neighbours().current(Instant::now()),
        }
    }

    pub async fn shutdown(&self) {
        self.replication.live_bytes.close();
        let mut jobs = std::mem::take(&mut *self.indexing.lock().unwrap());
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while jobs.join_next().await.is_some() {}
        })
        .await;
        jobs.shutdown().await;
        let _ = self.router.shutdown().await;
        self.save_contacts(self.replication.dir(), Vec::new()).await;
    }

    fn neighbours(&self) -> std::sync::MutexGuard<'_, Neighbours> {
        self.replication.neighbours.lock().unwrap()
    }

    pub(crate) fn neighbour(&self, skip: &BTreeSet<EndpointId>) -> Option<EndpointId> {
        self.neighbours()
            .direct
            .iter()
            .filter(|(id, _)| !skip.contains(*id))
            .max_by_key(|(_, contribution)| contribution.as_ref().map(|(seen, _)| *seen))
            .map(|(id, _)| *id)
    }

    pub(crate) fn contribution(&self) -> Contribution {
        self.own.lock().unwrap().clone()
    }

    pub(crate) fn country(&self) -> Option<String> {
        self.own.lock().unwrap().ip_country.clone()
    }

    pub async fn replicate(&self) {
        self.replication
            .run(|| {
                let mut contributions = self.neighbours().contributions();
                contributions.insert(self.router.endpoint().id(), self.contribution());
                contributions
            })
            .await;
    }

    async fn refresh_contacts(&self, dir: &Path) {
        let ids: Vec<_> = {
            let mut peers = self.neighbours();
            peers.expire(Instant::now());
            peers
                .direct
                .iter()
                .filter_map(|(&id, contribution)| contribution.as_ref().map(|_| id))
                .collect()
        };
        let active = Contacts::active(self.router.endpoint(), ids).await;
        self.save_contacts(dir, active).await;
    }

    async fn save_contacts(&self, dir: &Path, active: Vec<EndpointAddr>) {
        let fleets = self.replication.fleets.clone();
        let mut contacts = self.contacts.clone().lock_owned().await;
        let dir = dir.to_owned();
        if let Err(error) =
            tokio::task::spawn_blocking(move || contacts.remember(&dir, active, &fleets))
                .await
                .map_err(std::io::Error::other)
                .and_then(|result| result)
        {
            eprintln!("owc: cannot save neighbour contacts: {error}");
        }
    }

    pub async fn exchange(&self, dir: &Path) -> anyhow::Result<()> {
        let fleets = &self.replication.fleets;
        let topic = TopicId::from_bytes(self.network.topic);
        let board_topic =
            TopicId::from_bytes(*blake3::keyed_hash(&self.network.topic, b"board").as_bytes());
        let endpoint = self.router.endpoint();
        let lookup = MemoryLookup::new();
        endpoint.address_lookup()?.add(lookup.clone());
        self.save_contacts(dir, Vec::new()).await;
        let mut bootstrap = Vec::new();
        let mut subscribe = async || {
            self.contacts
                .lock()
                .await
                .seed(&self.network, &lookup, &mut bootstrap, fleets);
            self.gossip.subscribe(topic, bootstrap.clone()).await
        };
        let (mut posts, mut board) = self.gossip.subscribe(board_topic, vec![]).await?.split();
        let mut events = subscribe().await?;
        anyhow::ensure!(posts.max_content_size() >= replication::reports::MAX_REPORT);
        let mut deliveries = tokio::task::JoinSet::new();
        let mut sharing = BTreeMap::<_, tokio::task::AbortHandle>::new();
        let countries = endpoint.watch_addr().stream().then(|addr| async move {
            tokio::task::spawn_blocking(move || contribution::country(&addr))
                .await
                .unwrap_or(None)
        });
        tokio::pin!(countries);
        let mut config = interval(Duration::from_secs(2));
        let mut limits = self.initial_limits.clone();
        let mut country = self.country();
        let mut refresh = next_refresh();
        loop {
            let mut revised = false;
            tokio::select! {
                Some(result) = deliveries.join_next() => {
                    if let Err(error) = result && error.is_panic()
                        && let Some((&id, task)) = sharing.iter_mut().find(|(_, task)| task.id() == error.id())
                    {
                        eprintln!("owc: fleet updates to {id} stopped unexpectedly; retrying");
                        let replication = self.replication.clone();
                        *task = deliveries.spawn(async move {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            replication.share_fleets(id).await;
                        });
                    }
                    continue;
                }
                _ = self.replication.peer_report_posted.notified(), if board.is_joined() => {
                    if let Some(report) = self.replication.own_peer_report() {
                        posts.broadcast(report.into()).await?;
                    }
                    continue;
                }
                event = board.next() => {
                    let Some(event) = event else { return Ok(()) };
                    match event? {
                        Event::Received(msg) if matches!(msg.scope, DeliveryScope::Swarm(_))
                            && board.neighbors().any(|id| id == msg.delivered_from) => {
                            let _ = self.replication.receive_peer_report(msg.delivered_from, &msg.content);
                        }
                        Event::Lagged => {
                            (posts, board) = self.gossip.subscribe(board_topic, events.neighbors().collect()).await?.split();
                        }
                        _ => {}
                    }
                    continue;
                }
                event = events.next() => {
                    let Some(event) = event else { return Ok(()) };
                    match event? {
                        Event::NeighborUp(id) => {
                            if fleets.removed(id) || fleets.fleet_id(id).is_none() {
                                continue;
                            }
                            if !board.is_joined() {
                                posts.join_peers(vec![id]).await?;
                            }
                            let mut peers = self.neighbours();
                            peers.recommended.remove(&id);
                            peers.direct.entry(id).or_default();
                            self.replication.compare_board_now.notify_one();
                            sharing.entry(id).or_insert_with(|| {
                                deliveries.spawn(self.replication.clone().share_fleets(id))
                            });
                        }
                        Event::NeighborDown(id) => {
                            if let Some(task) = sharing.remove(&id) {
                                task.abort();
                            }
                            self.neighbours().direct.remove(&id);
                            self.replication.board_changed.notify_one();
                            self.replication.changed.notify_one();
                            self.refresh_contacts(dir).await;
                            continue;
                        }
                        Event::Received(msg) => {
                            let id = msg.delivered_from;
                            if fleets.removed(id) || msg.scope != DeliveryScope::Neighbors {
                                continue;
                            }
                            let first = self.neighbours().receive(id, msg.scope, &msg.content, Instant::now());
                            self.replication.changed.notify_one();
                            if first {
                                self.refresh_contacts(dir).await;
                            }
                            continue;
                        }
                        Event::Lagged => {
                            deliveries.abort_all();
                            sharing.clear();
                            self.neighbours().direct.clear();
                            self.replication.changed.notify_one();
                            events = subscribe().await?;
                            continue;
                        }
                        _ => continue,
                    }
                }
                _ = fleets.changed.notified() => {
                    {
                        let mut peers = self.neighbours();
                        peers.direct.retain(|id, _| !fleets.removed(*id));
                        peers.recommended.retain(|id, _| !fleets.removed(*id));
                        sharing.retain(|id, task| {
                            if peers.direct(id) {
                                return true;
                            }
                            task.abort();
                            false
                        });
                    }
                    self.replication.changed.notify_one();
                    self.refresh_contacts(dir).await;
                    continue;
                }
                _ = self.replication.limits_changed.notified() => {
                    let updated = Limits::read(dir);
                    revised = updated != limits;
                    limits = updated;
                }
                _ = config.tick() => {
                    self.replication.refresh_holders();
                    let updated = Limits::read(dir);
                    if updated == limits { continue; }
                    if let Err(error) = &updated { eprintln!("owc: {error}; no roles enabled"); }
                    revised = true;
                    limits = updated;
                }
                Some(updated) = countries.next() => {
                    if country == updated { continue; }
                    revised = true;
                    country = updated;
                }
                _ = sleep_until(refresh) => {
                    refresh = next_refresh();
                    self.refresh_contacts(dir).await;
                }
            }
            let mut own = self.replication.local_contribution(
                &limits
                    .clone()
                    .map(|l| l.after_storing(self.replication.used())),
                country.clone(),
            );
            if limits.is_ok() {
                own.outbound_bytes_per_second = self.replication.resources().0;
            }
            self.replication.changed.notify_one();
            *self.own.lock().unwrap() = own.clone();
            if revised {
                self.replication.revise_report();
            }
            if events.is_joined() {
                events
                    .broadcast_neighbors(contribution::encode(&own).into())
                    .await?;
            }
        }
    }
}

#[cfg(test)]
mod tests;
