mod copies;
mod coverage;
mod db;
mod proof;
pub(super) use copies::{Copies, stored};
pub(super) use proof::{Head, PartKey};
mod publish;
mod snapshot;
pub(super) use snapshot::{Assignment, Coverage};
mod tree;

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};
use std::time::UNIX_EPOCH;

use anyhow::{Result, ensure};
use iroh::{EndpointAddr, EndpointId, Signature};
use iroh_blobs::Hash;
use owc_control::parsed::{Candidate, Plan, Sealed, Selection, View};
use serde::{Deserialize, Serialize};

use super::{
    INDEX_COPIES, Limits, Replication, Reply, Request, Servers, Session,
    protocol::blocking,
    routes::{CONTACTS, Directory, prefix},
};
pub(super) use coverage::{BATCH, Known, Outcome, Unresolved};
pub(super) use db::DATABASE;
pub(super) use publish::Versions;
type LocalSource = Arc<Tree>;
#[cfg(test)]
pub(super) use publish::Publications;
pub(super) use tree::Page;
use tree::{Edge, Filter, Revision, Root, Slot, Tree, select};

pub(super) const SQL: &str = "compute:sql";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Scope {
    Local,
    Network,
    Sql,
    WithCrawls,
}

const SHARDS: u8 = 8;
const LEASE: u64 = 3600 * 1_000_000_000;

fn now() -> u64 {
    UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos() as u64
}

pub(super) fn heads(site: &str) -> impl Iterator<Item = u64> {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seal: Option<Head>,
    #[serde(default)]
    missing: bool,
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
    ReadPublished(Hash, Slot),
    Outcomes(u32, String, Option<(Hash, Hash)>, Vec<[u8; 32]>),
    SnapshotOutcomes(Hash, Hash, Hash, Vec<[u8; 32]>),
    SnapshotSketch(Hash, Hash, usize),
    Assign(u32, Hash),
    Writers(u32, Vec<Hash>),
    Build(u32, Hash),
}

impl Replication {
    fn head_message(
        &self,
        root: &Root,
        issued: u64,
        addr: &EndpointAddr,
        sealed: Option<&Head>,
        missing: bool,
    ) -> Vec<u8> {
        if let Some(head) = sealed {
            return serde_json::to_vec(&(
                "owc:parsed:sealed:v1",
                Hash::new(self.secret),
                root,
                issued,
                addr,
                head,
                missing,
            ))
            .unwrap();
        }
        serde_json::to_vec(&("owc:parsed:v1", Hash::new(self.secret), root, issued, addr)).unwrap()
    }

    fn claim(&self, tree: &Tree) -> Claim {
        let root = tree.root.clone();
        let seal = if let Some(seal) = &tree.seal {
            Some(Head {
                root: root.clone(),
                seal: seal.clone(),
            })
        } else if root.origin == self.endpoint.id() && self.shares_parts() {
            self.writer_head(root.source)
        } else {
            None
        };
        let addr = self.endpoint.addr();
        let issued = now();
        let missing = tree.seal.is_some() && tree.held.is_empty();
        let signature = self.endpoint.secret_key().sign(&self.head_message(
            &root,
            issued,
            &addr,
            seal.as_ref(),
            missing,
        ));
        Claim {
            root,
            issued,
            addr,
            signature,
            seal,
            missing,
        }
    }

    fn valid_head(&self, claim: &Claim) -> bool {
        let root = &claim.root;
        let revision = root.revision;
        root.source.as_bytes()
            == &owc_store::parsed_source(root.origin.as_bytes(), root.scope.as_bytes())
            && root.fingerprints.is_none_or(|(all, ready)| {
                let valid = |value: Hash, count| {
                    owc_store::fingerprint::Fingerprint::default()
                        .combine(*value.as_bytes(), count)
                        .is_ok()
                };
                valid(all, revision.committed)
                    && valid(ready, revision.ready)
                    && (revision.committed != revision.ready || all == ready)
            })
            && (!claim.missing || (claim.seal.is_some() && claim.addr.id != root.origin))
            && claim.seal.as_ref().is_none_or(|head| {
                head.root.source == root.source
                    && head.root.origin == root.origin
                    && head.root.site == root.site
                    && head.root.scope == root.scope
                    && head.root.revision.parser == root.revision.parser
                    && (claim.addr.id == root.origin || head.root == *root)
                    && self.valid_certificate(&head.root, &head.seal)
            })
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
                    &self.head_message(
                        root,
                        claim.issued,
                        &claim.addr,
                        claim.seal.as_ref(),
                        claim.missing,
                    ),
                    &claim.signature,
                )
                .is_ok()
    }

    pub(super) fn readers(&self) -> Option<std::sync::Arc<owc_store::Readers>> {
        self.writer
            .get()
            .and_then(Weak::upgrade)
            .map(|s| s.readers().clone())
    }

    async fn tree(
        &self,
        part: owc_store::Part,
        check: Option<Filter>,
    ) -> Result<Option<LocalSource>> {
        let dir = self.dir.clone();
        let guard = self.readers().map(|r| r.enter());
        blocking(move || {
            let (view, read) = owc_store::ReadView::open(&dir, part, guard.as_deref())?;
            if view.committed == 0 {
                return Ok(None);
            }
            if let Some(filter) = check
                && view
                    .ranges
                    .iter()
                    .any(|range| filter.matches(&range.sites, &range.first, &range.last))
            {
                read.check()?;
            }
            let mut tree = Tree::build(view)?;
            tree.read = Some(read);
            Ok(Some(Arc::new(tree)))
        })
        .await?
    }

    fn published(&self, source: Hash, version: Hash) -> Option<Arc<coverage::Snapshot>> {
        self.sources.lock().unwrap().get_mut(&source)?.get(version)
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

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Availability {
    Ready,
    Parts(Vec<String>),
    Stale,
    Busy,
    Refused,
}

struct ParsedSource {
    root: Root,
    writer: Option<EndpointAddr>,
    sealed: Option<Sealed>,
    holders: Servers,
}

type Claims = BTreeMap<(Hash, EndpointId), Claim>;

fn remember(claims: &mut Claims, claim: Claim, incomplete: &mut bool) {
    let key = (claim.root.source, claim.addr.id);
    if let Some(old) = claims.get(&key)
        && claim.issued <= old.issued
    {
        *incomplete |= claim.issued == old.issued && claim.signature != old.signature;
        return;
    }
    claims.insert(key, claim);
}

impl Revision {
    fn covers(self, prior: Self) -> bool {
        self.parser == prior.parser
            && self.ready >= prior.ready
            && self.committed >= prior.committed
    }

    fn prefer_seal(self, issued: u64, sealed: Self, generation: u64) -> Result<bool> {
        if issued < generation && sealed.covers(self) {
            return Ok(true);
        }
        ensure!(
            issued != generation && self.covers(sealed),
            "inconsistent parsed versions"
        );
        Ok(false)
    }
}

#[cfg(test)]
#[test]
fn signing_a_seal_later_cannot_hide_more_recent_inputs_or_resolve_a_conflict() -> Result<()> {
    let revision = |committed, ready| Revision {
        parser: owc_parse::PARSER_VERSION,
        committed,
        ready,
        parts: 1,
    };
    let open = revision(82, 81);
    assert!(!open.prefer_seal(1, revision(81, 81), 2)?);
    assert!(open.prefer_seal(1, revision(82, 82), 2)?);
    assert!(open.prefer_seal(1, revision(83, 80), 2).is_err());
    assert!(open.prefer_seal(1, revision(82, 82), 1).is_err());
    Ok(())
}

fn parsed_sources(
    claims: Claims,
    local: &BTreeMap<Hash, LocalSource>,
    incomplete: &mut bool,
) -> BTreeMap<Hash, ParsedSource> {
    let mut newest = BTreeMap::new();
    let mut all = BTreeMap::new();
    for claim in claims.values() {
        let root = &claim.root;
        if let Some(head) = &claim.seal {
            let generation = head.seal.generation;
            let current = newest
                .entry(root.source)
                .or_insert((generation, &head.root));
            if current.0 == generation && current.1 != &head.root {
                *incomplete = true;
            }
            if current.0 < generation {
                *current = (generation, &head.root);
            }
        }
        if claim.addr.id == root.origin {
            all.insert(
                root.source,
                ParsedSource {
                    root: root.clone(),
                    writer: Some(claim.addr.clone()),
                    sealed: None,
                    holders: Servers::new(),
                },
            );
        }
    }
    for (source, (generation, root)) in newest {
        let entry = all.entry(source).or_insert_with(|| ParsedSource {
            root: root.clone(),
            writer: None,
            sealed: None,
            holders: Servers::new(),
        });
        if let Some(writer) = claims.get(&(source, root.origin))
            && entry.root != *root
        {
            *incomplete |= writer.root.site != root.site;
            match writer
                .root
                .revision
                .prefer_seal(writer.issued, root.revision, generation)
            {
                Ok(true) => entry.root = root.clone(),
                Ok(false) => (),
                Err(_) => *incomplete = true,
            }
        }
        entry.sealed = Some(Sealed {
            version: root.version().to_string(),
            captures: root.revision.ready,
            holders: Vec::new(),
        });
    }
    for (source, tree) in local {
        all.entry(*source).or_insert_with(|| ParsedSource {
            root: tree.root.clone(),
            writer: None,
            sealed: None,
            holders: Servers::new(),
        });
    }
    for claim in claims.into_values() {
        let Some(entry) = all.get_mut(&claim.root.source) else {
            *incomplete = true;
            continue;
        };
        if claim.missing {
            continue;
        }
        if let Some(sealed) = &mut entry.sealed
            && claim
                .seal
                .as_ref()
                .is_some_and(|head| head.root.version().to_string() == sealed.version)
        {
            sealed.holders.push(claim.addr.id.to_string());
        }
        if claim.root == entry.root {
            entry.holders.insert(claim.addr.id, claim.addr);
        } else if claim.seal.is_none() && claim.addr.id != entry.root.origin {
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

#[derive(Debug)]
struct BranchChanged {
    remaining: usize,
    source: Hash,
}

impl std::fmt::Display for BranchChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("parsed branch digest mismatch")
    }
}

impl std::error::Error for BranchChanged {}

struct Lookup<'a> {
    peer: &'a Replication,
    roots: Servers,
    directory: Directory,
    selection: Selection,
    filter: Filter,
    checks: BTreeMap<(Hash, EndpointId), Option<Availability>>,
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
        let mut changed = false;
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
                    && let Ok(actual) = page.edge(edge.slot)
                {
                    if actual == *edge {
                        return Ok(page);
                    }
                    changed |= actual.digest != edge.digest;
                }
            }
        }
        ensure!(self.budget > 0, "parsed lookup exceeds memory budget");
        if changed {
            anyhow::bail!(BranchChanged {
                remaining: self.budget,
                source: edge.slot.source
            });
        }
        anyhow::bail!("missing parsed branch")
    }

    async fn parts(
        &mut self,
        source: &ParsedSource,
        local: Option<&LocalSource>,
        parts: &mut Vec<Candidate>,
    ) -> Result<()> {
        let root = &source.root;
        let mut todo = Vec::new();
        if let Some(top) = &root.top
            && self.filter.intersects(top)?
        {
            todo.push(top.clone());
        }
        while let Some(edge) = todo.pop() {
            let page = if let Some((_, page)) =
                local.and_then(|tree| tree.pages.get(&(edge.slot.level, edge.slot.position)))
            {
                charge(&mut self.budget, page)?;
                page.clone()
            } else {
                ensure!(!self.roots.is_empty(), "missing local parsed branch");
                match self.page(&edge, &source.holders).await {
                    Err(error) if error.is::<BranchChanged>() && !self.checks.is_empty() => {
                        let mut found = None;
                        for (id, addr) in &source.holders {
                            if matches!(
                                self.checks.get(&(root.source, *id)),
                                Some(Some(Availability::Ready | Availability::Parts(_)))
                            ) && let Ok(Reply::ParsedPage(page)) = self
                                .peer
                                .exchange_parsed(
                                    addr.clone(),
                                    Operation::ReadPublished(root.version(), edge.slot),
                                    &mut self.budget,
                                )
                                .await
                                && page.edge(edge.slot).is_ok_and(|actual| actual == edge)
                            {
                                found = Some(page);
                                break;
                            }
                        }
                        found.ok_or(error)?
                    }
                    page => page?,
                }
            };
            select(page, &self.filter, &mut todo, parts)?;
        }
        Ok(())
    }

    async fn check_views(
        &mut self,
        current: &BTreeMap<Hash, ParsedSource>,
        pins: &mut snapshot::Pins,
    ) {
        let mut requests = Vec::<(&EndpointAddr, Vec<(Hash, Hash)>)>::new();
        for source in current.values() {
            let root = &source.root;
            let version = root.version();
            for addr in source.holders.values() {
                if addr.id == self.peer.endpoint.id() {
                    continue;
                }
                if let Some((_, batch)) = requests
                    .iter_mut()
                    .find(|(p, batch)| p.id == addr.id && batch.len() < BATCH)
                {
                    batch.push((root.source, version));
                } else if requests.len() < CONTACTS {
                    requests.push((addr, vec![(root.source, version)]));
                }
            }
        }
        for (addr, batch) in requests {
            if self.budget == 0 {
                break;
            }
            let mut replies = match self
                .peer
                .ask_connected(
                    addr.clone(),
                    Session::PinViews(batch.clone()),
                    &mut self.budget,
                )
                .await
            {
                Ok((Reply::Checked(checks), conn)) if checks.len() == batch.len() => {
                    pins.0.push(conn);
                    checks.into_iter()
                }
                Ok((Reply::Busy, _)) => vec![Availability::Busy; batch.len()].into_iter(),
                Ok((Reply::Refused, _)) => vec![Availability::Refused; batch.len()].into_iter(),
                _ if self.budget == 0 => break,
                _ => Vec::new().into_iter(),
            };
            for (source, _) in batch {
                self.checks.insert((source, addr.id), replies.next());
            }
        }
    }

    async fn view(&mut self, source: ParsedSource, local: Option<&LocalSource>) -> View {
        let root = &source.root;
        let version = root.version();
        let mut parts = Vec::new();
        let missing_branch =
            self.parts(&source, local, &mut parts).await.is_err() && self.budget > 0;
        if missing_branch {
            parts.clear();
        }
        let mut available = Vec::new();
        let mut stale = Vec::new();
        let mut unchecked = Vec::new();
        let mut reachable = Vec::new();
        let mut partial = BTreeMap::new();
        for addr in source.holders.values() {
            let id = addr.id.to_string();
            let reply = if addr.id == self.peer.endpoint.id() {
                match local {
                    Some(tree)
                        if tree.seal.is_some() && tree.held.len() as u64 != root.revision.parts =>
                    {
                        Availability::Parts(tree.held.keys().cloned().collect())
                    }
                    Some(_) => Availability::Ready,
                    None => Availability::Stale,
                }
            } else {
                match self.checks.remove(&(root.source, addr.id)) {
                    Some(Some(reply)) => reply,
                    Some(None) => continue,
                    None => {
                        unchecked.push(id);
                        continue;
                    }
                }
            };
            reachable.push(id.clone());
            match reply {
                Availability::Ready => available.push(id),
                Availability::Parts(mut ids) => {
                    ids.sort();
                    ids.dedup();
                    ids.retain(|id| parts.iter().any(|p| p.id == *id));
                    if !missing_branch && !parts.is_empty() && ids.len() == parts.len() {
                        available.push(id);
                    } else {
                        partial.insert(id, ids);
                    }
                }
                Availability::Stale => stale.push(id),
                _ => (),
            }
        }
        View {
            source: root.source.to_string(),
            version: version.to_string(),
            committed: root.revision.committed,
            parsed: root.revision.ready,
            holders: source.holders.keys().map(ToString::to_string).collect(),
            available,
            reachable: Some(reachable),
            sealed: source.sealed,
            partial: (!partial.is_empty()).then_some(partial),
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
                                    remember(claims, claim, &mut plan.incomplete);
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
    all: BTreeMap<Hash, ParsedSource>,
    local: BTreeMap<Hash, LocalSource>,
    expired: Option<BTreeMap<Hash, Root>>,
    budget: usize,
}

impl WriterHeads {
    const REFRESH_MS: [u64; 6] = [0, 50, 100, 200, 400, 800];

    pub(super) fn problem(error: anyhow::Error) -> &'static str {
        error
            .downcast_ref::<&'static str>()
            .copied()
            .unwrap_or("parsed head lookup unavailable")
    }

    pub(super) async fn discover(
        &self,
        peer: &Replication,
        site: &str,
        url: &str,
    ) -> Result<(Vec<(String, EndpointAddr)>, Vec<EndpointAddr>), &'static str> {
        let mut heads = self;
        let mut refreshed;
        let mut delays = Self::REFRESH_MS.into_iter();
        loop {
            let changed = match heads.writers(peer, url).await {
                Ok(writers) => return Ok((writers, heads.indexes.clone())),
                Err(error) => error
                    .downcast::<BranchChanged>()
                    .map_err(|_| "parsed branch lookup unavailable")?,
            };
            refreshed = heads.refresh(peer, site, changed, &mut delays).await?;
            heads = &refreshed;
        }
    }

    async fn refresh(
        &self,
        peer: &Replication,
        site: &str,
        changed: BranchChanged,
        delays: &mut impl ExactSizeIterator<Item = u64>,
    ) -> Result<Self, &'static str> {
        let mut remaining = changed.remaining;
        while let Some(ms) = delays.next() {
            if ms != 0 {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            }
            let fresh = peer
                .read_heads(site, self.roots.clone(), self.expired.is_some(), remaining)
                .await
                .map_err(Self::problem)?;
            let head = fresh
                .all
                .get(&changed.source)
                .ok_or("missing parsed source after refresh")?;
            let prior = &self.all[&changed.source].root;
            if head.root.site != prior.site || !head.root.revision.covers(prior.revision) {
                return Err("inconsistent parsed source after refresh");
            }
            if head.root != *prior || delays.len() == 0 {
                return Ok(fresh);
            }
            remaining = fresh.budget;
        }
        Err("parsed branch digest mismatch after fresh lookup")
    }

    pub(super) async fn writers(
        &self,
        peer: &Replication,
        url: &str,
    ) -> Result<Vec<(String, EndpointAddr)>> {
        let mut lookup = peer.parsed_lookup(Selection::Url(url.into()), self.roots.clone())?;
        lookup.budget = lookup.budget.min(self.budget);
        let mut writers = Vec::new();
        for source in self.all.values() {
            let root = &source.root;
            if !root.matches(&lookup.filter)? {
                continue;
            }
            let Some(owner) = &source.writer else {
                continue;
            };
            let mut parts = Vec::new();
            lookup.parts(source, None, &mut parts).await?;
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
            checks: BTreeMap::new(),
            expired: None,
            budget,
        })
    }

    async fn include_replicas(
        &self,
        lookup: &mut Lookup<'_>,
        claims: &mut Claims,
        trees: &mut BTreeMap<Hash, LocalSource>,
        plan: &mut Plan,
    ) -> Result<()> {
        for source in self.copies_on_disk()? {
            match self.replica_tree(source).await {
                Ok(tree) if tree.root.matches(&lookup.filter)? => {
                    let claim = self.claim(&tree);
                    if charge(&mut lookup.budget, &claim).is_err() {
                        plan.incomplete = true;
                        break;
                    }
                    trees.insert(source, Arc::new(tree));
                    remember(claims, claim, &mut plan.incomplete);
                }
                Err(_) => plan.incomplete = true,
                _ => (),
            }
        }
        Ok(())
    }

    pub(super) async fn writer_heads(
        &self,
        site: &str,
        roots: Servers,
        repair: bool,
    ) -> Result<WriterHeads> {
        self.read_heads(site, roots, repair, usize::MAX).await
    }

    async fn read_heads(
        &self,
        site: &str,
        roots: Servers,
        repair: bool,
        remaining: usize,
    ) -> Result<WriterHeads> {
        let mut lookup = self.parsed_lookup(Selection::Site(site.into()), roots)?;
        lookup.budget = lookup.budget.min(remaining);
        lookup.expired = repair.then(BTreeMap::new);
        let mut plan = Plan::default();
        let mut claims = Claims::new();
        let mut local = BTreeMap::new();
        if repair {
            self.include_replicas(&mut lookup, &mut claims, &mut local, &mut plan)
                .await?;
        }
        let indexes = lookup.directory(&mut claims, &mut plan, true).await?;
        ensure!(
            lookup.budget > 0 && !plan.limited,
            "parsed lookup exceeds memory budget"
        );
        ensure!(
            !plan.incomplete,
            "incomplete or unverified parsed directory"
        );
        let all = parsed_sources(claims, &local, &mut plan.incomplete);
        ensure!(!plan.incomplete, "inconsistent parsed versions");
        Ok(WriterHeads {
            indexes,
            roots: lookup.roots,
            expired: lookup.expired,
            local,
            all,
            budget: lookup.budget,
        })
    }

    pub(crate) async fn parsed(&self, selection: Selection, local: bool) -> Result<Plan> {
        Ok(self
            .coverage(
                selection,
                if local { Servers::new() } else { self.roots() },
                if local { Scope::Local } else { Scope::Network },
            )
            .await?
            .plan)
    }

    pub(super) async fn coverage(
        &self,
        selection: Selection,
        roots: Servers,
        scope: Scope,
    ) -> Result<Coverage> {
        let local = scope == Scope::Local;
        let sql = matches!(scope, Scope::Sql | Scope::WithCrawls);
        let mut coverage = Coverage::default();
        let plan = &mut coverage.plan;
        let mut claims = Claims::new();
        let selection = if sql && Filter::new(&selection).is_err() {
            Selection::All
        } else {
            selection
        };
        let mut lookup = self.parsed_lookup(selection, roots)?;
        if lookup.budget == 0 {
            plan.incomplete = true;
            plan.limited = true;
            return Ok(coverage);
        }
        let mut trees = BTreeMap::new();
        let dir = self.dir.clone();
        let (parts, pending) = tokio::task::spawn_blocking(move || {
            (
                owc_store::discovery_parts(&dir),
                !sql && super::catchup::pending(&dir).unwrap_or(true),
            )
        })
        .await?;
        plan.incomplete |= parts.is_err() || pending;
        for part in parts.unwrap_or_default() {
            match self.tree(part, Some(lookup.filter.clone())).await {
                Ok(Some(tree)) if tree.root.matches(&lookup.filter)? => {
                    let claim = self.claim(&tree);
                    if charge(&mut lookup.budget, &claim).is_err() {
                        plan.incomplete = true;
                        break;
                    }
                    trees.insert(tree.root.source, tree);
                    remember(&mut claims, claim, &mut plan.incomplete);
                }
                Err(_) => plan.incomplete = true,
                _ => (),
            }
        }
        self.include_replicas(&mut lookup, &mut claims, &mut trees, plan)
            .await?;
        if !local {
            lookup.expired = sql.then(BTreeMap::new);
            lookup.directory(&mut claims, plan, false).await?;
        }
        let mut current = parsed_sources(claims, &trees, &mut plan.incomplete);
        if let Some(expired) = lookup.expired.take() {
            for (source, prior) in expired {
                if lookup.filter.site.as_ref().is_none_or(|s| *s == prior.site) {
                    plan.incomplete |= current
                        .get(&source)
                        .is_none_or(|c| c.root.revision.committed < prior.revision.committed);
                }
            }
        }
        if sql && let Some(site) = &lookup.filter.site {
            current.retain(|_, c| &c.root.site == site);
        }
        lookup.check_views(&current, &mut coverage.pins).await;
        for (source_id, source) in current {
            let tree = trees
                .get(&source_id)
                .filter(|tree| tree.root == source.root);
            if sql && source.root.revision.parser != owc_parse::PARSER_VERSION {
                plan.incomplete = true;
            }
            if sql || matches!(lookup.selection, Selection::Site(_)) {
                coverage
                    .sites
                    .entry(source.root.site.clone())
                    .or_default()
                    .push(plan.views.len());
                coverage.servers.extend(source.holders.clone());
                if let Some((all, ready)) = source.root.fingerprints {
                    coverage
                        .fingerprints
                        .insert(source_id, (source.root.version(), all, ready));
                }
                if let Some(tree) = tree {
                    coverage
                        .local
                        .insert(source_id, coverage::Snapshot::new(tree.clone()));
                }
            }
            let origin = source.root.origin.to_string();
            let busy = source.holders.keys().any(|id| {
                matches!(
                    lookup.checks.get(&(source_id, *id)),
                    Some(Some(Availability::Busy))
                )
            });
            let view = lookup.view(source, tree).await;
            if view.available.is_empty() {
                coverage.fingerprints.remove(&source_id);
            }
            plan.incomplete |= sql && view.stale.contains(&origin);
            let covered = !view.available.is_empty()
                || (!view.parts.is_empty()
                    && view.partial.as_ref().is_some_and(|p| {
                        view.parts
                            .iter()
                            .all(|part| p.values().any(|ids| ids.contains(&part.id)))
                    }));
            ensure!(
                !sql || covered || !busy,
                "incomplete SQL coverage: holder at capacity"
            );
            plan.limited |= sql && !covered && !view.unchecked.is_empty();
            plan.incomplete |=
                view.missing_branch || !covered || (!sql && view.parsed < view.committed);
            plan.views.push(view);
        }
        if !local && !plan.incomplete && (sql || matches!(lookup.selection, Selection::Site(_))) {
            match self
                .cover_records(
                    lookup.filter.site.as_deref(),
                    &coverage,
                    &lookup.roots,
                    &mut lookup.directory,
                    &mut lookup.budget,
                    scope == Scope::WithCrawls,
                )
                .await
            {
                Ok((captures, summaries)) => {
                    coverage.summaries = summaries;
                    coverage.plan.incomplete |= !sql && captures.ready < captures.archived;
                    coverage.captures = Some(captures);
                }
                Err(error) if sql && lookup.budget > 0 => {
                    return Err(error.context("incomplete SQL coverage"));
                }
                Err(_) => coverage.plan.incomplete = true,
            }
        }
        coverage.plan.limited |= lookup.budget == 0;
        coverage.plan.incomplete |= coverage.plan.limited || lookup.directory.partial;
        Ok(coverage)
    }
}
