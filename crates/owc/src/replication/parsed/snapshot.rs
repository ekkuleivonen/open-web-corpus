use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use iroh::EndpointId;
use iroh_blobs::Hash;
use owc_control::parsed::Plan;
use owc_store::{
    PartFiles, ReaderGuard,
    sealed::{self, Catalog},
};
use serde::{Deserialize, Serialize};

use super::{LocalSource, Replication, Servers, Tree, copies};

#[derive(Default)]
pub(in crate::replication) struct Coverage {
    pub plan: Plan,
    pub servers: Servers,
    pub local: BTreeMap<Hash, LocalSource>,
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
                    && view.committed == view.parsed
                    && view
                        .parts
                        .iter()
                        .map(|p| p.visits)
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
    ) -> Result<Vec<PartFiles>> {
        ensure!(!work.is_empty(), "empty SQL assignment");
        let mut parts = Vec::new();
        let mut sources = BTreeSet::new();
        for pin in work {
            ensure!(
                sources.insert(pin.source) && !pin.parts.is_empty(),
                "invalid SQL assignment"
            );
            let source = match local {
                Some(c) => c.local.get(&pin.source).cloned(),
                None => self.sources.lock().unwrap().get(&pin.source).cloned(),
            }
            .context("unknown SQL snapshot")?;
            ensure!(source.version == pin.version, "stale SQL assignment");
            if source.replica {
                ensure!(
                    local.is_some() || self.shares_parts(),
                    "SQL replica not offered"
                );
                let folder = sealed::folder(&self.dir, false, pin.source.as_bytes());
                let catalog = Catalog::read(&folder)?;
                let mut remaining = pin.parts;
                for entry in &catalog.active {
                    if !remaining.remove(&owc_store::hex(&entry.view.range.id)) {
                        continue;
                    }
                    let root = self.branch(entry)?.root;
                    ensure!(
                        entry.generation == copies::generation(&catalog)
                            && root.source == pin.source
                            && root.version() == pin.version
                            && root.revision.ready == root.revision.committed
                            && self.matching_files(&folder, entry).await?.is_empty(),
                        "stale or damaged SQL replica"
                    );
                    parts.push(entry.view.files(&folder)?);
                }
                ensure!(remaining.is_empty(), "missing assigned SQL replica");
            } else {
                let dir = self.dir.clone();
                let guard = guard.clone();
                parts.push(
                    tokio::task::spawn_blocking(move || -> Result<PartFiles> {
                        let _guard = guard;
                        let (view, files) = owc_store::snapshot_part(&dir, source.part)?;
                        ensure!(
                            view.ready == view.committed
                                && view.ranges.len() == pin.parts.len()
                                && view
                                    .ranges
                                    .iter()
                                    .all(|r| pin.parts.contains(&owc_store::hex(&r.id))),
                            "incomplete SQL assignment"
                        );
                        let root = Tree::build(view)?.root;
                        ensure!(
                            root.source == pin.source && root.version() == pin.version,
                            "stale SQL snapshot"
                        );
                        Ok(files)
                    })
                    .await??,
                );
            }
        }
        Ok(parts)
    }
}
