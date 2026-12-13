use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use futures::StreamExt;
use iroh::{
    Endpoint, EndpointId, SecretKey, Watcher, address_lookup::memory::MemoryLookup,
    endpoint::presets, protocol::Router,
};
use iroh_gossip::{DeliveryScope, Event, Gossip, TopicId};
use owc_control::{Offer, PROTOCOL_VERSION, StatusInfo};
use tokio::time::{Instant, interval, sleep_until};

use crate::network::Network;
use crate::offer::{self, Capacity, Limits};

const LIFETIME: Duration = Duration::from_secs(180);

#[derive(Default)]
struct Neighbours(BTreeMap<EndpointId, Option<(Instant, Offer)>>);

impl Neighbours {
    fn receive(&mut self, from: EndpointId, scope: DeliveryScope, bytes: &[u8], now: Instant) {
        if scope == DeliveryScope::Neighbors
            && let Some(entry) = self.0.get_mut(&from)
            && let Some(offer) = offer::decode(bytes)
        {
            *entry = Some((now, offer));
        }
    }

    fn current(&mut self, now: Instant) -> BTreeMap<String, Option<Offer>> {
        self.0
            .iter_mut()
            .map(|(id, entry)| {
                if entry
                    .as_ref()
                    .is_some_and(|(when, _)| now.duration_since(*when) >= LIFETIME)
                {
                    *entry = None;
                }
                (
                    id.to_string(),
                    entry.as_ref().map(|(_, offer)| offer.clone()),
                )
            })
            .collect()
    }
}

pub(crate) struct Discovery {
    network: Network,
    router: Router,
    gossip: Gossip,
    initial_limits: Limits,
    own: Mutex<Offer>,
    neighbours: Mutex<Neighbours>,
}

fn next_refresh() -> Instant {
    Instant::now() + Duration::from_secs(rand::random_range(55..=65))
}

impl Discovery {
    pub async fn start(dir: &Path, network: Network, key: SecretKey) -> Result<Self, String> {
        let lookup = MemoryLookup::new();
        if let Some(inviter) = &network.bootstrap {
            lookup.add_endpoint_info(inviter.endpoint_addr().clone());
        }
        let endpoint = Endpoint::builder(presets::N0)
            .secret_key(key)
            .address_lookup(lookup)
            .bind()
            .await
            .map_err(|e| format!("binding peer endpoint: {e}"))?;
        Self::with_endpoint(dir, network, endpoint)
    }

    fn with_endpoint(dir: &Path, network: Network, endpoint: Endpoint) -> Result<Self, String> {
        let limits = Limits::read(dir)?;
        let own = Capacity::measure(dir).offer(&limits, None);
        let gossip = Gossip::builder().spawn(endpoint.clone());
        let router = Router::builder(endpoint)
            .accept(iroh_gossip::ALPN, gossip.clone())
            .spawn();
        Ok(Self {
            network,
            router,
            gossip,
            initial_limits: limits,
            own: Mutex::new(own),
            neighbours: Mutex::default(),
        })
    }

    pub fn invite(&self) -> String {
        self.network.invite(self.router.endpoint())
    }

    pub fn status(&self, active_crawls: u32) -> StatusInfo {
        StatusInfo {
            peer_id: self.router.endpoint().id().to_string(),
            protocol_version: PROTOCOL_VERSION,
            active_crawls,
            pid: Some(std::process::id()),
            network_id: self.network.id(),
            name: self.network.name.clone(),
            offer: self.own.lock().unwrap().clone(),
            neighbours: self.neighbours.lock().unwrap().current(Instant::now()),
        }
    }

    pub async fn shutdown(&self) {
        let _ = self.router.shutdown().await;
    }

    pub async fn exchange(&self, dir: &Path) -> Result<(), iroh_gossip::Error> {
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
        let mut limits = Ok(self.initial_limits.clone());
        let mut country = None;
        let mut refresh = next_refresh();
        loop {
            let (sender, mut events) = self
                .gossip
                .subscribe(topic, bootstrap.clone())
                .await?
                .split();
            loop {
                tokio::select! {
                    event = events.next() => {
                        let Some(event) = event else { return Ok(()) };
                        match event? {
                            Event::NeighborUp(id) => {
                                self.neighbours.lock().unwrap().0.entry(id).or_default();
                            }
                            Event::NeighborDown(id) => {
                                self.neighbours.lock().unwrap().0.remove(&id);
                                continue;
                            }
                            Event::Received(msg) => {
                                self.neighbours.lock().unwrap().receive(msg.delivered_from, msg.scope, &msg.content, Instant::now());
                                continue;
                            }
                            Event::Lagged => {
                                self.neighbours.lock().unwrap().0.clear();
                                break;
                            }
                            _ => continue,
                        }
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
                        refresh = next_refresh();
                        if !events.is_joined() && !bootstrap.is_empty() {
                            sender.join_peers(bootstrap.clone()).await?;
                        }
                    }
                }
                let own = match &limits {
                    Ok(limits) => Capacity::measure(dir).offer(limits, country.clone()),
                    Err(_) => Offer::default(),
                };
                *self.own.lock().unwrap() = own.clone();
                if events.is_joined() {
                    sender
                        .broadcast_neighbors(offer::encode(&own).into())
                        .await?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
