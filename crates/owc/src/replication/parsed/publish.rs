use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Result, ensure};
use iroh::EndpointId;
use iroh_blobs::Hash;
use owc_store::Part;
use tokio::time::{Instant, MissedTickBehavior, interval};

use super::super::protocol::{HANDSHAKE, MAX_METADATA};
use super::{
    Directory, INDEX_COPIES, Limits, LocalSource, Operation, Replication, Reply, SQL, Servers,
    Update, coverage::Snapshot, heads,
};

const REFRESH: Duration = Duration::from_secs(1200);
const BATCH: usize = 32;
const DISCOVERY: Duration = HANDSHAKE.saturating_mul(2);

#[derive(Default)]
pub(in crate::replication) struct Versions {
    current: Option<(Hash, LocalSource, Instant)>,
    previous: VecDeque<(Hash, LocalSource, Instant)>,
    pinned: BTreeMap<Hash, Weak<Snapshot>>,
}

impl Versions {
    fn publish(&mut self, version: Hash, tree: LocalSource) {
        self.expire();
        let now = Instant::now();
        if let Some((prior, old, _)) = self.current.replace((version, tree, now))
            && prior != version
            && old.seal.is_none()
        {
            self.previous.push_front((prior, old, now));
            self.previous.truncate(DISCOVERY.as_secs() as usize);
        }
    }

    fn expire(&mut self) -> bool {
        self.previous.retain(|(_, _, at)| at.elapsed() < DISCOVERY);
        if self
            .current
            .as_ref()
            .is_some_and(|(_, _, at)| at.elapsed() >= Duration::from_nanos(super::LEASE))
        {
            self.current = None;
        }
        self.pinned.retain(|_, w| w.strong_count() > 0);
        self.current.is_some() || !self.previous.is_empty() || !self.pinned.is_empty()
    }

    pub(super) fn get(&mut self, version: Hash) -> Option<Arc<Snapshot>> {
        self.expire();
        if let Some(pin) = self.pinned.get(&version).and_then(Weak::upgrade) {
            return Some(pin);
        }
        let (_, tree, _) = self
            .current
            .iter()
            .chain(&self.previous)
            .find(|(v, _, _)| *v == version)?;
        let pin = Snapshot::new(tree.clone());
        self.pinned.insert(version, Arc::downgrade(&pin));
        Some(pin)
    }
}

struct Copies {
    routing: Hash,
    digest: Hash,
    peers: BTreeSet<EndpointId>,
    at: Instant,
}

#[derive(Default)]
pub(in crate::replication) struct Publications {
    sent: BTreeMap<(Hash, u8, u64), Copies>,
    routing: Option<Hash>,
    due: BTreeSet<(Instant, Part)>,
    schedule: BTreeMap<Part, Instant>,
    retry: BTreeMap<Part, Duration>,
    replicas: BTreeMap<Hash, Instant>,
}

impl Publications {
    fn schedule(&mut self, part: Part, at: Instant) {
        if self.schedule.get(&part).is_some_and(|&old| old <= at) {
            return;
        }
        if let Some(old) = self.schedule.insert(part.clone(), at) {
            self.due.remove(&(old, part.clone()));
        }
        self.due.insert((at, part));
    }
}

struct Publisher<'a> {
    peer: &'a Replication,
    routing: Hash,
    directory: Directory,
    roots: Servers,
    known: &'a mut Publications,
}

impl Publisher<'_> {
    async fn distribute(
        &mut self,
        key: u64,
        tag: (Hash, u8, u64),
        digest: Hash,
        update: Update,
    ) -> Result<()> {
        let prior = self
            .known
            .sent
            .get(&tag)
            .filter(|p| p.digest == digest && p.at.elapsed() < REFRESH);
        if prior.is_some_and(|p| p.routing == self.routing) {
            return Ok(());
        }
        let limits = Limits::read(&self.peer.dir).map_err(anyhow::Error::msg)?;
        ensure!(
            limits.allows(SQL) && limits.fits_in_memory(serde_json::to_vec(&update)?.len() as u64)
        );
        let targets = self.directory.targets(self.peer, key, &self.roots).await;
        let mut peers = BTreeSet::new();
        for addr in targets {
            let id = addr.id;
            let mut remaining = MAX_METADATA;
            ensure!(self.peer.allows(SQL, 0));
            if prior.is_some_and(|p| p.peers.contains(&id))
                || matches!(
                    self.peer
                        .exchange_parsed(addr, Operation::Put(update.clone()), &mut remaining)
                        .await,
                    Ok(Reply::Published)
                )
            {
                peers.insert(id);
                if peers.len() == INDEX_COPIES {
                    break;
                }
            }
        }
        ensure!(!peers.is_empty(), "parsed publication incomplete");
        let at = prior.map_or_else(Instant::now, |p| p.at);
        self.known.sent.insert(
            tag,
            Copies {
                routing: self.routing,
                digest,
                peers,
                at,
            },
        );
        Ok(())
    }

    async fn publish(&mut self, tree: LocalSource) -> Result<()> {
        let claim = self.peer.claim(&tree);
        let root = &tree.root;
        let version = root.version();
        let source = root.source;
        for (edge, page) in tree.pages.values() {
            let slot = edge.slot;
            self.distribute(
                slot.key(),
                (source, slot.level, slot.position),
                edge.digest,
                Update::Page(slot, claim.issued, page.clone()),
            )
            .await?;
        }
        let digest = Hash::new(serde_json::to_vec(&(
            version,
            &claim.addr,
            &claim.seal,
            claim.missing,
        ))?);
        let keys = claim
            .root
            .sites()
            .iter()
            .flat_map(|s| heads(s))
            .collect::<BTreeSet<_>>();
        self.peer
            .sources
            .lock()
            .unwrap()
            .entry(source)
            .or_default()
            .publish(version, tree);
        for key in keys {
            self.distribute(
                key,
                (source, u8::MAX, key),
                digest,
                Update::Head(Box::new(claim.clone())),
            )
            .await?;
        }
        Ok(())
    }
}

impl Replication {
    pub(in crate::replication) async fn publish_parsed(
        &self,
        known: &mut Publications,
    ) -> Result<()> {
        let roots = self.roots();
        if roots.is_empty() || !self.allows(SQL, 0) {
            return Ok(());
        }
        let now = Instant::now();
        let readers = self.readers();
        let routing = Hash::new(serde_json::to_vec(&(
            roots.keys().collect::<Vec<_>>(),
            self.endpoint.addr(),
        ))?);
        let reroute = known.routing != Some(routing) || readers.is_none();
        if reroute {
            for source in self.copies_on_disk()? {
                known.replicas.insert(source, now);
            }
            let dir = self.dir.clone();
            for part in
                tokio::task::spawn_blocking(move || owc_store::discovery_parts(&dir)).await??
            {
                if !known.retry.contains_key(&part) || readers.is_none() {
                    known.schedule(part, now);
                }
            }
            known.routing = Some(routing);
        }
        if let Some(readers) = &readers {
            let changes = readers.take_changes();
            if !changes.is_empty() {
                self.copies.dirty.notify_one();
            }
            for part in changes {
                if !known.retry.contains_key(&part) {
                    known.schedule(
                        part,
                        now.checked_sub(Duration::from_secs(30)).unwrap_or(now),
                    );
                }
            }
        }
        for part in std::mem::take(&mut *self.copies.sealed.lock().unwrap()) {
            known.schedule(part, now);
        }
        for source in std::mem::take(&mut *self.copies.published.lock().unwrap()) {
            known.replicas.insert(source, now);
        }
        let mut publisher = Publisher {
            peer: self,
            routing,
            directory: Directory::default(),
            roots,
            known,
        };
        let mut complete = true;
        let due = publisher
            .known
            .replicas
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(source, _)| *source)
            .take(BATCH)
            .collect::<Vec<_>>();
        if self.shares_parts() {
            for source in due {
                let result = match self.replica_tree(source).await {
                    Ok(tree) => publisher.publish(Arc::new(tree)).await,
                    Err(e) => Err(e),
                };
                complete &= result.is_ok();
                publisher.known.replicas.insert(
                    source,
                    now + if result.is_ok() {
                        REFRESH
                    } else {
                        Duration::from_secs(30)
                    },
                );
            }
        }
        for _ in 0..BATCH {
            if publisher.known.due.first().is_none_or(|(at, _)| *at > now) {
                break;
            }
            let (_, part) = publisher.known.due.pop_first().unwrap();
            publisher.known.schedule.remove(&part);
            let result = match self.tree(part.clone(), None).await {
                Ok(Some(tree)) => publisher.publish(tree).await,
                Ok(None) => continue,
                Err(e) => Err(e),
            };
            let delay = if result.is_ok() {
                publisher.known.retry.remove(&part);
                REFRESH
            } else {
                complete = false;
                let retry = publisher
                    .known
                    .retry
                    .entry(part.clone())
                    .or_insert(Duration::from_secs(1));
                *retry = (*retry * 2).min(Duration::from_secs(120));
                *retry
            };
            publisher.known.schedule(part, Instant::now() + delay);
        }
        ensure!(complete, "parsed publication incomplete");
        Ok(())
    }

    pub(in crate::replication) async fn share_parsed(&self) {
        let mut periodic = interval(Duration::from_secs(1));
        periodic.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut known = Publications::default();
        let mut cleanup = Instant::now();
        let mut sweep = Instant::now();
        loop {
            periodic.tick().await;
            if sweep <= Instant::now() {
                self.sources
                    .lock()
                    .unwrap()
                    .retain(|_, versions| versions.expire());
                sweep = Instant::now() + DISCOVERY;
            }
            if cleanup <= Instant::now() {
                if let Err(error) = self.expire_parsed().await {
                    eprintln!("owc: parsed index cleanup: {error:#}");
                }
                cleanup = Instant::now() + Duration::from_secs(300);
            }
            if let Err(error) = self.publish_parsed(&mut known).await {
                eprintln!("owc: parsed index: {error:#}");
            }
        }
    }
}
