mod capture;
mod chunks;
mod crawl;
mod crawls;
mod disk;
mod disk_level;
mod dispatch;
mod dispatcher;
pub(crate) mod fleet;
pub(crate) mod health;
mod keep;
pub(crate) mod management;
mod proofs;
mod protocol;
mod recommend;
pub(crate) mod reports;
mod routes;
mod segments;
mod sql;
pub(crate) use sql::Running;
mod status;
mod transfer;
pub(crate) mod uptime;
pub(crate) mod views;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use anyhow::{Result, ensure};
use chrono::NaiveDate;
use iroh::Endpoint;
#[cfg(test)]
use iroh::EndpointId;
use iroh_blobs::{Hash, store::fs::FsStore};
use owc_crawl::CrawlStore;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, OnceCell, Semaphore};

use crate::{
    contribution::{Capacity, Limits, Settings},
    network::Network,
};
use disk::Reservation;
pub(crate) use protocol::ALPN;
use protocol::{Reply, Request, Session};

const LIVE_BYTES: usize = 128 << 20;
const INDEX_MEASURED_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
struct SealedChunk {
    day: NaiveDate,
    hash: Hash,
}

pub(crate) struct RunningPeer {
    crawls: Arc<crawls::Crawls>,
    views: Arc<views::Views>,
    keep: keep::Keep,
    segment_writes: Arc<Mutex<BTreeMap<String, u64>>>,
    dispatch: Arc<dispatch::Store>,
    dir: PathBuf,
    endpoint: Endpoint,
    requests: protocol::Requests,
    peer_reports: Mutex<reports::Reports>,
    pub(crate) compare_board_now: Notify,
    pub(crate) repair_board_now: Notify,
    pub(crate) board_changed: Notify,
    pub(crate) board_matched: Notify,
    pub(crate) report_changed: Notify,
    pub(crate) peer_report_posted: Notify,
    pub active_crawls: management::ActiveCrawls,
    pub limits_changed: Notify,
    leaving: AtomicBool,
    moving_away: AtomicBool,
    own_files: Mutex<BTreeMap<Hash, bool>>,
    data_centre: AtomicBool,
    pub(crate) deletion: Notify,
    pub(crate) settings: Settings,
    inspections: Arc<Semaphore>,
    pub fleets: Arc<fleet::Fleets>,
    policy: crate::release::Settings,
    secret: [u8; 32],
    cache: OnceCell<FsStore>,
    pauses: proofs::Pauses,
    helper: OnceLock<Box<dyn crawl::Helper>>,
    #[cfg(test)]
    capacity: OnceLock<Capacity>,
    fetching: crawl::FetchSlots,
    dials: Arc<Semaphore>,
    pub writer: OnceLock<Weak<CrawlStore>>,
    pub(crate) own_contribution: Mutex<owc_control::Contribution>,
    pub(crate) clock: Mutex<crate::browser::Clock>,
    pub(crate) uptime: Mutex<uptime::Uptime>,
    disk_level: Mutex<disk_level::DiskLevel>,
    held: Mutex<Option<owc_ranking::Held>>,
    pub(crate) browser_recheck: Notify,
    pub(crate) browser: tokio::sync::watch::Sender<owc_control::BrowserCheck>,
    pub neighbours: Mutex<crate::discovery::Neighbours>,
    checked: Mutex<BTreeMap<SealedChunk, (disk::Stamp, tokio::time::Instant)>>,
    chunks: chunks::Chunks,
    pub(crate) live_bytes: Arc<Semaphore>,
    used: Arc<AtomicU64>,
    index_bytes: AtomicU64,
    uploaded: AtomicU64,
    pub open: AtomicU64,
    pub changed: Notify,
    sql: sql::Service,
    #[cfg(test)]
    claims_everything: AtomicBool,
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

impl fmt::Debug for RunningPeer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunningPeer")
            .field("peer", &self.endpoint.id())
            .finish()
    }
}

impl RunningPeer {
    pub(crate) fn archive_now(&self) -> std::time::SystemTime {
        std::time::SystemTime::UNIX_EPOCH + self.report_now().0
    }

    pub(crate) fn browser_check(&self) -> owc_control::BrowserCheck {
        drop(self.read_clock());
        self.browser.borrow().clone()
    }

    pub(crate) fn is_leaving(&self) -> bool {
        self.leaving.load(Ordering::Acquire)
    }

    pub(crate) fn peer_lock(&self) -> Option<owc_control::PeerLock> {
        if self.fleets.removed(self.endpoint.id()) {
            return Some(owc_control::PeerLock::removed_from_network());
        }
        self.browser_check().effective_lock()
    }

    pub(crate) fn lock_refusal(&self) -> String {
        if let Some(lock) = self.peer_lock() {
            return lock.refusal();
        }
        self.browser_check().refusal()
    }

    pub(crate) async fn first_browser_check(&self) {
        if self.fleets.removed(self.endpoint.id()) {
            return;
        }
        let _ = self
            .browser
            .subscribe()
            .wait_for(|check| check.checked_at.is_some())
            .await;
        while self.renders_pages()
            && !self.own_report_renders_pages()
            && !self.fleets.removed(self.endpoint.id())
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    pub(crate) fn board_readiness(&self) -> (bool, Option<owc_control::LockReason>) {
        if self.fleets.removed(self.endpoint.id()) {
            return (false, Some(owc_control::LockReason::RemovedFromNetwork));
        }
        drop(self.read_clock());
        let check = self.browser.borrow();
        if check.complete() {
            (true, None)
        } else {
            (false, check.effective_lock().map(|lock| lock.reason))
        }
    }

    pub(crate) fn renders_pages(&self) -> bool {
        self.board_readiness().0
    }

    #[cfg(test)]
    pub(crate) fn set_browser_check(&self, check: owc_control::BrowserCheck) {
        let next = if check.complete() {
            (true, None)
        } else {
            (false, check.effective_lock().map(|lock| lock.reason))
        };
        let changed = self.board_readiness() != next;
        self.browser.send_replace(check);
        if changed {
            self.revise_report();
        }
    }
}

impl RunningPeer {
    pub fn open(
        dir: &Path,
        network: &Network,
        endpoint: Endpoint,
        fleets: Arc<fleet::Fleets>,
    ) -> Result<Self> {
        let clock = crate::browser::Clock::default();
        #[cfg(test)]
        let policy = network.test_settings;
        #[cfg(not(test))]
        let policy = crate::release::settings().map_err(anyhow::Error::msg)?;
        let uptime = uptime::Uptime::open(dir, &clock, policy.uptime_days);
        let segments = segments::inventory(dir)?;
        let (crawls, size) = crawls::Crawls::open(dir)?;
        let (views, views_size) = views::Views::open(dir)?;
        let index_bytes = disk::index_bytes(dir)?;
        let dispatch = Arc::new(dispatch::Store::default());
        let used = index_bytes
            + size
            + views_size
            + disk::stored(dir)?
            + dispatch.inventory(dir, true, network.network_id())?.0
            + segments.values().sum::<u64>();
        if let Ok(mut limits) = Limits::read(dir)
            && limits.disk_bytes == Some(0)
        {
            limits.disk_bytes = None;
            disk::save(&dir.join("contribution.json"), &limits)?;
            tracing::warn!(
                "An earlier removal left storage at zero. This computer now offers the recommended storage."
            );
        }
        let storage_baseline = Capacity::measure(dir).storage_recommendation(used);
        let running_peer = Self {
            crawls,
            views,
            dir: dir.to_owned(),
            peer_reports: Mutex::default(),
            compare_board_now: Notify::new(),
            repair_board_now: Notify::new(),
            board_changed: Notify::new(),
            board_matched: Notify::new(),
            report_changed: Notify::new(),
            peer_report_posted: Notify::new(),
            clock: Mutex::new(clock),
            uptime: Mutex::new(uptime),
            disk_level: Mutex::new(disk_level::DiskLevel::open(dir)),
            held: Mutex::default(),
            browser_recheck: Notify::new(),
            browser: tokio::sync::watch::Sender::new(owc_control::BrowserCheck {
                version: owc_browser::pin().version.into(),
                ..Default::default()
            }),
            keep: keep::Keep::new(),
            segment_writes: Arc::new(Mutex::new(segments)),
            dispatch,
            requests: protocol::Requests::new(&endpoint, fleets.clone(), network.membership_key())?,
            endpoint,
            fleets,
            active_crawls: Default::default(),
            limits_changed: Notify::new(),
            leaving: AtomicBool::new(false),
            moving_away: AtomicBool::new(false),
            own_files: Mutex::default(),
            data_centre: AtomicBool::default(),
            deletion: Notify::new(),
            settings: Settings::new(dir, storage_baseline),
            inspections: Arc::new(Semaphore::new(4)),
            policy,
            secret: network.membership_key(),
            cache: OnceCell::new(),
            pauses: Default::default(),
            helper: OnceLock::new(),
            #[cfg(test)]
            capacity: OnceLock::new(),
            fetching: crawl::FetchSlots::default(),
            dials: Arc::new(Semaphore::new(routes::FANOUT)),
            writer: OnceLock::new(),
            own_contribution: Mutex::default(),
            neighbours: Mutex::default(),
            checked: Mutex::default(),
            chunks: chunks::Chunks::open(dir),
            live_bytes: Arc::new(Semaphore::new(LIVE_BYTES)),
            used: Arc::new(AtomicU64::new(used)),
            index_bytes: AtomicU64::new(index_bytes),
            uploaded: AtomicU64::default(),
            open: AtomicU64::default(),
            changed: Notify::new(),
            sql: Default::default(),
            #[cfg(test)]
            claims_everything: AtomicBool::default(),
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
        };
        running_peer.keep.resume_copying(dir);
        running_peer.resume_displaced().unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot read which tables were dropped");
        });
        running_peer.load_board();
        Ok(running_peer)
    }

    pub(crate) fn contribution_from(
        &self,
        capacity: &Capacity,
        limits: &Limits,
        country: Option<String>,
    ) -> owc_control::Contribution {
        capacity.contribution(limits, self.settings.storage_baseline(), country)
    }

    pub(crate) fn local_contribution(
        &self,
        limits: &Limits,
        country: Option<String>,
    ) -> owc_control::Contribution {
        #[cfg(test)]
        if let Some(capacity) = self.capacity.get() {
            return self.contribution_from(capacity, limits, country);
        }
        self.contribution_from(&Capacity::measure(&self.dir), limits, country)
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
        tokio::join!(
            self.keep.run(self),
            self.run_dispatch(),
            self.follow_crawls(),
            self.keep_measuring_index(),
            self.check_chunks(),
            self.mend_chunks()
        );
    }

    async fn keep_measuring_index(&self) {
        loop {
            tokio::time::sleep(INDEX_MEASURED_EVERY).await;
            if let Err(error) = self.measure_index().await {
                tracing::warn!(error = format!("{error:#}"), "measuring the index failed");
            }
        }
    }

    async fn measure_index(&self) -> Result<()> {
        let dir = self.dir.clone();
        let now = protocol::blocking(move || disk::index_bytes(&dir)).await??;
        let before = self.index_bytes.swap(now, Ordering::Relaxed);
        keep::account(&self.used, (before, now));
        Ok(())
    }

    pub fn resources(&self) -> (Option<u64>, Option<u64>) {
        let speed = self.uploaded.load(Ordering::Relaxed);
        (
            (speed > 0).then_some(speed),
            owc_sql::resources::disk(&self.dir),
        )
    }

    fn reserve(&self, bytes: u64) -> Result<Reservation> {
        Reservation::new(&self.used, &self.settings, bytes)
    }

    async fn local(&self, chunk: SealedChunk) -> Result<(PathBuf, u64)> {
        let path = chunk.path(&self.dir);
        let stamp = disk::Stamp::read(&path)?;
        if let Ok(writer) = self.archive_writer() {
            ensure!(
                !writer.with_store(|s| s.file_damaged(&path)),
                "damaged archive"
            );
        }
        let checked = self.checked.lock().unwrap().get(&chunk).cloned();
        if checked.is_some_and(|(checked, _)| checked == stamp) {
            return Ok((path, stamp.size()));
        }
        let network_id = self.fleets.own.binding.network_id;
        let file = path.clone();
        let checked = protocol::blocking(move || chunk.check(&file, network_id))
            .await?
            .inspect_err(|error| {
                if disk::damaged_content(error) {
                    self.note_damage(chunk, Some(stamp.clone()));
                }
            })?;
        ensure!(stamp == checked);
        owc_store::sync_dir(path.parent().unwrap())?;
        self.note_read(chunk, checked);
        Ok((path, stamp.size()))
    }
}

#[cfg(test)]
mod tests;
