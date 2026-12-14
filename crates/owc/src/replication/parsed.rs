mod db;
mod tree;

use std::collections::BTreeMap;
use std::sync::Weak;
use std::time::Duration;

use anyhow::{Result, ensure};
use iroh::{EndpointAddr, EndpointId, Signature};
use iroh_blobs::Hash;
use owc_control::parsed::{Candidate, Plan, Selection, View};
use serde::{Deserialize, Serialize};
use tokio::time::{Instant, MissedTickBehavior, interval};

use super::{
    INDEX_COPIES, Limits, Replication, Reply, Request, Servers,
    routes::{CONTACTS, Directory, prefix},
};
pub(super) use db::DATABASE;
pub(super) use tree::Page;
use tree::{Edge, Filter, Revision, Root, Slot, Tree, select};

const SQL: &str = "compute:sql";

fn heads() -> u64 {
    prefix(blake3::hash(b"owc:parsed:heads:v1").as_bytes())
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Claim {
    root: Root,
    addr: EndpointAddr,
    signature: Signature,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Update {
    Head(Box<Claim>),
    Page(Slot, Revision, Page),
}

impl Update {
    fn revision(&self) -> Revision {
        match self {
            Self::Head(claim) => claim.root.revision,
            Self::Page(_, revision, _) => *revision,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Operation {
    Put(Update),
    Heads(Selection),
    Read(EndpointId, Slot),
    Check(Hash, Hash, Selection),
}

#[derive(Default)]
pub(super) struct Publications {
    sent: BTreeMap<(Hash, u8, u64), Hash>,
    routing: Option<(Hash, Instant)>,
    generation: Option<u64>,
}

impl Replication {
    fn head_message(&self, root: &Root, addr: &EndpointAddr) -> Vec<u8> {
        serde_json::to_vec(&("owc:parsed:v1", Hash::new(self.secret), root, addr)).unwrap()
    }

    fn claim(&self, root: Root) -> Claim {
        let addr = self.endpoint.addr();
        let signature = self
            .endpoint
            .secret_key()
            .sign(&self.head_message(&root, &addr));
        Claim {
            root,
            addr,
            signature,
        }
    }

    fn valid_head(&self, claim: &Claim) -> bool {
        let root = &claim.root;
        let revision = root.revision;
        revision.ready <= revision.committed
            && revision.parts <= revision.ready
            && (revision.ready > 0) == root.top.is_some()
            && root
                .top
                .as_ref()
                .is_none_or(|edge| edge.slot.source == root.source && edge.slot.position == 0)
            && claim
                .addr
                .id
                .verify(&self.head_message(root, &claim.addr), &claim.signature)
                .is_ok()
    }

    fn readers(&self) -> Option<std::sync::Arc<owc_store::Readers>> {
        self.writer
            .get()
            .and_then(Weak::upgrade)
            .map(|s| s.readers().clone())
    }

    async fn trees(&self, check: Option<Filter>) -> Result<Vec<Tree>> {
        let dir = self.dir.clone();
        let guard = self.readers().map(|r| r.enter());
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let views = owc_store::published(&dir, |part| {
                check
                    .as_ref()
                    .is_some_and(|f| f.matches(&part.sites, &part.first, &part.last))
            })?;
            views.into_iter().map(Tree::build).collect()
        })
        .await?
    }

    async fn exchange_parsed(
        &self,
        addr: EndpointAddr,
        op: Operation,
        remaining: &mut usize,
    ) -> Result<Reply> {
        ensure!(*remaining > 0, "parsed lookup exceeds memory budget");
        if addr.id == self.endpoint.id() {
            let response = self.parsed_request(addr.id, op).await?;
            charge(remaining, &response)?;
            Ok(response)
        } else {
            self.ask_bounded(addr, Request::ParsedV1(Box::new(op)), remaining)
                .await
        }
    }

    async fn distribute(
        &self,
        directory: &mut Directory,
        roots: &Servers,
        key: u64,
        update: Update,
    ) -> Result<()> {
        let limits = Limits::read(&self.dir).map_err(anyhow::Error::msg)?;
        ensure!(
            limits.allows(SQL) && limits.fits_in_memory(serde_json::to_vec(&update)?.len() as u64)
        );
        let targets = directory.targets(self, key, roots).await;
        let mut copies = 0;
        for addr in targets {
            ensure!(self.allows(SQL, 0));
            let mut remaining = super::protocol::MAX_METADATA;
            if matches!(
                self.exchange_parsed(addr, Operation::Put(update.clone()), &mut remaining)
                    .await,
                Ok(Reply::Published)
            ) {
                copies += 1;
                if copies == INDEX_COPIES {
                    break;
                }
            }
        }
        ensure!(copies > 0, "parsed publication incomplete");
        Ok(())
    }

    pub(super) async fn publish_parsed(&self, known: &mut Publications) -> Result<()> {
        let roots = self.roots();
        if roots.is_empty() || !self.allows(SQL, 0) {
            return Ok(());
        }
        let routing = Hash::new(serde_json::to_vec(&(&roots, self.endpoint.addr()))?);
        let generation = self.readers().map(|r| r.generation());
        if known
            .routing
            .is_none_or(|(id, at)| id != routing || at.elapsed() >= Duration::from_secs(60))
        {
            known.sent.clear();
            known.routing = Some((routing, Instant::now()));
        } else if generation.is_some() && known.generation == generation {
            return Ok(());
        }
        known.generation = None;
        let mut directory = Directory::default();
        let mut complete = true;
        for tree in self.trees(None).await? {
            let root = tree.root;
            self.sources.lock().unwrap().insert(root.source, tree.part);
            let head = (root.source, u8::MAX, 0);
            let version = root.version();
            if known.sent.get(&head) == Some(&version) {
                continue;
            }
            let mut ready = true;
            for (edge, page) in tree.pages.into_values() {
                let slot = edge.slot;
                let tag = (slot.source, slot.level, slot.position);
                if known.sent.get(&tag) == Some(&edge.digest) {
                    continue;
                }
                if self
                    .distribute(
                        &mut directory,
                        &roots,
                        slot.key(),
                        Update::Page(slot, root.revision, page),
                    )
                    .await
                    .is_err()
                {
                    ready = false;
                    break;
                }
                known.sent.insert(tag, edge.digest);
            }
            if ready
                && self
                    .distribute(
                        &mut directory,
                        &roots,
                        heads(),
                        Update::Head(Box::new(self.claim(root))),
                    )
                    .await
                    .is_ok()
            {
                known.sent.insert(head, version);
            } else {
                complete = false;
            }
        }
        ensure!(complete, "parsed publication incomplete");
        known.generation = generation;
        Ok(())
    }

    pub(super) async fn share_parsed(&self) {
        let mut periodic = interval(Duration::from_secs(1));
        periodic.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut known = Publications::default();
        loop {
            periodic.tick().await;
            if let Err(error) = self.publish_parsed(&mut known).await {
                eprintln!("owc: parsed index: {error:#}");
            }
        }
    }
}

struct Contribution {
    root: Root,
    holders: Servers,
}

impl Contribution {
    fn merge(all: &mut BTreeMap<Hash, Self>, claim: Claim) -> Result<()> {
        let root = claim.root;
        let entry = all.entry(root.source).or_insert_with(|| Self {
            root: root.clone(),
            holders: Servers::new(),
        });
        match root.revision.cmp(&entry.root.revision) {
            std::cmp::Ordering::Greater => {
                entry.root = root;
                entry.holders.clear();
            }
            std::cmp::Ordering::Less => return Ok(()),
            std::cmp::Ordering::Equal => ensure!(entry.root == root, "conflicting parsed heads"),
        }
        entry.holders.insert(claim.addr.id, claim.addr);
        Ok(())
    }
}

fn charge(remaining: &mut usize, value: &impl Serialize) -> Result<()> {
    *remaining = remaining
        .checked_sub(serde_json::to_vec(value)?.len())
        .ok_or_else(|| anyhow::anyhow!("parsed lookup exceeds memory budget"))?;
    Ok(())
}

struct Lookup<'a> {
    peer: &'a Replication,
    roots: Servers,
    directory: Directory,
    selection: Selection,
    filter: Filter,
    checks: usize,
    budget: usize,
}

impl Lookup<'_> {
    async fn page(&mut self, edge: &Edge, holders: &Servers) -> Result<Page> {
        ensure!(self.budget > 0, "parsed lookup exceeds memory budget");
        let targets = self
            .directory
            .targets(self.peer, edge.slot.key(), &self.roots)
            .await;
        for holder in holders.keys().take(CONTACTS) {
            for addr in &targets {
                if let Ok(Reply::ParsedPage(page)) = self
                    .peer
                    .exchange_parsed(
                        addr.clone(),
                        Operation::Read(*holder, edge.slot),
                        &mut self.budget,
                    )
                    .await
                    && page.edge(edge.slot).is_ok_and(|expected| expected == *edge)
                {
                    return Ok(page);
                }
            }
        }
        anyhow::bail!("missing parsed branch")
    }

    async fn parts(
        &mut self,
        contribution: &Contribution,
        local: Option<&Tree>,
    ) -> Result<Vec<Candidate>> {
        let mut parts = Vec::new();
        let root = &contribution.root;
        let mut todo = Vec::new();
        if let Some(top) = &root.top
            && self.filter.intersects(top)?
        {
            todo.push(top.clone());
        }
        while let Some(edge) = todo.pop() {
            let page = if let Some(tree) = local {
                let page = &tree.pages[&(edge.slot.level, edge.slot.position)].1;
                charge(&mut self.budget, page)?;
                page.clone()
            } else {
                self.page(&edge, &contribution.holders).await?
            };
            select(page, &self.filter, &mut todo, &mut parts)?;
        }
        Ok(parts)
    }

    async fn view(&mut self, contribution: Contribution, local: Option<&Tree>) -> View {
        let root = &contribution.root;
        let version = root.version();
        let parts = self.parts(&contribution, local).await;
        let mut available = Vec::new();
        for addr in contribution.holders.values() {
            if addr.id == self.peer.endpoint.id() {
                if local.is_some() {
                    available.push(addr.id.to_string());
                }
            } else if self.checks < CONTACTS {
                self.checks += 1;
                let check = Operation::Check(root.source, version, self.selection.clone());
                if matches!(
                    self.peer
                        .exchange_parsed(addr.clone(), check, &mut self.budget)
                        .await,
                    Ok(Reply::Ready)
                ) {
                    available.push(addr.id.to_string());
                }
            }
        }
        View {
            source: root.source.to_string(),
            version: version.to_string(),
            committed: root.revision.committed,
            parsed: root.revision.ready,
            holders: contribution
                .holders
                .keys()
                .map(ToString::to_string)
                .collect(),
            available,
            missing_branch: parts.is_err(),
            parts: parts.unwrap_or_default(),
        }
    }
}

impl Replication {
    pub(crate) async fn parsed(&self, selection: Selection, local: bool) -> Result<Plan> {
        let mut plan = Plan::default();
        let mut all = BTreeMap::new();
        let filter = Filter::new(&selection)?;
        let allowance = Limits::read(&self.dir)
            .map_err(anyhow::Error::msg)?
            .memory_allowance();
        let budget = allowance.min((owc_control::MAX_FRAME_BYTES / 2) as u64) as usize;
        if serde_json::to_vec(&selection)?.len() > budget {
            plan.incomplete = true;
            return Ok(plan);
        }
        let trees = match self.trees(Some(filter.clone())).await {
            Ok(trees) => trees,
            Err(_) => {
                plan.incomplete = true;
                Vec::new()
            }
        };
        let mut lookup = Lookup {
            peer: self,
            roots: self.roots(),
            directory: Directory::default(),
            filter,
            selection,
            checks: 0,
            budget,
        };
        for tree in &trees {
            if tree.root.matches(&lookup.filter)? {
                let claim = self.claim(tree.root.clone());
                if charge(&mut lookup.budget, &claim).is_err() {
                    plan.incomplete = true;
                    break;
                }
                Contribution::merge(&mut all, claim)?;
            }
        }
        if !local {
            for addr in lookup.directory.targets(self, heads(), &lookup.roots).await {
                let id = addr.id;
                let response = self
                    .exchange_parsed(
                        addr,
                        Operation::Heads(lookup.selection.clone()),
                        &mut lookup.budget,
                    )
                    .await;
                match response {
                    Ok(Reply::Missing) => (),
                    Ok(Reply::ParsedHeads(claims)) => {
                        plan.indexes.push(id.to_string());
                        for claim in claims {
                            if !self.valid_head(&claim)
                                || !claim.root.matches(&lookup.filter)?
                                || Contribution::merge(&mut all, claim).is_err()
                            {
                                plan.incomplete = true;
                            }
                        }
                    }
                    _ => plan.incomplete = true,
                }
            }
            plan.incomplete |= plan.indexes.is_empty();
        }
        for contribution in all.into_values() {
            let tree = trees.iter().find(|tree| tree.root == contribution.root);
            let view = lookup.view(contribution, tree).await;
            plan.incomplete |=
                view.missing_branch || view.available.is_empty() || view.parsed < view.committed;
            plan.views.push(view);
        }
        Ok(plan)
    }
}
