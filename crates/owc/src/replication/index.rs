use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use chrono::NaiveDate;
use iroh::{
    EndpointAddr,
    endpoint::{Connection as PeerConnection, SendStream},
};
use iroh_blobs::Hash;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use super::{
    Arc, AtomicU64, INDEX, INDEX_COPIES, Key, Limits, Replication, Reply, Request, Reservation,
    Segment, Servers, Statement,
    capture::CAPTURE,
    disk,
    protocol::{HANDSHAKE, send},
};

pub(super) const DATABASE: &str = "index/visits-v1.sqlite";
pub(super) const BATCH: usize = 2048;
const MAX_BATCH_BYTES: usize = BATCH * 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq, minicbor::Encode, minicbor::Decode)]
pub(super) struct Span {
    #[cbor(n(0), with = "minicbor::bytes")]
    pub id: [u8; 32],
    #[n(1)]
    pub start: u64,
    #[n(2)]
    pub length: u64,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Batch {
    pub segment: Segment,
    pub claim: Statement,
    pub days: Servers,
    pub digest: Hash,
    pub length: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Pointer {
    pub segment: Segment,
    pub start: u64,
    pub length: u64,
}

impl Pointer {
    pub(super) fn deadline(self) -> std::time::Duration {
        CAPTURE + std::time::Duration::from_secs(self.length.div_ceil(64 << 10))
    }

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
    }
    let page: u64 = db.pragma_query_value(None, "page_size", |r| r.get(0))?;
    let old = db.pragma_query_value(None, "page_count", |r| r.get::<_, u64>(0))? * page;
    let limit = old.saturating_add(space);
    db.pragma_update(None, "max_page_count", limit / page)?;
    let tx = db.transaction()?;
    write(&tx)?;
    let pages: u64 = tx.pragma_query_value(None, "page_count", |r| r.get(0))?;
    ensure!(pages * page <= limit, "index exceeds offered space");
    let growth = (pages * page).saturating_sub(old);
    let reservation = Reservation::new(used, dir, growth)?;
    tx.commit()?;
    reservation.commit(growth);
    Ok(())
}

fn insert(
    dir: &Path,
    used: &Arc<AtomicU64>,
    segment: Segment,
    spans: &[Span],
    hints: Option<&Servers>,
    space: u64,
) -> Result<()> {
    transaction(dir, used, DATABASE, space, |tx| {
        insert_spans(tx, segment, spans, hints)
    })
}

fn insert_spans(
    tx: &rusqlite::Transaction<'_>,
    segment: Segment,
    spans: &[Span],
    hints: Option<&Servers>,
) -> Result<()> {
    let local = hints.is_none();
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS files (
            file INTEGER PRIMARY KEY, day INTEGER NOT NULL, hash BLOB NOT NULL, UNIQUE(day, hash));
        CREATE TABLE IF NOT EXISTS batches (
            file INTEGER NOT NULL, digest BLOB NOT NULL, PRIMARY KEY(file, digest)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS hints (file INTEGER PRIMARY KEY, servers BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS visits (
            id BLOB PRIMARY KEY, file INTEGER NOT NULL, start INTEGER NOT NULL,
            length INTEGER NOT NULL, local INTEGER NOT NULL) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS by_file ON visits(file) WHERE local = 1;
        CREATE TRIGGER IF NOT EXISTS invalidate_batches AFTER UPDATE ON visits
        WHEN (old.file, old.start, old.length) != (new.file, new.start, new.length)
        BEGIN DELETE FROM batches WHERE file = old.file; END;",
    )?;
    let args = params![segment.day.to_epoch_days(), segment.hash.as_bytes()];
    tx.execute("INSERT OR IGNORE INTO files(day, hash) VALUES (?, ?)", args)?;
    let file: i64 = tx.query_row(
        "SELECT file FROM files WHERE day = ? AND hash = ?",
        args,
        |r| r.get(0),
    )?;
    if !local && !spans.is_empty() {
        let hash = Hash::new(minicbor::to_vec(spans)?);
        tx.execute(
            "INSERT OR IGNORE INTO batches VALUES (?, ?)",
            params![file, hash.as_bytes()],
        )?;
    }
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
            length=excluded.length, local=1 WHERE excluded.local AND (NOT visits.local OR
                (visits.file, visits.start, visits.length) != (excluded.file, excluded.start, excluded.length))",
        )?;
        let mut same = tx.prepare(
            "SELECT 1 FROM visits WHERE id = ? AND file = ? AND start = ? AND length = ?",
        )?;
        for span in spans {
            Pointer {
                segment,
                start: span.start,
                length: span.length,
            }
            .end()?;
            ensure!(
                put.execute(params![span.id, file, span.start, span.length, local])? == 1
                    || local
                    || same.exists(params![span.id, file, span.start, span.length])?,
                "conflicting capture pointer"
            );
        }
    }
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
            self.write_batch(segment, batch, hints.clone()).await?;
        }
        Ok(())
    }

    async fn write_batch(
        &self,
        segment: Segment,
        batch: &[Span],
        hints: Option<Servers>,
    ) -> Result<()> {
        let local = hints.is_none();
        let permit =
            tokio::time::timeout(HANDSHAKE, Arc::clone(&self.database).lock_owned()).await?;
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
            ensure!(space >= 4096, "no space for the index");
            self.check_index()?;
        }
        let dir = self.dir.clone();
        let used = Arc::clone(&self.used);
        let batch = batch.to_vec();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            insert(&dir, &used, segment, &batch, hints.as_ref(), space)
        })
        .await?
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

    async fn received(&self, batch: &Batch) -> Result<bool> {
        let path = self.dir.join(DATABASE);
        let segment = batch.segment;
        let digest = batch.digest;
        let known =
            tokio::task::spawn_blocking(move || -> Result<_> {
                if !path.try_exists()? {
                    return Ok(None);
                }
                let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
                if !db.table_exists(None, "batches")? {
                    return Ok(None);
                }
                let args = params![
                    segment.day.to_epoch_days(),
                    segment.hash.as_bytes(),
                    digest.as_bytes()
                ];
                Ok(db.query_row(
                "SELECT servers FROM batches JOIN files USING(file) LEFT JOIN hints USING(file)
                 WHERE day = ? AND hash = ? AND digest = ?",
                args, |r| r.get::<_, Option<Vec<u8>>>(0),
            ).optional()?)
            })
            .await??;
        let Some(hints) = known else { return Ok(false) };
        if !batch.days.is_empty() && hints != Some(serde_json::to_vec(&batch.days)?) {
            self.write_batch(segment, &[], Some(batch.days.clone()))
                .await?;
        }
        Ok(true)
    }

    pub(super) async fn receive_batch(
        &self,
        conn: &PeerConnection,
        tx: &mut SendStream,
        batch: Batch,
    ) -> Result<Reply> {
        let Ok(limits) = Limits::read(&self.dir) else {
            return Ok(Reply::Refused);
        };
        if !limits.allows(INDEX)
            || !batch.claim.stored
            || !self.valid(batch.segment, conn.remote_id(), &batch.claim)
            || batch.days.len() > INDEX_COPIES
            || batch.days.iter().any(|(id, addr)| *id != addr.id)
            || !(1..=MAX_BATCH_BYTES).contains(&batch.length)
        {
            return Ok(Reply::Refused);
        }
        if self.received(&batch).await? {
            return Ok(Reply::Published);
        }
        if !limits.fits_in_memory(batch.length as u64)
            || limits
                .after_storing(self.used())
                .space(&self.dir)
                .is_none_or(|n| n == 0)
        {
            return Ok(Reply::Refused);
        }
        send(tx, &Reply::Ready).await?;
        let bytes = timeout(CAPTURE, async {
            let (reply, mut rx) = conn.accept_bi().await?;
            *tx = reply;
            Ok::<_, anyhow::Error>(rx.read_to_end(batch.length).await?)
        })
        .await??;
        ensure!(bytes.len() == batch.length && Hash::new(&bytes) == batch.digest);
        let mut decoder = minicbor::Decoder::new(&bytes);
        let spans = decoder
            .array_iter::<Span>()?
            .take(BATCH + 1)
            .collect::<Result<Vec<_>, _>>()?;
        ensure!(decoder.position() == bytes.len() && minicbor::to_vec(&spans)? == bytes);
        if self
            .add_spans(batch.segment, &spans, Some(batch.days))
            .await
            .is_ok()
        {
            Ok(Reply::Published)
        } else {
            Ok(Reply::Refused)
        }
    }

    async fn send_batch(
        &self,
        peer: EndpointAddr,
        segment: Segment,
        claim: Statement,
        days: Servers,
        spans: Vec<Span>,
    ) -> Result<usize> {
        let bytes = minicbor::to_vec(spans)?;
        let batch = Batch {
            segment,
            claim,
            days,
            digest: Hash::new(&bytes),
            length: bytes.len(),
        };
        let (conn, mut rx) = self.begin(peer, &Request::PublishV1(batch)).await?;
        let reply = timeout(CAPTURE, rx.read_to_end(256)).await??;
        match serde_json::from_slice(&reply)? {
            Reply::Published => return Ok(0),
            Reply::Ready => (),
            _ => anyhow::bail!("index refused publication"),
        }
        timeout(CAPTURE, async {
            let (mut tx, mut rx) = conn.open_bi().await?;
            tx.write_all(&bytes).await?;
            tx.finish()?;
            ensure!(matches!(
                serde_json::from_slice(&rx.read_to_end(256).await?)?,
                Reply::Published
            ));
            Ok(bytes.len())
        })
        .await?
    }

    pub(super) async fn publish(
        &self,
        segment: Segment,
        roots: &Servers,
        days: &Servers,
        directory: &mut super::routes::Directory,
    ) -> Result<usize> {
        if roots.is_empty() {
            return Ok(0);
        }
        let mut sent = 0;
        let claim = self.statement(segment, true);
        let mut complete = true;
        let mut after = Vec::new();
        loop {
            ensure!(self.allows(super::ARCHIVE, 0));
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
                        .targets(self, Key::CaptureV1(span.id).prefix(), roots)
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
                        let Ok(bytes) = self
                            .send_batch(
                                placements[entries[0]][rank].clone(),
                                segment,
                                claim.clone(),
                                days.clone(),
                                spans,
                            )
                            .await
                        else {
                            continue;
                        };
                        sent += bytes;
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
        Ok(sent)
    }
}
