mod disk;
mod maintain;
mod protocol;
mod transfer;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use anyhow::{Result, ensure};
use chrono::NaiveDate;
use iroh::{Endpoint, EndpointAddr, EndpointId, Signature};
use iroh_blobs::{Hash, store::fs::FsStore};
use owc_control::ArchiveStatus;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, OnceCell};

use crate::{
    network::{Network, Protection},
    offer::Limits,
};
pub(crate) use protocol::ALPN;
use protocol::{Reply, Request};

const ARCHIVE: &str = "storage:archive";
const INDEX: &str = "storage:index";
const INDEX_COPIES: usize = 2;

type Servers = BTreeMap<EndpointId, EndpointAddr>;
type Book = BTreeMap<NaiveDate, Servers>;
type Holders = BTreeMap<EndpointId, Receipt>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
struct Segment {
    day: NaiveDate,
    hash: Hash,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Receipt {
    addr: EndpointAddr,
    signature: Signature,
}

#[derive(Default, Serialize, Deserialize)]
struct History {
    holders: Holders,
    indexes: BTreeSet<EndpointId>,
    offline: BTreeMap<EndpointId, u64>,
}

pub(crate) struct Replication {
    dir: PathBuf,
    endpoint: Endpoint,
    policy: Protection,
    secret: [u8; 32],
    cache: OnceCell<FsStore>,
    book: Mutex<Book>,
    reliable: Mutex<BTreeSet<EndpointId>>,
    unreachable: Mutex<BTreeSet<EndpointId>>,
    checked: Mutex<BTreeMap<Segment, disk::Stamp>>,
    write: tokio::sync::Mutex<()>,
    used: AtomicU64,
    uploaded: AtomicU64,
    generation: AtomicU64,
    pub open: AtomicBool,
    pub changed: Notify,
    pub status: Mutex<Option<ArchiveStatus>>,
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
        Ok(Self {
            dir: dir.to_owned(),
            endpoint,
            policy: network.protection,
            secret: *blake3::keyed_hash(&network.topic, &serde_json::to_vec(&network.protection)?)
                .as_bytes(),
            cache: OnceCell::new(),
            book: Mutex::new(disk::read(&dir.join("archive-days.json"))?),
            reliable: Mutex::default(),
            unreachable: Mutex::default(),
            checked: Mutex::default(),
            write: tokio::sync::Mutex::new(()),
            used: AtomicU64::new(disk::stored(dir)?),
            uploaded: AtomicU64::default(),
            generation: AtomicU64::default(),
            open: AtomicBool::default(),
            changed: Notify::new(),
            status: Mutex::default(),
        })
    }

    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }

    pub fn new_segment(&self) {
        let mut status = self.status.lock().unwrap();
        self.generation.fetch_add(1, Ordering::Relaxed);
        if let Some(status) = status.as_mut() {
            status.unknown += 1;
        }
        self.changed.notify_one();
    }

    pub fn resources(&self) -> (Option<u64>, Option<u64>) {
        let speed = self.uploaded.load(Ordering::Relaxed);
        let disk = Limits::read(&self.dir)
            .unwrap_or_default()
            .after_storing(self.used())
            .space(&self.dir);
        ((speed > 0).then_some(speed), disk)
    }

    fn charge(&self, bytes: u64) {
        self.used.fetch_add(bytes, Ordering::Relaxed);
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
        if self.checked.lock().unwrap().get(&segment) != Some(&stamp) {
            let file = path.clone();
            let checked = tokio::task::spawn_blocking(move || segment.check(&file)).await??;
            ensure!(stamp == checked);
            std::fs::File::open(path.parent().unwrap())?.sync_all()?;
            self.checked.lock().unwrap().insert(segment, checked);
        }
        Ok((path, stamp.size()))
    }

    fn message(&self, segment: Segment, addr: &EndpointAddr) -> Vec<u8> {
        serde_json::to_vec(&(
            "owc:stored:v1",
            blake3::hash(&self.secret).to_hex().as_str(),
            segment,
            addr,
        ))
        .unwrap()
    }

    fn receipt(&self, segment: Segment) -> Receipt {
        let addr = self.endpoint.addr();
        let signature = self
            .endpoint
            .secret_key()
            .sign(&self.message(segment, &addr));
        Receipt { addr, signature }
    }

    fn verify(&self, segment: Segment, holders: &Holders) -> Result<()> {
        ensure!(holders.len() <= 512);
        for (id, receipt) in holders {
            ensure!(receipt.addr.id == *id);
            id.verify(&self.message(segment, &receipt.addr), &receipt.signature)?;
        }
        Ok(())
    }

    fn routes(&self, routes: Book) -> Result<()> {
        let mut book = self.book.lock().unwrap();
        let mut changed = false;
        for (day, servers) in routes {
            let entry = book.entry(day).or_default();
            for (peer, addr) in servers {
                if peer == addr.id
                    && entry.get(&peer) != Some(&addr)
                    && (entry.len() < 8 || entry.contains_key(&peer))
                {
                    entry.insert(peer, addr);
                    changed = true;
                }
            }
        }
        if changed {
            disk::save(&self.dir.join("archive-days.json"), &*book)?;
        }
        Ok(())
    }

    fn index(&self, segment: Segment, holders: Holders) -> Result<Holders> {
        ensure!(self.allows(INDEX, 0));
        self.verify(segment, &holders)?;
        let path = segment.index(&self.dir);
        if holders.is_empty() {
            let known = disk::read(&path)?;
            self.verify(segment, &known)?;
            ensure!(!known.is_empty());
            return Ok(known);
        }
        let _permit = self.write.try_lock()?;
        let mut known: Holders = disk::read(&path)?;
        self.verify(segment, &known)?;
        let old = path.metadata().map_or(0, |m| m.len());
        known.extend(holders);
        ensure!(!known.is_empty() && known.len() <= 512);
        let extra = (serde_json::to_vec(&known)?.len() as u64).saturating_sub(old);
        ensure!(self.allows(INDEX, extra));
        disk::save(&path, &known)?;
        self.charge(extra);
        self.routes(
            [(
                segment.day,
                [(self.endpoint.id(), self.endpoint.addr())].into(),
            )]
            .into(),
        )?;
        Ok(known)
    }

    fn history(&self, segment: Segment) -> PathBuf {
        self.dir
            .join("replication")
            .join(segment.day.to_string())
            .join(segment.hash.to_hex())
    }

    fn remember(&self, segment: Segment, holders: Holders, servers: Servers) -> Result<()> {
        let path = self.history(segment);
        let mut history: History = disk::read(&path)?;
        history.holders.extend(holders);
        history.indexes.extend(servers.keys());
        self.routes([(segment.day, servers)].into())?;
        disk::save(&path, &history)
    }
}

pub fn verify_archives(dir: &Path) -> Result<u64> {
    let mut replicas = 0;
    for segment in disk::inventory(dir)? {
        let original = segment.path(dir, "archive");
        let replica = segment.path(dir, "replicas");
        if original.try_exists()? {
            segment.check(&original)?;
        } else {
            segment.check(&replica)?;
            replicas += 1;
        }
    }
    Ok(replicas)
}

#[cfg(test)]
mod tests;
