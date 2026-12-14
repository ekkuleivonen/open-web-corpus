mod coverage;
mod db;
mod publish;
mod tree;

use std::collections::BTreeMap;
use std::sync::Weak;
use std::time::UNIX_EPOCH;

use anyhow::{Result, ensure};
use iroh::{EndpointAddr, EndpointId, Signature};
use iroh_blobs::Hash;
use owc_control::parsed::{Candidate, Plan, Selection, View};
use serde::{Deserialize, Serialize};

use super::{
    INDEX_COPIES, Limits, Replication, Reply, Request, Servers,
    routes::{CONTACTS, Directory, prefix},
};
pub(super) use coverage::{BATCH, Known, Outcome};
pub(super) use db::DATABASE;
pub(super) use publish::LocalSource;
#[cfg(test)]
pub(super) use publish::Publications;
pub(super) use tree::Page;
use tree::{Edge, Filter, Root, Slot, Tree, select};

const SQL: &str = "compute:sql";

const SHARDS: u8 = 8;
const LEASE: u64 = 3600 * 1_000_000_000;

fn now() -> u64 {
    UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos() as u64
}

fn heads(site: &str) -> impl Iterator<Item = u64> {
    let bucket = blake3::hash(site.as_bytes()).as_bytes()[0] % SHARDS;
    let shards = if site.is_empty() {
        0..SHARDS
    } else {
        bucket..bucket + 1
    };
    shards.map(|n| prefix(blake3::hash(format!("owc:parsed:heads:v1:{n}").as_bytes()).as_bytes()))
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Claim {
    root: Root,
    issued: u64,
    addr: EndpointAddr,
    signature: Signature,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Update {
    Head(Box<Claim>),
    Page(Slot, u64, Page),
}

impl Update {
    fn issued(&self) -> u64 {
        match self {
            Self::Head(claim) => claim.issued,
            Self::Page(_, issued, _) => *issued,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Operation {
    Put(Update),
    Heads(Selection),
    History(Selection),
    Read(EndpointId, Slot),
    Check(Hash, Hash, Selection),
    Outcomes(u32, String, Option<(Hash, Hash)>, Vec<[u8; 32]>),
    Assign(u32, Hash),
    Writers(u32, Vec<Hash>),
    Build(u32, Hash),
}

impl Replication {
    fn head_message(&self, root: &Root, issued: u64, addr: &EndpointAddr) -> Vec<u8> {
        serde_json::to_vec(&("owc:parsed:v1", Hash::new(self.secret), root, issued, addr)).unwrap()
    }

    fn claim(&self, root: Root) -> Claim {
        let addr = self.endpoint.addr();
        let issued = now();
        let signature = self
            .endpoint
            .secret_key()
            .sign(&self.head_message(&root, issued, &addr));
        Claim {
            root,
            issued,
            addr,
            signature,
        }
    }

    fn valid_head(&self, claim: &Claim) -> bool {
        let root = &claim.root;
        let revision = root.revision;
        root.source.as_bytes()
            == &owc_store::parsed_source(root.origin.as_bytes(), root.scope.as_bytes())
            && revision.ready <= revision.committed
            && revision.parts <= revision.ready
            && (revision.ready > 0) == root.top.is_some()
            && root
                .top
                .as_ref()
                .is_none_or(|edge| edge.slot.source == root.source && edge.slot.position == 0)
            && claim
                .addr
                .id
                .verify(
                    &self.head_message(root, claim.issued, &claim.addr),
                    &claim.signature,
                )
                .is_ok()
    }

    fn readers(&self) -> Option<std::sync::Arc<owc_store::Readers>> {
        self.writer
            .get()
            .and_then(Weak::upgrade)
            .map(|s| s.readers().clone())
    }

    async fn tree(&self, part: owc_store::Part, check: Option<Filter>) -> Result<Option<Tree>> {
        let dir = self.dir.clone();
        let guard = self.readers().map(|r| r.enter());
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            owc_store::published_part(&dir, &part, |range| {
                check
                    .as_ref()
                    .is_some_and(|f| f.matches(&range.sites, &range.first, &range.last))
            })?
            .map(Tree::build)
            .transpose()
        })
        .await?
    }

    pub(super) async fn exchange_parsed(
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
}

struct Contribution {
    root: Root,
    holders: Servers,
}

type Claims = BTreeMap<(Hash, EndpointId), Claim>;

fn remember(claims: &mut Claims, claim: Claim) {
    let key = (claim.root.source, claim.addr.id);
    if claims.get(&key).is_none_or(|old| claim.issued > old.issued) {
        claims.insert(key, claim);
    }
}

fn contributions(
    claims: Claims,
    local: &BTreeMap<Hash, Tree>,
    incomplete: &mut bool,
) -> BTreeMap<Hash, Contribution> {
    let mut all = BTreeMap::new();
    for claim in claims.values() {
        let root = &claim.root;
        if claim.addr.id == root.origin {
            all.insert(
                root.source,
                Contribution {
                    root: root.clone(),
                    holders: Servers::new(),
                },
            );
        }
    }
    for (source, tree) in local {
        all.entry(*source).or_insert_with(|| Contribution {
            root: tree.root.clone(),
            holders: Servers::new(),
        });
    }
    for claim in claims.into_values() {
        if let Some(entry) = all.get_mut(&claim.root.source)
            && claim.root == entry.root
        {
            entry.holders.insert(claim.addr.id, claim.addr);
        } else {
            *incomplete = true;
        }
    }
    all
}

fn charge(remaining: &mut usize, value: &impl Serialize) -> Result<()> {
    let size = serde_json::to_vec(value)?.len();
    if size > *remaining {
        *remaining = 0;
        anyhow::bail!("parsed lookup exceeds memory budget");
    }
    *remaining -= size;
    Ok(())
}

struct Lookup<'a> {
    peer: &'a Replication,
    roots: Servers,
    directory: Directory,
    selection: Selection,
    filter: Filter,
    checks: usize,
    expired: Option<BTreeMap<Hash, Root>>,
    budget: usize,
}

impl Lookup<'_> {
    async fn page(&mut self, edge: &Edge, holders: &Servers) -> Result<Page> {
        ensure!(self.budget > 0, "parsed lookup exceeds memory budget");
        let targets = self
            .directory
            .targets_bounded(self.peer, edge.slot.key(), &self.roots, &mut self.budget)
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
        parts: &mut Vec<Candidate>,
    ) -> Result<()> {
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
            select(page, &self.filter, &mut todo, parts)?;
        }
        Ok(())
    }

    async fn view(&mut self, contribution: Contribution, local: Option<&Tree>) -> View {
        let root = &contribution.root;
        let version = root.version();
        let mut parts = Vec::new();
        let missing_branch =
            self.parts(&contribution, local, &mut parts).await.is_err() && self.budget > 0;
        if missing_branch {
            parts.clear();
        }
        let mut available = Vec::new();
        let mut stale = Vec::new();
        let mut unchecked = Vec::new();
        for addr in contribution.holders.values() {
            if addr.id == self.peer.endpoint.id() {
                if local.is_some() {
                    available.push(addr.id.to_string());
                }
            } else if self.checks < CONTACTS && self.budget > 0 {
                self.checks += 1;
                let check = Operation::Check(root.source, version, self.selection.clone());
                match self
                    .peer
                    .exchange_parsed(addr.clone(), check, &mut self.budget)
                    .await
                {
                    Ok(Reply::Ready) => available.push(addr.id.to_string()),
                    Ok(Reply::Stale) => stale.push(addr.id.to_string()),
                    _ if self.budget == 0 => unchecked.push(addr.id.to_string()),
                    _ => (),
                }
            } else {
                unchecked.push(addr.id.to_string());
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
            unchecked,
            stale,
            limited: self.budget == 0,
            missing_branch,
            parts,
        }
    }

    async fn directory(
        &mut self,
        claims: &mut Claims,
        plan: &mut Plan,
        placing: bool,
    ) -> Result<Vec<EndpointAddr>> {
        let mut indexes = Vec::new();
        let mut answered = BTreeMap::new();
        for key in heads(self.filter.site.as_deref().unwrap_or_default()) {
            let targets = self
                .directory
                .targets_bounded(self.peer, key, &self.roots, &mut self.budget)
                .await;
            let expected = targets.len().clamp(1, INDEX_COPIES);
            let mut responses = 0;
            for addr in targets {
                let id = addr.id;
                if let Some(&replied) = answered.get(&id) {
                    responses += usize::from(replied);
                    continue;
                }
                if self.budget == 0 {
                    plan.limited = true;
                    plan.incomplete = true;
                    return Ok(indexes);
                }
                if placing && (self.expired.is_some() || indexes.len() < INDEX_COPIES) {
                    indexes.push(addr.clone());
                }
                let reply = self
                    .peer
                    .exchange_parsed(
                        addr,
                        if self.expired.is_some() {
                            Operation::History(self.selection.clone())
                        } else {
                            Operation::Heads(self.selection.clone())
                        },
                        &mut self.budget,
                    )
                    .await;
                let mut replied = false;
                match reply {
                    Ok(Reply::Missing) if placing => {
                        replied = true;
                        responses += 1;
                    }
                    Ok(Reply::Missing) => (),
                    Ok(Reply::ParsedHeads {
                        claims: found,
                        expired,
                        damaged,
                        limited,
                    }) => {
                        replied = true;
                        responses += 1;
                        plan.indexes.push(id.to_string());
                        plan.incomplete |= damaged || limited;
                        plan.limited |= limited;
                        if let Some(hints) = &mut self.expired {
                            for claim in expired {
                                if !self.peer.valid_head(&claim)
                                    || !claim.root.matches(&self.filter)?
                                {
                                    plan.incomplete = true;
                                } else if claim.root.revision.parser == owc_parse::PARSER_VERSION {
                                    let root = claim.root;
                                    if hints.get(&root.source).is_none_or(|old| {
                                        old.revision.committed < root.revision.committed
                                    }) {
                                        hints.insert(root.source, root);
                                    }
                                }
                            }
                        }
                        for claim in found {
                            if now().abs_diff(claim.issued) <= LEASE
                                && self.peer.valid_head(&claim)
                                && claim.root.matches(&self.filter).unwrap_or(false)
                            {
                                if claim.root.revision.parser != owc_parse::PARSER_VERSION {
                                    continue;
                                }
                                if claim.addr.id != self.peer.endpoint.id()
                                    || !claims.contains_key(&(claim.root.source, claim.addr.id))
                                {
                                    remember(claims, claim);
                                }
                            } else {
                                plan.incomplete = true;
                            }
                        }
                    }
                    _ => plan.incomplete = true,
                }
                answered.insert(id, replied);
            }
            plan.incomplete |= responses < expected || self.directory.partial;
        }
        Ok(indexes)
    }
}

pub(super) struct WriterHeads {
    pub indexes: Vec<EndpointAddr>,
    roots: Servers,
    all: BTreeMap<Hash, Contribution>,
    expired: BTreeMap<Hash, Root>,
    budget: usize,
}

impl WriterHeads {
    pub(super) async fn writers(
        &self,
        peer: &Replication,
        url: &str,
    ) -> Result<Vec<(String, EndpointAddr)>> {
        let mut lookup = peer.parsed_lookup(Selection::Url(url.into()), self.roots.clone())?;
        lookup.budget = lookup.budget.min(self.budget);
        let mut writers = Vec::new();
        for contribution in self.all.values() {
            let root = &contribution.root;
            if !root.matches(&lookup.filter)? {
                continue;
            }
            let Some(owner) = contribution.holders.get(&root.origin) else {
                continue;
            };
            let mut parts = Vec::new();
            lookup.parts(contribution, None, &mut parts).await?;
            if let Some(range) = parts.last() {
                writers.push((range.id.clone(), owner.clone()));
            } else if root.revision.ready < root.revision.committed {
                writers.push((root.source.to_string(), owner.clone()));
            }
        }
        ensure!(
            lookup.budget > 0 && !lookup.directory.partial,
            "incomplete parsed branch"
        );
        Ok(writers)
    }
}

impl Replication {
    fn parsed_lookup(&self, selection: Selection, roots: Servers) -> Result<Lookup<'_>> {
        let filter = Filter::new(&selection)?;
        let allowance = Limits::read(&self.dir)
            .map_err(anyhow::Error::msg)?
            .memory_allowance();
        let mut budget = allowance.min((owc_control::MAX_FRAME_BYTES / 2) as u64) as usize;
        if serde_json::to_vec(&selection)?.len() > budget {
            budget = 0;
        }
        Ok(Lookup {
            peer: self,
            roots,
            directory: Directory::default(),
            filter,
            selection,
            checks: 0,
            expired: None,
            budget,
        })
    }

    pub(super) async fn writer_heads(
        &self,
        site: &str,
        roots: Servers,
        repair: bool,
    ) -> Result<WriterHeads> {
        let mut lookup = self.parsed_lookup(Selection::Site(site.into()), roots)?;
        lookup.expired = repair.then(BTreeMap::new);
        let mut plan = Plan::default();
        let mut claims = Claims::new();
        let indexes = lookup.directory(&mut claims, &mut plan, true).await?;
        let all = contributions(claims, &BTreeMap::new(), &mut plan.incomplete);
        ensure!(
            !plan.incomplete && lookup.budget > 0,
            "parsed lookup unavailable"
        );
        Ok(WriterHeads {
            indexes,
            roots: lookup.roots,
            expired: lookup.expired.unwrap_or_default(),
            all,
            budget: lookup.budget,
        })
    }

    pub(crate) async fn parsed(&self, selection: Selection, local: bool) -> Result<Plan> {
        let mut plan = Plan::default();
        let mut claims = Claims::new();
        let mut lookup = self.parsed_lookup(selection, self.roots())?;
        if lookup.budget == 0 {
            plan.incomplete = true;
            plan.limited = true;
            return Ok(plan);
        }
        let mut trees = BTreeMap::new();
        let dir = self.dir.clone();
        let (parts, pending) = tokio::task::spawn_blocking(move || {
            (
                owc_store::discovery_parts(&dir),
                super::catchup::pending(&dir),
            )
        })
        .await?;
        plan.incomplete |= parts.is_err() || pending.unwrap_or(true);
        for part in parts.unwrap_or_default() {
            match self.tree(part, Some(lookup.filter.clone())).await {
                Ok(Some(tree)) if tree.root.matches(&lookup.filter)? => {
                    let claim = self.claim(tree.root.clone());
                    if charge(&mut lookup.budget, &claim).is_err() {
                        plan.incomplete = true;
                        break;
                    }
                    trees.insert(tree.root.source, tree);
                    remember(&mut claims, claim);
                }
                Err(_) => plan.incomplete = true,
                _ => (),
            }
        }
        if !local {
            lookup.directory(&mut claims, &mut plan, false).await?;
        }
        for (source, contribution) in contributions(claims, &trees, &mut plan.incomplete) {
            let tree = trees
                .get(&source)
                .filter(|tree| tree.root == contribution.root);
            let view = lookup.view(contribution, tree).await;
            plan.incomplete |=
                view.missing_branch || view.available.is_empty() || view.parsed < view.committed;
            plan.views.push(view);
        }
        plan.limited |= lookup.budget == 0;
        plan.incomplete |= plan.limited;
        Ok(plan)
    }
}
