mod capture;
mod catchup;
mod crawl;
mod disk;
pub(crate) mod fleet;
pub(crate) mod health;
mod index;
mod keep;
mod keeper;
mod live;
mod maintain;
pub(crate) mod management;
mod parsed;
mod protocol;
mod recommend;
mod records;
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
use iroh::{Endpoint, EndpointAddr, EndpointId, Signature};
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

pub(crate) const ARCHIVE: &str = "storage:archive";
const INDEX: &str = "storage:index";
const LIVE_BYTES: usize = 128 << 20;
const INDEX_COPIES: usize = 2;

type Servers = BTreeMap<EndpointId, EndpointAddr>;
type Statements = BTreeMap<EndpointId, Statement>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
struct Segment {
    day: NaiveDate,
    hash: Hash,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Statement {
    addr: EndpointAddr,
    issued: u64,
    stored: bool,
    signature: Signature,
}

fn merge(known: &mut Statements, updates: Statements) {
    for (id, update) in updates {
        if known
            .get(&id)
            .is_none_or(|old| (old.issued, !old.stored) < (update.issued, !update.stored))
        {
            known.insert(id, update);
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct History {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    previous: BTreeSet<EndpointId>,
    statements: Statements,
    indexes: BTreeSet<EndpointId>,
    index_offline_since: Option<u64>,
    offline: BTreeMap<EndpointId, u64>,
}

pub(crate) struct Replication {
    keep: Option<keep::Keep>,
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
    #[cfg(test)]
    edit_report: OnceLock<fn(&mut Vec<u8>)>,
    fetching: tokio::sync::Mutex<()>,
    load: Mutex<crawl::Load>,
    dials: Arc<Semaphore>,
    pub writer: OnceLock<Weak<CrawlStore>>,
    pub(crate) own_contribution: Mutex<owc_control::Contribution>,
    pub(crate) contacts_changed: Notify,
    pub neighbours: Mutex<crate::discovery::Neighbours>,
    inviter: Option<EndpointAddr>,
    book: Mutex<Servers>,
    builds: Mutex<catchup::Claims>,
    sealed: Notify,
    sources: Mutex<BTreeMap<Hash, parsed::Versions>>,
    pins: Semaphore,
    reliable: Mutex<BTreeSet<EndpointId>>,
    unreachable: Mutex<BTreeSet<EndpointId>>,
    checked: Mutex<BTreeMap<Segment, disk::Stamp>>,
    write: Arc<tokio::sync::Mutex<()>>,
    live_write: Arc<tokio::sync::Mutex<()>>,
    repair_write: tokio::sync::Mutex<()>,
    pub(crate) live_bytes: Arc<Semaphore>,
    database: Arc<tokio::sync::Mutex<()>>,
    receipts: Mutex<()>,
    used: Arc<AtomicU64>,
    uploaded: AtomicU64,
    generation: AtomicU64,
    pub open: AtomicU64,
    pub changed: Notify,
    progress: Mutex<maintain::Progress>,
    records_changed: Notify,
    record_round: Mutex<records::Round>,
    verified_crawls: Mutex<BTreeMap<Hash, owc_control::CaptureCoverage>>,
    record_write: tokio::sync::Mutex<()>,
    copies: parsed::Copies,
    sql: sql::Service,
    #[cfg(test)]
    lose_acceptance: AtomicBool,
    #[cfg(test)]
    short_reply: AtomicBool,
    #[cfg(test)]
    oversized_sketch: AtomicBool,
    #[cfg(test)]
    reply_gate: tokio::sync::Mutex<()>,
    #[cfg(test)]
    reached_gate: Notify,
    #[cfg(test)]
    attempts: Mutex<Vec<EndpointId>>,
    #[cfg(test)]
    payloads: Mutex<Vec<(EndpointId, usize)>>,
    #[cfg(test)]
    lookups: Mutex<Vec<(EndpointId, usize)>>,
    #[cfg(test)]
    traffic: Mutex<Vec<(EndpointId, usize)>>,
    #[cfg(test)]
    reports: Mutex<Vec<(EndpointId, usize, usize)>>,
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
        let book = Self::load_roots(dir, endpoint.id())?;
        Ok(Self {
            dir: dir.to_owned(),
            contribution_reports: Mutex::default(),
            compare_board_now: Notify::new(),
            board_changed: Notify::new(),
            report_changed: Notify::new(),
            peer_report_posted: Notify::new(),
            keep: keep::Keep::read(dir)?,
            requests: protocol::Requests::new(
                &endpoint,
                fleets.clone(),
                network.membership_key(),
                dir,
            )?,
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
            #[cfg(test)]
            edit_report: OnceLock::new(),
            fetching: tokio::sync::Mutex::new(()),
            load: Mutex::default(),
            dials: Arc::new(Semaphore::new(routes::FANOUT)),
            writer: OnceLock::new(),
            own_contribution: Mutex::default(),
            contacts_changed: Notify::new(),
            neighbours: Mutex::default(),
            inviter: network
                .bootstrap
                .as_ref()
                .map(|ticket| ticket.endpoint_addr().clone()),
            book: Mutex::new(book),
            builds: Mutex::default(),
            sealed: Notify::new(),
            sources: Mutex::default(),
            pins: Semaphore::new(routes::CONTACTS),
            reliable: Mutex::default(),
            unreachable: Mutex::default(),
            checked: Mutex::default(),
            write: Arc::default(),
            live_write: Arc::default(),
            repair_write: tokio::sync::Mutex::new(()),
            live_bytes: Arc::new(Semaphore::new(LIVE_BYTES)),
            database: Arc::default(),
            receipts: Mutex::default(),
            used: Arc::new(AtomicU64::new(disk::stored(dir)?)),
            uploaded: AtomicU64::default(),
            generation: AtomicU64::default(),
            open: AtomicU64::default(),
            changed: Notify::new(),
            progress: Mutex::default(),
            records_changed: Notify::new(),
            record_round: Mutex::default(),
            verified_crawls: Mutex::default(),
            record_write: tokio::sync::Mutex::new(()),
            copies: Default::default(),
            sql: Default::default(),
            #[cfg(test)]
            lose_acceptance: AtomicBool::default(),
            #[cfg(test)]
            short_reply: AtomicBool::default(),
            #[cfg(test)]
            oversized_sketch: AtomicBool::default(),
            #[cfg(test)]
            reply_gate: tokio::sync::Mutex::default(),
            #[cfg(test)]
            reached_gate: Notify::new(),
            #[cfg(test)]
            attempts: Mutex::default(),
            #[cfg(test)]
            payloads: Mutex::default(),
            #[cfg(test)]
            lookups: Mutex::default(),
            #[cfg(test)]
            traffic: Mutex::default(),
            #[cfg(test)]
            reports: Mutex::default(),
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
        if let Some(keep) = &self.keep {
            if let Some(site) = site {
                keep.changed(site);
            }
        } else {
            self.new_segment();
        }
    }

    pub fn new_segment(&self) {
        let mut progress = self.progress.lock().unwrap();
        self.generation.fetch_add(1, Ordering::Relaxed);
        if let Some(count) = &mut progress.count {
            *count += 1;
        }
        self.changed.notify_one();
        self.sealed.notify_one();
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

    fn allows(&self, role: &str, bytes: u64) -> bool {
        Limits::read(&self.dir).is_ok_and(|limits| {
            limits.allows(role)
                && (bytes == 0
                    || limits
                        .after_storing(self.used())
                        .space(&self.dir)
                        .is_some_and(|n| n >= bytes))
        })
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

    fn message(
        &self,
        segment: impl Serialize + Copy,
        addr: &EndpointAddr,
        issued: u64,
        stored: bool,
    ) -> Vec<u8> {
        serde_json::to_vec(&(
            "owc:stored:v1",
            blake3::hash(&self.secret).to_hex().as_str(),
            segment,
            addr,
            issued,
            stored,
        ))
        .unwrap()
    }

    fn statement(&self, segment: impl Serialize + Copy, stored: bool) -> Statement {
        let addr = self.endpoint.addr();
        let issued = std::time::UNIX_EPOCH
            .elapsed()
            .unwrap_or_default()
            .as_nanos() as u64;
        let signature = self
            .endpoint
            .secret_key()
            .sign(&self.message(segment, &addr, issued, stored));
        Statement {
            addr,
            issued,
            stored,
            signature,
        }
    }

    fn valid(
        &self,
        segment: impl Serialize + Copy,
        peer: EndpointId,
        statement: &Statement,
    ) -> bool {
        statement.addr.id == peer
            && peer
                .verify(
                    &self.message(segment, &statement.addr, statement.issued, statement.stored),
                    &statement.signature,
                )
                .is_ok()
    }

    fn verify(&self, segment: impl Serialize + Copy, statements: &Statements) -> Result<()> {
        ensure!(statements.len() <= 512);
        for (id, statement) in statements {
            ensure!(self.valid(segment, *id, statement));
        }
        Ok(())
    }

    fn index(&self, segment: Segment, statements: Statements) -> Result<Statements> {
        ensure!(self.allows(INDEX, 0));
        self.verify(segment, &statements)?;
        let path = segment.index(&self.dir);
        if statements.is_empty() {
            let mut known = disk::read(&path)?;
            self.verify(segment, &known)?;
            ensure!(!known.is_empty());
            known.retain(|_, statement| statement.stored);
            return Ok(known);
        }
        let _permit = self
            .receipts
            .try_lock()
            .map_err(|_| anyhow::anyhow!("busy day index"))?;
        let mut known: Statements = disk::read(&path)?;
        self.verify(segment, &known)?;
        let old = path.metadata().map_or(0, |m| m.len());
        merge(&mut known, statements);
        ensure!(!known.is_empty() && known.len() <= 512);
        let extra = (serde_json::to_vec(&known)?.len() as u64).saturating_sub(old);
        ensure!(self.allows(INDEX, extra));
        let space = self.reserve(extra)?;
        disk::save(&path, &known)?;
        space.commit(extra);
        Ok(known)
    }

    fn history(&self, segment: Segment) -> PathBuf {
        self.dir
            .join("replication")
            .join(segment.day.to_string())
            .join(segment.hash.to_hex())
    }

    fn remember(&self, segment: Segment, statements: Statements, servers: Servers) -> Result<()> {
        let path = self.history(segment);
        let mut history: History = disk::read(&path)?;
        merge(&mut history.statements, statements);
        history.indexes.extend(servers.keys());
        self.routes(servers)?;
        disk::save(&path, &history)
    }
}

#[cfg(test)]
mod tests;
