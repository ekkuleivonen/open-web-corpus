use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use iroh::{EndpointAddr, EndpointId};
use iroh_blobs::Hash;
use owc_crawl::index::{Index, Summary, extend};
use owc_parse::PARSER_VERSION;
use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};

use super::super::{
    INDEX_COPIES, Request, Servers, Statement,
    routes::{CONTACTS, Directory},
};
use super::{INDEX, Limits, Operation, Outcome, Replication, Reply, Signed, index, parsed};

pub(in crate::replication) const DIRECTORY: &str = "index/crawl-directory-v1.sqlite";

#[derive(Serialize, Deserialize, Clone)]
pub(in crate::replication) struct Notice {
    signed: Signed,
    holder: Statement,
}

#[derive(Default)]
pub(crate) struct Catalogue {
    records: BTreeMap<String, (Summary, Servers)>,
    pub partial: bool,
}

impl Catalogue {
    fn add(&mut self, record: Summary, addr: EndpointAddr) -> Result<()> {
        let (latest, holders) = self
            .records
            .entry(record.crawl.clone())
            .or_insert_with(|| (record.clone(), Servers::new()));
        if record.succeeds(latest) {
            *latest = record;
            holders.clear();
        } else if latest.succeeds(&record) {
            return Ok(());
        } else {
            ensure!(record == *latest, "conflicting crawl summaries");
        }
        holders.insert(addr.id, addr);
        Ok(())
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
        self.verify_record(&n.signed)?;
        ensure!(n.holder.stored && self.valid(&n.signed, n.holder.addr.id, &n.holder));
        Ok(())
    }

    pub(in crate::replication) async fn announce(
        &self,
        from: EndpointId,
        n: Notice,
    ) -> Result<Reply> {
        ensure!(self.offers_records() && n.holder.addr.id == from);
        self.verify_notice(&n)?;
        let _permit = self.database.lock().await;
        let dir = self.dir.clone();
        let used = self.used.clone();
        let limits = Limits::read(&dir).map_err(anyhow::Error::msg)?;
        ensure!(limits.allows(INDEX));
        let space = limits
            .after_storing(self.used())
            .space(&dir)
            .context("cannot check space")?;
        tokio::task::spawn_blocking(move || {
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

    pub(in crate::replication) fn serve_records(
        &self,
        site: Option<&str>,
        recent: Option<usize>,
    ) -> Result<Reply> {
        let limits = Limits::read(&self.dir).map_err(anyhow::Error::msg)?;
        ensure!(limits.allows(INDEX));
        let mut left = limits
            .memory_allowance()
            .min(super::MAX_METADATA as u64)
            .saturating_sub(64) as usize;
        ensure!(left > 0);
        self.list_records(site, recent, &mut left)
            .map(Reply::Records)
    }

    fn list_records(
        &self,
        site: Option<&str>,
        recent: Option<usize>,
        left: &mut usize,
    ) -> Result<Vec<Notice>> {
        let count = recent.unwrap_or(usize::MAX).min(*left / 128 + 1);
        let mut notices = Vec::new();
        if let Some(db) = Index::read(&self.dir)? {
            db.list(site, count, |s, signature| {
                let n = self.notice(self.sign_record(s, signature)?);
                *left = left
                    .checked_sub(serde_json::to_vec(&n)?.len() + 1)
                    .context("crawl lookup limit exceeded")?;
                notices.push(n);
                Ok(())
            })?;
        }
        let path = self.dir.join(DIRECTORY);
        if path.try_exists()? {
            let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let mut stmt = db.prepare(
                "SELECT data FROM notices WHERE crawl IN (
                SELECT DISTINCT crawl FROM notices WHERE ?1 IS NULL OR site=?1
                ORDER BY started DESC,crawl LIMIT ?2)",
            )?;
            let mut rows = stmt.query(params![site, count])?;
            while let Some(row) = rows.next()? {
                let bytes = row.get_ref(0)?.as_blob()?;
                *left = left
                    .checked_sub(bytes.len() + 1)
                    .context("crawl lookup limit exceeded")?;
                notices.push(serde_json::from_slice(bytes)?);
            }
        }
        Ok(notices)
    }

    pub(in crate::replication) async fn catalogue(
        &self,
        site: Option<&str>,
        recent: Option<usize>,
        roots: &Servers,
        directory: &mut Directory,
        budget: &mut usize,
    ) -> Result<Catalogue> {
        let mut result = Catalogue::default();
        let mut notices = self.list_records(site, recent, budget)?;
        let mut asked = BTreeSet::from([self.endpoint.id()]);
        if roots.keys().any(|id| *id != self.endpoint.id()) {
            for key in parsed::heads(site.unwrap_or_default()) {
                let targets = directory.targets_bounded(self, key, roots, budget).await;
                result.partial |= targets.is_empty();
                for addr in targets {
                    if asked.insert(addr.id) {
                        match self
                            .ask_bounded(
                                addr,
                                Request::ListRecords(site.map(str::to_owned), recent),
                                budget,
                            )
                            .await
                        {
                            Ok(Reply::Records(rows)) => notices.extend(rows),
                            _ => result.partial = true,
                        }
                    }
                }
            }
        }
        ensure!(*budget > 0, "crawl lookup limit exceeded");
        result.partial |= directory.partial;
        for n in notices {
            self.verify_notice(&n)?;
            result.add(n.signed.summary, n.holder.addr)?;
        }
        ensure!(
            !result.partial || !result.records.is_empty(),
            "incomplete crawl lookup"
        );
        Ok(result)
    }

    pub(in crate::replication) fn read_members(
        &self,
        crawl: &str,
        digest: Hash,
        from: u64,
    ) -> Result<Reply> {
        ensure!(self.offers_records());
        let s = self.signed_record(crawl)?.context("missing crawl")?.summary;
        ensure!(s.digest == *digest.as_bytes() && from < s.archived);
        let db = Index::read(&self.dir)?.context("missing crawl index")?;
        let batch = db.batch(&s, from, parsed::BATCH, false)?;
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
            let read = Request::ReadMembers(s.crawl.clone(), Hash::from_bytes(s.digest), from);
            if let Ok(Reply::Members(ids)) = self.ask_bounded(addr.clone(), read, budget).await
                && ids.len() == count
            {
                return Ok(ids.into_iter().map(|id| *id.as_bytes()).collect());
            }
        }
        anyhow::bail!("missing crawl membership")
    }

    pub(in crate::replication) async fn check_coverage(
        &self,
        catalogue: &Catalogue,
        coverage: &parsed::Coverage,
        budget: &mut usize,
    ) -> Result<()> {
        ensure!(!catalogue.partial, "incomplete crawl directory");
        for (s, holders) in catalogue.records.values() {
            let site = s.site()?;
            let mut digest = [0; 32];
            for from in (0..s.archived).step_by(parsed::BATCH) {
                let mut ids = self.member_batch(s, holders, from, budget).await?;
                for id in &ids {
                    digest = extend(digest, *id)
                }
                for &i in coverage.sites.get(&site).into_iter().flatten() {
                    let view = &coverage.plan.views[i];
                    let source = view.source.parse()?;
                    let version = Some((source, view.version.parse()?));
                    for holder in view
                        .available
                        .iter()
                        .chain(view.partial.iter().flat_map(|p| p.keys()))
                        .take(CONTACTS)
                    {
                        if ids.is_empty() {
                            break;
                        }
                        let id: EndpointId = holder.parse()?;
                        let reply = if id == self.endpoint.id() {
                            self.view_outcomes(
                                id,
                                site.clone(),
                                version,
                                ids.clone(),
                                coverage.local.get(&source),
                            )
                            .await
                        } else {
                            let addr = coverage.servers[&id].clone();
                            let op = Operation::Outcomes(
                                PARSER_VERSION,
                                site.clone(),
                                version,
                                ids.clone(),
                            );
                            self.exchange_parsed(addr, op, budget).await
                        };
                        if let Ok(Reply::Outcomes(answer)) = reply
                            && answer.len() == ids.len()
                        {
                            ids = ids
                                .into_iter()
                                .zip(answer)
                                .filter_map(|(id, outcome)| {
                                    (outcome != Outcome::Ready).then_some(id)
                                })
                                .collect();
                        }
                    }
                    if ids.is_empty() {
                        break;
                    }
                }
                ensure!(
                    ids.is_empty(),
                    "incomplete SQL coverage for crawl {}",
                    s.crawl
                );
            }
            ensure!(digest == s.digest, "damaged crawl membership");
        }
        Ok(())
    }
}
