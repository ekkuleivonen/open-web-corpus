use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use futures::{StreamExt, stream};
use owc_control::Offer;
use tokio::time::{MissedTickBehavior, interval};

use super::*;

type Offers = BTreeMap<EndpointId, Offer>;

fn willing(offer: &Offer, role: &str, bytes: u64) -> bool {
    offer.offered_roles.iter().any(|s| s == role)
        && offer.disk_bytes.is_some_and(|space| space >= bytes)
}

impl Replication {
    pub async fn run(&self, offers: impl Fn() -> Offers) {
        let mut periodic = interval(Duration::from_secs(60));
        periodic.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = periodic.tick() => {}
                _ = self.changed.notified() => {}
            }
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let generation = self.generation.load(Ordering::Relaxed);
            if let Some(status) = self.status.lock().unwrap().as_mut() {
                status.unknown += status.protected;
                status.protected = 0;
            }
            let offers = offers();
            let checked = self
                .maintain(&offers, now)
                .await
                .inspect_err(|error| eprintln!("owc: archive protection: {error:#}"));
            let mut status = self.status.lock().unwrap();
            if self.generation.load(Ordering::Relaxed) == generation {
                *status = checked.ok();
            }
        }
    }

    pub(super) async fn maintain(&self, offers: &Offers, now: u64) -> Result<ArchiveStatus> {
        let mut status = ArchiveStatus::default();
        let segments = disk::inventory(&self.dir)?;
        self.unreachable.lock().unwrap().clear();
        self.reliable
            .lock()
            .unwrap()
            .retain(|id| offers.contains_key(id));
        for &peer in offers
            .keys()
            .filter(|id| **id != self.endpoint.id())
            .take(2)
        {
            if let Ok(Reply::Routes(routes)) = self.ask(peer.into(), Request::Routes).await {
                self.routes(routes)?;
            }
        }
        for segment in segments {
            if let Err(error) = self.repair(offers, segment, now, &mut status).await {
                eprintln!("owc: {} {}: {error:#}", segment.day, segment.hash);
                status.unknown += 1;
            }
        }
        Ok(status)
    }

    async fn sync(
        &self,
        segment: Segment,
        offers: &Offers,
        history: &mut History,
        now: u64,
    ) -> Result<Servers> {
        let holders = &mut history.holders;
        let indexes = &mut history.indexes;
        let wait_for_index = !indexes.is_empty()
            && now.saturating_sub(history.index_offline_since.unwrap_or(now))
                < u64::from(self.policy.offline_grace_seconds);
        let mut candidates = self
            .book
            .lock()
            .unwrap()
            .get(&segment.day)
            .cloned()
            .unwrap_or_default();
        for (id, offer) in offers {
            if willing(offer, INDEX, 1) {
                candidates.entry(*id).or_insert_with(|| (*id).into());
            }
        }
        let mut candidates: Vec<_> = candidates.into_values().collect();
        candidates.sort_by_key(|addr| {
            (
                !indexes.contains(&addr.id),
                !offers.get(&addr.id).is_some_and(|o| willing(o, INDEX, 1)),
                Hash::new(format!("{}:{}", segment.day, addr.id)),
            )
        });
        let mut servers = Servers::new();
        for addr in candidates.into_iter().take(4) {
            let peer = addr.id;
            if wait_for_index && servers.is_empty() && !indexes.contains(&peer) {
                break;
            }
            let (server, found) = if peer == self.endpoint.id() {
                let Ok(found) = self.index(segment, holders.clone()) else {
                    continue;
                };
                (self.endpoint.addr(), found)
            } else {
                let Ok(Reply::Index(server, found)) = self
                    .ask(addr, Request::Index(segment, holders.clone()))
                    .await
                else {
                    continue;
                };
                if server.id != peer
                    || self.verify(segment, &found).is_err()
                    || !found.contains_key(&self.endpoint.id())
                {
                    continue;
                }
                (server, found)
            };
            servers.insert(peer, server);
            for (id, receipt) in found {
                holders.entry(id).or_insert(receipt);
            }
            if servers.len() == INDEX_COPIES {
                break;
            }
        }
        if servers.is_empty() {
            history.index_offline_since.get_or_insert(now);
        } else {
            history.index_offline_since = None;
            self.routes([(segment.day, servers.clone())].into())?;
            *indexes = servers.keys().copied().collect();
        }
        Ok(servers)
    }

    async fn repair(
        &self,
        offers: &Offers,
        segment: Segment,
        now: u64,
        status: &mut ArchiveStatus,
    ) -> Result<()> {
        let own = self.endpoint.id();
        let (_, size) = self.local(segment).await?;
        let path = self.history(segment);
        let mut history: History = disk::read(&path)?;
        self.verify(segment, &history.holders)?;
        history.holders.insert(own, self.receipt(segment));
        let mut servers = self.sync(segment, offers, &mut history, now).await?;
        let holders = &mut history.holders;
        let mut live = BTreeSet::from([own]);
        let mut waiting = 0;
        let mut refresh = false;
        let probes = stream::iter(holders.clone())
            .filter(|(id, _)| std::future::ready(*id != own))
            .map(|(id, receipt)| async move {
                (id, self.ask(receipt.addr, Request::Check(segment)).await)
            })
            .buffer_unordered(4);
        tokio::pin!(probes);
        while let Some((id, reply)) = probes.next().await {
            self.reliable.lock().unwrap().remove(&id);
            match reply {
                Ok(Reply::Held(receipt)) if self.valid(segment, id, &receipt) => {
                    history.offline.remove(&id);
                    live.insert(id);
                    self.reliable.lock().unwrap().insert(id);
                    refresh |= holders[&id] != receipt;
                    holders.insert(id, receipt);
                }
                Ok(Reply::Missing) => {
                    history.offline.remove(&id);
                }
                _ => {
                    let since = *history.offline.entry(id).or_insert(now);
                    if now.saturating_sub(since) < u64::from(self.policy.offline_grace_seconds) {
                        waiting += 1;
                    }
                }
            }
        }
        let goal = usize::from(self.policy.copies.get());
        if live.len() + waiting < goal && self.allows(ARCHIVE, 0) {
            let mut available: Vec<_> = offers
                .iter()
                .filter(|(id, offer)| {
                    !live.contains(*id)
                        && !history.offline.contains_key(*id)
                        && willing(offer, ARCHIVE, size)
                })
                .collect();
            {
                let reliable = self.reliable.lock().unwrap();
                available.sort_by_key(|(id, offer)| {
                    (
                        !reliable.contains(*id),
                        holders.contains_key(*id),
                        Reverse(offer.disk_bytes),
                        **id,
                    )
                });
            }
            for (&id, _) in available {
                self.reliable.lock().unwrap().remove(&id);
                let result = self
                    .ask(
                        id.into(),
                        Request::Keep(segment, size, holders.clone(), servers.clone()),
                    )
                    .await;
                let reply = match result {
                    Ok(reply) => reply,
                    Err(_) => match self.ask(id.into(), Request::Check(segment)).await {
                        Ok(reply) => reply,
                        Err(_) => continue,
                    },
                };
                if let Reply::Held(receipt) = reply
                    && self.valid(segment, id, &receipt)
                {
                    live.insert(id);
                    self.reliable.lock().unwrap().insert(id);
                    holders.insert(id, receipt);
                    refresh = true;
                    if live.len() + waiting >= goal {
                        break;
                    }
                }
            }
        }
        disk::save(&path, &history)?;
        if refresh && !servers.is_empty() {
            servers = self.sync(segment, offers, &mut history, now).await?;
            disk::save(&path, &history)?;
        }
        status.offline_copies += waiting as u64;
        if servers.is_empty() {
            status.unknown += 1;
        } else if live.len() >= goal {
            status.protected += 1;
        } else {
            status.under_replicated += 1;
        }
        Ok(())
    }

    fn valid(&self, segment: Segment, peer: EndpointId, receipt: &Receipt) -> bool {
        receipt.addr.id == peer
            && peer
                .verify(&self.message(segment, &receipt.addr), &receipt.signature)
                .is_ok()
    }
}
