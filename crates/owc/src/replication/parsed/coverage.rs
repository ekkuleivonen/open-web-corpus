use std::collections::{BTreeMap, HashSet};

use anyhow::{Context, Result, ensure};
use iroh::{EndpointAddr, EndpointId};
use iroh_blobs::Hash;
use owc_control::parsed::Selection;
use owc_parse::PARSER_VERSION;
use owc_store::{Bodies, ParsedKey, Part, Records, sealed};
use serde::{Deserialize, Serialize};

use super::{CONTACTS, Operation, Replication, Reply, WriterHeads};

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

#[derive(Default)]
pub(in crate::replication) struct Coverage {
    pub ready: bool,
    pub unresolved: bool,
    pub owner: Option<EndpointId>,
    pub writers: Vec<(String, EndpointAddr)>,
}

impl Replication {
    async fn replica_outcomes(
        &self,
        tree: super::LocalSource,
        ids: Vec<[u8; 32]>,
    ) -> Result<Reply> {
        ensure!(!tree.held.is_empty());
        let revision = tree.root.revision;
        let complete =
            tree.held.len() as u64 == revision.parts && revision.ready == revision.committed;
        let folder = sealed::folder(&self.dir, false, tree.root.source.as_bytes());
        for entry in tree.held.values() {
            ensure!(
                self.matching_files(&folder, entry).await?.is_empty(),
                "damaged parsed copy"
            );
        }
        tokio::task::spawn_blocking(move || {
            let mut missing: HashSet<_> = ids.iter().copied().collect();
            for entry in tree.held.values() {
                let files = entry.view.files(&folder)?;
                for of in files.archives {
                    let mut input = Records::open(&files.part, &of.archive, Bodies::None)?;
                    while let Some(row) = input.read()? {
                        missing.remove(&row.capture_id);
                    }
                }
            }
            Ok(Reply::Outcomes(
                ids.iter()
                    .map(|id| {
                        if !missing.contains(id) {
                            Outcome::Ready
                        } else if complete {
                            Outcome::Absent
                        } else {
                            Outcome::Unknown
                        }
                    })
                    .collect(),
            ))
        })
        .await?
    }

    pub(super) async fn outcomes(
        &self,
        caller: EndpointId,
        site: String,
        view: Option<(Hash, Hash)>,
        ids: Vec<[u8; 32]>,
    ) -> Result<Reply> {
        let local = if let Some((source, version)) = view {
            match self.published(source, version) {
                Some(tree) if tree.seal.is_none() => self.tree(tree.part.clone(), None).await?,
                None if caller != self.endpoint.id() => return Ok(Reply::Stale),
                _ => Some(std::sync::Arc::new(self.replica_tree(source).await?)),
            }
        } else {
            None
        };
        self.view_outcomes(caller, site, view, ids, local.as_ref())
            .await
    }

    pub(in crate::replication) async fn view_outcomes(
        &self,
        caller: EndpointId,
        site: String,
        view: Option<(Hash, Hash)>,
        ids: Vec<[u8; 32]>,
        local: Option<&super::LocalSource>,
    ) -> Result<Reply> {
        let snapshot = if let Some((source, version)) = view {
            let Some(local) = local else {
                return Ok(Reply::Stale);
            };
            ensure!(local.root.source == source && local.root.version() == version);
            if local.seal.is_some() {
                ensure!(caller == self.endpoint.id() || self.shares_parts());
                return self.replica_outcomes(local.clone(), ids).await;
            }
            Some(local.clone())
        } else {
            super::Filter::new(&Selection::Site(site.clone()))?;
            None
        };
        let guard = self.readers().map(|r| r.enter());
        let dir = self.dir.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let found = match snapshot {
                Some(tree) => tree
                    .read
                    .as_ref()
                    .context("missing published files")?
                    .outcomes(&ids)?,
                None => owc_store::parsed_outcomes(&dir, Part::whole_site(&site), &ids)?,
            };
            Ok(Reply::Outcomes(
                ids.iter()
                    .map(|id| match found.get(id) {
                        Some(true) => Outcome::Ready,
                        Some(false) => Outcome::Pending,
                        None => Outcome::Absent,
                    })
                    .collect(),
            ))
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
        for addr in holders.take(CONTACTS) {
            if remaining.is_empty() {
                return;
            }
            let ids = remaining.iter().map(|&i| self.ids[i]).collect();
            let op = Operation::Outcomes(PARSER_VERSION, self.site.to_owned(), view, ids);
            if let Ok(Reply::Outcomes(answer)) = lookup
                .peer
                .exchange_parsed(addr, op, &mut lookup.budget)
                .await
                && answer.len() == remaining.len()
            {
                let mut unknown = Vec::new();
                for (i, status) in remaining.into_iter().zip(answer) {
                    match status {
                        Outcome::Ready => self.results[i].ready = true,
                        Outcome::Pending => self.results[i].unresolved = true,
                        Outcome::Unknown => unknown.push(i),
                        Outcome::Absent => (),
                    }
                }
                remaining = unknown;
            }
        }
        for i in remaining {
            self.results[i].unresolved = true;
        }
    }
}

impl WriterHeads {
    pub(in crate::replication) async fn coverage(
        &self,
        peer: &Replication,
        site: &str,
        keys: &[ParsedKey],
        slots: &[Hash],
        known: &mut Known,
    ) -> Result<Vec<Coverage>> {
        ensure!(
            (1..=BATCH).contains(&keys.len())
                && keys.len() == slots.len()
                && !self.indexes.is_empty()
        );
        let mut lookup = peer.parsed_lookup(Selection::Site(site.into()), self.roots.clone())?;
        lookup.budget = lookup.budget.min(self.budget);
        lookup.filter.visits = keys.to_vec();
        for root in self.expired.values() {
            known.history(root, &possible(root, keys)?);
        }
        let mut batch = Batch {
            site,
            ids: keys.iter().map(|k| *k.visit.unwrap().1).collect(),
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
                        .unresolved = true;
                }
            }
        }
        let all = (0..keys.len()).collect::<Vec<_>>();
        batch
            .check(
                &mut lookup,
                &all,
                None,
                std::iter::once(peer.endpoint.addr()),
            )
            .await;
        for contribution in self.all.values() {
            let root = &contribution.root;
            let pending = root.revision.ready < root.revision.committed;
            let mut parts = Vec::new();
            let local = self.local.get(&root.source).filter(|t| t.root == *root);
            if lookup.parts(contribution, local, &mut parts).await.is_err() {
                let which = possible(root, keys)?;
                for &i in &which {
                    batch.results[i].unresolved = true;
                }
                known.history(root, &which);
                continue;
            }
            let ranges = parts
                .iter()
                .map(|part| {
                    Ok((
                        ParsedKey::new(&part.first.url, part.first.visit)?,
                        ParsedKey::new(&part.last.url, part.last.visit)?,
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
                if let Some(owner) = contribution.holders.get(&root.origin) {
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
            let mut holders = contribution.holders.values().cloned().collect::<Vec<_>>();
            holders.sort_by_key(|a| a.id != peer.endpoint.id());
            batch
                .check(
                    &mut lookup,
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
            let Reply::Writers(writers) = peer
                .exchange_parsed(index.clone(), op, &mut lookup.budget)
                .await?
            else {
                anyhow::bail!("missing writer assignments");
            };
            ensure!(writers.len() == remaining.len());
            for (&i, writer) in remaining.iter().zip(writers) {
                if let Some(writer) = writer {
                    let result = &mut batch.results[i];
                    if result.owner.is_some_and(|id| id != writer) {
                        result.unresolved = true;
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
                .find_map(|c| c.holders.get(&owner))
                .cloned()
                .unwrap_or_else(|| owner.into());
            batch
                .check(&mut lookup, &which, None, std::iter::once(addr))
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
        for contribution in self.all.values() {
            let which = (0..ids.len())
                .filter(|i| !batch.results[*i].ready)
                .collect::<Vec<_>>();
            if which.is_empty() {
                break;
            }
            let root = &contribution.root;
            batch
                .check(
                    &mut lookup,
                    &which,
                    Some((root.source, root.version())),
                    contribution.holders.values().cloned(),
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
