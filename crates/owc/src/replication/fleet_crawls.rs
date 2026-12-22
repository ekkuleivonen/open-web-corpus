use super::{
    Replication, Reservation, disk,
    fleet::updates::{MAX_RETRY, PACE},
    protocol::{MAX_METADATA, blocking},
};
use anyhow::{Result, ensure};
use futures::{StreamExt, stream};
use iroh::EndpointId;
use owc_control::{CrawlStatus, FleetCrawl};
use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    sync::{Arc, Mutex, atomic::Ordering},
};
use tokio::sync::Notify;

const FILE: &str = "fleet-crawls.json";
const MAX_CRAWLS: usize = 1024;

pub(super) struct FleetCrawls {
    entries: Mutex<Vec<FleetCrawl>>,
    size: std::sync::atomic::AtomicU64,
    changed: Notify,
}

fn validate(entries: &[FleetCrawl], fleet: &str) -> Result<()> {
    ensure!(entries.len() <= MAX_CRAWLS, "fleet crawl list is full");
    for item in entries {
        ensure!(item.fleet_id == fleet, "crawl belongs to another fleet");
        ensure!(
            item.starter
                .as_ref()
                .is_none_or(|s| s.parse::<EndpointId>().is_ok()),
            "invalid starter ID"
        );
        ensure!(
            !item
                .pattern
                .iter()
                .chain(item.from.iter())
                .any(|s| s.chars().any(char::is_control)),
            "invalid crawl address"
        );
        for part in [&item.site, &item.name] {
            ensure!(
                (1..=256).contains(&part.len())
                    && !part.contains('/')
                    && !part.chars().any(char::is_control),
                "invalid crawl key"
            );
        }
    }
    Ok(())
}

impl FleetCrawls {
    pub(super) fn open(dir: &Path, fleet: EndpointId) -> Result<(Arc<Self>, u64)> {
        let path = dir.join(FILE);
        let size = if path.try_exists()? {
            fs::metadata(&path)?.len()
        } else {
            0
        };
        ensure!(size <= MAX_METADATA as u64, "fleet crawl list is too large");
        let entries: Vec<FleetCrawl> = disk::read(&path)?;
        validate(&entries, &fleet.to_string())?;
        Ok((
            Arc::new(Self {
                entries: Mutex::new(entries),
                size: std::sync::atomic::AtomicU64::new(size),
                changed: Notify::new(),
            }),
            size,
        ))
    }
}

impl Replication {
    pub(crate) fn list_crawls(&self) -> Result<Vec<FleetCrawl>> {
        ensure!(
            self.fleets.in_my_fleet(self.endpoint.id()),
            "Not in this fleet."
        );
        Ok(self.fleet_crawls.entries.lock().unwrap().clone())
    }

    pub(super) async fn merge_crawls(
        &self,
        peer: EndpointId,
        incoming: Vec<FleetCrawl>,
    ) -> Result<()> {
        let fleets = self.fleets.clone();
        ensure!(fleets.in_my_fleet(peer));
        validate(&incoming, &fleets.own.binding.fleet_id.to_string())?;
        let fleet_crawls = self.fleet_crawls.clone();
        let used = self.used.clone();
        let settings = self.settings.clone();
        blocking(move || {
            fleets.while_member(peer, || {
                let mut merged = fleet_crawls.entries.lock().unwrap().clone();
                merged.extend(incoming);
                merged.sort_unstable_by(|a, b| {
                    (&a.site, &a.name)
                        .cmp(&(&b.site, &b.name))
                        .then_with(|| b.starter.is_some().cmp(&a.starter.is_some()))
                        .then_with(|| b.cmp(a))
                });
                merged.dedup_by(|a, b| a.site == b.site && a.name == b.name);
                merged.sort_by_key(|b| std::cmp::Reverse(b.began));
                if merged == *fleet_crawls.entries.lock().unwrap() {
                    return Ok(());
                }
                let path = settings.dir.join(FILE);
                let bytes = serde_json::to_vec(&merged)
                    .map_err(|e| e.to_string())?
                    .len();
                if merged.len() > MAX_CRAWLS || bytes > MAX_METADATA {
                    return Err("fleet crawl list is full".into());
                }
                let reservation =
                    Reservation::new(&used, &settings, bytes as u64).map_err(|e| e.to_string())?;
                disk::save(&path, &merged).map_err(|e| e.to_string())?;
                reservation.commit(bytes as u64);
                let old = fleet_crawls.size.swap(bytes as u64, Ordering::Relaxed);
                used.fetch_sub(old, Ordering::Relaxed);
                *fleet_crawls.entries.lock().unwrap() = merged;
                fleet_crawls.changed.notify_one();
                Ok(())
            })
        })
        .await?
        .map_err(anyhow::Error::msg)
    }

    pub(super) async fn remember_start(
        &self,
        site: &str,
        crawl: &owc_store::SavedCrawl,
    ) -> Result<()> {
        self.merge_crawls(
            self.endpoint.id(),
            vec![FleetCrawl {
                site: site.into(),
                name: crawl.name.clone(),
                pattern: Some(crawl.pattern.clone()),
                from: Some(crawl.from.clone()),
                limit: Some(crawl.limit),
                began: Some(crawl.began),
                starter: Some(self.endpoint.id().to_string()),
                fleet_id: self.fleets.own.binding.fleet_id.to_string(),
            }],
        )
        .await
    }

    pub(crate) async fn watch_crawl(&self, key: &str) -> Result<CrawlStatus> {
        let status = self.crawl_status(key).await?;
        self.merge_crawls(
            self.endpoint.id(),
            vec![FleetCrawl {
                site: status.site.clone(),
                name: status.name.clone(),
                pattern: status.pattern.clone(),
                from: status.from.clone(),
                limit: status.limit,
                began: status.began,
                starter: None,
                fleet_id: self.fleets.own.binding.fleet_id.to_string(),
            }],
        )
        .await?;
        Ok(status)
    }

    pub(crate) fn fleet_neighbour_changed(&self, peer: EndpointId) {
        if self.fleets.in_my_fleet(peer) {
            self.fleet_crawls.changed.notify_one();
            self.fleet_views.changed.notify_one();
        }
    }

    fn own_fleet_peers(&self) -> BTreeSet<EndpointId> {
        self.fleets
            .known_peers()
            .into_iter()
            .filter_map(|(peer, fleet, removed)| {
                (!removed
                    && fleet == self.fleets.own.binding.fleet_id
                    && peer != self.endpoint.id())
                .then_some(peer)
            })
            .collect()
    }

    pub(super) async fn sync_fleet_state<F, Fut>(
        &self,
        kind: &'static str,
        changed: &Notify,
        mut sync: F,
    ) where
        F: FnMut(EndpointId) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        let mut membership = self.fleets.updates.subscribe();
        'refresh: while !self.fleets.removed(self.endpoint.id()) {
            let _ = membership.borrow_and_update();
            let mut known_fleet_peers = self.own_fleet_peers();
            let mut peers: Vec<_> = known_fleet_peers.iter().copied().collect();
            let mut delay = PACE;
            let mut logged_failure = false;
            while !peers.is_empty() {
                let results: Vec<(EndpointId, Option<anyhow::Error>)> = stream::iter(peers)
                    .map(|peer| {
                        let fut = sync(peer);
                        async move { (peer, fut.await.err()) }
                    })
                    .buffer_unordered(super::routes::FANOUT)
                    .collect()
                    .await;
                let mut retry = Vec::new();
                for (peer, err) in results {
                    if let Some(err) = err {
                        let msg = err.to_string();
                        if (!logged_failure || msg.contains("full"))
                            && let Some(helper) = self.helper.get()
                        {
                            helper.logs().write(
                                owc_logs::Line::new("fleet_sync_failed")
                                    .text("kind", kind)
                                    .text("peer", peer)
                                    .text("reason", &msg),
                            );
                            logged_failure = true;
                        }
                        retry.push(peer);
                    }
                }
                peers = retry;
                let deadline = tokio::time::Instant::now() + delay;
                while !peers.is_empty() {
                    tokio::select! {
                        _ = changed.notified() => continue 'refresh,
                        _ = membership.changed() => {
                            peers.retain(|&peer| self.fleets.in_my_fleet(peer));
                            let current = self.own_fleet_peers();
                            if current.iter().any(|peer| !known_fleet_peers.contains(peer)) {
                                continue 'refresh;
                            }
                            known_fleet_peers = current;
                        }
                        _ = tokio::time::sleep_until(deadline) => break,
                    }
                }
                delay = (delay * 2).min(MAX_RETRY);
            }
            loop {
                tokio::select! {
                    _ = changed.notified() => break,
                    _ = membership.changed() => {
                        if self.fleets.removed(self.endpoint.id()) {
                            break;
                        }
                        let current = self.own_fleet_peers();
                        if current.iter().any(|peer| !known_fleet_peers.contains(peer)) {
                            break;
                        }
                        known_fleet_peers = current;
                    }
                }
            }
        }
    }

    pub(super) async fn share_crawls(&self) {
        self.sync_fleet_state("fleet_crawls", &self.fleet_crawls.changed, |peer| {
            self.sync_crawls(peer)
        })
        .await;
    }
}
