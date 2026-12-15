use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use iroh::EndpointId;
use iroh_blobs::Hash;
use owc_control::parsed::{Candidate, Point, Selection};
use owc_store::{ParsedKey, ParsedRange, Published};
use serde::{Deserialize, Serialize};
use url::Url;

use super::prefix;

pub(super) const WIDTH: usize = 16;

#[derive(Clone)]
pub(super) struct Filter {
    pub site: Option<String>,
    bounds: Option<(ParsedKey, ParsedKey)>,
    pub captures: Vec<ParsedKey>,
    pub hosts: Option<(String, String)>,
}

pub(super) fn key(point: &Point) -> Result<ParsedKey> {
    Ok(ParsedKey::new(&point.url, point.capture)?)
}

fn hostname(host: &str) -> String {
    host.rsplit('.').collect::<Vec<_>>().join("\0")
}

pub(super) fn span(site: &str) -> (String, String) {
    if site.is_empty() || site.contains(':') {
        return (String::new(), "\u{10ffff}".into());
    }
    let first = hostname(site);
    let last = format!("{first}\u{1}");
    (first, last)
}

impl Filter {
    pub fn new(selection: &Selection) -> Result<Self> {
        let mut hosts = None;
        let (site, bounds) = match selection {
            Selection::All => (None, None),
            Selection::Site(site) => {
                let host = if site.parse::<std::net::Ipv6Addr>().is_ok() {
                    format!("[{site}]")
                } else {
                    site.clone()
                };
                let url = Url::parse(&format!("https://{host}/"))?;
                ensure!(
                    owc_fetcher::site(&url).as_ref() == Some(site),
                    "use the exact site from SQL"
                );
                (Some(site.clone()), None)
            }
            Selection::Url(url) => {
                let site = owc_fetcher::site(&Url::parse(url)?);
                ensure!(site.is_some(), "missing URL host");
                (
                    site,
                    Some((
                        ParsedKey::new(url, None)?,
                        ParsedKey::new(url, Some((i64::MAX, [255; 32])))?,
                    )),
                )
            }
            Selection::Range(start, end) => {
                let first = key(start)?;
                let last = ParsedKey::new(&end.url, end.capture.or(Some((i64::MAX, [255; 32]))))?;
                ensure!(first <= last, "reversed parsed range");
                let a = Url::parse(&start.url)?;
                let b = Url::parse(&end.url)?;
                let site = if a.host_str() == b.host_str() {
                    owc_fetcher::site(&a)
                } else {
                    if let (Some(lo), Some(hi)) = (a.host_str(), b.host_str())
                        && !lo.ends_with('.')
                        && !hi.ends_with('.')
                    {
                        hosts = Some((hostname(lo), hostname(hi)));
                    }
                    None
                };
                (site, Some((first, last)))
            }
        };
        Ok(Self {
            site,
            bounds,
            captures: Vec::new(),
            hosts,
        })
    }

    pub fn matches(&self, sites: &BTreeSet<String>, first: &ParsedKey, last: &ParsedKey) -> bool {
        self.site.as_ref().is_none_or(|s| sites.contains(s))
            && (self.captures.is_empty()
                || self
                    .captures
                    .iter()
                    .any(|k| (first <= k && k <= last) || first.url == k.url || last.url == k.url))
            && self
                .bounds
                .as_ref()
                .is_none_or(|(lo, hi)| first <= hi && last >= lo)
    }

    pub fn intersects(&self, edge: &Edge) -> Result<bool> {
        Ok(self.matches(&edge.sites, &key(&edge.first)?, &key(&edge.last)?))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::replication) struct Revision {
    pub parser: u32,
    pub committed: u64,
    pub ready: u64,
    pub parts: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Root {
    pub source: Hash,
    pub origin: EndpointId,
    pub scope: Hash,
    pub pending_sites: Option<BTreeSet<String>>,
    pub revision: Revision,
    pub site: String,
    pub top: Option<Edge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprints: Option<(Hash, Hash)>,
}

impl Root {
    pub fn sites(&self) -> BTreeSet<String> {
        let mut sites = self
            .top
            .as_ref()
            .map(|e| e.sites.clone())
            .unwrap_or_default();
        sites.insert(self.site.clone());
        match &self.pending_sites {
            Some(others) => sites.extend(others.iter().cloned()),
            None => {
                sites.insert(String::new());
            }
        }
        sites
    }

    pub fn matches(&self, filter: &Filter) -> Result<bool> {
        if let Some(edge) = &self.top
            && filter.intersects(edge)?
        {
            return Ok(true);
        }
        Ok(self.revision.ready < self.revision.committed
            && self.sites().iter().any(|site| {
                site.is_empty()
                    || (filter.site.as_ref().is_none_or(|wanted| wanted == site)
                        && filter.hosts.as_ref().is_none_or(|(lo, hi)| {
                            let (first, last) = span(site);
                            first <= *hi && last >= *lo
                        }))
            }))
    }

    pub fn version(&self) -> Hash {
        Hash::new(serde_json::to_vec(self).unwrap())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::replication) struct Slot {
    pub source: Hash,
    pub level: u8,
    pub position: u64,
}

impl Slot {
    pub fn key(self) -> u64 {
        prefix(Hash::new(serde_json::to_vec(&("owc:parsed:page:v1", self)).unwrap()).as_bytes())
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::replication) struct Edge {
    pub slot: Slot,
    pub digest: Hash,
    pub first: Point,
    pub last: Point,
    pub sites: BTreeSet<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::replication) enum Page {
    Parts(Vec<(BTreeSet<String>, Candidate)>),
    Branch(Vec<Edge>),
}

impl Page {
    pub fn edge(&self, slot: Slot) -> Result<Edge> {
        let digest = Hash::new(serde_json::to_vec(self)?);
        let (first, last, sites) = match self {
            Self::Parts(parts) => {
                ensure!(slot.level == 0 && (1..=WIDTH).contains(&parts.len()));
                (
                    parts[0].1.first.clone(),
                    parts.last().unwrap().1.last.clone(),
                    parts
                        .iter()
                        .flat_map(|(sites, _)| sites.iter().cloned())
                        .collect(),
                )
            }
            Self::Branch(edges) => {
                ensure!((1..=WIDTH).contains(&edges.len()) && slot.level > 0 && slot.level <= 16);
                for (i, child) in edges.iter().enumerate() {
                    ensure!(
                        child.slot.source == slot.source
                            && child.slot.level == slot.level - 1
                            && child.slot.position / WIDTH as u64 == slot.position
                            && child.slot.position % WIDTH as u64 == i as u64
                    );
                }
                (
                    edges[0].first.clone(),
                    edges.last().unwrap().last.clone(),
                    edges.iter().flat_map(|e| e.sites.iter().cloned()).collect(),
                )
            }
        };
        Ok(Edge {
            slot,
            digest,
            first,
            last,
            sites,
        })
    }
}

fn point(key: &ParsedKey) -> Point {
    Point {
        url: key.url.clone(),
        capture: key.capture.map(|(time, id)| (time, *id)),
    }
}

pub(super) fn part(range: &ParsedRange) -> (BTreeSet<String>, Candidate) {
    (
        range.sites.clone(),
        Candidate {
            id: owc_store::hex(&range.id),
            version: owc_store::hex(&range.version),
            first: point(&range.first),
            last: point(&range.last),
            captures: range.captures,
            bytes: range.bytes,
        },
    )
}

pub(in crate::replication) struct Tree {
    pub(super) read: Option<owc_store::ReadView>,
    pub(super) inputs: Option<(
        owc_store::fingerprint::Evidence,
        owc_store::fingerprint::Evidence,
    )>,
    pub(super) seal: Option<super::proof::Certificate>,
    pub(super) held: BTreeMap<String, owc_store::sealed::Entry>,
    pub(super) pin: Option<std::sync::Arc<owc_store::FilePin>>,
    pub(super) part: owc_store::Part,
    pub(super) root: Root,
    pub(super) pages: BTreeMap<(u8, u64), (Edge, Page)>,
}

impl Tree {
    pub fn build(view: Published) -> Result<Self> {
        let source = Hash::from_bytes(view.source);
        let mut pages = BTreeMap::new();
        let mut layer = view
            .ranges
            .chunks(WIDTH)
            .map(|chunk| Page::Parts(chunk.iter().map(part).collect()))
            .collect::<Vec<_>>();
        let mut level = 0;
        let top = loop {
            let mut next = Vec::new();
            for (position, page) in layer.into_iter().enumerate() {
                let edge = page.edge(Slot {
                    source,
                    level,
                    position: position as u64,
                })?;
                next.push(edge.clone());
                pages.insert((level, position as u64), (edge, page));
            }
            if next.len() <= 1 {
                break next.pop();
            }
            layer = next
                .chunks(WIDTH)
                .map(|edges| Page::Branch(edges.to_vec()))
                .collect();
            level += 1;
        };
        let revision = Revision {
            parser: owc_parse::PARSER_VERSION,
            committed: view.committed,
            ready: view.ready,
            parts: view.ranges.len() as u64,
        };
        let fingerprints = view
            .inputs
            .as_ref()
            .map(|(all, ready)| (Hash::from_bytes(all.value), Hash::from_bytes(ready.value)));
        Ok(Self {
            read: None,
            inputs: view.inputs,
            seal: None,
            held: BTreeMap::new(),
            pin: None,
            root: Root {
                source,
                origin: EndpointId::from_bytes(&view.origin)?,
                scope: Hash::from_bytes(view.scope),
                pending_sites: view.pending_sites,
                revision,
                site: view.part.site.clone(),
                top,
                fingerprints,
            },
            part: view.part,
            pages,
        })
    }
}

pub(super) fn select(
    page: Page,
    filter: &Filter,
    todo: &mut Vec<Edge>,
    parts: &mut Vec<Candidate>,
) -> Result<()> {
    match page {
        Page::Branch(edges) => {
            for edge in edges.into_iter().rev() {
                if filter.intersects(&edge)? {
                    todo.push(edge);
                }
            }
        }
        Page::Parts(entries) => {
            for (sites, part) in entries {
                let (first, last) = (key(&part.first)?, key(&part.last)?);
                ensure!(first <= last && part.captures > 0);
                if filter.matches(&sites, &first, &last) {
                    if let Some(prior) = parts.last() {
                        ensure!(key(&prior.last)? < first);
                    }
                    parts.push(part);
                }
            }
        }
    }
    Ok(())
}
