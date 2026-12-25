use super::*;
use crate::replication::disk;
use owc_store::{ReadView, Segment};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

const QUIET: Duration = Duration::from_secs(3 * RETRY_OFFERS.as_secs());
const FILE: &str = "copying.json";

type Transfer = Arc<AtomicBool>;

#[derive(Default)]
pub(super) struct Copying {
    archive: Option<Instant>,
    index: Option<Instant>,
    transfers: Transfer,
    tables: BTreeMap<String, Transfer>,
    restarted: bool,
    interrupted: bool,
}

impl Copying {
    fn jobs(&self) -> [bool; 2] {
        [self.archive.is_some(), self.index.is_some()]
    }

    fn transferring(&self) -> bool {
        self.tables
            .values()
            .chain([&self.transfers])
            .any(|transfer| Arc::strong_count(transfer) > 1)
    }

    fn save(&self, dir: &Path, previous: [bool; 2]) {
        if self.jobs() != previous
            && let Err(error) = disk::save(&dir.join(FILE), &self.jobs())
        {
            tracing::warn!(%error, "cannot save which jobs are still copying");
        }
    }
}

impl Keep {
    pub(in crate::replication) fn resume_copying(&self, dir: &Path) {
        let [archive, index] = disk::read(&dir.join(FILE)).unwrap_or([true, true]);
        let mut copying = self.copying.lock().unwrap();
        copying.archive = archive.then(Instant::now);
        copying.index = index.then(Instant::now);
        copying.restarted = index;
        copying.interrupted = index;
    }

    pub(in crate::replication) fn copying(&self) -> [bool; 2] {
        self.copying.lock().unwrap().jobs()
    }

    pub(super) fn interrupted(&self) -> bool {
        self.copying.lock().unwrap().interrupted
    }
}

impl Replication {
    pub(in crate::replication) fn copying_segment(&self, site: &str) -> Option<Transfer> {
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

    pub(in crate::replication) fn start_copying(
        &self,
        site: &str,
        archive: bool,
        index: bool,
    ) -> Option<Transfer> {
        if !archive && !index {
            return None;
        }
        let mut copying = self.keep.copying.lock().unwrap();
        let previous = copying.jobs();
        if archive {
            copying.archive = Some(Instant::now());
        }
        let mut transfer = copying.transfers.clone();
        if index {
            copying.index = Some(Instant::now());
            transfer = copying.tables.entry(site.into()).or_default().clone();
            transfer.store(false, Ordering::Release);
        }
        copying.save(&self.dir, previous);
        Some(transfer)
    }

    pub(super) fn copied(&self, site: &str) {
        if let Some(transfer) = self.keep.copying.lock().unwrap().tables.get(site) {
            transfer.store(true, Ordering::Release);
        }
    }

    pub(in crate::replication) fn still_copying(
        &self,
        writer: &owc_crawl::CrawlStore,
        site: &str,
    ) -> bool {
        {
            let copying = self.keep.copying.lock().unwrap();
            let Some(transfer) = copying.tables.get(site) else {
                return false;
            };
            let quiet = copying.index.is_none_or(|at| at.elapsed() >= QUIET);
            if Arc::strong_count(transfer) > 1 || !(quiet || transfer.load(Ordering::Acquire)) {
                return true;
            }
        }
        let own = self.endpoint.id();
        let indexing = self.keep.indexers(site).contains(&own);
        writer.with_store(|s| s.has_site(site) && !s.damaged(site) && (indexing || s.indexed(site)))
            && ReadView::open(&self.dir, Segment::from_key(site), None)
                .is_ok_and(|(progress, _)| progress.ready < progress.committed)
    }

    pub(in crate::replication) fn check_copies(&self, writer: &owc_crawl::CrawlStore) {
        let view = self.keep.board();
        let own = self.endpoint.id();
        let mut tables = {
            let mut copying = self.keep.copying.lock().unwrap();
            if copying.jobs() == [false, false] {
                return;
            }
            if copying.transferring() {
                copying.archive = copying.archive.map(|_| Instant::now());
                copying.index = copying.index.map(|_| Instant::now());
            }
            if std::mem::take(&mut copying.restarted) {
                for segment in writer.with_store(|s| s.segments()) {
                    if view.indexes(&segment.site).contains(&own) {
                        let known = Arc::new(AtomicBool::new(true));
                        copying.tables.entry(segment.site).or_insert(known);
                    }
                }
            }
            copying.tables.keys().cloned().collect::<Vec<_>>()
        };
        tables.retain(|site| !self.still_copying(writer, site));
        let mut copying = self.keep.copying.lock().unwrap();
        for site in tables {
            let transfer = copying.tables.get(&site);
            if transfer.is_some_and(|transfer| Arc::strong_count(transfer) == 1) {
                copying.tables.remove(&site);
            }
        }
        if copying.transferring() {
            return;
        }
        let previous = copying.jobs();
        if copying.archive.is_some_and(|at| at.elapsed() >= QUIET) {
            copying.archive = None;
        }
        if copying.tables.is_empty() && copying.index.is_some_and(|at| at.elapsed() >= QUIET) {
            copying.index = None;
            copying.interrupted = false;
        }
        copying.save(&self.dir, previous);
    }
}
