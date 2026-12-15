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
use iroh_gossip::{DeliveryScope, Event, Gossip, GossipSender, Message, TopicId};
use owc_control::{Offer, PROTOCOL_VERSION, StatusInfo};
use tokio::time::{Instant, interval, sleep_until};

use crate::network::Network;
use crate::offer::{self, Limits};
use crate::replication::{
    self, Replication,
    fleet::{Admission, Entry, Fleets, Proof},
};

#[derive(serde::Serialize, serde::Deserialize)]
enum Announcement {
    Offer(Box<Proof>, Vec<u8>),
    Fleet(Vec<Entry>),
}

impl Announcement {
    fn encode(&self) -> bytes::Bytes {
        serde_json::to_vec(self).unwrap().into()
    }

    async fn share(sender: &GossipSender, entries: &[Entry]) -> Result<(), iroh_gossip::Error> {
        for batch in entries.chunks(3) {
            sender
                .broadcast_neighbors(Self::Fleet(batch.to_vec()).encode())
                .await?;
        }
        Ok(())
    }
}

pub(crate) const LIFETIME: Duration = Duration::from_secs(180);

#[derive(Default)]
pub(crate) struct Neighbours {
    direct: BTreeMap<EndpointId, Option<(Instant, Offer)>>,
    pub(crate) recommended: BTreeMap<EndpointId, Candidate>,
}

#[derive(Clone)]
pub(crate) struct Candidate {
    pub addr: EndpointAddr,
    pub offer: Offer,
    pub expires: Instant,
}

impl Neighbours {
    #[cfg(test)]
    pub(crate) fn offer(&mut self, id: EndpointId, offer: Offer) {
        self.recommended.remove(&id);
        self.direct.insert(id, Some((Instant::now(), offer)));
    }

    fn receive(&mut self, from: EndpointId, scope: DeliveryScope, bytes: &[u8], now: Instant) {
        if scope == DeliveryScope::Neighbors
            && let Some(entry) = self.direct.get_mut(&from)
            && let Some(offer) = offer::decode(bytes)
        {
            *entry = Some((now, offer));
        }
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

    fn current(&mut self, now: Instant) -> BTreeMap<String, Option<Offer>> {
        self.expire(now);
        self.direct
            .iter()
            .map(|(id, entry)| {
                (
                    id.to_string(),
                    entry.as_ref().map(|(_, offer)| offer.clone()),
                )
            })
            .collect()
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
                let (seen, offer) = entry.as_ref()?;
                Some(Candidate {
                    addr: id.into(),
                    offer: offer.clone(),
                    expires: *seen + LIFETIME,
                })
            })
            .chain(self.recommended.values().cloned())
            .filter(move |c| c.offer.offered_roles.iter().any(|s| s == role))
    }

    pub(crate) fn unheard(&self) -> impl Iterator<Item = EndpointId> + '_ {
        self.direct
            .iter()
            .filter_map(|(id, offer)| offer.is_none().then_some(*id))
    }

    pub(crate) fn offers(&mut self) -> BTreeMap<EndpointId, Offer> {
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
    initial_limits: Result<Limits, String>,
    own: Mutex<Offer>,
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
        let lookup = MemoryLookup::new();
        if let Some(inviter) = &network.bootstrap {
            lookup.add_endpoint_info(inviter.endpoint_addr().clone());
        }
        let direct_only = std::env::var("OWC_DIRECT_ONLY").as_deref() == Ok("1");
        let endpoint = bind(dir, || {
            let builder = if direct_only {
                Endpoint::builder(presets::Minimal)
            } else {
                Endpoint::builder(presets::N0)
            };
            builder
                .hooks(Admission(fleets.clone()))
                .secret_key(key.clone())
                .address_lookup(lookup.clone())
        })
        .await?;
        Self::run(dir, network, endpoint, fleets)
    }

    #[cfg(test)]
    pub(crate) fn with_endpoint(
        dir: &Path,
        network: Network,
        endpoint: Endpoint,
    ) -> Result<Self, String> {
        let fleets = Fleets::fixture(dir, &network, endpoint.secret_key());
        Self::run(dir, network, endpoint, fleets)
    }

    fn run(
        dir: &Path,
        network: Network,
        endpoint: Endpoint,
        fleets: Arc<Fleets>,
    ) -> Result<Self, String> {
        let replication = Arc::new(
            Replication::open(dir, &network, endpoint.clone(), fleets)
                .map_err(|e| e.to_string())?,
        );
        let limits = Limits::read(dir);
        if let Err(error) = &limits {
            eprintln!("owc: {error}; offering no roles");
        }
        let own = replication.local_offer(
            &limits.clone().map(|l| l.after_storing(replication.used())),
            None,
        );
        let gossip = Gossip::builder().spawn(endpoint.clone());
        let router = Router::builder(endpoint)
            .accept(iroh_gossip::ALPN, gossip.clone())
            .accept(replication::ALPN, replication.clone())
            .spawn();
        Ok(Self {
            network,
            replication,
            indexing: Mutex::default(),
            router,
            gossip,
            initial_limits: limits,
            own: Mutex::new(own),
        })
    }

    pub fn invite(&self) -> String {
        self.network.invite(self.router.endpoint())
    }

    pub fn status(&self, active_crawls: u32) -> StatusInfo {
        StatusInfo {
            peer_id: self.router.endpoint().id().to_string(),
            fleet_id: self.replication.fleets.own.binding.fleet_id.to_string(),
            fleet_ids: self
                .replication
                .fleets
                .ids()
                .into_iter()
                .map(|(id, fleet)| (id.to_string(), fleet.to_string()))
                .collect(),
            removed: self
                .replication
                .fleets
                .removals()
                .into_iter()
                .map(|e| e.proof.peer.to_string())
                .collect(),
            protocol_version: PROTOCOL_VERSION,
            active_crawls,
            pid: Some(std::process::id()),
            network_id: self.network.id(),
            name: self.network.name.clone(),
            offer: self.own.lock().unwrap().clone(),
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
        self.save_fleets();
    }

    fn save_fleets(&self) {
        if let Err(error) = self.replication.fleets.flush() {
            eprintln!("owc: saving known fleet bindings: {error}");
        }
    }

    fn neighbours(&self) -> std::sync::MutexGuard<'_, Neighbours> {
        self.replication.neighbours.lock().unwrap()
    }

    pub(crate) fn neighbour(&self, skip: &BTreeSet<EndpointId>) -> Option<EndpointId> {
        self.neighbours()
            .direct
            .iter()
            .filter(|(id, _)| !skip.contains(*id))
            .max_by_key(|(_, offer)| offer.as_ref().map(|(seen, _)| *seen))
            .map(|(id, _)| *id)
    }

    pub(crate) fn country(&self) -> Option<String> {
        self.own.lock().unwrap().ip_country.clone()
    }

    pub async fn replicate(&self) {
        self.replication
            .run(|| {
                let mut offers = self.neighbours().offers();
                offers.insert(
                    self.router.endpoint().id(),
                    self.own.lock().unwrap().clone(),
                );
                offers
            })
            .await;
    }

    fn receive(&self, msg: Message) {
        let id = msg.delivered_from;
        let fleets = &self.replication.fleets;
        if msg.scope != DeliveryScope::Neighbors || fleets.removed(id) {
            return;
        }
        match serde_json::from_slice(&msg.content) {
            Ok(Announcement::Offer(proof, bytes)) => {
                if fleets.admit(id, *proof).is_err() {
                    return;
                }
                if let Err(e) = self.replication.shared() {
                    eprintln!("owc: recording network membership: {e}");
                }
                let mut peers = self.neighbours();
                peers.recommended.remove(&id);
                peers.direct.entry(id).or_default();
                peers.receive(id, msg.scope, &bytes, Instant::now());
                self.replication.changed.notify_one();
            }
            Ok(Announcement::Fleet(entries)) if self.neighbours().direct(&id) => {
                for entry in entries {
                    if let Err(error) = fleets.learn(entry) {
                        eprintln!("owc: refusing fleet update: {error}");
                    }
                }
            }
            _ => {}
        }
    }

    pub async fn exchange(&self, dir: &Path) -> Result<(), iroh_gossip::Error> {
        let fleets = &self.replication.fleets;
        let topic = TopicId::from_bytes(self.network.topic);
        let bootstrap: Vec<_> = self
            .network
            .bootstrap
            .iter()
            .map(|b| b.endpoint_addr().id)
            .collect();
        let endpoint = self.router.endpoint();
        let countries = endpoint.watch_addr().stream().then(|addr| {
            let dir = dir.to_owned();
            async move {
                tokio::task::spawn_blocking(move || offer::country(&dir, &addr))
                    .await
                    .unwrap_or(None)
            }
        });
        tokio::pin!(countries);
        let mut config = interval(Duration::from_secs(2));
        let mut limits = self.initial_limits.clone();
        let mut country = None;
        let mut refresh = next_refresh();
        loop {
            let (sender, mut events) = self
                .gossip
                .subscribe(topic, bootstrap.clone())
                .await?
                .split();
            let mut connected = BTreeSet::new();
            loop {
                let mut updates = Vec::new();
                tokio::select! {
                    event = events.next() => {
                        let Some(event) = event else { return Ok(()) };
                        match event? {
                            Event::NeighborUp(id) => {
                                connected.insert(id);
                                updates = fleets.updates(true);
                            }
                            Event::NeighborDown(id) => {
                                connected.remove(&id);
                                self.neighbours().direct.remove(&id);
                                self.replication.changed.notify_one();
                                continue;
                            }
                            Event::Received(msg) => {
                                if connected.contains(&msg.delivered_from) {
                                    self.receive(msg);
                                }
                                continue;
                            }
                            Event::Lagged => {
                                self.neighbours().direct.clear();
                                break;
                            }
                            _ => continue,
                        }
                    }
                    _ = fleets.changed.notified() => {
                        {
                            let mut peers = self.neighbours();
                            peers.direct.retain(|id, _| !fleets.removed(*id));
                            peers.recommended.retain(|id, _| !fleets.removed(*id));
                        }
                        self.replication.changed.notify_one();
                        Announcement::share(&sender, &fleets.updates(false)).await?;
                        continue;
                    }
                    _ = config.tick() => {
                        let updated = Limits::read(dir);
                        if updated == limits { continue; }
                        if let Err(error) = &updated { eprintln!("owc: {error}; offering no roles"); }
                        limits = updated;
                    }
                    Some(updated) = countries.next() => {
                        if country == updated { continue; }
                        country = updated;
                    }
                    _ = sleep_until(refresh) => {
                        self.save_fleets();
                        updates = fleets.removals();
                        refresh = next_refresh();
                        if !events.is_joined() && !bootstrap.is_empty() {
                            sender.join_peers(bootstrap.clone()).await?;
                        }
                    }
                }
                let mut own = self.replication.local_offer(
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
                if events.is_joined() {
                    let offer = Announcement::Offer(Box::new(fleets.own), offer::encode(&own));
                    sender.broadcast_neighbors(offer.encode()).await?;
                    Announcement::share(&sender, &updates).await?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
