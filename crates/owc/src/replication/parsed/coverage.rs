use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use iroh::{EndpointAddr, EndpointId};
use iroh_blobs::Hash;
use owc_control::parsed::Selection;
use owc_parse::PARSER_VERSION;
use owc_store::{ParsedKey, Part};
use serde::{Deserialize, Serialize};

use super::{CONTACTS, Operation, Replication, Reply, WriterHeads};

pub(in crate::replication) const BATCH: usize = 128;
pub(in crate::replication) type Known = BTreeMap<Hash, Vec<usize>>;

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
    pub(super) async fn outcomes(
        &self,
        site: String,
        view: Option<(Hash, Hash)>,
        ids: Vec<[u8; 32]>,
    ) -> Result<Reply> {
        let (part, expected) = if let Some((source, version)) = view {
            let sources = self.sources.lock().unwrap();
            let local = sources.get(&source).context("unknown parsed source")?;
            if local.version != version {
                return Ok(Reply::Stale);
            }
            (local.part.clone(), Some((local.manifest, local.committed)))
        } else {
            super::Filter::new(&Selection::Site(site.clone()))?;
            (Part::whole_site(&site), None)
        };
        let guard = self.readers().map(|r| r.enter());
        let dir = self.dir.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let found = owc_store::parsed_outcomes(&dir, &part, &ids, expected)?;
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
        if which.is_empty() {
            return;
        }
        let ids = which.iter().map(|&i| self.ids[i]).collect::<Vec<_>>();
        for addr in holders.take(CONTACTS) {
            let op = Operation::Outcomes(PARSER_VERSION, self.site.to_owned(), view, ids.clone());
            if let Ok(Reply::Outcomes(answer)) = lookup
                .peer
                .exchange_parsed(addr, op, &mut lookup.budget)
                .await
                && answer.len() == which.len()
            {
                for (&i, status) in which.iter().zip(answer) {
                    self.results[i].ready |= status == Outcome::Ready;
                    self.results[i].unresolved |= status == Outcome::Pending;
                }
                return;
            }
        }
        for &i in which {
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
        known: &mut Known,
    ) -> Result<Vec<Coverage>> {
        ensure!((1..=BATCH).contains(&keys.len()) && !self.indexes.is_empty());
        let mut lookup = peer.parsed_lookup(Selection::Site(site.into()), self.roots.clone())?;
        lookup.budget = lookup.budget.min(self.budget);
        lookup.filter.visits = keys.to_vec();
        for (source, root) in &self.expired {
            if self
                .all
                .get(source)
                .is_none_or(|c| c.root.revision.committed < root.revision.committed)
            {
                let which = possible(root, keys)?;
                if !which.is_empty() {
                    known.insert(*source, which);
                }
            }
        }
        let mut batch = Batch {
            site,
            ids: keys.iter().map(|k| *k.visit.unwrap().1).collect(),
            results: keys.iter().map(|_| Coverage::default()).collect(),
        };
        for (source, which) in known.iter() {
            if !self.all.contains_key(source)
                || self.expired.get(source).is_some_and(|root| {
                    root.revision.committed > self.all[source].root.revision.committed
                })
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
            if lookup.parts(contribution, None, &mut parts).await.is_err() {
                let which = possible(root, keys)?;
                for &i in &which {
                    batch.results[i].unresolved = true;
                }
                if !which.is_empty() {
                    known.insert(root.source, which);
                }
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
            if !which.is_empty() {
                known.insert(root.source, which.clone());
            }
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
            let ids = remaining.iter().map(|&i| batch.ids[i]).collect();
            let op = Operation::Writers(PARSER_VERSION, ids);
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
                    result.unresolved |= result.owner.is_some_and(|id| id != writer);
                    result.owner = Some(writer);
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
}
