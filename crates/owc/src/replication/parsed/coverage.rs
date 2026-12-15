use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use anyhow::{Context, Result, ensure};
use base64::prelude::*;
use iroh::{EndpointAddr, EndpointId};
use iroh_blobs::Hash;
use owc_control::parsed::Selection;
use owc_parse::PARSER_VERSION;
use owc_store::{Bodies, ParsedKey, Part, Records, sealed};
use serde::{Deserialize, Serialize};
use tokio::sync::{OnceCell, OwnedSemaphorePermit};

use super::{
    super::{protocol::HANDSHAKE, sql::COVERAGE_BYTES},
    BranchChanged, CONTACTS, LocalSource, Operation, Replication, Reply, Tree, WriterHeads,
    blocking,
};

pub(in crate::replication) const BATCH: usize = 128;

#[derive(Default, Serialize, Deserialize)]
pub(in crate::replication) struct Known {
    histories: BTreeMap<Hash, (u64, Vec<usize>)>,
    writers: BTreeMap<usize, EndpointId>,
}

impl Known {
    pub(in crate::replication) fn is_empty(&self) -> bool {
        self.histories.is_empty() && self.writers.is_empty()
    }

    pub(in crate::replication) fn assigned(&mut self, at: usize, writer: EndpointId) {
        self.writers.insert(at, writer);
    }

    fn history(&mut self, root: &super::Root, which: &[usize]) {
        let committed = root.revision.committed;
        if !which.is_empty()
            && self
                .histories
                .get(&root.source)
                .is_none_or(|(n, _)| *n <= committed)
        {
            self.histories
                .insert(root.source, (committed, which.to_vec()));
        }
    }
}

fn possible(root: &super::Root, keys: &[ParsedKey]) -> Result<Vec<usize>> {
    if root.revision.ready < root.revision.committed {
        return Ok((0..keys.len()).collect());
    }
    let Some(top) = &root.top else {
        return Ok(Vec::new());
    };
    let first = super::tree::key(&top.first)?;
    let last = super::tree::key(&top.last)?;
    Ok(keys
        .iter()
        .enumerate()
        .filter_map(|(i, key)| (first <= *key && *key <= last).then_some(i))
        .collect())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::replication) enum Outcome {
    Unknown,
    Absent,
    Pending,
    Ready,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::replication) enum Unresolved {
    Changed(Hash),
    Refresh(&'static str),
    Parsing,
    Busy,
    Unknown,
}

#[derive(Default)]
pub(in crate::replication) struct Coverage {
    pub ready: bool,
    pub unresolved: Option<Unresolved>,
    pub owner: Option<EndpointId>,
    pub writers: Vec<(String, EndpointAddr)>,
}

type Scoped = Vec<([u8; 32], Hash, Outcome)>;
type Captures = HashMap<[u8; 32], bool>;

pub(in crate::replication) struct Snapshot {
    pub(super) tree: LocalSource,
    inputs: OnceCell<(Scoped, OwnedSemaphorePermit)>,
}

fn reply(ids: &[[u8; 32]], found: &Captures, complete: bool) -> Reply {
    Reply::Outcomes(
        ids.iter()
            .map(|id| match found.get(id) {
                Some(true) => Outcome::Ready,
                Some(false) => Outcome::Pending,
                None if complete => Outcome::Absent,
                None => Outcome::Unknown,
            })
            .collect(),
    )
}

impl Snapshot {
    pub(super) fn new(tree: LocalSource) -> Arc<Self> {
        Arc::new(Self {
            tree,
            inputs: OnceCell::new(),
        })
    }

    pub(in crate::replication) fn sketch(
        &self,
        peer: &Replication,
        level: usize,
        limits: owc_query::QueryLimits,
    ) -> Result<Reply> {
        let Some((all, ready)) = &self.tree.inputs else {
            return Ok(Reply::Missing);
        };
        let _permit = peer.sql.inputs.try_acquire_many(64 << 10)?;
        ensure!(
            COVERAGE_BYTES - peer.sql.inputs.available_permits() <= limits.memory / 8,
            "SQL coverage memory limit exceeded"
        );
        let pending = all.count != ready.count;
        Ok(Reply::Sketch(
            BASE64_STANDARD.encode(all.section(level)?),
            if pending {
                Some(BASE64_STANDARD.encode(ready.section(level)?))
            } else {
                None
            },
        ))
    }

    pub(in crate::replication) async fn outcomes(
        &self,
        scope: Hash,
        peer: &Replication,
        ids: &[[u8; 32]],
        limits: owc_query::QueryLimits,
    ) -> Result<Reply> {
        let (found, _) = self
            .inputs
            .get_or_try_init(|| self.scan(peer, limits))
            .await?;
        let mut statuses = Vec::with_capacity(ids.len());
        for id in ids {
            statuses.push(match found.binary_search_by_key(id, |row| row.0) {
                Ok(i) => {
                    ensure!(found[i].1 == scope, "wrong crawl for SQL input");
                    found[i].2
                }
                Err(_) if self.tree.complete() => Outcome::Absent,
                Err(_) => Outcome::Unknown,
            });
        }
        Ok(Reply::Outcomes(statuses))
    }

    async fn scan(
        &self,
        peer: &Replication,
        limits: owc_query::QueryLimits,
    ) -> Result<(Scoped, OwnedSemaphorePermit)> {
        let tree = self.tree.clone();
        let count = if tree.seal.is_some() {
            tree.held
                .values()
                .map(|e| e.view.range.captures)
                .try_fold(0u64, u64::checked_add)
                .context("too many replica inputs")?
        } else {
            tree.root.revision.committed
        };
        let bytes = count.checked_mul(96).context("too many SQL inputs")?;
        let permit = peer
            .sql
            .inputs
            .clone()
            .try_acquire_many_owned(bytes.try_into()?)?;
        ensure!(
            COVERAGE_BYTES - peer.sql.inputs.available_permits() <= limits.memory / 8,
            "SQL coverage memory limit exceeded"
        );
        let deadline = Instant::now() + limits.time;
        let folder = peer.check_inputs(&tree).await?;
        #[cfg(test)]
        peer.sql
            .scans
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        blocking(move || -> Result<_> {
            let mut found = Scoped::with_capacity(count as usize);
            let mut add = |row: owc_store::Stored, ready: bool| {
                let scope = owc_store::fingerprint::scope(
                    &row.record.network_id,
                    &tree.root.site,
                    &row.record.crawl,
                );
                let state = if !ready {
                    Outcome::Pending
                } else if tree.seal.is_some() {
                    Outcome::Ready
                } else {
                    Outcome::Unknown
                };
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "SQL coverage time limit exceeded",
                    ));
                }
                if found.len() as u64 >= count {
                    return Err(io::Error::other("conflicting SQL inputs"));
                }
                found.push((row.capture_id, Hash::from_bytes(scope), state));
                Ok(())
            };
            if let Some(read) = &tree.read {
                read.each_record(deadline, &mut add)?;
            } else {
                for entry in tree.held.values() {
                    let files = entry.view.files(&folder)?;
                    for of in files.archives {
                        let mut input = Records::open(&files.part, &of.archive, Bodies::None)?;
                        while let Some(row) = input.read()? {
                            add(row, true)?;
                        }
                    }
                }
            }
            ensure!(found.len() as u64 == count, "missing SQL inputs");
            found.sort_unstable_by_key(|row| row.0);
            ensure!(
                !found.windows(2).any(|rows| rows[0].0 == rows[1].0),
                "conflicting SQL inputs"
            );
            ensure!(
                Instant::now() < deadline,
                "SQL coverage time limit exceeded"
            );
            if let Some(read) = &tree.read {
                read.ready_ids(|id| {
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "SQL coverage time limit exceeded",
                        ));
                    }
                    let Ok(i) = found.binary_search_by_key(&id, |row| row.0) else {
                        return Err(io::Error::other("conflicting SQL inputs"));
                    };
                    if found[i].2 != Outcome::Unknown {
                        return Err(io::Error::other("conflicting SQL inputs"));
                    }
                    found[i].2 = Outcome::Ready;
                    Ok(())
                })?;
                ensure!(
                    found.iter().all(|(_, _, s)| *s != Outcome::Unknown),
                    "missing SQL inputs"
                );
            }
            Ok((found, permit))
        })
        .await?
    }
}

impl Tree {
    fn complete(&self) -> bool {
        let revision = self.root.revision;
        self.seal.is_none()
            || (self.held.len() as u64 == revision.parts && revision.ready == revision.committed)
    }

    fn each_input(
        &self,
        folder: &Path,
        deadline: Option<Instant>,
        mut take: impl FnMut([u8; 32], bool) -> io::Result<()>,
    ) -> Result<()> {
        if self.seal.is_none() {
            self.read
                .as_ref()
                .context("missing published files")?
                .each_input(deadline, take)?;
        } else {
            for entry in self.held.values() {
                let files = entry.view.files(folder)?;
                for of in files.archives {
                    let mut input = Records::open(&files.part, &of.archive, Bodies::None)?;
                    while let Some(row) = input.read()? {
                        take(row.capture_id, true)?;
                    }
                }
            }
        }
        Ok(())
    }
}

impl Replication {
    async fn check_inputs(&self, tree: &Tree) -> Result<PathBuf> {
        let folder = sealed::folder(&self.dir, false, tree.root.source.as_bytes());
        ensure!(tree.seal.is_none() || !tree.held.is_empty());
        for entry in tree.held.values() {
            ensure!(
                self.matching_files(&folder, entry).await?.is_empty(),
                "damaged parsed copy"
            );
        }
        Ok(folder)
    }

    pub(super) async fn outcomes(
        &self,
        caller: EndpointId,
        site: String,
        view: Option<(Hash, Hash)>,
        ids: Vec<[u8; 32]>,
    ) -> Result<Reply> {
        let Some((source, version)) = view else {
            super::Filter::new(&Selection::Site(site.clone()))?;
            let guard = self.readers().map(|r| r.enter());
            let dir = self.dir.clone();
            return blocking(move || {
                let _guard = guard;
                let found = owc_store::parsed_outcomes(&dir, Part::whole_site(&site), &ids)?;
                Ok(reply(&ids, &found, true))
            })
            .await?;
        };
        let tree = match self.published(source, version) {
            Some(pin) if pin.tree.seal.is_none() => self
                .tree(pin.tree.part.clone(), None)
                .await?
                .context("missing parsed source")?,
            None if caller != self.endpoint.id() => return Ok(Reply::Stale),
            _ => {
                ensure!(caller == self.endpoint.id() || self.shares_parts());
                Arc::new(self.replica_tree(source).await?)
            }
        };
        ensure!(tree.root.source == source);
        if tree.root.version() != version {
            return Ok(Reply::Stale);
        }
        let folder = self.check_inputs(&tree).await?;
        blocking(move || {
            let mut found = Captures::new();
            let wanted = ids.iter().copied().collect::<HashSet<_>>();
            tree.each_input(&folder, None, |id, ready| {
                if wanted.contains(&id) {
                    found.insert(id, ready);
                }
                Ok(())
            })?;
            Ok(reply(&ids, &found, tree.complete()))
        })
        .await?
    }
}

struct Batch<'a> {
    site: &'a str,
    ids: Vec<[u8; 32]>,
    results: Vec<Coverage>,
}

impl Batch<'_> {
    async fn check(
        &mut self,
        lookup: &mut super::Lookup<'_>,
        which: &[usize],
        view: Option<(Hash, Hash)>,
        holders: impl Iterator<Item = EndpointAddr>,
    ) {
        let mut remaining = which.to_vec();
        let mut reason = Unresolved::Unknown;
        for addr in holders.take(CONTACTS) {
            if remaining.is_empty() {
                return;
            }
            let ids = remaining.iter().map(|&i| self.ids[i]).collect();
            let op = Operation::Outcomes(PARSER_VERSION, self.site.to_owned(), view, ids);
            let answer = match lookup
                .peer
                .exchange_parsed(addr, op, &mut lookup.budget)
                .await
            {
                Ok(Reply::Outcomes(answer)) if answer.len() == remaining.len() => answer,
                Ok(Reply::Stale) if let Some((source, _)) = view => {
                    reason = Unresolved::Changed(source);
                    continue;
                }
                Ok(Reply::Busy) if !matches!(reason, Unresolved::Changed(_)) => {
                    reason = Unresolved::Busy;
                    continue;
                }
                _ => continue,
            };
            let mut unknown = Vec::new();
            for (i, status) in remaining.into_iter().zip(answer) {
                match status {
                    Outcome::Ready => self.results[i].ready = true,
                    Outcome::Pending => self.results[i].unresolved = Some(Unresolved::Parsing),
                    Outcome::Unknown => unknown.push(i),
                    Outcome::Absent if matches!(reason, Unresolved::Changed(_)) => unknown.push(i),
                    Outcome::Absent => (),
                }
            }
            remaining = unknown;
        }
        for i in remaining {
            self.results[i].unresolved = Some(reason);
        }
    }
}

impl WriterHeads {
    pub(in crate::replication) async fn coverage(
        &mut self,
        peer: &Replication,
        site: &str,
        keys: &[ParsedKey],
        slots: &[Hash],
        known: &mut Known,
    ) -> Result<Vec<Coverage>> {
        ensure!((1..=BATCH).contains(&keys.len()) && keys.len() == slots.len());
        let probe = async |heads: &Self, known: &mut Known| {
            ensure!(
                !heads.indexes.is_empty(),
                "no directory for writer assignments"
            );
            let mut lookup =
                peer.parsed_lookup(Selection::Site(site.into()), heads.roots.clone())?;
            lookup.budget = lookup.budget.min(heads.budget);
            lookup.filter.captures = keys.to_vec();
            let results = heads.probe(&mut lookup, site, keys, slots, known).await?;
            Ok::<_, anyhow::Error>((results, lookup.budget))
        };
        let (mut results, mut remaining) = probe(self, known).await?;
        let refresh = async {
            let mut delays = Self::REFRESH_MS.into_iter();
            while delays.len() > 0 {
                let Some(source) =
                    results
                        .iter()
                        .filter(|r| !r.ready)
                        .find_map(|r| match r.unresolved {
                            Some(Unresolved::Changed(source)) => Some(source),
                            _ => None,
                        })
                else {
                    break;
                };
                let fresh = self
                    .refresh(peer, site, BranchChanged { source, remaining }, &mut delays)
                    .await?;
                (results, remaining) = probe(&fresh, known)
                    .await
                    .map_err(|_| "fresh parsed coverage unavailable")?;
                *self = fresh;
            }
            Ok::<_, &'static str>(())
        };
        let error = match tokio::time::timeout(HANDSHAKE * 2, refresh).await {
            Ok(Ok(())) => return Ok(results),
            Ok(Err(reason)) => reason,
            Err(_) => "parsed refresh timed out",
        };
        for result in &mut results {
            if !result.ready {
                result.unresolved = Some(Unresolved::Refresh(error));
            }
        }
        Ok(results)
    }

    async fn probe(
        &self,
        lookup: &mut super::Lookup<'_>,
        site: &str,
        keys: &[ParsedKey],
        slots: &[Hash],
        known: &mut Known,
    ) -> Result<Vec<Coverage>> {
        let peer = lookup.peer;
        for root in self.expired.iter().flat_map(|h| h.values()) {
            known.history(root, &possible(root, keys)?);
        }
        let mut batch = Batch {
            site,
            ids: keys.iter().map(|k| *k.capture.unwrap().1).collect(),
            results: (0..keys.len())
                .map(|i| Coverage {
                    owner: known.writers.get(&i).copied(),
                    ..Coverage::default()
                })
                .collect(),
        };
        for (source, (committed, which)) in &known.histories {
            if self
                .all
                .get(source)
                .is_none_or(|c| c.root.revision.committed < *committed)
            {
                for &i in which {
                    batch
                        .results
                        .get_mut(i)
                        .context("invalid saved batch")?
                        .unresolved = Some(Unresolved::Unknown);
                }
            }
        }
        let all = (0..keys.len()).collect::<Vec<_>>();
        batch
            .check(lookup, &all, None, std::iter::once(peer.endpoint.addr()))
            .await;
        for source in self.all.values() {
            let root = &source.root;
            let pending = root.revision.ready < root.revision.committed;
            let mut parts = Vec::new();
            let local = self.local.get(&root.source).filter(|t| t.root == *root);
            if let Err(error) = lookup.parts(source, local, &mut parts).await {
                let reason = if error.is::<BranchChanged>() {
                    Unresolved::Changed(root.source)
                } else {
                    Unresolved::Unknown
                };
                let which = if matches!(reason, Unresolved::Changed(_)) {
                    all.clone()
                } else {
                    possible(root, keys)?
                };
                for &i in &which {
                    batch.results[i].unresolved = Some(reason);
                }
                known.history(root, &which);
                continue;
            }
            let ranges = parts
                .iter()
                .map(|part| {
                    Ok((
                        ParsedKey::new(&part.first.url, part.first.capture)?,
                        ParsedKey::new(&part.last.url, part.last.capture)?,
                        &part.id,
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            let mut which = Vec::new();
            for (i, key) in keys.iter().enumerate() {
                let at = ranges.partition_point(|(_, last, _)| last < key);
                let range = ranges.get(at).filter(|(first, _, _)| first <= key);
                if range.is_some() || pending {
                    which.push(i);
                }
                let history = range
                    .or_else(|| ranges.get(at).filter(|(first, _, _)| first.url == key.url))
                    .or_else(|| {
                        at.checked_sub(1)
                            .and_then(|at| ranges.get(at))
                            .filter(|(_, last, _)| last.url == key.url)
                    });
                if let Some(owner) = &source.writer {
                    if let Some((_, _, id)) = history {
                        batch.results[i]
                            .writers
                            .push(((*id).clone(), owner.clone()));
                    } else if pending {
                        batch.results[i]
                            .writers
                            .push((root.source.to_string(), owner.clone()));
                    }
                }
            }
            known.history(root, &which);
            let mut holders = source.holders.values().cloned().collect::<Vec<_>>();
            holders.sort_by_key(|a| a.id != peer.endpoint.id());
            batch
                .check(
                    lookup,
                    &which,
                    Some((root.source, root.version())),
                    holders.into_iter(),
                )
                .await;
        }
        let remaining = all
            .into_iter()
            .filter(|&i| !batch.results[i].ready)
            .collect::<Vec<_>>();
        if remaining.is_empty() {
            return Ok(batch.results);
        }
        ensure!(!lookup.directory.partial && lookup.budget > 0);
        for index in &self.indexes {
            let requested = remaining.iter().map(|&i| slots[i]).collect();
            let op = Operation::Writers(PARSER_VERSION, requested);
            let writers = match peer
                .exchange_parsed(index.clone(), op, &mut lookup.budget)
                .await?
            {
                Reply::Writers(writers) => writers,
                Reply::Busy => {
                    for &i in &remaining {
                        batch.results[i].unresolved = Some(Unresolved::Busy);
                    }
                    return Ok(batch.results);
                }
                _ => anyhow::bail!("missing writer assignments"),
            };
            ensure!(writers.len() == remaining.len());
            for (&i, writer) in remaining.iter().zip(writers) {
                if let Some(writer) = writer {
                    let result = &mut batch.results[i];
                    if result.owner.is_some_and(|id| id != writer) {
                        result.unresolved = Some(Unresolved::Unknown);
                    } else {
                        result.owner = Some(writer);
                        known.assigned(i, writer);
                    }
                }
            }
        }
        let mut owners = BTreeMap::<_, Vec<_>>::new();
        for (i, result) in batch.results.iter().enumerate() {
            if !result.ready
                && let Some(owner) = result.owner
                && owner != peer.endpoint.id()
            {
                owners.entry(owner).or_default().push(i);
            }
        }
        for (owner, which) in owners {
            let addr = self
                .all
                .values()
                .find_map(|c| {
                    c.writer
                        .as_ref()
                        .filter(|w| w.id == owner)
                        .or_else(|| c.holders.get(&owner))
                })
                .cloned()
                .unwrap_or_else(|| owner.into());
            batch
                .check(lookup, &which, None, std::iter::once(addr))
                .await;
        }
        Ok(batch.results)
    }

    pub(in crate::replication) async fn confirmed(
        &self,
        peer: &Replication,
        site: &str,
        ids: &[[u8; 32]],
    ) -> Result<Vec<[u8; 32]>> {
        let mut lookup = peer.parsed_lookup(Selection::Site(site.into()), self.roots.clone())?;
        let mut batch = Batch {
            site,
            ids: ids.to_vec(),
            results: (0..ids.len()).map(|_| Coverage::default()).collect(),
        };
        for source in self.all.values() {
            let which = (0..ids.len())
                .filter(|i| !batch.results[*i].ready)
                .collect::<Vec<_>>();
            if which.is_empty() {
                break;
            }
            let root = &source.root;
            batch
                .check(
                    &mut lookup,
                    &which,
                    Some((root.source, root.version())),
                    source.holders.values().cloned(),
                )
                .await;
        }
        Ok(ids
            .iter()
            .zip(batch.results)
            .filter_map(|(id, c)| c.ready.then_some(*id))
            .collect())
    }
}
