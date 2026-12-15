use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use iroh::{EndpointId, endpoint::Connection};
use iroh_blobs::Hash;
use owc_control::parsed::Plan;
use owc_store::{PartFiles, ReaderGuard, fingerprint::Fingerprint, sealed};
use serde::{Deserialize, Serialize};

use super::{Page, Replication, Servers, blocking, coverage::Snapshot};

#[derive(Default)]
pub(super) struct Pins(pub Vec<Connection>);

impl Drop for Pins {
    fn drop(&mut self) {
        for connection in &self.0 {
            connection.close(0u8.into(), b"SQL planning finished");
        }
    }
}

#[derive(Default)]
pub(in crate::replication) struct Coverage {
    pub(super) pins: Pins,
    pub plan: Plan,
    pub captures: Option<owc_control::CaptureCoverage>,
    pub summaries: Vec<owc_crawl::index::Summary>,
    pub sites: BTreeMap<String, Vec<usize>>,
    pub fingerprints: BTreeMap<Hash, (Hash, Hash, Hash)>,
    pub servers: Servers,
    pub local: BTreeMap<Hash, Arc<Snapshot>>,
}

#[derive(Serialize, Deserialize, Clone)]
pub(in crate::replication) struct Assignment {
    source: Hash,
    version: Hash,
    parts: BTreeSet<String>,
}

impl Coverage {
    pub fn assign(&self, own: EndpointId) -> Result<BTreeMap<EndpointId, Vec<Assignment>>> {
        ensure!(
            !self.plan.limited,
            "SQL discovery exceeded its limit; narrow the query"
        );
        ensure!(
            !self.plan.incomplete,
            "incomplete SQL coverage: an index, parsed view or holder is missing, stale or not ready"
        );
        let mut workers: BTreeMap<EndpointId, Vec<Assignment>> = BTreeMap::new();
        for view in &self.plan.views {
            ensure!(
                !view.limited
                    && !view.missing_branch
                    && view.parsed <= view.committed
                    && view
                        .parts
                        .iter()
                        .map(|p| p.captures)
                        .try_fold(0u64, u64::checked_add)
                        == Some(view.parsed),
                "incomplete SQL snapshot"
            );
            let mut assigned: BTreeMap<EndpointId, BTreeSet<String>> = BTreeMap::new();
            let mut seen = BTreeSet::new();
            for part in &view.parts {
                ensure!(seen.insert(&part.id), "repeated SQL part");
                let full = view.available.iter();
                let partial = view
                    .partial
                    .iter()
                    .flat_map(|p| p.iter())
                    .filter(|(_, parts)| view.available.is_empty() && parts.contains(&part.id))
                    .map(|(id, _)| id);
                let id = full
                    .chain(partial)
                    .map(|id| id.parse::<EndpointId>())
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .min_by_key(|id| {
                        (
                            *id != own,
                            !assigned.contains_key(id),
                            !workers.contains_key(id),
                        )
                    })
                    .context("missing SQL holder")?;
                assigned.entry(id).or_default().insert(part.id.clone());
            }
            for (id, parts) in assigned {
                workers.entry(id).or_default().push(Assignment {
                    source: view.source.parse()?,
                    version: view.version.parse()?,
                    parts,
                });
            }
        }
        Ok(workers)
    }
}

impl Replication {
    pub(in crate::replication) async fn open_assigned(
        &self,
        work: Vec<Assignment>,
        local: Option<&Coverage>,
        guard: &Arc<ReaderGuard>,
        deadline: std::time::Instant,
    ) -> Result<Vec<PartFiles>> {
        Ok(self.open_inputs(work, local, guard, deadline).await?.0)
    }

    pub(in crate::replication) async fn open_inputs(
        &self,
        work: Vec<Assignment>,
        local: Option<&Coverage>,
        guard: &Arc<ReaderGuard>,
        deadline: std::time::Instant,
    ) -> Result<(Vec<PartFiles>, Option<Fingerprint>)> {
        ensure!(!work.is_empty(), "empty SQL assignment");
        let mut inputs = Some(Fingerprint::default());
        let mut parts = Vec::new();
        let mut sources = BTreeSet::new();
        for pin in work {
            ensure!(
                sources.insert(pin.source) && !pin.parts.is_empty(),
                "invalid SQL assignment"
            );
            let source = match local {
                Some(c) => c.local.get(&pin.source).cloned(),
                None => self.published(pin.source, pin.version),
            }
            .context("unknown SQL snapshot")?;
            let source = source.tree.clone();
            ensure!(
                source.root.source == pin.source && source.root.version() == pin.version,
                "stale SQL assignment"
            );
            let revision = source.root.revision;
            if let Some((all, ready)) = &source.inputs
                && revision.committed == revision.ready
                && all == ready
                && revision.parts == pin.parts.len() as u64
            {
                if let Some(inputs) = &mut inputs {
                    ensure!(
                        ready.count == revision.ready
                            && source.root.fingerprints
                                == Some((
                                    Hash::from_bytes(all.value),
                                    Hash::from_bytes(ready.value)
                                )),
                        "conflicting parsed fingerprint"
                    );
                    inputs.combine(ready.value, revision.ready)?;
                }
            } else {
                inputs = None;
            }
            if source.seal.is_some() {
                ensure!(
                    local.is_some() || self.shares_parts(),
                    "SQL replica unavailable"
                );
                let folder = sealed::folder(&self.dir, false, pin.source.as_bytes());
                ensure!(revision.ready == revision.committed, "stale SQL replica");
                if let Some(pin) = &source.pin {
                    guard.retain(pin.clone());
                }
                for id in pin.parts {
                    let entry = source
                        .held
                        .get(&id)
                        .context("missing assigned SQL replica")?;
                    ensure!(
                        self.matching_files(&folder, entry).await?.is_empty(),
                        "damaged parsed copy"
                    );
                    parts.push(entry.view.files(&folder)?);
                }
            } else {
                let expected = source
                    .pages
                    .values()
                    .filter_map(|(_, page)| match page {
                        Page::Parts(parts) => Some(parts),
                        _ => None,
                    })
                    .flatten()
                    .map(|(_, part)| part.id.clone())
                    .collect::<BTreeSet<_>>();
                ensure!(expected == pin.parts, "incomplete SQL assignment");
                let guard = guard.clone();
                parts.push(
                    blocking(move || {
                        source
                            .read
                            .as_ref()
                            .context("missing published files")?
                            .ready_files(&guard, deadline)
                            .map_err(anyhow::Error::from)
                    })
                    .await??,
                );
            }
        }
        Ok((parts, inputs))
    }
}
