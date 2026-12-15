use std::path::Path;

use anyhow::{Result, ensure};
use rusqlite::Connection;

use super::{Arc, AtomicU64, Reservation, disk};

pub(super) fn transaction(
    dir: &Path,
    used: &Arc<AtomicU64>,
    database: &str,
    space: u64,
    write: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<()>,
) -> Result<()> {
    let path = dir.join(database);
    let old = path.metadata().map_or(0, |m| m.len());
    let limit = old.saturating_add(space);
    ensure!(limit >= 4096, "no space for the index");
    disk::make_dir(path.parent().unwrap())?;
    let mut db = Connection::open(path)?;
    if database == owc_crawl::index::DATABASE {
        owc_crawl::index::Index::configure(&db)?;
    } else if database == super::records::DIRECTORY {
        owc_crawl::index::Index::limit_journal(&db)?;
    }
    let page: u64 = db.pragma_query_value(None, "page_size", |r| r.get(0))?;
    let old = db.pragma_query_value(None, "page_count", |r| r.get::<_, u64>(0))? * page;
    let limit = old.saturating_add(space);
    db.pragma_update(None, "max_page_count", limit / page)?;
    let tx = db.transaction()?;
    write(&tx)?;
    let pages: u64 = tx.pragma_query_value(None, "page_count", |r| r.get(0))?;
    ensure!(pages * page <= limit, "index exceeds the storage limit");
    let growth = (pages * page).saturating_sub(old);
    let reservation = Reservation::new(used, dir, growth)?;
    tx.commit()?;
    reservation.commit(growth);
    Ok(())
}
