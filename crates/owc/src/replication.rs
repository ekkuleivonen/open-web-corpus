mod capture;
mod catchup;
mod crawl;
mod disk;
mod index;
mod live;
mod maintain;
mod parsed;
mod protocol;
mod recommend;
mod records;
mod routes;
mod sql;
mod transfer;
mod visit;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use anyhow::{Result, ensure};
use chrono::NaiveDate;
use iroh::{Endpoint, EndpointAddr, EndpointId, Signature};
use iroh_blobs::{Hash, store::fs::FsStore};
use owc_crawl::CrawlStore;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, OnceCell, OwnedSemaphorePermit, Semaphore};

use crate::{
    network::{Network, Protection},
    offer::{Capacity, Limits},
};
use disk::Reservation;
use index::{Pointer, Span};
pub(crate) use protocol::ALPN;
use protocol::{Reply, Request};
use routes::Key;

pub(crate) const ARCHIVE: &str = "storage:archive";
const INDEX: &str = "storage:index";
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

struct Verified {
    stamp: disk::Stamp,
    indexed: bool,
    pending: Option<(Arc<[Span]>, OwnedSemaphorePermit)>,
}

pub(crate) struct Replication {
    dir: PathBuf,
    endpoint: Endpoint,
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
    pub neighbours: Mutex<crate::discovery::Neighbours>,
    inviter: Option<EndpointAddr>,
    book: Mutex<Servers>,
    builds: Mutex<catchup::Claims>,
    sealed: Notify,
    sources: Mutex<BTreeMap<Hash, parsed::LocalSource>>,
    reliable: Mutex<BTreeSet<EndpointId>>,
    unreachable: Mutex<BTreeSet<EndpointId>>,
    checked: Mutex<BTreeMap<Segment, Verified>>,
    retry_bytes: Arc<Semaphore>,
    write: tokio::sync::Mutex<()>,
    live_write: Arc<tokio::sync::Mutex<()>>,
    repair_write: tokio::sync::Mutex<()>,
    pub(crate) live_bytes: Arc<Semaphore>,
    database: Arc<tokio::sync::Mutex<()>>,
    receipts: Mutex<()>,
    used: Arc<AtomicU64>,
    uploaded: AtomicU64,
    generation: AtomicU64,
    pub open: AtomicBool,
    pub changed: Notify,
    progress: Mutex<maintain::Progress>,
    records_changed: Notify,
    record_round: Mutex<records::Round>,
    verified_crawls: Mutex<BTreeSet<Hash>>,
    record_write: tokio::sync::Mutex<()>,
    copies: parsed::Copies,
    sql: sql::Service,
    #[cfg(test)]
    lose_acceptance: AtomicBool,
    #[cfg(test)]
    short_reply: AtomicBool,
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
    pub fn open(dir: &Path, network: &Network, endpoint: Endpoint) -> Result<Self> {
        let book = Self::load_roots(dir, endpoint.id())?;
        Ok(Self {
            dir: dir.to_owned(),
            endpoint,
            policy: network.protection,
            secret: *blake3::keyed_hash(&network.topic, &serde_json::to_vec(&network.protection)?)
                .as_bytes(),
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
            neighbours: Mutex::default(),
            inviter: network
                .bootstrap
                .as_ref()
                .map(|ticket| ticket.endpoint_addr().clone()),
            book: Mutex::new(book),
            builds: Mutex::default(),
            sealed: Notify::new(),
            sources: Mutex::default(),
            reliable: Mutex::default(),
            unreachable: Mutex::default(),
            checked: Mutex::default(),
            retry_bytes: Arc::new(Semaphore::new(16 << 20)),
            write: tokio::sync::Mutex::new(()),
            live_write: Arc::default(),
            repair_write: tokio::sync::Mutex::new(()),
            live_bytes: Arc::new(Semaphore::new(128 << 20)),
            database: Arc::default(),
            receipts: Mutex::default(),
            used: Arc::new(AtomicU64::new(disk::stored(dir)?)),
            uploaded: AtomicU64::default(),
            generation: AtomicU64::default(),
            open: AtomicBool::default(),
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

    pub(crate) fn local_offer(
        &self,
        limits: &Result<Limits, String>,
        country: Option<String>,
    ) -> owc_control::Offer {
        let Ok(limits) = limits else {
            return owc_control::Offer::default();
        };
        #[cfg(test)]
        if let Some(capacity) = self.capacity.get() {
            return capacity.offer(limits, country);
        }
        Capacity::measure(&self.dir).offer(limits, country)
    }

    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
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
        ((speed > 0).then_some(speed), crate::offer::disk(&self.dir))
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

    async fn local(&self, segment: Segment, index: bool) -> Result<(PathBuf, u64)> {
        let original = segment.path(&self.dir, "archive");
        let path = if original.try_exists()? {
            original
        } else {
            segment.path(&self.dir, "replicas")
        };
        let stamp = disk::Stamp::read(&path)?;
        let saved = {
            let checked = self.checked.lock().unwrap();
            if let Some(file) = checked.get(&segment).filter(|f| f.stamp == stamp) {
                if !index || file.indexed {
                    return Ok((path, stamp.size()));
                }
                if file.pending.is_none()
                    && !Limits::read(&self.dir).is_ok_and(|l| {
                        l.after_storing(self.used())
                            .space(&self.dir)
                            .is_some_and(|n| n >= 4096)
                    })
                {
                    return Ok((path, stamp.size()));
                }
                file.pending.as_ref().map(|(spans, _)| Arc::clone(spans))
            } else {
                None
            }
        };
        let retry = saved.is_some();
        let spans = if let Some(saved) = saved {
            saved
        } else {
            let file = path.clone();
            let (checked, spans) = tokio::task::spawn_blocking(move || {
                let mut spans = Vec::new();
                let checked = segment.check(&file, |span| spans.push(span))?;
                Ok::<_, anyhow::Error>((checked, Arc::<[Span]>::from(spans)))
            })
            .await??;
            ensure!(stamp == checked);
            std::fs::File::open(path.parent().unwrap())?.sync_all()?;
            let bytes = std::mem::size_of_val(&*spans);
            let pending = u32::try_from(bytes)
                .ok()
                .filter(|_| Limits::read(&self.dir).is_ok_and(|l| l.fits_in_memory(bytes as u64)))
                .and_then(|n| Arc::clone(&self.retry_bytes).try_acquire_many_owned(n).ok())
                .map(|permit| (Arc::clone(&spans), permit));
            self.checked.lock().unwrap().insert(
                segment,
                Verified {
                    stamp: checked,
                    indexed: false,
                    pending,
                },
            );
            spans
        };
        if !index {
            return Ok((path, stamp.size()));
        }
        if let Err(error) = self.add_spans(segment, &spans, None).await {
            if !retry {
                eprintln!("owc: local visit index pending: {error:#}");
            }
        } else if let Some(file) = self
            .checked
            .lock()
            .unwrap()
            .get_mut(&segment)
            .filter(|f| f.stamp == stamp)
        {
            file.indexed = true;
            file.pending = None;
        }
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

pub fn verify_archives(dir: &Path) -> Result<u64> {
    let mut replicas = 0;
    for segment in disk::inventory(dir)?.into_keys() {
        let original = segment.path(dir, "archive");
        let replica = segment.path(dir, "replicas");
        if original.try_exists()? {
            segment.check(&original, |_| {})?;
        } else {
            segment.check(&replica, |_| {})?;
            replicas += 1;
        }
    }
    Ok(replicas)
}

#[cfg(test)]
mod tests;
