use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use chrono::NaiveDate;
use iroh_blobs::Hash;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{
    Arc, AtomicU64, INDEX, INDEX_COPIES, Key, Limits, Replication, Reply, Request, Reservation,
    Segment, Servers, disk,
};

pub(super) const DATABASE: &str = "index/visits-v1.sqlite";
const BATCH: usize = 2048;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Span {
    pub id: [u8; 32],
    pub start: u64,
    pub length: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Pointer {
    pub segment: Segment,
    pub start: u64,
    pub length: u64,
}

impl Pointer {
    pub(super) fn end(self) -> Result<u64> {
        ensure!((1..=owc_store::MAX_VISIT).contains(&self.length));
        let end = self
            .start
            .checked_add(self.length)
            .context("invalid archive range")?;
        ensure!(end <= i64::MAX as u64);
        Ok(end)
    }
}

fn insert(
    dir: &Path,
    used: &Arc<AtomicU64>,
    segment: Segment,
    spans: &[Span],
    hints: Option<&Servers>,
    space: u64,
) -> Result<()> {
    let path = dir.join(DATABASE);
    let local = hints.is_none();
    let old = path.metadata().map_or(0, |m| m.len());
    let limit = old.saturating_add(space);
    ensure!(limit >= 4096, "no space for the visit index");
    disk::make_dir(path.parent().unwrap())?;
    let mut db = Connection::open(path)?;
    let page: u64 = db.pragma_query_value(None, "page_size", |r| r.get(0))?;
    db.pragma_update(None, "max_page_count", limit / page)?;
    let tx = db.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS files (
            file INTEGER PRIMARY KEY, day INTEGER NOT NULL, hash BLOB NOT NULL, UNIQUE(day, hash));
        CREATE TABLE IF NOT EXISTS hints (file INTEGER PRIMARY KEY, servers BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS visits (
            id BLOB PRIMARY KEY, file INTEGER NOT NULL, start INTEGER NOT NULL,
            length INTEGER NOT NULL, local INTEGER NOT NULL) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS by_file ON visits(file) WHERE local = 1;",
    )?;
    let args = params![segment.day.to_epoch_days(), segment.hash.as_bytes()];
    tx.execute("INSERT OR IGNORE INTO files(day, hash) VALUES (?, ?)", args)?;
    let file: i64 = tx.query_row(
        "SELECT file FROM files WHERE day = ? AND hash = ?",
        args,
        |r| r.get(0),
    )?;
    if let Some(servers) = hints.filter(|s| !s.is_empty()) {
        tx.execute(
            "INSERT INTO hints VALUES (?, ?) ON CONFLICT(file) DO UPDATE SET
            servers=excluded.servers WHERE servers != excluded.servers",
            params![file, serde_json::to_vec(servers)?],
        )?;
    }
    {
        let mut put = tx.prepare(
            "INSERT INTO visits VALUES (?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET file=excluded.file, start=excluded.start,
            length=excluded.length, local=excluded.local
            WHERE (excluded.local OR NOT visits.local) AND
              (visits.local != excluded.local OR visits.file != excluded.file
               OR visits.start != excluded.start OR visits.length != excluded.length)",
        )?;
        for span in spans {
            Pointer {
                segment,
                start: span.start,
                length: span.length,
            }
            .end()?;
            put.execute(params![span.id, file, span.start, span.length, local])?;
        }
    }
    let pages: u64 = tx.pragma_query_value(None, "page_count", |r| r.get(0))?;
    ensure!(pages * page <= limit, "visit index exceeds offered space");
    let growth = (pages * page).saturating_sub(old);
    let reservation = Reservation::new(used, dir, growth)?;
    tx.commit()?;
    reservation.commit(growth);
    Ok(())
}

impl Replication {
    pub(super) async fn add_spans(
        &self,
        segment: Segment,
        spans: &[Span],
        hints: Option<Servers>,
    ) -> Result<()> {
        let local = hints.is_none();
        ensure!(local || (1..=BATCH).contains(&spans.len()));
        for batch in spans.chunks(BATCH) {
            let permit = tokio::time::timeout(
                super::protocol::HANDSHAKE,
                Arc::clone(&self.database).lock_owned(),
            )
            .await?;
            let limits = Limits::read(&self.dir).map_err(anyhow::Error::msg)?;
            ensure!(
                local
                    || (limits.allows(INDEX)
                        && limits.fits_in_memory(std::mem::size_of_val(batch) as u64))
            );
            let space = limits
                .after_storing(self.used())
                .space(&self.dir)
                .context("cannot check index space")?;
            if !self.dir.join(DATABASE).try_exists()? {
                ensure!(space >= 4096, "no space for the visit index");
                self.check_index()?;
            }
            let dir = self.dir.clone();
            let used = Arc::clone(&self.used);
            let batch = batch.to_vec();
            let hints = hints.clone();
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                insert(&dir, &used, segment, &batch, hints.as_ref(), space)
            })
            .await??;
        }
        Ok(())
    }

    pub(super) async fn lookup(&self, id: [u8; 32]) -> Result<Option<(Pointer, Servers)>> {
        let path = self.dir.join(DATABASE);
        tokio::task::spawn_blocking(move || Self::read_pointer(&path, id)).await?
    }

    fn read_pointer(path: &Path, id: [u8; 32]) -> Result<Option<(Pointer, Servers)>> {
        if !path.try_exists()? {
            return Ok(None);
        }
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let row = db
            .query_row(
                "SELECT day, hash, start, length, servers FROM visits JOIN files USING(file)
                LEFT JOIN hints USING(file) WHERE id = ?",
                [id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get::<_, Option<Vec<u8>>>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((days, hash, start, length, hints)) = row else {
            return Ok(None);
        };
        let day = NaiveDate::from_epoch_days(days).context("invalid archive day")?;
        let segment = Segment {
            day,
            hash: Hash::from_bytes(hash),
        };
        let hints = hints
            .map(|v| serde_json::from_slice(&v))
            .transpose()?
            .unwrap_or_default();
        Ok(Some((
            Pointer {
                segment,
                start,
                length,
            },
            hints,
        )))
    }

    fn batch(path: PathBuf, segment: Segment, after: Vec<u8>) -> Result<Vec<Span>> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut query = db.prepare(
            "SELECT id, start, length FROM visits WHERE local = 1
            AND file = (SELECT file FROM files WHERE day = ? AND hash = ?)
            AND id > ? ORDER BY id LIMIT ?",
        )?;
        let rows = query.query_map(
            params![
                segment.day.to_epoch_days(),
                segment.hash.as_bytes(),
                after,
                BATCH
            ],
            |r| {
                Ok(Span {
                    id: r.get(0)?,
                    start: r.get(1)?,
                    length: r.get(2)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(super) async fn publish(
        &self,
        segment: Segment,
        roots: &Servers,
        days: &Servers,
    ) -> Result<()> {
        if roots.is_empty() {
            return Ok(());
        }
        let claim = self.statement(segment, true);
        let mut directory = super::routes::Directory::default();
        let mut complete = true;
        let mut after = Vec::new();
        loop {
            let path = self.dir.join(DATABASE);
            let batch =
                tokio::task::spawn_blocking(move || Self::batch(path, segment, after)).await??;
            if batch.is_empty() {
                break;
            }
            let mut copies = vec![0; batch.len()];
            let mut placements = Vec::with_capacity(batch.len());
            for span in &batch {
                placements.push(
                    directory
                        .targets(self, Key::CaptureV1(span.id), roots)
                        .await,
                );
            }
            for rank in 0..super::routes::FANOUT {
                let mut groups = BTreeMap::<_, Vec<_>>::new();
                for (i, targets) in placements.iter().enumerate() {
                    if copies[i] < INDEX_COPIES
                        && let Some(addr) = targets.get(rank)
                    {
                        groups.entry(addr.id).or_default().push(i);
                    }
                }
                for (id, entries) in groups {
                    if id != self.endpoint.id() {
                        let spans = entries.iter().map(|&i| batch[i]).collect();
                        let req = Request::PublishV1(segment, claim.clone(), days.clone(), spans);
                        if !matches!(
                            self.ask(placements[entries[0]][rank].clone(), req).await,
                            Ok(Reply::Published)
                        ) {
                            continue;
                        }
                    }
                    for i in entries {
                        copies[i] += 1;
                    }
                }
            }
            complete &= copies
                .iter()
                .zip(placements)
                .all(|(&count, targets)| count > 0 && count == INDEX_COPIES.min(targets.len()));
            if batch.len() < BATCH {
                break;
            }
            after = batch.last().unwrap().id.to_vec();
        }
        ensure!(complete, "visit publication incomplete");
        Ok(())
    }
}
