use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use iroh::{
    EndpointId,
    endpoint::{Connection as PeerConnection, SendStream},
};
use iroh_blobs::Hash;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use tokio::time::timeout;

use super::super::{
    INDEX, Limits, Replication, Reply, index,
    protocol::{HANDSHAKE, MAX_METADATA, SQL_WORKER, blocking, send},
};
use super::{Availability, Filter, LEASE, Operation, Update, now, tree::span};

pub(in crate::replication) const DATABASE: &str = "index/parsed-v1.sqlite";

fn initialise(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch("CREATE TABLE IF NOT EXISTS entries (
        holder BLOB NOT NULL, source BLOB NOT NULL, level INTEGER NOT NULL, position INTEGER NOT NULL,
        issued INTEGER NOT NULL, data BLOB NOT NULL, PRIMARY KEY(holder, source, level, position)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS sites (site TEXT NOT NULL, holder BLOB NOT NULL, source BLOB NOT NULL,
        lo TEXT NOT NULL, hi TEXT NOT NULL, PRIMARY KEY(site, holder, source)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS bounds ON sites(lo,hi);
        CREATE INDEX IF NOT EXISTS expiry ON entries(issued);
        CREATE TRIGGER IF NOT EXISTS prune AFTER DELETE ON entries WHEN OLD.level = -1 BEGIN
          DELETE FROM sites WHERE holder = OLD.holder AND source = OLD.source;
        END;
        CREATE INDEX IF NOT EXISTS by_source ON sites(holder, source);
        CREATE INDEX IF NOT EXISTS heads ON entries(level) WHERE level = -1;")?;
    Ok(())
}

fn put(tx: &Transaction<'_>, holder: EndpointId, update: &Update) -> Result<()> {
    initialise(tx)?;
    let (source, level, position) = match update {
        Update::Head(claim) => (claim.root.source, -1, 0),
        Update::Page(slot, _, page) => {
            page.edge(*slot)?;
            (slot.source, i32::from(slot.level), slot.position)
        }
    };
    let data = serde_json::to_vec(update)?;
    let old: Option<(u64, bool)> = tx
        .query_row(
            "SELECT issued, data = ?5 FROM entries WHERE (holder, source, level, position) = (?1, ?2, ?3, ?4)",
            params![holder.as_bytes(), source.as_bytes(), level, position, data],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((issued, same)) = old {
        if same {
            return Ok(());
        }
        ensure!(
            update.issued() > issued,
            "stale or conflicting parsed publication"
        );
    }
    tx.execute(
        "INSERT OR REPLACE INTO entries VALUES (?, ?, ?, ?, ?, ?)",
        params![
            holder.as_bytes(),
            source.as_bytes(),
            level,
            position,
            update.issued(),
            data
        ],
    )?;
    if let Update::Head(claim) = update {
        tx.execute(
            "DELETE FROM sites WHERE holder = ? AND source = ?",
            params![holder.as_bytes(), source.as_bytes()],
        )?;
        for site in claim.root.sites() {
            let (lo, hi) = span(&site);
            tx.execute(
                "INSERT INTO sites VALUES (?, ?, ?, ?, ?)",
                params![site, holder.as_bytes(), source.as_bytes(), lo, hi],
            )?;
        }
    }
    Ok(())
}

fn heads(db: &Connection, filter: &Filter, limits: &Limits, history: bool) -> Result<Reply> {
    let cutoff = now().saturating_sub(LEASE);
    let since = if history { 0 } else { cutoff };
    if !db
        .prepare("SELECT 1 FROM entries WHERE level = -1 AND issued >= ?")?
        .exists([since])?
    {
        return Ok(Reply::Missing);
    }
    let mut statement = db.prepare(if filter.site.is_some() {
        "SELECT data, issued FROM entries WHERE level = -1 AND issued >= ?1 AND (holder,source) IN
            (SELECT holder,source FROM sites WHERE site IN (?2, ''))"
    } else {
        "SELECT data, issued FROM entries WHERE level = -1 AND issued >= ?1 AND (holder,source) IN
            (SELECT holder,source FROM sites WHERE lo <= ?3 AND hi >= ?2)"
    })?;
    let mut rows = if let Some(site) = &filter.site {
        statement.query(params![since, site])?
    } else {
        let (lo, hi) = filter.hosts.clone().unwrap_or_else(|| span(""));
        statement.query(params![since, lo, hi])?
    };
    let mut claims = Vec::new();
    let mut expired = Vec::new();
    let mut damaged = false;
    let mut limited = false;
    let mut left = limits
        .memory_allowance()
        .min(MAX_METADATA as u64)
        .saturating_sub(96) as usize;
    while let Some(row) = rows.next()? {
        let Ok(data) = row.get_ref(0)?.as_blob() else {
            damaged = true;
            continue;
        };
        if data.len() > left {
            limited = true;
            break;
        }
        let Ok(Update::Head(claim)) = serde_json::from_slice(data) else {
            damaged = true;
            continue;
        };
        match claim.root.matches(filter) {
            Ok(true) => {
                left -= data.len();
                if row.get::<_, u64>(1)? < cutoff {
                    expired.push(*claim);
                } else {
                    claims.push(*claim);
                }
            }
            Ok(false) => (),
            Err(_) => damaged = true,
        }
    }
    Ok(Reply::ParsedHeads {
        claims,
        expired,
        damaged,
        limited,
    })
}

fn get(dir: &Path, op: Operation, limits: &Limits) -> Result<Reply> {
    let path = dir.join(DATABASE);
    if !path.try_exists()? {
        if let Operation::Writers(_, slots) = op {
            return Ok(Reply::Writers(vec![None; slots.len()]));
        }
        return Ok(Reply::Missing);
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    match op {
        Operation::Writers(parser, slots) => {
            if !db.table_exists(None, "writers")? {
                return Ok(Reply::Writers(vec![None; slots.len()]));
            }
            let mut read = db.prepare("SELECT writer FROM writers WHERE parser=? AND slot=?")?;
            let mut writers = Vec::with_capacity(slots.len());
            for slot in slots {
                let writer = read
                    .query_row(params![parser, slot.as_bytes()], |r| {
                        r.get::<_, [u8; 32]>(0)
                    })
                    .optional()?;
                writers.push(writer.as_ref().map(EndpointId::from_bytes).transpose()?);
            }
            Ok(Reply::Writers(writers))
        }
        Operation::Heads(selection) => heads(&db, &Filter::new(&selection)?, limits, false),
        Operation::History(selection) => heads(&db, &Filter::new(&selection)?, limits, true),
        Operation::Read(holder, slot) => {
            let data: Vec<u8> = db.query_row(
                "SELECT data FROM entries WHERE (holder, source, level, position) = (?, ?, ?, ?) AND issued >= ?",
                params![
                    holder.as_bytes(),
                    slot.source.as_bytes(),
                    slot.level,
                    slot.position,
                    now().saturating_sub(LEASE)
                ],
                |r| r.get(0),
            )?;
            ensure!(limits.fits_in_memory(data.len() as u64));
            let Update::Page(stored, _, page) = serde_json::from_slice(&data)? else {
                anyhow::bail!("invalid parsed page")
            };
            ensure!(stored == slot, "wrong parsed branch");
            Ok(Reply::ParsedPage(page))
        }
        _ => unreachable!(),
    }
}

impl Replication {
    pub(in crate::replication) async fn expire_parsed(&self) -> Result<()> {
        let path = self.dir.join(DATABASE);
        if !path.try_exists()? {
            return Ok(());
        }
        let permit = timeout(HANDSHAKE, Arc::clone(&self.database).lock_owned()).await?;
        tokio::task::spawn_blocking(move || -> Result<()> {
            let _permit = permit;
            let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
            db.execute(
                "DELETE FROM entries WHERE level >= 0 AND issued < ?",
                [now().saturating_sub(LEASE)],
            )?;
            Ok(())
        })
        .await?
    }

    async fn availability(&self, local: super::LocalSource) -> Result<Availability> {
        if local.seal.is_some() {
            ensure!(self.shares_parts());
            let tree = self.replica_tree(local.root.source).await?;
            if tree.root != local.root
                || tree.held.is_empty()
                || !tree.held.keys().eq(local.held.keys())
            {
                return Ok(Availability::Stale);
            }
            if tree.held.len() as u64 == tree.root.revision.parts {
                return Ok(Availability::Ready);
            }
            return Ok(Availability::Parts(tree.held.into_keys().collect()));
        }
        if local.root.revision.ready < local.root.revision.committed
            && let Some(readers) = self.readers()
        {
            readers.check_rows().map_err(anyhow::Error::msg)?;
        }
        tokio::task::spawn_blocking(move || -> Result<Availability> {
            local
                .read
                .as_ref()
                .context("missing published files")?
                .check()?;
            Ok(Availability::Ready)
        })
        .await?
    }

    pub(in crate::replication) async fn hold_views(
        &self,
        conn: PeerConnection,
        mut tx: SendStream,
        views: Vec<(Hash, Hash)>,
        size: usize,
    ) -> Result<()> {
        let limits = self.worker_limits();
        let (Ok(_permit), Ok(worker), Ok(limits)) = (
            self.pins.try_acquire(),
            self.sql.workers.try_acquire(),
            &limits,
        ) else {
            let reply = if limits.is_ok() {
                Reply::Busy
            } else {
                Reply::Refused
            };
            send(&mut tx, &reply).await?;
            timeout(HANDSHAKE, tx.stopped()).await??;
            return Ok(());
        };
        ensure!((1..=super::BATCH).contains(&views.len()) && size <= limits.memory);
        let mut pins = Vec::new();
        let mut checks = Vec::new();
        let mut left = MAX_METADATA.min(limits.memory);
        for (source, version) in views {
            let check = if let Some(pin) = self.published(source, version) {
                let check = self
                    .availability(pin.tree.clone())
                    .await
                    .unwrap_or(Availability::Refused);
                pins.push(pin);
                check
            } else {
                Availability::Stale
            };
            super::charge(&mut left, &check)?;
            checks.push(check);
        }
        drop(worker);
        send(&mut tx, &Reply::Checked(checks)).await?;
        let _ = timeout(limits.time, conn.closed()).await;
        drop(pins);
        Ok(())
    }

    pub(in crate::replication) async fn parsed_request(
        &self,
        peer: EndpointId,
        op: Operation,
    ) -> Result<Reply> {
        let limits = Limits::read(&self.dir).map_err(anyhow::Error::msg)?;
        let size = serde_json::to_vec(&op)?.len();
        ensure!(size <= MAX_METADATA && limits.fits_in_memory(size as u64));
        if let Operation::Outcomes(parser, site, view, ids) = op {
            ensure!(limits.allows(super::SQL) || peer == self.endpoint.id());
            ensure!(parser == owc_parse::PARSER_VERSION && (1..=super::BATCH).contains(&ids.len()));
            return self.outcomes(peer, site, view, ids).await;
        }
        if let Operation::SnapshotSketch(source, version, level) = op {
            ensure!(limits.allows(super::SQL));
            let limits = self.worker_limits()?;
            let Ok(_worker) = self.sql.workers.try_acquire() else {
                return Ok(Reply::Busy);
            };
            let Some(snapshot) = self.published(source, version) else {
                return Ok(Reply::Stale);
            };
            ensure!(snapshot.tree.seal.is_none() || self.shares_parts());
            return snapshot.sketch(self, level, limits);
        }
        if let Operation::SnapshotOutcomes(source, version, scope, ids) = op {
            ensure!(limits.allows(super::SQL) && (1..=super::BATCH).contains(&ids.len()));
            let limits = self.worker_limits()?;
            let Ok(worker) = self.sql.workers.clone().try_acquire_owned() else {
                return Ok(Reply::Busy);
            };
            let Some(snapshot) = self.published(source, version) else {
                return Ok(Reply::Stale);
            };
            ensure!(snapshot.tree.seal.is_none() || self.shares_parts());
            return SQL_WORKER
                .scope(
                    Arc::new(worker),
                    snapshot.outcomes(scope, self, &ids, limits),
                )
                .await;
        }
        if let Operation::ReadPublished(version, slot) = op {
            ensure!(limits.allows(super::SQL));
            let snapshot = self
                .published(slot.source, version)
                .context("missing published view")?;
            let tree = &snapshot.tree;
            ensure!(tree.seal.is_none() || self.shares_parts());
            let (_, page) = tree
                .pages
                .get(&(slot.level, slot.position))
                .context("missing published branch")?;
            ensure!(limits.fits_in_memory(serde_json::to_vec(page)?.len() as u64));
            return Ok(Reply::ParsedPage(page.clone()));
        }
        ensure!(limits.allows(INDEX));
        let dir = self.dir.clone();
        match &op {
            Operation::Put(update) => {
                ensure!(now().abs_diff(update.issued()) < LEASE);
                if let Update::Head(claim) = update {
                    ensure!(claim.addr.id == peer && self.valid_head(claim));
                }
            }
            Operation::Build(parser, hash) => return self.claim_build(peer, *parser, *hash),
            Operation::Assign(parser, _) => ensure!(*parser == owc_parse::PARSER_VERSION),
            _ => {
                if let Operation::Writers(_, slots) = &op {
                    ensure!((1..=super::BATCH).contains(&slots.len()));
                }
                let opening = if dir
                    .join(DATABASE)
                    .metadata()
                    .is_ok_and(|file| file.len() > 0)
                {
                    None
                } else {
                    Some(timeout(HANDSHAKE, self.database.clone().lock_owned()).await?)
                };
                return blocking(move || {
                    let _opening = opening;
                    get(&dir, op, &limits)
                })
                .await?;
            }
        }
        let permit = timeout(HANDSHAKE, Arc::clone(&self.database).lock_owned()).await?;
        let limits = Limits::read(&dir).map_err(anyhow::Error::msg)?;
        ensure!(limits.allows(INDEX) && limits.fits_in_memory(size as u64));
        let space = limits
            .clone()
            .after_storing(self.used())
            .space(&dir)
            .context("cannot check index space")?;
        let used = Arc::clone(&self.used);
        blocking(move || {
            let _permit = permit;
            if space == 0
                && let Operation::Assign(parser, slot) = op
            {
                return get(&dir, Operation::Writers(parser, vec![slot]), &limits);
            }
            index::transaction(&dir, &used, DATABASE, space, |tx| match op {
                Operation::Put(update) => put(tx, peer, &update),
                Operation::Assign(parser, slot) => {
                    initialise(tx)?;
                    tx.execute_batch(
                        "CREATE TABLE IF NOT EXISTS writers (
                        parser INTEGER NOT NULL, slot BLOB NOT NULL, writer BLOB NOT NULL,
                        PRIMARY KEY(parser,slot)) WITHOUT ROWID;",
                    )?;
                    tx.execute(
                        "INSERT OR IGNORE INTO writers VALUES (?,?,?)",
                        params![parser, slot.as_bytes(), peer.as_bytes()],
                    )?;
                    ensure!(
                        tx.prepare("SELECT 1 FROM writers WHERE parser=? AND slot=? AND writer=?")?
                            .exists(params![parser, slot.as_bytes(), peer.as_bytes()])?,
                        "already assigned to a different writer"
                    );
                    Ok(())
                }
                _ => unreachable!(),
            })?;
            Ok(Reply::Published)
        })
        .await?
    }
}
