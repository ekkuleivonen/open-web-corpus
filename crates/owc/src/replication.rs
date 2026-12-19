mod capture;
mod crawl;
mod disk;
pub(crate) mod fleet;
pub(crate) mod health;
mod keep;
mod keeper;
pub(crate) mod management;
mod protocol;
mod recommend;
pub(crate) mod reports;
mod routes;
mod sql;
pub(crate) use sql::Running;
mod transfer;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicU64, Ordering},
};

use anyhow::{Result, ensure};
use chrono::NaiveDate;
use iroh::{Endpoint, EndpointAddr, EndpointId};
use iroh_blobs::{Hash, store::fs::FsStore};
use owc_crawl::CrawlStore;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, OnceCell, Semaphore};

use crate::{
    contribution::{Capacity, Limits},
    network::{Network, Protection},
};
use disk::Reservation;
pub(crate) use protocol::ALPN;
use protocol::{Reply, Request, Session};

const LIVE_BYTES: usize = 128 << 20;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
struct Segment {
    day: NaiveDate,
    hash: Hash,
}

pub(crate) struct Replication {
    keep: keep::Keep,
    dir: PathBuf,
    endpoint: Endpoint,
    requests: protocol::Requests,
    contribution_reports: Mutex<reports::Reports>,
    pub(crate) compare_board_now: Notify,
    pub(crate) board_changed: Notify,
    report_changed: Notify,
    pub(crate) peer_report_posted: Notify,
    pub active_crawls: management::ActiveCrawls,
    pub limits_changed: Notify,
    inspections: Arc<Semaphore>,
    pub fleets: Arc<fleet::Fleets>,
    policy: Protection,
    secret: [u8; 32],
    cache: OnceCell<FsStore>,
    helper: OnceLock<Box<dyn crawl::Helper>>,
    #[cfg(test)]
    capacity: OnceLock<Capacity>,
    fetching: tokio::sync::Mutex<()>,
    dials: Arc<Semaphore>,
    pub writer: OnceLock<Weak<CrawlStore>>,
    pub(crate) own_contribution: Mutex<owc_control::Contribution>,
    pub(crate) contacts_changed: Notify,
    pub neighbours: Mutex<crate::discovery::Neighbours>,
    inviter: Option<EndpointAddr>,
    unreachable: Mutex<BTreeSet<EndpointId>>,
    checked: Mutex<BTreeMap<Segment, disk::Stamp>>,
    pub(crate) live_bytes: Arc<Semaphore>,
    used: Arc<AtomicU64>,
    uploaded: AtomicU64,
    pub open: AtomicU64,
    pub changed: Notify,
    sql: sql::Service,
    #[cfg(test)]
    lose_acceptance: AtomicBool,
    #[cfg(test)]
    reply_gate: tokio::sync::Mutex<()>,
    #[cfg(test)]
    reached_gate: Notify,
    #[cfg(test)]
    lookups: Mutex<Vec<(EndpointId, usize)>>,
    #[cfg(test)]
    traffic: Mutex<Vec<(EndpointId, usize)>>,
}

impl fmt::Debug for Replication {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Replication")
            .field("peer", &self.endpoint.id())
            .finish()
    }
}

impl Replication {
    pub fn open(
        dir: &Path,
        network: &Network,
        endpoint: Endpoint,
        fleets: Arc<fleet::Fleets>,
    ) -> Result<Self> {
        Ok(Self {
            dir: dir.to_owned(),
            contribution_reports: Mutex::default(),
            compare_board_now: Notify::new(),
            board_changed: Notify::new(),
            report_changed: Notify::new(),
            peer_report_posted: Notify::new(),
            keep: keep::Keep::new(),
            requests: protocol::Requests::new(&endpoint, fleets.clone(), network.membership_key())?,
            endpoint,
            fleets,
            active_crawls: Default::default(),
            limits_changed: Notify::new(),
            inspections: Arc::new(Semaphore::new(4)),
            policy: network.protection,
            secret: network.membership_key(),
            cache: OnceCell::new(),
            helper: OnceLock::new(),
            #[cfg(test)]
            capacity: OnceLock::new(),
            fetching: tokio::sync::Mutex::new(()),
            dials: Arc::new(Semaphore::new(routes::FANOUT)),
            writer: OnceLock::new(),
            own_contribution: Mutex::default(),
            contacts_changed: Notify::new(),
            neighbours: Mutex::default(),
            inviter: network
                .bootstrap
                .as_ref()
                .map(|ticket| ticket.endpoint_addr().clone()),
            unreachable: Mutex::default(),
            checked: Mutex::default(),
            live_bytes: Arc::new(Semaphore::new(LIVE_BYTES)),
            used: Arc::new(AtomicU64::new(disk::stored(dir)?)),
            uploaded: AtomicU64::default(),
            open: AtomicU64::default(),
            changed: Notify::new(),
            sql: Default::default(),
            #[cfg(test)]
            lose_acceptance: AtomicBool::default(),
            #[cfg(test)]
            reply_gate: tokio::sync::Mutex::default(),
            #[cfg(test)]
            reached_gate: Notify::new(),
            #[cfg(test)]
            lookups: Mutex::default(),
            #[cfg(test)]
            traffic: Mutex::default(),
        })
    }

    pub(crate) fn local_contribution(
        &self,
        limits: &Result<Limits, String>,
        country: Option<String>,
    ) -> owc_control::Contribution {
        let Ok(limits) = limits else {
            return owc_control::Contribution::default();
        };
        #[cfg(test)]
        if let Some(capacity) = self.capacity.get() {
            return capacity.contribution(limits, country);
        }
        Capacity::measure(&self.dir).contribution(limits, country)
    }

    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }

    pub fn archive_sealed(&self, site: Option<&str>) {
        if let Some(site) = site {
            self.keep.changed(site);
        }
    }
    pub async fn run(&self) {
        self.keep.run(self).await;
    }
    pub fn resources(&self) -> (Option<u64>, Option<u64>) {
        let speed = self.uploaded.load(Ordering::Relaxed);
        (
            (speed > 0).then_some(speed),
            crate::contribution::disk(&self.dir),
        )
    }

    fn reserve(&self, bytes: u64) -> Result<Reservation> {
        Reservation::new(&self.used, &self.dir, bytes)
    }

    fn may_share(&self) -> bool {
        Limits::read(&self.dir).is_ok()
    }
    async fn local(&self, segment: Segment) -> Result<(PathBuf, u64)> {
        let original = segment.path(&self.dir, "archive");
        let path = if original.try_exists()? {
            original
        } else {
            segment.path(&self.dir, "replicas")
        };
        let stamp = disk::Stamp::read(&path)?;
        if self.checked.lock().unwrap().get(&segment) == Some(&stamp) {
            return Ok((path, stamp.size()));
        }
        let network_id = self.fleets.own.binding.network_id;
        let file = path.clone();
        let checked = protocol::blocking(move || segment.check(&file, network_id)).await??;
        ensure!(stamp == checked);
        std::fs::File::open(path.parent().unwrap())?.sync_all()?;
        self.checked.lock().unwrap().insert(segment, checked);
        Ok((path, stamp.size()))
    }
}

#[cfg(test)]
mod tests;
