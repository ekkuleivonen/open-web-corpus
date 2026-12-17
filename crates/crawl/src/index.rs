use std::{
    fs,
    io::Read,
    os::unix::fs::MetadataExt,
    path::Path,
    time::{Instant, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use iroh_base::{EndpointId, Signature};
use owc_parse::PARSER_VERSION;
use owc_store::fingerprint::{self, Builder, Evidence};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};

use crate::file::{CrawlFile, State, valid_id};

pub const DATABASE: &str = "index/crawls-v1.sqlite";
const MAX_WAL_BYTES: u64 = 8 << 20;
pub type Id = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    Crawling,
    Archiving,
    Finished,
    Capped,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub crawl: String,
    pub peer: EndpointId,
    pub fleet: owc_keys::FleetBinding,
    pub pattern: String,
    pub capture_limit: u64,
    pub phase: Phase,
    pub archived: u64,
    pub indexed: u64,
    pub started_at: i64,
    pub updated_at: i64,
    pub finished_at: Option<i64>,
    pub parser: u32,
    pub digest: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<Id>,
}

pub fn extend(digest: Id, id: Id) -> Id {
    *blake3::Hasher::new()
        .update(&digest)
        .update(&id)
        .finalize()
        .as_bytes()
}

fn now() -> i64 {
    UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos() as i64
}

impl Summary {
    pub fn scope(&self) -> Result<Id> {
        Ok(fingerprint::scope(
            &self.fleet.network_id,
            &self.site()?,
            &self.crawl,
        ))
    }

    pub fn status(&self) -> &'static str {
        match self.phase {
            Phase::Crawling => "crawling",
            Phase::Archiving => "archiving",
            Phase::Failed => "failed",
            Phase::Cancelled => "cancelled",
            Phase::Finished | Phase::Capped if self.indexed == self.archived => "completed",
            _ => "indexing",
        }
    }

    pub fn site(&self) -> Result<String> {
        owc_fetcher::site(&crate::Pattern::parse(&self.pattern)?.start()).context("missing site")
    }

    fn terminal(&self) -> bool {
        matches!(self.status(), "failed" | "cancelled" | "completed")
    }

    fn changed(&mut self) {
        self.updated_at = now().max(self.updated_at + 1);
        if self.terminal() {
            self.finished_at.get_or_insert(self.updated_at);
        }
    }

    pub fn validate(&self) -> Result<()> {
        self.fleet.verify(self.peer)?;
        ensure!(valid_id(&self.crawl) && self.crawl.len() <= 64);
        self.site()?;
        ensure!(
            (1..=crate::CEILING).contains(&self.capture_limit)
                && self.indexed <= self.archived
                && self.archived <= self.capture_limit
        );
        ensure!(self.started_at > 0 && self.started_at <= self.updated_at);
        ensure!(
            self.finished_at.is_some() == self.terminal()
                && self
                    .finished_at
                    .is_none_or(|t| (self.started_at..=self.updated_at).contains(&t))
        );
        ensure!(self.archived > 0 || self.digest == [0; 32]);
        if let Some(value) = self.fingerprint {
            fingerprint::Fingerprint::default().combine(value, self.archived)?;
        }
        Ok(())
    }

    pub fn succeeds(&self, old: &Self) -> bool {
        self.crawl == old.crawl
            && self.peer == old.peer
            && self.fleet == old.fleet
            && self.pattern == old.pattern
            && self.capture_limit == old.capture_limit
            && self.started_at == old.started_at
            && (self.parser == old.parser || (self.parser > old.parser && !old.terminal()))
            && self.updated_at > old.updated_at
            && self.archived >= old.archived
            && (self.parser != old.parser || self.indexed >= old.indexed)
            && (old.fingerprint.is_none() || self.fingerprint.is_some())
            && (self.archived > old.archived
                || (self.digest == old.digest
                    && (old.fingerprint.is_none() || self.fingerprint == old.fingerprint)))
            && (matches!(old.phase, Phase::Crawling | Phase::Archiving)
                || (self.phase == old.phase && self.archived == old.archived))
            && old.finished_at.is_none_or(|t| self.finished_at == Some(t))
    }
}

fn initialise(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS records (
        number INTEGER PRIMARY KEY, crawl TEXT UNIQUE NOT NULL, summary BLOB NOT NULL,
        signature BLOB, start_url TEXT, reason TEXT, evidence BLOB,
        site TEXT NOT NULL, started INTEGER NOT NULL, receipts BLOB, dirty INTEGER NOT NULL DEFAULT 1);
        CREATE INDEX IF NOT EXISTS changed ON records(number) WHERE dirty=1;
        CREATE INDEX IF NOT EXISTS recent ON records(started DESC,crawl);
        CREATE INDEX IF NOT EXISTS site_records ON records(site,started DESC,crawl);
        CREATE TABLE IF NOT EXISTS members (
        number INTEGER NOT NULL, ordinal INTEGER NOT NULL, capture BLOB NOT NULL, ready INTEGER NOT NULL,
        PRIMARY KEY(number,ordinal), UNIQUE(number,capture)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS waiting ON members(number,ordinal) WHERE ready=0;
        CREATE TABLE IF NOT EXISTS fingerprints (
            number INTEGER PRIMARY KEY, digest BLOB NOT NULL, inputs BLOB NOT NULL);
        CREATE TRIGGER IF NOT EXISTS changed_capture AFTER UPDATE OF ordinal,capture,number ON members
            BEGIN DELETE FROM fingerprints WHERE number IN (OLD.number,NEW.number); END;
        CREATE TRIGGER IF NOT EXISTS removed_capture AFTER DELETE ON members
            BEGIN DELETE FROM fingerprints WHERE number=OLD.number; END;
        CREATE TRIGGER IF NOT EXISTS added_capture AFTER INSERT ON members
            BEGIN DELETE FROM fingerprints WHERE number=NEW.number; END;")?;
    Ok(())
}

fn identify(hash: &mut blake3::Hasher, path: &Path) -> Result<Option<fs::Metadata>> {
    let bytes = path.as_os_str().as_encoded_bytes();
    hash.update(&bytes.len().to_le_bytes()).update(bytes);
    let metadata = match path.metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            hash.update(&[0]);
            return Ok(None);
        }
        other => other?,
    };
    hash.update(&[1])
        .update(&metadata.dev().to_le_bytes())
        .update(&metadata.ino().to_le_bytes())
        .update(&metadata.len().to_le_bytes());
    Ok(Some(metadata))
}

fn stamp(hash: &mut blake3::Hasher, path: &Path) -> Result<()> {
    if let Some(metadata) = identify(hash, path)? {
        hash.update(&metadata.ctime().to_le_bytes())
            .update(&metadata.ctime_nsec().to_le_bytes());
    }
    Ok(())
}

fn wal_stamp(hash: &mut blake3::Hasher, path: &Path, wal: &fs::Metadata) -> Result<bool> {
    ensure!(wal.is_file(), "invalid crawl write-ahead log");
    if wal.len() > MAX_WAL_BYTES {
        return Ok(false);
    }
    hash.update(&wal.mode().to_le_bytes())
        .update(&wal.uid().to_le_bytes())
        .update(&wal.gid().to_le_bytes())
        .update(&wal.mtime().to_le_bytes())
        .update(&wal.mtime_nsec().to_le_bytes());
    let mut contents = blake3::Hasher::new();
    contents.update_reader(fs::File::open(path)?.take(wal.len()))?;
    hash.update(contents.finalize().as_bytes());
    let after = path.metadata()?;
    Ok(contents.count() == wal.len()
        && after.dev() == wal.dev()
        && after.ino() == wal.ino()
        && after.len() == wal.len()
        && after.ctime() == wal.ctime()
        && after.ctime_nsec() == wal.ctime_nsec())
}

pub fn revision(dir: &Path, databases: &[&str]) -> Result<Option<Id>> {
    let mut hash = blake3::Hasher::new();
    for db in databases {
        stamp(&mut hash, &dir.join(db))?;
        let path = dir.join(format!("{db}-wal"));
        if let Some(wal) = identify(&mut hash, &path)?
            && !wal_stamp(&mut hash, &path, &wal)?
        {
            return Ok(None);
        }
    }
    Ok(Some(*hash.finalize().as_bytes()))
}

fn evidence(db: &Connection, number: i64, summary: &Summary) -> Result<Option<Evidence>> {
    let Some(expected) = summary.fingerprint else {
        return Ok(None);
    };
    let bytes: Option<Vec<u8>> = db
        .query_row(
            "SELECT inputs FROM fingerprints WHERE number=? AND digest=?",
            params![number, summary.digest],
            |r| r.get(0),
        )
        .optional()?;
    let Some(bytes) = bytes else { return Ok(None) };
    let inputs: Evidence = minicbor::decode(&bytes)?;
    ensure!(
        inputs.count == summary.archived && inputs.value == expected,
        "conflicting crawl fingerprint"
    );
    Ok(Some(inputs))
}

fn resume(db: &Connection, number: i64, summary: &Summary) -> Result<Builder> {
    if let Some(inputs) = evidence(db, number, summary)? {
        return Ok(inputs.resume()?);
    }
    let mut inputs = Builder::default();
    let mut digest = [0; 32];
    let mut count = 0;
    let scope = summary.scope()?;
    let mut stmt =
        db.prepare("SELECT ordinal,capture FROM members WHERE number=? ORDER BY ordinal")?;
    let mut rows = stmt.query([number])?;
    while let Some(row) = rows.next()? {
        ensure!(row.get::<_, u64>(0)? == count, "missing crawl membership");
        let id = row.get(1)?;
        digest = extend(digest, id);
        inputs.insert(scope, id);
        count += 1;
    }
    ensure!(count == summary.archived, "missing crawl membership");
    ensure!(digest == summary.digest, "damaged crawl membership");
    ensure!(
        summary.fingerprint.is_none_or(|v| v == inputs.value()),
        "conflicting crawl fingerprint"
    );
    Ok(inputs)
}

fn save(tx: &Transaction<'_>, number: i64, summary: &Summary, inputs: &Evidence) -> Result<()> {
    ensure!(
        summary.archived == inputs.count && summary.fingerprint == Some(inputs.value),
        "conflicting crawl fingerprint"
    );
    tx.execute(
        "INSERT OR REPLACE INTO fingerprints VALUES(?,?,?)",
        params![number, summary.digest, minicbor::to_vec(inputs)?],
    )?;
    Ok(())
}

pub struct Index(Connection);

impl Index {
    pub fn read(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join(DATABASE);
        if !path.try_exists()? {
            return Ok(None);
        }
        let read = || -> rusqlite::Result<_> {
            let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            Ok(db.table_exists(None, "records")?.then_some(Self(db)))
        };
        match read() {
            Err(error)
                if error.sqlite_extended_error_code()
                    == Some(rusqlite::ffi::SQLITE_READONLY_ROLLBACK) =>
            {
                Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?
                    .table_exists(None, "records")?;
                Ok(read()?)
            }
            result => Ok(result?),
        }
    }

    pub fn snapshot(dir: &Path) -> Result<Self> {
        let db = Self::read(dir)?.context("missing crawl index")?;
        db.0.execute_batch("BEGIN")?;
        Ok(db)
    }

    pub fn open(dir: &Path) -> Result<Self> {
        let path = dir.join(DATABASE);
        fs::create_dir_all(path.parent().unwrap())?;
        let db = Connection::open(path)?;
        Self::configure(&db)?;
        initialise(&db)?;
        Ok(Self(db))
    }

    pub fn configure(db: &Connection) -> Result<()> {
        db.busy_timeout(std::time::Duration::from_secs(30))?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")?;
        Self::limit_journal(db)
    }

    pub fn limit_journal(db: &Connection) -> Result<()> {
        db.pragma_update(None, "journal_size_limit", MAX_WAL_BYTES)?;
        Ok(())
    }

    pub fn summaries(&self) -> Result<Vec<Summary>> {
        self.read_summaries("SELECT summary FROM records")
    }

    pub fn due(&self, before: i64, changed: bool, limit: usize) -> Result<Vec<(i64, Summary)>> {
        let sql = if changed {
            "SELECT number,summary FROM records WHERE dirty=1 AND number<? ORDER BY number DESC LIMIT ?"
        } else {
            "SELECT number,summary FROM records WHERE number<? ORDER BY number DESC LIMIT ?"
        };
        let mut stmt = self.0.prepare(sql)?;
        let mut rows = stmt.query(params![before, limit])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push((
                row.get(0)?,
                serde_json::from_slice(row.get_ref(1)?.as_blob()?)?,
            ));
        }
        Ok(result)
    }

    fn read_summaries(&self, query: &str) -> Result<Vec<Summary>> {
        let mut stmt = self.0.prepare(query)?;
        let mut rows = stmt.query([])?;
        let mut summaries = Vec::new();
        while let Some(row) = rows.next()? {
            summaries.push(serde_json::from_slice(row.get_ref(0)?.as_blob()?)?);
        }
        Ok(summaries)
    }

    pub fn list(
        &self,
        site: Option<&str>,
        after: (i64, &str),
        limit: usize,
        mut take: impl FnMut(Summary, Option<Signature>) -> Result<()>,
    ) -> Result<()> {
        let mut stmt = self.0.prepare(
            "SELECT summary,signature FROM records
            WHERE (?1 IS NULL OR site=?1) AND started<=?2 AND (started<?2 OR crawl>?3)
            ORDER BY started DESC,crawl LIMIT ?4",
        )?;
        let mut rows = stmt.query(params![site, after.0, after.1, limit])?;
        while let Some(row) = rows.next()? {
            take(
                serde_json::from_slice(row.get_ref(0)?.as_blob()?)?,
                row.get_ref(1)?
                    .as_blob_or_null()?
                    .map(serde_json::from_slice)
                    .transpose()?,
            )?;
        }
        Ok(())
    }

    pub fn receipts(&self, id: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .0
            .query_row("SELECT receipts FROM records WHERE crawl=?", [id], |r| {
                r.get(0)
            })?)
    }

    pub fn protect(dir: &Path, s: &Summary, receipts: &[u8]) -> Result<()> {
        let db =
            Connection::open_with_flags(dir.join(DATABASE), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.busy_timeout(std::time::Duration::from_secs(30))?;
        Self::limit_journal(&db)?;
        db.execute(
            "UPDATE records SET receipts=?1, dirty=(summary!=?2 OR (signature IS NULL AND ?3))
            WHERE crawl=?4 AND (signature IS NULL OR summary=?2)",
            params![
                receipts,
                serde_json::to_vec(s)?,
                s.archived != s.indexed,
                s.crawl
            ],
        )?;
        Ok(())
    }

    pub fn record(&self, id: &str) -> Result<Option<(Summary, Option<Signature>)>> {
        let result = self
            .0
            .query_row(
                "SELECT summary,signature FROM records WHERE crawl=?",
                [id],
                |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Option<Vec<u8>>>(1)?)),
            )
            .optional()?;
        result
            .map(|(bytes, sig)| {
                Ok((
                    serde_json::from_slice(&bytes)?,
                    sig.map(|s| serde_json::from_slice(&s)).transpose()?,
                ))
            })
            .transpose()
    }

    pub(crate) fn local_files(&self) -> Result<Vec<CrawlFile>> {
        let mut stmt = self
            .0
            .prepare("SELECT summary,start_url FROM records WHERE signature IS NULL")?;
        let mut rows = stmt.query([])?;
        let mut files = Vec::new();
        while let Some(row) = rows.next()? {
            let summary: Summary = serde_json::from_slice(row.get_ref(0)?.as_blob()?)?;
            files.push(CrawlFile {
                id: summary.crawl,
                pattern: summary.pattern,
                from: row.get(1)?,
                limit: summary.capture_limit,
                state: match summary.phase {
                    Phase::Finished => State::Finished,
                    Phase::Capped => State::Capped,
                    Phase::Failed => State::Failed,
                    Phase::Cancelled => State::Cancelled,
                    _ => State::Running,
                },
            });
        }
        Ok(files)
    }

    pub fn start(
        &mut self,
        file: &CrawlFile,
        peer: EndpointId,
        fleet: owc_keys::FleetBinding,
    ) -> Result<()> {
        fleet.verify(peer)?;
        let started_at = file
            .id
            .split_once('p')
            .and_then(|(s, _)| i64::from_str_radix(s, 16).ok())
            .filter(|n| *n > 0)
            .unwrap_or_else(now);
        let summary = Summary {
            crawl: file.id.clone(),
            peer,
            fleet,
            pattern: file.pattern.clone(),
            capture_limit: file.limit,
            phase: Phase::Crawling,
            archived: 0,
            indexed: 0,
            started_at,
            updated_at: started_at,
            finished_at: None,
            parser: PARSER_VERSION,
            digest: [0; 32],
            fingerprint: None,
        };
        if let Some((old, signature)) = self.record(&file.id)? {
            ensure!(
                signature.is_none()
                    && old.peer == peer
                    && old.fleet == summary.fleet
                    && old.pattern == summary.pattern
                    && old.capture_limit == file.limit
                    && matches!(old.phase, Phase::Crawling | Phase::Archiving),
                "conflicting crawl record"
            );
            return self.upgrade(&old);
        }
        self.0.execute(
            "INSERT INTO records(crawl,summary,start_url,site,started) VALUES(?,?,?,?,?)",
            params![
                file.id,
                serde_json::to_vec(&summary)?,
                file.from,
                summary.site()?,
                started_at
            ],
        )?;
        Ok(())
    }

    pub fn upgrade(&mut self, old: &Summary) -> Result<()> {
        if (old.parser == PARSER_VERSION || old.terminal())
            && (old.archived == 0 || old.fingerprint.is_some())
        {
            return Ok(());
        }
        self.change(&old.crawl, |tx, number, s| {
            if s.archived != 0 && s.fingerprint.is_none() {
                let inputs = resume(tx, number, s)?.finish();
                s.fingerprint = Some(inputs.value);
                save(tx, number, s, &inputs)?;
            }
            if !s.terminal() && s.parser != PARSER_VERSION {
                ensure!(s.parser < PARSER_VERSION, "crawl requires a newer parser");
                tx.execute(
                    "UPDATE members SET ready=0 WHERE number=? AND ready=1",
                    [number],
                )?;
                s.parser = PARSER_VERSION;
                s.indexed = 0;
            }
            Ok(())
        })
    }

    fn change(
        &mut self,
        id: &str,
        edit: impl FnOnce(&Transaction<'_>, i64, &mut Summary) -> Result<()>,
    ) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (number, bytes) = tx.query_row(
            "SELECT number,summary FROM records WHERE crawl=? AND signature IS NULL",
            [id],
            |r| Ok((r.get(0)?, r.get::<_, Vec<u8>>(1)?)),
        )?;
        let mut summary: Summary = serde_json::from_slice(&bytes)?;
        let old = summary.clone();
        edit(&tx, number, &mut summary)?;
        if old != summary {
            summary.changed();
            ensure!(summary.succeeds(&old), "invalid crawl transition");
            tx.execute(
                "UPDATE records SET summary=?,dirty=1 WHERE number=?",
                params![serde_json::to_vec(&summary)?, number],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn append(
        &mut self,
        id: &str,
        captures: impl IntoIterator<Item = rusqlite::Result<Id>>,
    ) -> Result<()> {
        self.restore(id, captures, None)
    }

    pub(crate) fn restore(
        &mut self,
        id: &str,
        captures: impl IntoIterator<Item = rusqlite::Result<Id>>,
        saved: Option<u64>,
    ) -> Result<()> {
        self.change(id, |tx, number, s| {
            let mut inputs = resume(tx, number, s)?;
            let before = s.archived;
            let scope = s.scope()?;
            let mut put = tx.prepare(
                "INSERT INTO members VALUES(?,?,?,0) ON CONFLICT(number,capture) DO NOTHING",
            )?;
            for capture in captures {
                let capture = capture?;
                if put.execute(params![number, s.archived, capture])? != 0 {
                    ensure!(s.archived < s.capture_limit);
                    inputs.insert(scope, capture);
                    s.digest = extend(s.digest, capture);
                    s.archived += 1;
                }
            }
            if s.archived != before {
                let inputs = inputs.finish();
                s.fingerprint = Some(inputs.value);
                save(tx, number, s, &inputs)?;
            }
            ensure!(
                saved.is_none_or(|n| n == s.archived),
                "crawl membership disagrees with queue"
            );
            Ok(())
        })
    }

    pub fn phase(
        &mut self,
        id: &str,
        phase: Phase,
        reason: Option<&str>,
        evidence: Option<&[u8]>,
    ) -> Result<()> {
        self.change(id, |tx, number, s| {
            s.phase = phase;
            if reason.is_some() || evidence.is_some() {
                tx.execute(
                    "UPDATE records SET reason=?,evidence=? WHERE number=?",
                    params![reason, evidence, number],
                )?;
            }
            Ok(())
        })
    }

    pub fn evidence(&self, s: &Summary) -> Result<Option<Evidence>> {
        let number = self.0.query_row(
            "SELECT number FROM records WHERE crawl=?",
            [&s.crawl],
            |r| r.get(0),
        )?;
        evidence(&self.0, number, s)
    }

    pub fn members(&self, crawl: &str, through: u64, ids: &[Id]) -> Result<Vec<bool>> {
        let mut stmt = self.0.prepare("SELECT 1 FROM members WHERE number=(SELECT number FROM records WHERE crawl=?) AND capture=? AND ordinal<?")?;
        ids.iter()
            .map(|id| Ok(stmt.exists(params![crawl, id, through])?))
            .collect()
    }

    pub fn batch(
        &self,
        s: &Summary,
        start: u64,
        limit: usize,
        pending: bool,
    ) -> Result<Vec<(u64, Id)>> {
        let query = if pending {
            "SELECT ordinal,capture FROM members WHERE number=(SELECT number FROM records WHERE crawl=?) AND ordinal>=? AND ordinal<? AND ready=0 ORDER BY ordinal LIMIT ?"
        } else {
            "SELECT ordinal,capture FROM members WHERE number=(SELECT number FROM records WHERE crawl=?) AND ordinal>=? AND ordinal<? ORDER BY ordinal LIMIT ?"
        };
        let mut stmt = self.0.prepare(query)?;
        let rows = stmt.query_map(params![s.crawl, start, s.archived, limit], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn covers(
        &self,
        summaries: &[Summary],
        parts: &[owc_store::PartFiles],
        memory: usize,
        deadline: Instant,
    ) -> Result<bool> {
        let mut seen = std::collections::HashMap::new();
        let mut left = 0;
        for s in summaries.iter().filter(|s| s.archived > 0) {
            left += s.archived as usize;
            ensure!(left <= memory, "crawl coverage exceeds query memory limit");
            self.verify_until(s, Some(deadline))?;
            seen.insert(&s.crawl, vec![false; s.archived as usize]);
        }
        if left == 0 {
            return Ok(true);
        }
        if parts
            .iter()
            .flat_map(|p| &p.archives)
            .map(owc_store::DocumentsOf::count)
            .sum::<u64>()
            < left as u64
        {
            return Ok(false);
        }
        let mut find = self.0.prepare(
            "SELECT ordinal FROM members WHERE number=(SELECT number FROM records WHERE crawl=?) AND capture=?",
        )?;
        for files in parts {
            for of in &files.archives {
                let mut records =
                    owc_store::Records::open(&files.part, &of.archive, owc_store::Bodies::None)?;
                while let Some(row) = records.read()? {
                    ensure!(
                        Instant::now() < deadline,
                        "crawl coverage time limit exceeded"
                    );
                    if row.sequence > of.through {
                        break;
                    }
                    if let Some(bits) = seen.get_mut(&row.record.crawl)
                        && let Some(n) = find
                            .query_row(params![row.record.crawl, row.capture_id], |r| {
                                r.get::<_, usize>(0)
                            })
                            .optional()?
                        && n < bits.len()
                        && !bits[n]
                    {
                        bits[n] = true;
                        left -= 1;
                        if left == 0 {
                            return Ok(true);
                        }
                    }
                }
            }
        }
        Ok(false)
    }

    pub fn local_coverage(
        &self,
        dir: &Path,
        parts: &[owc_store::PartFiles],
        readers: &owc_store::Readers,
        memory: usize,
        deadline: Instant,
    ) -> Result<bool> {
        let check = || self.covers(&self.summaries()?, parts, memory, deadline);
        let Some(key) = revision(dir, &[DATABASE])? else {
            return check();
        };
        let mut hash = blake3::Hasher::new();
        hash.update(&key);
        for part in parts {
            for of in &part.archives {
                stamp(&mut hash, &of.archive.path)?;
                hash.update(&of.through.to_le_bytes());
                for file in &of.files {
                    stamp(&mut hash, &file.path)?;
                    hash.update(&file.bytes.to_le_bytes());
                }
            }
        }
        readers.crawl_coverage(*hash.finalize().as_bytes(), check)
    }

    pub fn verify(&self, s: &Summary) -> Result<()> {
        self.verify_until(s, None)
    }

    fn verify_until(&self, s: &Summary, deadline: Option<Instant>) -> Result<()> {
        let mut digest = [0; 32];
        let mut offset = 0;
        while offset < s.archived {
            ensure!(
                deadline.is_none_or(|d| Instant::now() < d),
                "crawl coverage time limit exceeded"
            );
            let ids = self.batch(s, offset, 1024, false)?;
            ensure!(!ids.is_empty(), "missing crawl membership");
            for (at, id) in ids {
                ensure!(at == offset);
                digest = extend(digest, id);
                offset += 1;
            }
        }
        ensure!(digest == s.digest, "damaged crawl membership");
        Ok(())
    }

    pub fn confirmed(&mut self, id: &str, ready: &[Id]) -> Result<()> {
        self.change(id, |tx, number, s| {
            ensure!(s.parser == PARSER_VERSION);
            let mut mark =
                tx.prepare("UPDATE members SET ready=1 WHERE number=? AND capture=? AND ready=0")?;
            for capture in ready {
                s.indexed += mark.execute(params![number, capture])? as u64;
            }
            Ok(())
        })
    }
}

pub fn install(
    tx: &Transaction<'_>,
    summary: &Summary,
    signature: Signature,
    receipts: &[u8],
    start: u64,
    mut input: impl Read,
) -> Result<()> {
    initialise(tx)?;
    let old = tx
        .query_row(
            "SELECT number,summary FROM records WHERE crawl=? AND signature IS NOT NULL",
            [&summary.crawl],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)),
        )
        .optional()?;
    let bytes = serde_json::to_vec(summary)?;
    let signature = serde_json::to_vec(&signature)?;
    let (number, mut digest, mut inputs) = if let Some((number, bytes)) = old {
        let old: Summary = serde_json::from_slice(&bytes)?;
        ensure!(
            old.archived == start && summary.succeeds(&old),
            "stale crawl copy"
        );
        (
            number,
            old.digest,
            summary
                .fingerprint
                .map(|_| resume(tx, number, &old))
                .transpose()?,
        )
    } else {
        ensure!(start == 0);
        tx.execute(
            "INSERT INTO records(crawl,summary,signature,site,started) VALUES(?,?,?,?,?)",
            params![
                summary.crawl,
                bytes,
                signature,
                summary.site()?,
                summary.started_at
            ],
        )?;
        (
            tx.last_insert_rowid(),
            [0; 32],
            summary.fingerprint.map(|_| Builder::default()),
        )
    };
    let scope = summary.scope()?;
    let mut insert = tx.prepare("INSERT INTO members VALUES(?,?,?,1)")?;
    for ordinal in start..summary.archived {
        let mut id = [0; 32];
        input.read_exact(&mut id)?;
        digest = extend(digest, id);
        if let Some(inputs) = &mut inputs {
            inputs.insert(scope, id);
        }
        insert.execute(params![number, ordinal, id])?;
    }
    ensure!(
        digest == summary.digest && input.read(&mut [0])? == 0,
        "invalid crawl membership"
    );
    if let Some(inputs) = inputs {
        save(tx, number, summary, &inputs.finish())?;
    }
    tx.execute(
        "UPDATE records SET summary=?,signature=?,receipts=?,dirty=1 WHERE number=?",
        params![bytes, signature, receipts, number],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use owc_store::Store;

    #[test]
    fn an_interrupted_crawl_index_write_is_rolled_back_before_reading() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let writer = Index::open(dir.path())?;
        writer.0.execute_batch(
            "PRAGMA journal_mode=DELETE;
             INSERT INTO members VALUES(1,0,zeroblob(32),0);
             BEGIN; DELETE FROM members;",
        )?;
        writer.0.cache_flush()?;
        let interrupted = tempfile::tempdir()?;
        let path = dir.path().join(DATABASE);
        let copy = interrupted.path().join(DATABASE);
        fs::create_dir_all(copy.parent().unwrap())?;
        fs::copy(&path, &copy)?;
        fs::copy(
            path.with_extension("sqlite-journal"),
            copy.with_extension("sqlite-journal"),
        )?;
        let index = Index::read(interrupted.path())?.context("missing index")?;
        assert!(
            index
                .0
                .prepare("SELECT 1 FROM members WHERE number=1")?
                .exists([])?
        );
        assert!(index.0.is_readonly(rusqlite::MAIN_DB)?);
        Ok(())
    }

    #[test]
    fn a_wal_read_keeps_coverage_but_a_commit_in_reused_space_does_not() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(DATABASE);
        let wal = path.with_extension("sqlite-wal");
        let stamp = || revision(dir.path(), &[DATABASE])?.context("missing crawl revision");
        let writer = Index::open(dir.path())?;
        writer.0.execute_batch(
            "INSERT INTO members VALUES(1,0,zeroblob(32),0); PRAGMA wal_checkpoint(RESTART);",
        )?;
        let before = stamp()?;
        let old = wal.metadata()?;
        let database = path.metadata()?.modified()?;
        assert!(Index::read(dir.path())?.is_some());
        let ctime = |m: &fs::Metadata| (m.ctime(), m.ctime_nsec());
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        while ctime(&wal.metadata()?) == ctime(&old) {
            assert!(Instant::now() < deadline, "WAL ctime did not change");
            fs::set_permissions(&wal, old.permissions())?;
            std::thread::yield_now();
        }
        assert!(!wal_stamp(&mut blake3::Hasher::new(), &wal, &old)?);
        assert_eq!(stamp()?, before);
        writer.0.execute("UPDATE members SET ready=1", [])?;
        fs::File::options()
            .write(true)
            .open(&wal)?
            .set_modified(old.modified()?)?;
        assert_eq!(path.metadata()?.modified()?, database);
        assert_eq!(wal.metadata()?.len(), old.len());
        let changed = stamp()?;
        assert_ne!(changed, before);
        writer.0.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
        assert_ne!(stamp()?, changed);
        drop(writer);
        let closed = stamp()?;
        fs::copy(&path, dir.path().join("copy"))?;
        fs::rename(dir.path().join("copy"), &path)?;
        assert_ne!(stamp()?, closed);
        let reopened = Index::open(dir.path())?;
        let before = stamp()?;
        reopened.0.execute("DELETE FROM members", [])?;
        assert_ne!(stamp()?, before);
        Ok(())
    }

    #[test]
    fn a_retry_an_extra_outcome_and_a_restart_cannot_complete_the_wrong_captures() -> Result<()> {
        let dir = crate::test_peer::folder()?;
        let store = Store::open(dir.path())?;
        let mut index = Index::open(dir.path())?;
        let id = "1p2";
        let file = CrawlFile {
            id: id.into(),
            pattern: "https://example.org/*".into(),
            from: None,
            limit: 10,
            state: State::Running,
        };
        index.start(&file, store.peer(), store.fleet_binding())?;
        let read =
            || -> Result<Summary> { Ok(Index::read(dir.path())?.unwrap().record(id)?.unwrap().0) };
        let started = read()?;
        assert_eq!(
            (
                started.status(),
                started.archived,
                started.indexed,
                started.finished_at
            ),
            ("crawling", 0, 0, None)
        );
        index.append(id, [Ok([1; 32]), Ok([2; 32]), Ok([1; 32])])?;
        index.phase(id, Phase::Archiving, None, None)?;
        let waiting = read()?;
        assert_eq!(
            (waiting.status(), waiting.archived, waiting.finished_at),
            ("archiving", 2, None)
        );
        index.phase(id, Phase::Finished, None, None)?;
        index.confirmed(id, &[[1; 32], [3; 32]])?;
        drop(index);
        let pending = read()?;
        assert_eq!(
            (pending.status(), pending.indexed, pending.finished_at),
            ("indexing", 1, None)
        );
        assert_eq!(pending.started_at, started.started_at);
        assert!(started.updated_at < waiting.updated_at && waiting.updated_at < pending.updated_at);
        let mut index = Index::open(dir.path())?;
        index.confirmed(id, &[[1; 32], [3; 32]])?;
        assert_eq!(read()?, pending);
        assert_eq!(index.batch(&pending, 0, 1, true)?, [(1, [2; 32])]);
        index.confirmed(id, &[[2; 32]])?;
        let done = read()?;
        assert_eq!(done.status(), "completed");
        assert_eq!(done.finished_at, Some(done.updated_at));
        assert!(done.updated_at > pending.updated_at);
        assert!(index.phase(id, Phase::Crawling, None, None).is_err());
        assert_eq!(done, read()?);
        Ok(())
    }
}
