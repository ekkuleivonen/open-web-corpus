use std::collections::BTreeSet;

use anyhow::Result;
use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use super::{INDEX, Replication, Reply, Request, Segment, Servers, disk, maintain::Offers};

pub(super) const FANOUT: usize = 4;
pub(super) const MAX_ROOTS: usize = 128;
const MAX_ADDRESS: usize = 2048;
pub(super) const ROOTS: &str = "archive-roots.json";

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum Key {
    CaptureV1([u8; 32]),
    HoldersV1(Segment),
}

#[derive(Serialize, Deserialize)]
pub(super) enum Hit {
    Visit(super::Pointer),
    Holders(super::Statements),
}

fn prefix(bytes: &[u8; 32]) -> u64 {
    u64::from_be_bytes(*bytes.first_chunk().unwrap())
}

impl Key {
    fn prefix(self) -> u64 {
        match self {
            Self::CaptureV1(id) => prefix(&id),
            Self::HoldersV1(segment) => {
                prefix(blake3::hash(format!("owc:day:v1:{}", segment.day).as_bytes()).as_bytes())
            }
        }
    }

    pub(super) fn closest(self, servers: &Servers) -> Vec<EndpointId> {
        let target = self.prefix();
        let mut ids: Vec<_> = servers.keys().copied().collect();
        let distance = |id: &EndpointId| prefix(id.as_bytes()) ^ target;
        if ids.len() > FANOUT {
            ids.select_nth_unstable_by_key(FANOUT, distance);
            ids.truncate(FANOUT);
        }
        ids.sort_unstable_by_key(distance);
        ids
    }
}

pub(super) fn bounded(own: EndpointId, servers: Servers) -> Servers {
    let mut counts = [0; 65];
    let mut ranked = Vec::new();
    for (id, addr) in servers {
        if id != addr.id || serde_json::to_vec(&addr).unwrap().len() > MAX_ADDRESS {
            continue;
        }
        let level = (prefix(id.as_bytes()) ^ prefix(own.as_bytes())).leading_zeros() as usize;
        counts[level] += 1;
        ranked.push(((counts[level], std::cmp::Reverse(level)), (id, addr)));
    }
    ranked.sort_by_key(|r| r.0);
    ranked
        .into_iter()
        .take(MAX_ROOTS)
        .map(|(_, pair)| pair)
        .collect()
}

impl Replication {
    pub(super) fn roots(&self) -> Servers {
        let mut book = self.book.lock().unwrap().clone();
        let own = self.endpoint.id();
        if self.allows(INDEX, 0) {
            book.insert(own, self.endpoint.addr());
        } else {
            book.remove(&own);
        }
        bounded(own, book)
    }

    pub(super) fn routes(&self, routes: Servers) -> Result<()> {
        self.update_routes(routes, &BTreeSet::new())
    }

    fn update_routes(&self, routes: Servers, remove: &BTreeSet<EndpointId>) -> Result<()> {
        let mut book = self.book.lock().unwrap();
        let mut servers = book.clone();
        servers.extend(routes);
        servers.retain(|id, _| !remove.contains(id));
        let next = bounded(self.endpoint.id(), servers);
        if next != *book {
            disk::save(&self.dir.join(ROOTS), &next)?;
            *book = next;
        }
        Ok(())
    }

    pub(super) async fn refresh(&self, offers: &Offers) -> Result<()> {
        let own = self.endpoint.id();
        let mut servers = Servers::new();
        let mut remove = BTreeSet::new();
        for &peer in offers.keys().filter(|id| **id != own).take(2) {
            if let Ok(Reply::Routes(routes)) = self.ask(peer.into(), Request::Routes).await {
                servers.extend(routes);
            }
        }
        for (id, offer) in offers {
            if offer.offered_roles.iter().any(|role| role == INDEX) {
                servers.insert(
                    *id,
                    if *id == own {
                        self.endpoint.addr()
                    } else {
                        self.address(*id).await
                    },
                );
            } else {
                remove.insert(*id);
            }
        }
        remove.extend(self.unreachable.lock().unwrap().iter().copied());
        self.update_routes(servers, &remove)
    }

    pub(super) async fn search(&self, key: Key) -> Vec<Hit> {
        let mut servers = self.roots();
        let mut asked = BTreeSet::from([self.endpoint.id()]);
        servers.remove(&self.endpoint.id());
        let mut found = Vec::new();
        for _ in 0..12 {
            let Some(peer) = key
                .closest(&servers)
                .into_iter()
                .find(|id| !asked.contains(id))
            else {
                break;
            };
            let addr = servers[&peer].clone();
            asked.insert(peer);
            let Ok(Reply::Found(mut routes, answer)) = self.ask(addr, Request::Find(key)).await
            else {
                servers.remove(&peer);
                continue;
            };
            if routes.len() <= FANOUT {
                routes.retain(|id, addr| addr.id == *id && !asked.contains(id));
                servers.extend(routes);
            }
            if let Some(reply) = answer {
                found.push(reply);
                if found.len() == super::INDEX_COPIES {
                    break;
                }
            }
        }
        found
    }

    pub(super) fn find(&self, key: Key) -> Reply {
        let servers = self.roots();
        let routes = key
            .closest(&servers)
            .into_iter()
            .map(|id| (id, servers[&id].clone()))
            .collect();
        let answer = if self.allows(INDEX, 0) {
            match key {
                Key::CaptureV1(id) => self.pointer(id).ok().flatten().map(Hit::Visit),
                Key::HoldersV1(segment) => self
                    .index(segment, Default::default())
                    .ok()
                    .map(Hit::Holders),
            }
        } else {
            None
        };
        Reply::Found(routes, answer)
    }
}
