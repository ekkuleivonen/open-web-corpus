use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use iroh_blobs::Hash;
use owc_control::parsed::{Candidate, Point, Selection};
use owc_store::{ParsedKey, ParsedRange, Published};
use serde::{Deserialize, Serialize};
use url::Url;

use super::prefix;

const WIDTH: usize = 16;

#[derive(Clone)]
pub(super) struct Filter {
    pub site: Option<String>,
    bounds: Option<(ParsedKey, ParsedKey)>,
}

fn key(point: &Point) -> Result<ParsedKey> {
    Ok(ParsedKey::new(&point.url, point.visit)?)
}

impl Filter {
    pub fn new(selection: &Selection) -> Result<Self> {
        let (site, bounds) = match selection {
            Selection::Site(site) => {
                ensure!(!site.is_empty(), "missing site");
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
                let last = ParsedKey::new(&end.url, end.visit.or(Some((i64::MAX, [255; 32]))))?;
                ensure!(first <= last, "reversed parsed range");
                (None, Some((first, last)))
            }
        };
        Ok(Self { site, bounds })
    }

    pub fn matches(&self, sites: &BTreeSet<String>, first: &ParsedKey, last: &ParsedKey) -> bool {
        self.site.as_ref().is_none_or(|s| sites.contains(s))
            && self
                .bounds
                .as_ref()
                .is_none_or(|(lo, hi)| first <= hi && last >= lo)
    }

    pub fn intersects(&self, edge: &Edge) -> Result<bool> {
        Ok(self.matches(&edge.sites, &key(&edge.first)?, &key(&edge.last)?))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(in crate::replication) struct Revision {
    pub parser: u32,
    pub committed: u64,
    pub build: u64,
    pub ready: u64,
    pub parts: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Root {
    pub source: Hash,
    pub revision: Revision,
    pub site: String,
    pub top: Option<Edge>,
}

impl Root {
    pub fn sites(&self) -> BTreeSet<String> {
        let mut sites = self
            .top
            .as_ref()
            .map(|e| e.sites.clone())
            .unwrap_or_default();
        sites.insert(self.site.clone());
        sites
    }

    pub fn matches(&self, filter: &Filter) -> Result<bool> {
        if self.revision.ready < self.revision.committed
            && filter
                .site
                .as_ref()
                .is_none_or(|site| self.sites().contains(site))
        {
            return Ok(true);
        }
        self.top
            .as_ref()
            .map_or(Ok(false), |edge| filter.intersects(edge))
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
        visit: key.visit.map(|(time, id)| (time, *id)),
    }
}

fn part(range: &ParsedRange) -> (BTreeSet<String>, Candidate) {
    (
        range.sites.clone(),
        Candidate {
            id: owc_store::hex(&range.id),
            version: owc_store::hex(&range.version),
            first: point(&range.first),
            last: point(&range.last),
            visits: range.visits,
            bytes: range.bytes,
        },
    )
}

pub(super) struct Tree {
    pub part: owc_store::Part,
    pub root: Root,
    pub pages: BTreeMap<(u8, u64), (Edge, Page)>,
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
            build: view.build,
            ready: view.ready,
            parts: view.ranges.len() as u64,
        };
        Ok(Self {
            root: Root {
                source,
                revision,
                site: view.part.site.clone(),
                top,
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
                ensure!(first <= last && part.visits > 0 && part.bytes > 0);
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
