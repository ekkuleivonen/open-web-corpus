use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use iroh::{EndpointAddr, EndpointId};
use serde::{Deserialize, Serialize};

use super::{INDEX, Replication, Reply, Request, Segment, Servers, disk, maintain::Offers};

pub(super) const CONTACTS: usize = 12;
pub(super) const FANOUT: usize = 4;
pub(super) const MAX_ROOTS: usize = 128;
pub(super) const MAX_ADDRESS: usize = 2048;
pub(super) const ROOTS: &str = "archive-roots.json";

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum Key {
    CaptureV1([u8; 32]),
    HoldersV1(Segment),
}

#[derive(Serialize, Deserialize)]
pub(super) enum Hit {
    Visit(super::Pointer, Servers),
    Holders(super::Statements),
}

pub(super) fn prefix(bytes: &[u8; 32]) -> u64 {
    u64::from_be_bytes(*bytes.first_chunk().unwrap())
}

impl Key {
    pub(super) fn prefix(self) -> u64 {
        match self {
            Self::CaptureV1(id) => prefix(&id),
            Self::HoldersV1(segment) => {
                prefix(blake3::hash(format!("owc:day:v1:{}", segment.day).as_bytes()).as_bytes())
            }
        }
    }

    pub(super) fn closest(self, servers: &Servers) -> Vec<EndpointId> {
        nearest(self.prefix(), servers, FANOUT)
    }
}

fn nearest(target: u64, servers: &Servers, limit: usize) -> Vec<EndpointId> {
    let mut ids: Vec<_> = servers.keys().copied().collect();
    let distance = |id: &EndpointId| prefix(id.as_bytes()) ^ target;
    if ids.len() > limit {
        ids.select_nth_unstable_by_key(limit, distance);
        ids.truncate(limit);
    }
    ids.sort_unstable_by_key(distance);
    ids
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

#[derive(Default)]
pub(super) struct Directory {
    routes: BTreeMap<EndpointId, Servers>,
    pub partial: bool,
}

impl Directory {
    pub(super) async fn targets(
        &mut self,
        service: &Replication,
        target: u64,
        roots: &Servers,
    ) -> Vec<EndpointAddr> {
        let mut remaining = usize::MAX;
        self.targets_bounded(service, target, roots, &mut remaining)
            .await
    }

    pub(super) async fn targets_bounded(
        &mut self,
        service: &Replication,
        target: u64,
        roots: &Servers,
        remaining: &mut usize,
    ) -> Vec<EndpointAddr> {
        let mut candidates = nearest(target, roots, CONTACTS)
            .into_iter()
            .map(|id| (id, roots[&id].clone()))
            .collect::<Servers>();
        let mut asked = BTreeSet::new();
        for _ in 0..CONTACTS {
            let Some(peer) = nearest(target, &candidates, FANOUT)
                .into_iter()
                .find(|id| !asked.contains(id))
            else {
                break;
            };
            asked.insert(peer);
            if peer == service.endpoint.id() {
                if !service.allows(INDEX, 0) {
                    candidates.remove(&peer);
                }
                continue;
            }
            if !self.routes.contains_key(&peer) {
                if *remaining == 0 {
                    break;
                }
                let routes = match service
                    .ask_bounded(candidates[&peer].clone(), Request::Routes, remaining)
                    .await
                {
                    Ok(Reply::Routes(routes)) => bounded(peer, routes),
                    _ if *remaining == 0 => break,
                    _ => {
                        self.partial = true;
                        Servers::new()
                    }
                };
                if !routes.contains_key(&peer) {
                    service.forget(peer);
                }
                if self.routes.len() >= MAX_ROOTS {
                    self.routes.clear();
                }
                self.routes.insert(peer, routes);
            }
            let routes = &self.routes[&peer];
            if !routes.contains_key(&peer) {
                candidates.remove(&peer);
            }
            for id in nearest(target, routes, FANOUT) {
                if !asked.contains(&id) && id != service.endpoint.id() {
                    candidates.entry(id).or_insert_with(|| routes[&id].clone());
                }
            }
        }
        let closest = nearest(target, &candidates, FANOUT);
        self.partial |= closest.iter().any(|id| !asked.contains(id));
        closest
            .into_iter()
            .filter(|id| asked.contains(id))
            .map(|id| candidates[&id].clone())
            .collect()
    }
}

impl Replication {
    pub(super) fn load_roots(dir: &std::path::Path, own: EndpointId) -> Result<Servers> {
        let path = dir.join(ROOTS);
        let old = dir.join("archive-days.json");
        let roots: Servers = disk::read(&path)?;
        if !old.try_exists()? {
            return Ok(bounded(own, roots));
        }
        let days: BTreeMap<chrono::NaiveDate, Servers> = disk::read(&old)?;
        let mut contacts: Servers = days.into_values().flatten().collect();
        contacts.extend(roots);
        let next = bounded(own, contacts);
        disk::save(&path, &next)?;
        std::fs::remove_file(old)?;
        Ok(next)
    }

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

    pub(super) fn forget(&self, id: EndpointId) {
        if self.book.lock().unwrap().contains_key(&id)
            && let Err(error) = self.update_routes(Servers::new(), &[id].into())
        {
            eprintln!("owc: forgetting index contact: {error:#}");
        }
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
            if next
                .keys()
                .chain(book.keys())
                .any(|id| *id != self.endpoint.id())
            {
                self.shared()?;
            }
            disk::save(&self.dir.join(ROOTS), &next)?;
            *book = next;
        }
        Ok(())
    }

    pub(super) async fn refresh(&self, offers: &Offers) -> Result<()> {
        let own = self.endpoint.id();
        let mut servers = Servers::new();
        let mut remove = std::mem::take(&mut *self.unreachable.lock().unwrap());
        for &peer in offers.keys().filter(|id| **id != own).take(2) {
            if let Ok(Reply::Routes(routes)) = self.ask(peer.into(), Request::Routes).await {
                servers.extend(routes);
            }
        }
        for (id, offer) in offers {
            if offer.offered_roles.iter().any(|role| role == INDEX) {
                remove.remove(id);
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

    pub(super) async fn search(&self, key: Key, mut hints: Servers) -> Vec<Hit> {
        let mut servers = self.roots();
        let mut asked = BTreeSet::from([self.endpoint.id()]);
        servers.remove(&self.endpoint.id());
        let mut found = Vec::new();
        hints.remove(&self.endpoint.id());
        let directed = !hints.is_empty();
        servers.extend(hints.clone());
        for _ in 0..CONTACTS {
            let Some(peer) = hints.keys().next().copied().or_else(|| {
                key.closest(&servers)
                    .into_iter()
                    .find(|id| !asked.contains(id))
            }) else {
                break;
            };
            hints.remove(&peer);
            let addr = servers[&peer].clone();
            asked.insert(peer);
            let Ok(Reply::Found(mut routes, answer)) = self.ask(addr, Request::Find(key)).await
            else {
                servers.remove(&peer);
                self.forget(peer);
                continue;
            };
            if routes.len() <= FANOUT {
                routes.retain(|id, addr| addr.id == *id && !asked.contains(id));
                servers.extend(routes);
            }
            if let Some(reply) = answer {
                if let Hit::Visit(_, days) = &reply
                    && (days.len() > super::INDEX_COPIES
                        || days.iter().any(|(id, addr)| addr.id != *id))
                {
                    continue;
                }
                if matches!(&reply, Hit::Holders(s) if s.is_empty()) {
                    continue;
                }
                found.push(reply);
                if found.len() == super::INDEX_COPIES || (directed && hints.is_empty()) {
                    break;
                }
            }
        }
        found
    }

    pub(super) async fn find(&self, key: Key) -> Reply {
        let servers = self.roots();
        let routes = key
            .closest(&servers)
            .into_iter()
            .map(|id| (id, servers[&id].clone()))
            .collect();
        let answer = if self.allows(INDEX, 0) {
            match key {
                Key::CaptureV1(id) => self.lookup(id).await.ok().flatten().map(|(p, mut days)| {
                    if let Ok(history) = disk::read::<super::History>(&self.history(p.segment))
                        && !history.indexes.is_empty()
                    {
                        days = history
                            .indexes
                            .into_iter()
                            .take(super::INDEX_COPIES)
                            .map(|id| (id, servers.get(&id).cloned().unwrap_or_else(|| id.into())))
                            .collect();
                    }
                    Hit::Visit(p, days)
                }),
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
