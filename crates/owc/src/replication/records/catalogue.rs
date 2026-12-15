mod differences;
pub(in crate::replication) use differences::Membership;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use anyhow::{Context, Result, ensure};
use iroh::{EndpointAddr, EndpointId};
use iroh_blobs::Hash;
use owc_control::CaptureCoverage;
use owc_crawl::index::{Index, Summary, extend};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::super::{
    INDEX_COPIES, Request, Servers, Statement,
    protocol::{SQL_WORKER, blocking},
    routes::{CONTACTS, Directory},
};
use super::{INDEX, Limits, Operation, Outcome, Replication, Reply, Signed, index, parsed};

pub(in crate::replication) const DIRECTORY: &str = "index/crawl-directory-v1.sqlite";

#[derive(Serialize, Deserialize, Clone)]
pub(in crate::replication) struct Notice {
    signed: Signed,
    holder: Statement,
}

type Key = (Reverse<i64>, String);

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::replication) struct List {
    site: Option<String>,
    after: Key,
    remaining: usize,
}

impl Notice {
    fn key(&self) -> Key {
        let s = &self.signed.summary;
        (Reverse(s.started_at), s.crawl.clone())
    }
}

#[derive(Default)]
pub(crate) struct Catalogue {
    records: BTreeMap<String, (Summary, Servers)>,
    conflicts: BTreeSet<String>,
    pub partial: bool,
}

fn summary_version<'a>(summaries: impl Iterator<Item = &'a Summary>) -> Result<Hash> {
    let mut hash = blake3::Hasher::new();
    for summary in summaries {
        serde_json::to_writer(&mut hash, summary)?;
    }
    Ok(Hash::from_bytes(*hash.finalize().as_bytes()))
}

impl Catalogue {
    fn add(&mut self, record: Summary, addr: EndpointAddr) {
        if self.conflicts.contains(&record.crawl) {
            return;
        }
        let (latest, holders) = self
            .records
            .entry(record.crawl.clone())
            .or_insert_with(|| (record.clone(), Servers::new()));
        if record.succeeds(latest) {
            *latest = record;
            holders.clear();
        } else if latest.succeeds(&record) {
            return;
        } else if record != *latest {
            self.records.remove(&record.crawl);
            self.conflicts.insert(record.crawl);
            self.partial = true;
            return;
        }
        holders.insert(addr.id, addr);
    }

    pub fn summaries(self) -> Vec<Summary> {
        self.records.into_values().map(|(s, _)| s).collect()
    }
}

impl Replication {
    fn notice(&self, signed: Signed) -> Notice {
        Notice {
            holder: self.statement(&signed, true),
            signed,
        }
    }

    fn verify_notice(&self, n: &Notice) -> Result<()> {
        n.signed
            .verify(self.secret, self.fleets.own.binding.network_id)?;
        ensure!(n.holder.stored && self.valid(&n.signed, n.holder.addr.id, &n.holder));
        Ok(())
    }

    pub(in crate::replication) async fn announce(
        &self,
        from: EndpointId,
        n: Notice,
    ) -> Result<Reply> {
        ensure!(self.can_serve_records() && n.holder.addr.id == from);
        self.verify_notice(&n)?;
        let permit = self.database.clone().lock_owned().await;
        let dir = self.dir.clone();
        let used = self.used.clone();
        let limits = Limits::read(&dir).map_err(anyhow::Error::msg)?;
        ensure!(limits.allows(INDEX));
        let space = limits
            .after_storing(self.used())
            .space(&dir)
            .context("cannot check space")?;
        blocking(move || {
            let _permit = permit;
            index::transaction(&dir, &used, DIRECTORY, space, |tx| {
                tx.execute_batch(
                    "CREATE TABLE IF NOT EXISTS notices(
                    crawl TEXT NOT NULL, holder BLOB NOT NULL, site TEXT NOT NULL,
                    started INTEGER NOT NULL, updated INTEGER NOT NULL, data BLOB NOT NULL,
                    PRIMARY KEY(crawl,holder)) WITHOUT ROWID;
                    CREATE INDEX IF NOT EXISTS by_site ON notices(site);
                    CREATE INDEX IF NOT EXISTS recent ON notices(started DESC,crawl);",
                )?;
                let s = &n.signed.summary;
                let old = tx.query_row("SELECT data FROM notices WHERE crawl=? AND holder=?",
                    params![s.crawl,from.as_bytes()], |row| row.get::<_,Vec<u8>>(0)).optional()?;
                if let Some(bytes) = old
                    && let Ok(old) = serde_json::from_slice::<Notice>(&bytes)
                    && old.signed.signature == n.signed.signature
                    && old.signed.summary == *s
                    && old.holder.addr == n.holder.addr
                {
                    return Ok(());
                }
                tx.execute(
                    "INSERT INTO notices VALUES(?,?,?,?,?,?) ON CONFLICT(crawl,holder)
                    DO UPDATE SET updated=excluded.updated,data=excluded.data WHERE excluded.updated>=updated",
                    params![s.crawl,from.as_bytes(),s.site()?,s.started_at,s.updated_at,serde_json::to_vec(&n)?],
                )?;
                Ok(())
            })
        }).await??;
        Ok(Reply::Published)
    }

    pub(super) async fn publish_record(
        &self,
        signed: &Signed,
        roots: &Servers,
        directory: &mut Directory,
    ) -> Result<()> {
        if roots.keys().all(|id| *id == self.endpoint.id()) {
            return Ok(());
        }
        let key = parsed::heads(&signed.summary.site()?).next().unwrap();
        let targets = directory.targets(self, key, roots).await;
        let notice = self.notice(signed.clone());
        let mut stored = 0;
        for addr in targets {
            if addr.id == self.endpoint.id()
                || matches!(
                    self.ask(addr, Request::AnnounceRecord(Box::new(notice.clone())))
                        .await,
                    Ok(Reply::Published)
                )
            {
                stored += 1;
                if stored == INDEX_COPIES {
                    break;
                }
            }
        }
        Ok(())
    }

    pub(in crate::replication) fn serve_records(&self, query: &List) -> Result<Reply> {
        let limits = Limits::read(&self.dir).map_err(anyhow::Error::msg)?;
        ensure!(limits.allows(INDEX));
        self.list_records(query, limits.memory_allowance() as usize)
    }

    fn list_records(&self, query: &List, memory: usize) -> Result<Reply> {
        let mut left = memory.min(super::MAX_METADATA).saturating_sub(64);
        let count = query.remaining.min(64);
        let site = query.site.as_deref();
        let (Reverse(time), crawl) = &query.after;
        let mut page = BTreeMap::<Key, Vec<Notice>>::new();
        let mut more = false;
        if let Some(db) = Index::read(&self.dir)? {
            db.list(site, (*time, crawl), count, |s, signature| {
                let n = self.notice(self.sign_record(s, signature)?);
                page.entry(n.key()).or_default().push(n);
                Ok(())
            })?;
        }
        let path = self.dir.join(DIRECTORY);
        if path.try_exists()? {
            let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let mut stmt = db.prepare(
                "SELECT data FROM notices WHERE (?1 IS NULL OR site=?1)
                 AND started<=?2 AND (started<?2 OR crawl>?3) ORDER BY started DESC,crawl",
            )?;
            let mut rows = stmt.query(params![site, time, crawl])?;
            let mut directory_bytes = 0;
            while let Some(row) = rows.next()? {
                let bytes = row.get_ref(0)?.as_blob()?;
                let n: Notice = serde_json::from_slice(bytes)?;
                let key = n.key();
                if page.len() >= count && page.last_key_value().is_some_and(|(last, _)| *last < key)
                {
                    more = true;
                    break;
                }
                directory_bytes += bytes.len();
                if directory_bytes > left {
                    page.split_off(&key);
                    more = true;
                    break;
                }
                page.entry(key).or_default().push(n);
            }
        }
        more |= page.len() >= count && query.remaining > count;
        let mut notices = Vec::new();
        for (_, group) in page.into_iter().take(count) {
            let size = serde_json::to_vec(&group)?.len();
            if size > left {
                more = true;
                break;
            }
            left -= size;
            notices.extend(group);
        }
        ensure!(
            !more || !notices.is_empty(),
            "crawl summary exceeds reply limit"
        );
        Ok(Reply::Records(notices, more))
    }

    async fn collect_records(
        &self,
        addr: EndpointAddr,
        mut query: List,
        budget: &mut usize,
        result: &mut Catalogue,
    ) -> Result<()> {
        while query.remaining > 0 {
            ensure!(*budget > 0, "crawl lookup limit exceeded");
            let page = if addr.id == self.endpoint.id() {
                let page = self.list_records(&query, *budget)?;
                *budget = budget
                    .checked_sub(serde_json::to_vec(&page)?.len())
                    .context("crawl lookup limit exceeded")?;
                page
            } else {
                self.ask_bounded(addr.clone(), Request::ListRecords(query.clone()), budget)
                    .await?
            };
            let Reply::Records(rows, more) = page else {
                anyhow::bail!("crawl lookup refused")
            };
            let before = query.after.clone();
            for n in rows {
                self.verify_notice(&n)?;
                let key = n.key();
                ensure!(key > before && key >= query.after);
                if key != query.after {
                    query.remaining = query
                        .remaining
                        .checked_sub(1)
                        .context("unexpected crawl summary")?;
                    query.after = key;
                }
                result.add(n.signed.summary, n.holder.addr);
            }
            if !more {
                break;
            }
            ensure!(query.after > before);
            tokio::task::yield_now().await;
        }
        Ok(())
    }

    async fn record_targets(
        &self,
        site: Option<&str>,
        roots: &Servers,
        directory: &mut Directory,
        budget: &mut usize,
    ) -> Servers {
        let own = self.endpoint.id();
        let mut peers = Servers::from([(own, self.endpoint.addr())]);
        if roots.keys().any(|id| *id != own) {
            for key in parsed::heads(site.unwrap_or_default()) {
                let targets = directory.targets_bounded(self, key, roots, budget).await;
                directory.partial |= targets.is_empty();
                peers.extend(targets.into_iter().map(|addr| (addr.id, addr)));
            }
        }
        peers
    }

    pub(in crate::replication) async fn catalogue(
        &self,
        site: Option<&str>,
        recent: Option<usize>,
        roots: &Servers,
        directory: &mut Directory,
        budget: &mut usize,
    ) -> Result<Catalogue> {
        let peers = self.record_targets(site, roots, directory, budget).await;
        self.read_catalogue(site, recent, peers, directory.partial, budget)
            .await
    }

    async fn read_catalogue(
        &self,
        site: Option<&str>,
        recent: Option<usize>,
        peers: Servers,
        partial: bool,
        budget: &mut usize,
    ) -> Result<Catalogue> {
        let mut result = Catalogue {
            partial,
            ..Default::default()
        };
        let query = List {
            site: site.map(str::to_owned),
            after: (Reverse(i64::MAX), String::new()),
            remaining: recent.unwrap_or(usize::MAX),
        };
        for addr in peers.into_values() {
            if self
                .collect_records(addr, query.clone(), budget, &mut result)
                .await
                .is_err()
            {
                result.partial = true;
            }
        }
        ensure!(*budget > 0, "crawl lookup limit exceeded");
        ensure!(
            !result.partial || !result.records.is_empty(),
            "incomplete crawl lookup"
        );
        Ok(result)
    }

    fn remember_coverage(&self, key: Hash, captures: CaptureCoverage) {
        let mut known = self.verified_crawls.lock().unwrap();
        if known.len() >= 64 {
            known.clear();
        }
        known.insert(key, captures);
    }

    pub(in crate::replication) async fn record_scope(
        &self,
        site: Option<String>,
        work: Vec<parsed::Assignment>,
        local: Option<&parsed::Coverage>,
        expected: Option<Hash>,
    ) -> Result<Reply> {
        let check = self.check_crawls(site, work, local, expected);
        if local.is_some() {
            return check.await;
        }
        ensure!(self.can_serve_records());
        let Ok(worker) = self.sql.workers.clone().try_acquire_owned() else {
            return Ok(Reply::Busy);
        };
        SQL_WORKER.scope(std::sync::Arc::new(worker), check).await
    }

    async fn check_crawls(
        &self,
        site: Option<String>,
        work: Vec<parsed::Assignment>,
        local: Option<&parsed::Coverage>,
        expected: Option<Hash>,
    ) -> Result<Reply> {
        let dir = self.dir.clone();
        let revision = move || {
            owc_crawl::index::revision(&dir, &[owc_crawl::index::DATABASE, DIRECTORY])?
                .map(Hash::from_bytes)
                .context("no stable crawl revision")
        };
        let stamp = blocking(revision.clone()).await??;
        let key = Hash::new(serde_json::to_vec(&(
            "local", stamp, &site, &work, expected,
        ))?);
        let response = |checked| Reply::CrawlCoverage(stamp, checked);
        if let Some(captures) = self.verified_crawls.lock().unwrap().get(&key) {
            return Ok(response(Some(captures.archived)));
        }
        let path = self.dir.join(DIRECTORY);
        let empty_directory = || -> Result<bool> {
            Ok(!path.try_exists()?
                || !Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?
                    .prepare("SELECT 1 FROM notices WHERE ?1 IS NULL OR site=?1")?
                    .exists([&site])?)
        };
        let Some(db) = Index::read(&self.dir)? else {
            return Ok(response(empty_directory()?.then_some(0)));
        };
        if work.is_empty() {
            let mut empty = true;
            db.list(site.as_deref(), (i64::MAX, ""), 1, |_, _| {
                empty = false;
                Ok(())
            })?;
            return Ok(response((empty && empty_directory()?).then_some(0)));
        }
        let limits = if local.is_some() {
            owc_query::QueryLimits::of_this_machine().map_err(anyhow::Error::msg)?
        } else {
            self.worker_limits()?
        };
        let deadline = std::time::Instant::now() + limits.time;
        let guard = self.readers().context("missing SQL reader")?.enter();
        let (_, Some(inputs)) = self.open_inputs(work, local, &guard, deadline).await? else {
            return Ok(response(None));
        };
        let own = self.endpoint.id();
        let secret = self.secret;
        let fleet = self.fleets.own.binding;
        let network_id = fleet.network_id;
        let checked = blocking(move || -> Result<Option<u64>> {
            let mut summaries = Vec::new();
            let mut left = limits.memory / 8;
            db.list(
                site.as_deref(),
                (i64::MAX, ""),
                i64::MAX as usize,
                |s, signature| {
                    ensure!(
                        std::time::Instant::now() < deadline,
                        "crawl coverage time limit exceeded"
                    );
                    let s = if let Some(signature) = signature {
                        let signed = Signed {
                            summary: s,
                            signature,
                        };
                        signed.verify(secret, network_id)?;
                        signed.summary
                    } else {
                        ensure!(s.peer == own && s.fleet == fleet, "not the crawl starter");
                        s.validate()?;
                        s
                    };
                    left = left
                        .checked_sub(512 + s.pattern.len())
                        .context("crawl coverage memory limit exceeded")?;
                    summaries.push(s);
                    Ok(())
                },
            )?;
            if path.try_exists()? {
                let dir = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
                let mut stmt =
                    dir.prepare("SELECT data FROM notices WHERE ?1 IS NULL OR site=?1")?;
                let mut rows = stmt.query([site])?;
                while let Some(row) = rows.next()? {
                    ensure!(
                        std::time::Instant::now() < deadline,
                        "crawl coverage time limit exceeded"
                    );
                    let n: Notice = serde_json::from_slice(row.get_ref(0)?.as_blob()?)?;
                    n.signed.verify(secret, network_id)?;
                    let advertised = n.signed.summary;
                    let Some((here, _)) = db.record(&advertised.crawl)? else {
                        return Ok(None);
                    };
                    if here != advertised && !here.succeeds(&advertised) {
                        return Ok(None);
                    }
                }
            }
            if let Some(expected) = expected {
                summaries.sort_unstable_by(|a, b| a.crawl.cmp(&b.crawl));
                if summary_version(summaries.iter())? != expected {
                    return Ok(None);
                }
            }
            let mut membership = owc_store::fingerprint::Fingerprint::default();
            for s in summaries.iter().filter(|s| s.archived > 0) {
                ensure!(
                    std::time::Instant::now() < deadline,
                    "crawl coverage time limit exceeded"
                );
                let Some(evidence) = db.evidence(s)? else {
                    return Ok(None);
                };
                membership.combine(evidence.value, s.archived)?;
            }
            let covered = membership == inputs && revision().is_ok_and(|now| now == stamp);
            Ok(covered.then_some(membership.count))
        })
        .await??;
        if let Some(archived) = checked {
            self.remember_coverage(
                key,
                CaptureCoverage {
                    ready: archived,
                    archived,
                    ..Default::default()
                },
            );
        }
        Ok(response(checked))
    }

    pub(in crate::replication) async fn cover_records(
        &self,
        site: Option<&str>,
        coverage: &parsed::Coverage,
        roots: &Servers,
        directory: &mut Directory,
        budget: &mut usize,
        with_summaries: bool,
    ) -> Result<(CaptureCoverage, Vec<Summary>)> {
        let inputs = coverage
            .plan
            .views
            .iter()
            .map(|v| v.committed)
            .try_fold(0u64, u64::checked_add)
            .context("too many index inputs")?;
        let ready = coverage
            .plan
            .views
            .iter()
            .map(|v| v.parsed)
            .try_fold(0u64, u64::checked_add)
            .context("too many ready captures")?;
        ensure!(inputs == 0 || ready > 0, "no queryable captures yet");
        let peers = self.record_targets(site, roots, directory, budget).await;
        ensure!(
            !directory.partial && *budget > 0,
            "incomplete crawl directory"
        );
        let catalogue = if with_summaries {
            let records = self
                .read_catalogue(site, None, peers.clone(), false, budget)
                .await?;
            ensure!(!records.partial, "incomplete crawl directory");
            Some(records)
        } else {
            None
        };
        let (verified, cache) = self
            .verified_scope(
                site,
                coverage,
                &peers,
                budget,
                (inputs, ready),
                catalogue.as_ref(),
            )
            .await?;
        if let Some(captures) = verified {
            return Ok((
                captures,
                catalogue.map(Catalogue::summaries).unwrap_or_default(),
            ));
        }
        let catalogue = match catalogue {
            Some(catalogue) => catalogue,
            None => {
                self.read_catalogue(site, None, peers.clone(), false, budget)
                    .await?
            }
        };
        let limits = Limits::read(&self.dir).map_err(anyhow::Error::msg)?;
        let mut transfer =
            (limits.memory_allowance() as usize / 2).min(4 * owc_control::MAX_FRAME_BYTES);
        ensure!(
            !catalogue.partial && *budget > 0,
            "incomplete crawl directory"
        );
        ensure!(ready <= inputs, "invalid coverage total");
        for (s, _) in catalogue.records.values() {
            ensure!(
                s.archived == 0 || coverage.sites.contains_key(&s.site()?),
                "missing SQL view for crawl"
            );
        }
        let captures = match self.compare(&catalogue, coverage, &mut transfer).await? {
            Some(checked) => checked,
            None => {
                self.check_coverage(&catalogue, coverage, ready, inputs - ready, &mut transfer)
                    .await?
            }
        };
        ensure!(
            captures.archived == 0 || captures.ready > 0,
            "no verified SQL snapshot"
        );
        if let Some(key) = cache
            && catalogue
                .records
                .values()
                .all(|(_, holders)| holders.keys().all(|id| peers.contains_key(id)))
        {
            self.remember_coverage(key, captures);
        }
        Ok((
            captures,
            if with_summaries {
                catalogue.summaries()
            } else {
                vec![]
            },
        ))
    }

    async fn verified_scope(
        &self,
        site: Option<&str>,
        coverage: &parsed::Coverage,
        peers: &Servers,
        budget: &mut usize,
        (inputs, ready): (u64, u64),
        catalogue: Option<&Catalogue>,
    ) -> Result<(Option<CaptureCoverage>, Option<Hash>)> {
        let expected = catalogue
            .map(|c| summary_version(c.records.values().map(|(s, _)| s)))
            .transpose()?;
        let versions = coverage
            .plan
            .views
            .iter()
            .map(|v| (&v.source, &v.version))
            .collect::<Vec<_>>();
        let mut stamps = Vec::new();
        let mut complete = inputs == ready && coverage.sites.values().all(|views| views.len() == 1);
        let mut archived = 0;
        for addr in peers.values() {
            let work = if complete
                && coverage
                    .plan
                    .views
                    .iter()
                    .all(|v| v.available.contains(&addr.id.to_string()))
            {
                coverage
                    .assign(addr.id)?
                    .remove(&addr.id)
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let site = site.map(str::to_owned);
            let scope = if addr.id == self.endpoint.id() {
                self.record_scope(site, work, Some(coverage), expected)
                    .await
            } else {
                let request = Request::CheckCrawls(site, work, expected);
                self.ask_bounded(addr.clone(), request, budget).await
            };
            match scope {
                Ok(Reply::CrawlCoverage(stamp, checked)) => {
                    stamps.push((addr.id, stamp));
                    match checked {
                        Some(0) => (),
                        Some(total) if archived == 0 => archived = total,
                        _ => complete = false,
                    }
                }
                _ => complete = false,
            }
        }
        let key = Hash::new(serde_json::to_vec(&(
            "network", site, versions, &stamps, expected,
        ))?);
        let stable = stamps.len() == peers.len();
        if let Some(catalogue) = catalogue {
            let total = catalogue
                .records
                .values()
                .map(|(s, _)| s.archived)
                .try_fold(0u64, u64::checked_add)
                .context("too many archived captures")?;
            complete &= total == archived;
        }
        if complete && (archived == 0 || archived == ready) {
            return Ok((
                Some(CaptureCoverage {
                    ready: archived,
                    archived,
                    ready_outside: inputs - archived,
                    pending_outside: 0,
                }),
                None,
            ));
        }
        if stable && let Some(captures) = self.verified_crawls.lock().unwrap().get(&key) {
            return Ok((Some(*captures), None));
        }
        Ok((None, stable.then_some(key)))
    }

    pub(in crate::replication) fn read_members(
        &self,
        crawl: &str,
        digest: Hash,
        through: u64,
        from: u64,
    ) -> Result<Reply> {
        ensure!(self.can_serve_records());
        let s = self.signed_record(crawl)?.context("missing crawl")?.summary;
        ensure!(from < through && through <= s.archived);
        ensure!(through < s.archived || s.digest == *digest.as_bytes());
        let db = Index::read(&self.dir)?.context("missing crawl index")?;
        let batch = db.batch(
            &s,
            from,
            (through - from).min(parsed::BATCH as u64) as usize,
            false,
        )?;
        Ok(Reply::Members(
            batch
                .into_iter()
                .map(|(_, id)| Hash::from_bytes(id))
                .collect(),
        ))
    }

    async fn member_batch(
        &self,
        s: &Summary,
        holders: &Servers,
        from: u64,
        budget: &mut usize,
    ) -> Result<Vec<[u8; 32]>> {
        let count = (s.archived - from).min(parsed::BATCH as u64) as usize;
        let own = self.endpoint.id();
        if holders.contains_key(&own)
            && let Some(db) = Index::read(&self.dir)?
        {
            let batch = db.batch(s, from, count, false)?;
            if batch.len() == count {
                return Ok(batch.into_iter().map(|(_, id)| id).collect());
            }
        }
        for addr in holders.values().filter(|a| a.id != own).take(CONTACTS) {
            let read = Request::ReadMembers(
                s.crawl.clone(),
                Hash::from_bytes(s.digest),
                s.archived,
                from,
            );
            if let Ok(Reply::Members(ids)) = self.ask_bounded(addr.clone(), read, budget).await
                && ids.len() == count
            {
                return Ok(ids.into_iter().map(|id| *id.as_bytes()).collect());
            }
        }
        anyhow::bail!("missing crawl membership")
    }

    async fn snapshot_outcomes(
        &self,
        coverage: &parsed::Coverage,
        index: usize,
        scope: Hash,
        ids: &[[u8; 32]],
        budget: &mut usize,
    ) -> Result<Vec<Outcome>> {
        let view = &coverage.plan.views[index];
        let source = view.source.parse()?;
        let version = view.version.parse()?;
        let mut outcomes = vec![Outcome::Unknown; ids.len()];
        let mut busy = false;
        let mut refused = false;
        for holder in view
            .available
            .iter()
            .chain(view.partial.iter().flat_map(|p| p.keys()))
            .take(CONTACTS)
        {
            let id: EndpointId = holder.parse()?;
            let reply = if id == self.endpoint.id() {
                let snapshot = coverage
                    .local
                    .get(&source)
                    .context("missing local SQL view")?;
                let limits =
                    owc_query::QueryLimits::of_this_machine().map_err(anyhow::Error::msg)?;
                snapshot.outcomes(scope, self, ids, limits).await
            } else {
                let addr = coverage.servers[&id].clone();
                let op = Operation::SnapshotOutcomes(source, version, scope, ids.to_vec());
                self.exchange_parsed(addr, op, budget).await
            };
            busy |= matches!(reply, Ok(Reply::Busy));
            refused |= matches!(reply, Ok(Reply::Refused));
            if let Ok(Reply::Outcomes(answer)) = reply
                && answer.len() == ids.len()
            {
                for (state, found) in outcomes.iter_mut().zip(answer) {
                    if found != Outcome::Unknown {
                        ensure!(
                            *state == Outcome::Unknown || *state == found,
                            "conflicting replica outcomes"
                        );
                        *state = found;
                    }
                }
                if !outcomes.contains(&Outcome::Unknown) {
                    return Ok(outcomes);
                }
            }
        }
        ensure!(!busy, "SQL holder at capacity");
        ensure!(!refused, "SQL holder refused the coverage check");
        anyhow::bail!("unknown capture coverage")
    }

    async fn check_coverage(
        &self,
        catalogue: &Catalogue,
        coverage: &parsed::Coverage,
        ready: u64,
        pending: u64,
        budget: &mut usize,
    ) -> Result<CaptureCoverage> {
        ensure!(!catalogue.partial, "incomplete crawl directory");
        let mut seen = HashSet::new();
        let mut captures = CaptureCoverage {
            ready_outside: ready,
            pending_outside: pending,
            ..Default::default()
        };
        let max_ids = *budget / 96;
        for (s, holders) in catalogue.records.values() {
            let site = s.site()?;
            let scope = Hash::from_bytes(s.scope()?);
            let mut digest = [0; 32];
            let mut inputs = owc_store::fingerprint::Fingerprint::default();
            for from in (0..s.archived).step_by(parsed::BATCH) {
                let ids = self.member_batch(s, holders, from, budget).await?;
                ensure!(
                    seen.len() + ids.len() <= max_ids,
                    "crawl coverage memory limit exceeded"
                );
                for id in &ids {
                    digest = extend(digest, *id);
                    if s.fingerprint.is_some() {
                        inputs.insert(*scope.as_bytes(), *id);
                    }
                    ensure!(seen.insert(*id), "conflicting crawl membership");
                }
                let mut states = vec![Outcome::Absent; ids.len()];
                for &i in coverage.sites.get(&site).into_iter().flatten() {
                    let outcomes = self
                        .snapshot_outcomes(coverage, i, scope, &ids, budget)
                        .await?;
                    for (state, found) in states.iter_mut().zip(outcomes) {
                        if found != Outcome::Absent {
                            ensure!(*state == Outcome::Absent, "duplicate SQL input");
                            *state = found;
                        }
                    }
                }
                for state in states {
                    captures.archived += 1;
                    let left = match state {
                        Outcome::Ready => {
                            captures.ready += 1;
                            &mut captures.ready_outside
                        }
                        Outcome::Pending => &mut captures.pending_outside,
                        Outcome::Absent => continue,
                        Outcome::Unknown => anyhow::bail!("unknown capture coverage"),
                    };
                    *left = left
                        .checked_sub(1)
                        .context("conflicting capture coverage")?;
                }
            }
            ensure!(digest == s.digest, "damaged crawl membership");
            ensure!(
                s.fingerprint.is_none_or(|v| inputs.value() == v),
                "conflicting crawl fingerprint"
            );
        }
        Ok(captures)
    }
}
