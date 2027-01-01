mod contacts;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use futures::StreamExt;
use hyper_util::client::proxy::matcher::Matcher;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, SecretKey, Watcher,
    address_lookup::memory::MemoryLookup,
    endpoint::{BindError, Builder, presets},
    protocol::Router,
    tls::CaTlsConfig,
};
use iroh_gossip::{DeliveryScope, Event, Gossip, TopicId};
use owc_control::{Contribution, MoveStatus, PROTOCOL_VERSION, StatusInfo, reports::Connection};
use tokio::time::{Instant, interval, sleep_until};

use self::contacts::Contacts;
use crate::contribution::{self, Limits};
use crate::data_centre;
use crate::network::{Membership, Network};
use crate::running_peer::{
    self, RunningPeer,
    fleet::{Admission, Fleets, GOSSIP_ALPN},
    management,
    reports::connection,
};

pub(crate) const LIFETIME: Duration = Duration::from_secs(180);

#[derive(Default)]
pub(crate) struct Neighbours {
    connected: BTreeSet<EndpointId>,
    pub(crate) recommended: BTreeMap<EndpointId, Candidate>,
}

#[derive(Clone)]
pub(crate) struct Candidate {
    pub addr: EndpointAddr,
    pub expires: Instant,
}

impl Neighbours {
    pub(crate) fn connected(&mut self, id: EndpointId) {
        self.recommended.remove(&id);
        self.connected.insert(id);
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = EndpointId> + Clone + '_ {
        self.connected.iter().copied()
    }

    pub(crate) fn contains(&self, id: &EndpointId) -> bool {
        self.connected.contains(id)
    }

    pub(crate) fn contacts(&mut self) -> impl Iterator<Item = EndpointAddr> + '_ {
        self.candidates().map(|c| c.addr)
    }

    pub(crate) fn candidates(&mut self) -> impl Iterator<Item = Candidate> {
        let now = Instant::now();
        self.recommended.retain(|_, c| c.expires > now);
        self.ids()
            .map(move |id| Candidate {
                addr: id.into(),
                expires: now + LIFETIME,
            })
            .chain(self.recommended.values().cloned())
    }
}

pub(crate) struct Discovery {
    network: Network,
    name: Mutex<Option<String>>,
    solo: bool,
    pub(crate) moving: Arc<Mutex<Option<MoveStatus>>>,
    pub running_peer: Arc<RunningPeer>,
    router: Router,
    gossip: Gossip,
    contacts: Arc<tokio::sync::Mutex<Contacts>>,
    initial_limits: Limits,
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
                    tracing::warn!(
                        "the previous UDP ports were unavailable; offline neighbours may not reconnect"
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
        tracing::warn!(%error, "cannot save UDP ports for offline reconnection");
    }
    Ok(endpoint)
}

fn system_proxy_url() -> Option<url::Url> {
    system_proxy_url_from(&Matcher::from_system())
}

fn escape_percent(raw: &str) -> String {
    raw.replace('%', "%25")
}

fn system_proxy_url_from(matcher: &Matcher) -> Option<url::Url> {
    let relays = iroh::defaults::prod::default_relay_map();
    let intercept = relays.urls::<Vec<_>>().into_iter().find_map(|relay_url| {
        let host = relay_url.host_str()?.trim_end_matches('.');
        let probe: http::Uri = format!("https://{host}/").parse().ok()?;
        matcher.intercept(&probe)
    })?;
    if !matches!(intercept.uri().scheme_str(), Some("http" | "https")) {
        return None;
    }
    let mut url = url::Url::parse(&intercept.uri().to_string()).ok()?;
    if let Some(auth) = intercept.basic_auth().and_then(|value| value.to_str().ok())
        && let Some(encoded) = auth.strip_prefix("Basic ")
        && let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(encoded)
        && let Ok(decoded) = String::from_utf8(raw)
        && let Some((user, pass)) = decoded.split_once(':')
    {
        let _ = url.set_username(&escape_percent(user));
        let _ = url.set_password((!pass.is_empty()).then(|| escape_percent(pass)).as_deref());
    }
    Some(url)
}

impl Discovery {
    pub async fn start(
        dir: &Path,
        network: Network,
        key: SecretKey,
        solo: bool,
    ) -> Result<Self, String> {
        let fleets = Fleets::open(dir, network.network_id(), &key).map_err(|e| e.to_string())?;
        let direct_only = solo || std::env::var("OWC_DIRECT_ONLY").as_deref() == Ok("1");
        let admission = Admission::default();
        let proxy_url = (!direct_only).then(system_proxy_url).flatten();
        let endpoint = bind(dir, || {
            let mut builder = if direct_only {
                Endpoint::builder(presets::Minimal)
            } else {
                Endpoint::builder(presets::N0).ca_tls_config(CaTlsConfig::system())
            };
            if let Some(proxy) = &proxy_url {
                builder = builder.proxy_url(proxy.clone());
            }
            let transport = iroh::endpoint::QuicTransportConfig::builder()
                .mtu_discovery_config(None)
                .build();
            builder
                .transport_config(transport)
                .hooks(admission.clone())
                .secret_key(key.clone())
        })
        .await?;
        Self::run(dir, network, solo, endpoint, fleets, admission)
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
        Self::run(dir, network, false, endpoint, fleets, admission)
    }

    fn run(
        dir: &Path,
        mut network: Network,
        solo: bool,
        endpoint: Endpoint,
        fleets: Arc<Fleets>,
        admission: Admission,
    ) -> Result<Self, String> {
        let running_peer = Arc::new(
            RunningPeer::open(dir, &network, endpoint.clone(), fleets)
                .map_err(|e| crate::network::startup_error(format!("{e:#}")))?,
        );
        admission.attach(&running_peer);
        running_peer.set_data_centre(running_peer.in_data_centre(&endpoint.addr()));
        let limits = running_peer.settings.read().map_err(|e| e.to_string())?;
        let capacity = contribution::Capacity::measure(dir);
        let own = running_peer.contribution_from(
            &capacity,
            &limits,
            contribution::country(&endpoint.addr()),
        );
        capacity.check(&own)?;
        *running_peer.own_contribution.lock().unwrap() = own;
        let contacts = Contacts::load(dir, &network, endpoint.id());
        let mut membership = iroh_gossip::MembershipConfig::default();
        membership.shuffle_interval = Duration::from_secs(300);
        let gossip = Gossip::builder()
            .alpn(GOSSIP_ALPN)
            .membership_config(membership)
            .spawn(endpoint.clone());
        let router = if solo {
            Router::builder(endpoint).spawn()
        } else {
            Router::builder(endpoint)
                .accept(GOSSIP_ALPN, gossip.clone())
                .accept(running_peer::ALPN, running_peer.clone())
                .accept(
                    management::ALPN,
                    management::Management(running_peer.clone()),
                )
                .spawn()
        };
        Ok(Self {
            name: Mutex::new(network.name.take()),
            network,
            solo,
            moving: Arc::new(Mutex::new(None)),
            running_peer,
            router,
            gossip,
            contacts: Arc::new(tokio::sync::Mutex::new(contacts)),
            initial_limits: limits,
        })
    }

    pub fn is_solo(&self) -> bool {
        self.solo
    }

    pub fn is_removed(&self) -> bool {
        let fleets = &self.running_peer.fleets;
        fleets.removed(fleets.own.peer)
    }

    pub(crate) fn endpoint(&self) -> &Endpoint {
        self.router.endpoint()
    }

    pub fn invite(&self) -> String {
        let contacts = self.running_peer.contacts();
        let name = self.name.lock().unwrap().clone();
        self.network.invite(name, self.router.endpoint(), contacts)
    }

    fn can_rename(&self) -> bool {
        let fleets = &self.running_peer.fleets;
        !self.solo
            && self.network.bootstrap.is_none()
            && fleets
                .known_peers()
                .iter()
                .all(|(peer, ..)| *peer == fleets.own.peer)
    }

    pub fn rename(&self, name: String) -> Result<(), String> {
        let mut current = self.name.lock().unwrap();
        if current.as_ref() == Some(&name) {
            return Ok(());
        }
        if !self.can_rename() {
            return Err(
                "Someone has joined this network, so its name can’t change any more.".into(),
            );
        }
        Membership::rename(self.running_peer.dir(), &name)?;
        *current = Some(name);
        Ok(())
    }

    pub fn newer_fleet_version(&self, current: &str) -> Option<String> {
        self.running_peer.newer_fleet_version(current)
    }

    pub fn status(&self, active_crawls: u32) -> StatusInfo {
        let fleets = &self.running_peer.fleets;
        let mut fleet_ids = BTreeMap::new();
        let mut removed = Vec::new();
        for (peer, fleet, is_removed) in self.running_peer.fleets.known_peers() {
            let id = peer.to_string();
            if is_removed {
                removed.push(id.clone());
            }
            fleet_ids.insert(id, fleet.to_string());
        }
        StatusInfo {
            peer_id: self.router.endpoint().id().to_string(),
            fleet_id: self.running_peer.fleets.own.binding.fleet_id.to_string(),
            fleet_ids,
            removed,
            board_peers: self.running_peer.board_peers(),
            contacts: self.network.bootstrap.is_some().then(|| {
                let contacts = self.network.contacts();
                contacts.filter(|addr| !fleets.removed(addr.id)).count() as u32
            }),
            protocol_version: PROTOCOL_VERSION,
            active_crawls,
            pid: Some(std::process::id()),
            network_id: self.network.id(),
            name: self.name.lock().unwrap().clone(),
            contribution: self.contribution(),
            sql: Some(self.running_peer.sql_status()),
            neighbours: self.running_peer.neighbour_contributions(),
            browser: Some(self.running_peer.browser_check()),
            fetch_memory: self.running_peer.fetch_memory(),
            software_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            solo: Some(self.solo),
            moving: self.moving.lock().unwrap().clone(),
            damaged_files: vec![],
            connections: BTreeMap::new(),
            uptime: self.running_peer.uptime.lock().unwrap().info(),
            chunks: self.running_peer.chunk_health(),
            lock: self.running_peer.peer_lock(),
            can_rename: self.can_rename(),
            disk_full: self.running_peer.disk_full(),
        }
    }

    pub async fn connections(&self) -> BTreeMap<String, Connection> {
        self.active_neighbours()
            .await
            .iter()
            .filter_map(|addr| Some((addr.id.to_string(), connection::of(addr)?)))
            .collect()
    }

    pub async fn shutdown(&self) {
        self.save_uptime().await;
        self.running_peer.live_bytes.close();
        let _ = self.router.shutdown().await;
        self.running_peer.save_board(true);
        self.save_contacts(self.running_peer.dir(), Vec::new())
            .await;
    }

    fn neighbours(&self) -> std::sync::MutexGuard<'_, Neighbours> {
        self.running_peer.neighbours.lock().unwrap()
    }

    pub(crate) fn contribution(&self) -> Contribution {
        self.running_peer.own_contribution.lock().unwrap().clone()
    }

    pub(crate) fn country(&self) -> Option<String> {
        self.running_peer
            .own_contribution
            .lock()
            .unwrap()
            .ip_country
            .clone()
    }

    pub async fn replicate(&self) {
        self.running_peer.run().await;
    }

    async fn active_neighbours(&self) -> Vec<EndpointAddr> {
        let ids = self.neighbours().ids().collect();
        Contacts::active(self.router.endpoint(), ids).await
    }

    async fn refresh_contacts(&self, dir: &Path) {
        let active = self.active_neighbours().await;
        self.save_contacts(dir, active).await;
    }

    async fn save_contacts(&self, dir: &Path, active: Vec<EndpointAddr>) {
        let fleets = self.running_peer.fleets.clone();
        let mut contacts = self.contacts.clone().lock_owned().await;
        let dir = dir.to_owned();
        if let Err(error) =
            tokio::task::spawn_blocking(move || contacts.remember(&dir, active, &fleets))
                .await
                .map_err(std::io::Error::other)
                .and_then(|result| result)
        {
            tracing::warn!(%error, "cannot save neighbour contacts");
        }
    }

    pub async fn exchange(&self, dir: &Path) -> anyhow::Result<()> {
        if self.solo || (self.is_removed() && !self.running_peer.is_leaving()) {
            return self.exchange_solo().await;
        }
        let fleets = &self.running_peer.fleets;
        let topic = TopicId::from_bytes(self.network.topic);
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
        let (mut sender, mut events) = subscribe().await?.split();
        anyhow::ensure!(sender.max_content_size() >= running_peer::reports::MAX_REPORT);
        let mut deliveries = tokio::task::JoinSet::new();
        let mut sharing = BTreeMap::<_, tokio::task::AbortHandle>::new();
        let mut rejoining: Option<tokio::task::AbortHandle> = None;
        let addresses = endpoint.watch_addr().stream().then(|addr| {
            let running_peer = self.running_peer.clone();
            async move {
                tokio::task::spawn_blocking(move || {
                    let in_data_centre = running_peer.in_data_centre(&addr);
                    (contribution::country(&addr), in_data_centre)
                })
                .await
                .unwrap_or_default()
            }
        });
        let failed = self.running_peer.settings.failed();
        tokio::pin!(addresses, failed);
        let mut config = interval(Duration::from_secs(2));
        let mut limits = self.initial_limits.clone();
        let mut country = self.country();
        let mut clears_at = None;
        let mut refresh = next_refresh();
        loop {
            let mut revised = false;
            tokio::select! {
                Some(result) = deliveries.join_next() => {
                    if let Err(error) = result && error.is_panic()
                        && let Some((&id, task)) = sharing.iter_mut().find(|(_, task)| task.id() == error.id())
                    {
                        tracing::warn!(peer = %id, "fleet updates stopped unexpectedly; retrying");
                        let running_peer = self.running_peer.clone();
                        *task = deliveries.spawn(async move {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            running_peer.share_fleets(id).await;
                        });
                    }
                    continue;
                }
                _ = self.running_peer.peer_report_posted.notified(), if events.is_joined() => {
                    if let Some(report) = self.running_peer.own_peer_report() {
                        sender.broadcast(report.into()).await?;
                    }
                    if rejoining.as_ref().is_none_or(|task| task.is_finished()) {
                        let running_peer = self.running_peer.clone();
                        let sender = sender.clone();
                        rejoining = Some(deliveries.spawn(async move {
                            if let Some(id) = running_peer.reachable_overdue_peer().await {
                                tracing::info!(peer = %id, "rejoining a peer with an overdue report");
                                let _ = sender.join_peers(vec![id]).await;
                            }
                        }));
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
                            tracing::debug!(peer = %id, "neighbour connected");
                            self.neighbours().connected(id);
                            self.running_peer.compare_board_now.notify_one();
                            sharing.entry(id).or_insert_with(|| {
                                deliveries.spawn(self.running_peer.clone().share_fleets(id))
                            });
                            deliveries.spawn(self.running_peer.clone().learn_addresses(id));
                            self.refresh_contacts(dir).await;
                        }
                        Event::NeighborDown(id) => {
                            tracing::debug!(peer = %id, "neighbour disconnected");
                            if let Some(task) = sharing.remove(&id) {
                                task.abort();
                            }
                            self.neighbours().connected.remove(&id);
                            self.running_peer.board_changed.notify_one();
                            self.running_peer.changed.notify_one();
                            self.refresh_contacts(dir).await;
                            continue;
                        }
                        Event::Received(msg) => {
                            let id = msg.delivered_from;
                            if fleets.removed(id) {
                                continue;
                            }
                            if matches!(msg.scope, DeliveryScope::Swarm(_))
                                && let Err(error) =
                                    self.running_peer.receive_peer_report(id, &msg.content)
                            {
                                tracing::debug!(peer = %id, %error, "peer report refused");
                            }
                            continue;
                        }
                        Event::Lagged => {
                            tracing::warn!("missed network events; listening again");
                            deliveries.abort_all();
                            sharing.clear();
                            self.neighbours().connected.clear();
                            self.running_peer.changed.notify_one();
                            (sender, events) = subscribe().await?.split();
                            continue;
                        }
                        _ => continue,
                    }
                }
                _ = fleets.changed.notified() => {
                    if self.is_removed() && !self.running_peer.is_leaving() {
                        deliveries.abort_all();
                        sharing.clear();
                        {
                            let mut peers = self.neighbours();
                            peers.connected.clear();
                            peers.recommended.clear();
                        }
                        drop((sender, events));
                        self.running_peer.board_changed.notify_one();
                        self.running_peer.changed.notify_one();
                        return self.exchange_solo().await;
                    }
                    {
                        let mut peers = self.neighbours();
                        peers.connected.retain(|id| !fleets.removed(*id));
                        peers.recommended.retain(|id, _| !fleets.removed(*id));
                        sharing.retain(|id, task| {
                            if peers.contains(id) {
                                return true;
                            }
                            task.abort();
                            false
                        });
                    }
                    self.running_peer.changed.notify_one();
                    self.refresh_contacts(dir).await;
                    continue;
                }
                error = &mut failed => anyhow::bail!(error),
                _ = self.running_peer.limits_changed.notified() => {
                    let updated = self.running_peer.settings.read()?;
                    revised = updated != limits;
                    limits = updated;
                }
                _ = config.tick() => {
                    let updated = self.running_peer.settings.read()?;
                    if updated == limits { continue; }
                    revised = true;
                    limits = updated;
                }
                Some((updated, in_data_centre)) = addresses.next() => {
                    if in_data_centre {
                        self.running_peer.set_data_centre(true);
                    }
                    clears_at = data_centre::clears_at(
                        self.running_peer.data_centre(),
                        in_data_centre,
                        clears_at,
                        Instant::now(),
                    );
                    if country == updated { continue; }
                    revised = true;
                    country = updated;
                }
                _ = sleep_until(clears_at.unwrap_or(refresh)), if clears_at.is_some() => {
                    clears_at = None;
                    self.running_peer.set_data_centre(false);
                    continue;
                }
                _ = sleep_until(refresh) => {
                    refresh = next_refresh();
                    self.refresh_contacts(dir).await;
                    if self.neighbours().connected.is_empty() {
                        let contacts = self.contacts.lock().await;
                        let routes = contacts.routes(&self.network, fleets);
                        let ids = routes.map(|addr| addr.id).collect();
                        drop(contacts);
                        sender.join_peers(ids).await?;
                    }
                }
            }
            let mut own = self
                .running_peer
                .local_contribution(&limits, country.clone());
            own.outbound_bytes_per_second = self.running_peer.resources().0;
            self.running_peer.changed.notify_one();
            *self.running_peer.own_contribution.lock().unwrap() = own;
            if revised {
                self.running_peer.revise_report();
            }
        }
    }

    async fn exchange_solo(&self) -> anyhow::Result<()> {
        let failed = self.running_peer.settings.failed();
        tokio::pin!(failed);
        let mut config = interval(Duration::from_secs(2));
        let mut limits = self.initial_limits.clone();
        loop {
            let revised;
            tokio::select! {
                error = &mut failed => anyhow::bail!(error),
                _ = self.running_peer.limits_changed.notified() => {
                    let updated = self.running_peer.settings.read()?;
                    revised = updated != limits;
                    limits = updated;
                }
                _ = config.tick() => {
                    let updated = self.running_peer.settings.read()?;
                    if updated == limits { continue; }
                    revised = true;
                    limits = updated;
                }
            }
            let mut own = self.running_peer.local_contribution(&limits, None);
            own.outbound_bytes_per_second = self.running_peer.resources().0;
            self.running_peer.changed.notify_one();
            *self.running_peer.own_contribution.lock().unwrap() = own;
            if revised {
                self.running_peer.revise_report();
            }
        }
    }
}

#[cfg(test)]
mod tests;
