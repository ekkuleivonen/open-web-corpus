use super::*;
use crate::replication::disk;
use owc_store::{ReadView, Segment};
use std::path::Path;

const QUIET: Duration = Duration::from_secs(3 * RETRY_OFFERS.as_secs());
const FILE: &str = "copying.json";

#[derive(Default)]
pub(super) struct Copying {
    archive: Option<Instant>,
    index: Option<Instant>,
    transfers: Arc<()>,
    tables: BTreeSet<String>,
    received: BTreeSet<String>,
    restarted: bool,
}

impl Copying {
    fn jobs(&self) -> [bool; 2] {
        [self.archive.is_some(), self.index.is_some()]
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
        *self.copying.lock().unwrap() = Copying {
            archive: archive.then(Instant::now),
            index: index.then(Instant::now),
            restarted: index,
            ..Default::default()
        };
        self.resume_displaced(dir);
    }

    #[cfg(test)]
    pub(in crate::replication) fn transferring(&self) -> bool {
        Arc::strong_count(&self.copying.lock().unwrap().transfers) > 1
    }

    pub(in crate::replication) fn received(&self, site: &str) -> bool {
        self.copying.lock().unwrap().received.contains(site)
    }

    pub(in crate::replication) fn copying(&self) -> [bool; 2] {
        self.copying.lock().unwrap().jobs()
    }
}

impl Replication {
    pub(in crate::replication) fn copying_segment(&self, site: &str) -> Option<Arc<()>> {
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
    ) -> Option<Arc<()>> {
        if !archive && !index {
            return None;
        }
        let mut copying = self.keep.copying.lock().unwrap();
        let previous = copying.jobs();
        if archive {
            copying.archive = Some(Instant::now());
        }
        if index {
            copying.index = Some(Instant::now());
            copying.tables.insert(site.into());
            copying.received.insert(site.into());
        }
        copying.save(&self.dir, previous);
        Some(copying.transfers.clone())
    }

    pub(in crate::replication) fn check_copies(&self, writer: &owc_crawl::CrawlStore) {
        let (mut tables, restarted) = {
            let mut copying = self.keep.copying.lock().unwrap();
            if copying.jobs() == [false, false] {
                return;
            }
            if copying.restarted {
                let segments = writer.with_store(|s| s.segments());
                copying
                    .received
                    .extend(segments.into_iter().map(|s| s.site));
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
        let previous = copying.jobs();
        if copying.archive.is_some_and(|at| at.elapsed() >= QUIET) {
            copying.archive = None;
        }
        if copying.tables.is_empty() && copying.index.is_some_and(|at| at.elapsed() >= QUIET) {
            copying.index = None;
            copying.received.clear();
        }
        copying.save(&self.dir, previous);
    }
}
