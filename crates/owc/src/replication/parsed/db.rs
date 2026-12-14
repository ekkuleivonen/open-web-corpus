use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use iroh::EndpointId;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use tokio::time::timeout;

use super::super::{
    INDEX, Limits, Replication, Reply, index,
    protocol::{HANDSHAKE, MAX_METADATA},
};
use super::{Claim, Filter, Operation, Update};

pub(in crate::replication) const DATABASE: &str = "index/parsed-v1.sqlite";

fn put(tx: &Transaction<'_>, holder: EndpointId, update: &Update) -> Result<()> {
    tx.execute_batch("CREATE TABLE IF NOT EXISTS entries (
        holder BLOB NOT NULL, source BLOB NOT NULL, level INTEGER NOT NULL, position INTEGER NOT NULL,
        data BLOB NOT NULL, PRIMARY KEY(holder, source, level, position)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS sites (site TEXT NOT NULL, holder BLOB NOT NULL, source BLOB NOT NULL,
        PRIMARY KEY(site, holder, source)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS by_source ON sites(holder, source);
        CREATE INDEX IF NOT EXISTS heads ON entries(level) WHERE level = -1;")?;
    let (source, level, position) = match update {
        Update::Head(claim) => (claim.root.source, -1, 0),
        Update::Page(slot, _, page) => {
            page.edge(*slot)?;
            (slot.source, i32::from(slot.level), slot.position)
        }
    };
    let args = params![holder.as_bytes(), source.as_bytes(), level, position];
    let data = serde_json::to_vec(update)?;
    let old: Option<Vec<u8>> = tx
        .query_row(
            "SELECT data FROM entries WHERE (holder, source, level, position) = (?, ?, ?, ?)",
            args,
            |r| r.get(0),
        )
        .optional()?;
    if let Some(old) = old {
        if old == data {
            return Ok(());
        }
        let prior: Update = serde_json::from_slice(&old)?;
        ensure!(
            update.revision() > prior.revision()
                || matches!((update, prior), (Update::Head(a), Update::Head(b)) if a.root == b.root),
            "stale or conflicting parsed publication"
        );
    }
    tx.execute(
        "INSERT OR REPLACE INTO entries VALUES (?, ?, ?, ?, ?)",
        params![holder.as_bytes(), source.as_bytes(), level, position, data],
    )?;
    if let Update::Head(claim) = update {
        tx.execute(
            "DELETE FROM sites WHERE holder = ? AND source = ?",
            params![holder.as_bytes(), source.as_bytes()],
        )?;
        for site in claim.root.sites() {
            tx.execute(
                "INSERT INTO sites VALUES (?, ?, ?)",
                params![site, holder.as_bytes(), source.as_bytes()],
            )?;
        }
    }
    Ok(())
}

fn heads(db: &Connection, filter: &Filter, limits: &Limits) -> Result<Vec<Claim>> {
    let mut statement = db.prepare(if filter.site.is_some() {
        "SELECT data FROM sites JOIN entries USING(holder, source) WHERE site = ? AND level = -1"
    } else {
        "SELECT data FROM entries WHERE level = -1"
    })?;
    let mut claims = Vec::new();
    let mut size = 0;
    for row in statement.query_map(rusqlite::params_from_iter(filter.site.iter()), |r| {
        r.get::<_, Vec<u8>>(0)
    })? {
        let data = row?;
        let Update::Head(claim) = serde_json::from_slice(&data)? else {
            anyhow::bail!("invalid parsed head")
        };
        if claim.root.matches(filter)? {
            size += data.len();
            ensure!(size <= MAX_METADATA && limits.fits_in_memory(size as u64));
            claims.push(*claim);
        }
    }
    Ok(claims)
}

fn get(dir: &Path, op: Operation, limits: &Limits) -> Result<Reply> {
    let path = dir.join(DATABASE);
    if !path.try_exists()? {
        return Ok(Reply::Missing);
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    match op {
        Operation::Heads(selection) => {
            if !db
                .prepare("SELECT 1 FROM entries WHERE level = -1")?
                .exists([])?
            {
                return Ok(Reply::Missing);
            }
            Ok(Reply::ParsedHeads(heads(
                &db,
                &Filter::new(&selection)?,
                limits,
            )?))
        }
        Operation::Read(holder, slot) => {
            let data: Vec<u8> = db.query_row(
                "SELECT data FROM entries WHERE (holder, source, level, position) = (?, ?, ?, ?)",
                params![
                    holder.as_bytes(),
                    slot.source.as_bytes(),
                    slot.level,
                    slot.position
                ],
                |r| r.get(0),
            )?;
            ensure!(limits.fits_in_memory(data.len() as u64));
            let Update::Page(_, _, page) = serde_json::from_slice(&data)? else {
                anyhow::bail!("invalid parsed page")
            };
            Ok(Reply::ParsedPage(page))
        }
        _ => unreachable!(),
    }
}

impl Replication {
    pub(in crate::replication) async fn parsed_request(
        &self,
        peer: EndpointId,
        op: Operation,
    ) -> Result<Reply> {
        let limits = Limits::read(&self.dir).map_err(anyhow::Error::msg)?;
        let size = serde_json::to_vec(&op)?.len();
        ensure!(size <= MAX_METADATA && limits.fits_in_memory(size as u64));
        if let Operation::Check(source, version, selection) = op {
            ensure!(limits.allows(super::SQL));
            let filter = Filter::new(&selection)?;
            let part = self
                .sources
                .lock()
                .unwrap()
                .get(&source)
                .cloned()
                .context("unknown source")?;
            let guard = self.readers().map(|r| r.enter());
            let dir = self.dir.clone();
            tokio::task::spawn_blocking(move || -> Result<()> {
                let _guard = guard;
                let view = owc_store::published_part(&dir, &part, |range| {
                    filter.matches(&range.sites, &range.first, &range.last)
                })?
                .context("missing parsed part")?;
                let root = super::Tree::build(view)?.root;
                ensure!(root.source == source && root.version() == version);
                Ok(())
            })
            .await??;
            return Ok(Reply::Ready);
        }
        ensure!(limits.allows(INDEX));
        let dir = self.dir.clone();
        let Operation::Put(update) = op else {
            return tokio::task::spawn_blocking(move || get(&dir, op, &limits)).await?;
        };
        if let Update::Head(claim) = &update {
            ensure!(claim.addr.id == peer && self.valid_head(claim));
        }
        let permit = timeout(HANDSHAKE, Arc::clone(&self.database).lock_owned()).await?;
        let limits = Limits::read(&dir).map_err(anyhow::Error::msg)?;
        ensure!(limits.allows(INDEX) && limits.fits_in_memory(size as u64));
        let space = limits
            .after_storing(self.used())
            .space(&dir)
            .context("cannot check index space")?;
        let used = Arc::clone(&self.used);
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            index::transaction(&dir, &used, DATABASE, space, |tx| put(tx, peer, &update))
        })
        .await??;
        Ok(Reply::Published)
    }
}
