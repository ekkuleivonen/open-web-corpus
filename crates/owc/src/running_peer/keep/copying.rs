use super::*;
use crate::running_peer::disk;
use owc_store::{ReadView, Segment};
use std::path::Path;

const FILE: &str = "copying.json";

type Lacking = BTreeMap<String, BTreeMap<Hash, BTreeSet<EndpointId>>>;

#[derive(Default)]
pub(super) struct Copying {
    archive: Option<Instant>,
    index: Option<Instant>,
    transfers: Arc<()>,
    tables: BTreeSet<String>,
    lacking: Lacking,
    unheld: BTreeSet<String>,
    restarted: bool,
}

impl Copying {
    fn jobs(&self) -> [bool; 2] {
        let missing = !self.lacking.is_empty() || !self.unheld.is_empty();
        [self.archive.is_some(), self.index.is_some() || missing]
    }

    fn state(&self) -> ([bool; 2], Lacking) {
        (self.jobs(), self.lacking.clone())
    }

    fn save(&self, dir: &Path, previous: ([bool; 2], Lacking)) {
        let state = self.state();
        if state != previous
            && let Err(error) = disk::save(&dir.join(FILE), &state)
        {
            tracing::warn!(%error, "cannot save which jobs are still copying");
        }
    }
}

impl Keep {
    pub(in crate::running_peer) fn resume_copying(&self, dir: &Path) {
        let saved = disk::read(&dir.join(FILE));
        let ([archive, index], lacking) = saved.unwrap_or(([true, true], Lacking::new()));
        let mut copying = self.copying.lock().unwrap();
        copying.archive = archive.then(Instant::now);
        copying.index = index.then(Instant::now);
        copying.restarted = index;
        copying.lacking.extend(lacking);
    }

    pub(in crate::running_peer) fn copying(&self) -> [bool; 2] {
        self.copying.lock().unwrap().jobs()
    }

    pub(in crate::running_peer) fn lacking(&self) -> BTreeSet<String> {
        let copying = self.copying.lock().unwrap();
        let lacking = copying.lacking.keys().chain(&copying.unheld);
        lacking.cloned().collect()
    }
}

impl RunningPeer {
    pub(super) fn note_lacking(&self, site: &str, source: EndpointId, mut missing: BTreeSet<Hash>) {
        if !self.keep.indexers(site).contains(&self.endpoint.id()) {
            missing.clear();
        }
        let mut copying = self.keep.copying.lock().unwrap();
        let previous = copying.state();
        let lacking = copying.lacking.entry(site.into()).or_default();
        lacking.retain(|hash, sources| {
            missing.contains(hash) || !sources.remove(&source) || !sources.is_empty()
        });
        for hash in missing {
            lacking.entry(hash).or_default().insert(source);
        }
        copying.lacking.retain(|_, missing| !missing.is_empty());
        copying.save(&self.dir, previous);
    }

    pub(super) fn note_unheld(&self, site: &str, unheld: bool) {
        let mut copying = self.keep.copying.lock().unwrap();
        let previous = copying.state();
        if unheld {
            copying.unheld.insert(site.into());
        } else {
            copying.unheld.remove(site);
        }
        copying.save(&self.dir, previous);
    }

    pub(super) fn lacks_any(&self, site: &str) -> bool {
        if let Err(error) = self.settle_lacking(site) {
            tracing::warn!(%site, error = format!("{error:#}"), "cannot tell which files are missing");
        }
        self.keep.copying.lock().unwrap().lacking.contains_key(site)
    }

    fn settle_lacking(&self, site: &str) -> Result<()> {
        let board = self.keep.board();
        if !self.keep.copying.lock().unwrap().lacking.contains_key(site)
            || !board.offers(self.endpoint.id())
        {
            return Ok(());
        }
        let writer = self.archive_writer()?;
        let known = writer.with_store(|s| s.known_inputs(site))?;
        let known: BTreeSet<_> = known.into_iter().map(|file| chunk(file).hash).collect();
        let mut holders = board.indexes(site);
        let indexes = holders.contains(&self.endpoint.id());
        holders.extend(self::holders(&board, site));
        let displaced = board.board.iter().filter(|offer| offer.displaced);
        holders.extend(displaced.filter_map(|offer| offer.id.parse::<EndpointId>().ok()));
        let mut copying = self.keep.copying.lock().unwrap();
        let previous = copying.state();
        if let Some(missing) = copying.lacking.get_mut(site) {
            missing.retain(|hash, sources| {
                sources.retain(|source| holders.contains(source));
                indexes && !known.contains(hash) && !sources.is_empty()
            });
        }
        copying.lacking.retain(|_, missing| !missing.is_empty());
        copying.save(&self.dir, previous);
        Ok(())
    }

    pub(in crate::running_peer) fn copying_segment(&self, site: &str) -> Option<Arc<()>> {
        let own = self.endpoint.id();
        let board = self.keep.board();
        let archive = holders(&board, site).contains(&own);
        let index = board.indexes(site).contains(&own);
        let (archive, index) = self.archive_writer().ok()?.with_store(|s| {
            (
                archive && (!s.has_site(site) || s.transient(site)),
                index && !s.indexed(site) && !s.has_site(site),
            )
        });
        self.start_copying(site, archive, index)
    }

    pub(in crate::running_peer) fn start_copying(
        &self,
        site: &str,
        archive: bool,
        index: bool,
    ) -> Option<Arc<()>> {
        if !archive && !index {
            return None;
        }
        let mut copying = self.keep.copying.lock().unwrap();
        let previous = copying.state();
        if archive {
            copying.archive = Some(Instant::now());
        }
        if index {
            copying.index = Some(Instant::now());
            copying.tables.insert(site.into());
        }
        copying.save(&self.dir, previous);
        Some(copying.transfers.clone())
    }

    pub(in crate::running_peer) fn check_copies(&self, writer: &owc_crawl::CrawlStore) {
        let (mut tables, restarted) = {
            let mut copying = self.keep.copying.lock().unwrap();
            if copying.jobs() == [false, false] {
                return;
            }
            if Arc::strong_count(&copying.transfers) > 1 {
                copying.archive = copying.archive.map(|_| Instant::now());
                copying.index = copying.index.map(|_| Instant::now());
                return;
            }
            (
                std::mem::take(&mut copying.tables),
                std::mem::take(&mut copying.restarted),
            )
        };
        if restarted {
            tables.extend(
                writer
                    .with_store(|s| s.segments())
                    .into_iter()
                    .map(|s| s.site),
            );
        }
        let view = self.keep.board();
        let own = self.endpoint.id();
        tables.retain(|site| {
            view.indexes(site).contains(&own)
                && writer.with_store(|s| s.has_site(site) && !s.damaged(site))
                && ReadView::open(&self.dir, Segment::from_key(site), None)
                    .is_ok_and(|(progress, _)| progress.ready < progress.committed)
        });
        let mut copying = self.keep.copying.lock().unwrap();
        copying.tables.extend(tables);
        if Arc::strong_count(&copying.transfers) > 1 {
            return;
        }
        let previous = copying.state();
        let quiet = 3 * self.keep.round();
        if copying.archive.is_some_and(|at| at.elapsed() >= quiet) {
            copying.archive = None;
        }
        if copying.tables.is_empty() && copying.index.is_some_and(|at| at.elapsed() >= quiet) {
            copying.index = None;
        }
        copying.save(&self.dir, previous);
    }
}
