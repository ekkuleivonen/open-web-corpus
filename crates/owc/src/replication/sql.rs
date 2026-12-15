mod grpc;
mod stats;
mod wire;

use anyhow::{Context, Result, ensure};
use futures::{StreamExt, future::try_join_all, stream::FuturesUnordered};
use iroh::{
    EndpointAddr, EndpointId,
    endpoint::{Connection, ConnectionError, SendStream},
};
use owc_control::{QueryStatus, parsed::Selection};
use owc_query::{
    Answer, QueryLimits, Value,
    distributed::{self, BoxCloneSyncChannel, Fragment},
};
use owc_store::{Bodies, PartFiles, ReaderGuard, Readers, Records};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::Arc;
use tokio::time::{Instant, timeout, timeout_at};
use url::Url;

use super::{
    Limits, Replication, Reply, Request,
    parsed::{Assignment, SQL, Scope},
    protocol::{HANDSHAKE, MAX_METADATA, send},
    routes::CONTACTS,
};
use stats::Report;
pub(super) use stats::Service;
use wire::{Budget, Wire};

pub(super) const COVERAGE_BYTES: usize = 64 << 20;
pub(super) const MIN_MEMORY: u64 = 32 << 20;
const MAX_TASKS: usize = CONTACTS + 1;
const SHARED: &str = "network-shared";

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Job {
    pub work: Vec<Assignment>,
    pub fragments: Vec<Fragment>,
    pub check_crawls: bool,
    pub message_bytes: usize,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
pub(super) enum Failure {
    CrawlKeys,
    InvalidCrawl,
    Memory,
    Scratch,
    Streams,
    Unfinished,
}

impl Failure {
    fn message(self) -> &'static str {
        match self {
            Self::CrawlKeys => "worker SQL crawl key limit exceeded",
            Self::InvalidCrawl => "invalid crawl ID in SQL snapshot",
            Self::Memory => "worker SQL memory limit exceeded",
            Self::Scratch => "worker SQL temporary storage limit exceeded",
            Self::Streams => "SQL input stream limit exceeded",
            Self::Unfinished => "SQL snapshot contains unfinished rows",
        }
    }
}

fn preparation_error(error: String) -> Reply {
    if error == Failure::Unfinished.message() {
        return Reply::SqlError(Failure::Unfinished);
    }
    match stats::resource(&error) {
        Some("memory") => Reply::SqlError(Failure::Memory),
        Some("scratch") => Reply::SqlError(Failure::Scratch),
        _ => Reply::Refused,
    }
}

fn check_summaries(known: &BTreeSet<&str>, required: &[String]) -> Result<()> {
    ensure!(
        required.iter().all(|id| known.contains(id.as_str())),
        "incomplete SQL coverage: missing required crawl summary"
    );
    Ok(())
}

async fn required_crawls(
    parts: Vec<PartFiles>,
    guard: &Arc<ReaderGuard>,
) -> Result<Option<(Vec<PartFiles>, Vec<String>)>> {
    let guard = guard.clone();
    let (cancel, _running) = tokio::sync::oneshot::channel::<()>();
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let mut keys = BTreeSet::new();
        for files in &parts {
            for of in &files.archives {
                let mut records = Records::open(&files.part, &of.archive, Bodies::None)?;
                while let Some(row) = records.read()? {
                    ensure!(!cancel.is_closed(), "SQL cancelled");
                    let id = row.record.crawl;
                    ensure!(
                        id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric()),
                        "invalid crawl ID"
                    );
                    keys.insert(id);
                    if keys.len() > MAX_METADATA / 128 {
                        return Ok(None);
                    }
                }
            }
        }
        Ok(Some((parts, keys.into_iter().collect())))
    })
    .await?
}

fn pattern(fragments: &[Fragment]) -> &'static str {
    match fragments {
        [] => "coverage",
        [one] => one.pattern(),
        _ => "multiple",
    }
}

struct Remote {
    conn: Connection,
    completed: bool,
}
fn worker_error(reason: ConnectionError) -> &'static str {
    match reason {
        ConnectionError::ApplicationClosed(e) if e.error_code.into_inner() == 2 => {
            "worker SQL transfer limit exceeded"
        }
        ConnectionError::ApplicationClosed(e) if e.error_code.into_inner() == 3 => {
            "worker SQL time limit exceeded"
        }
        _ => "required SQL worker disconnected",
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.conn
            .close(u8::from(!self.completed).into(), b"SQL finished");
    }
}

pub(crate) struct Running {
    pub answer: Answer,
    pub status: QueryStatus,
    remotes: Vec<Remote>,
    report: Report,
}
impl Running {
    pub(crate) async fn next_rows(&mut self) -> Result<Option<Vec<Vec<Value>>>, String> {
        let mut failures = self
            .remotes
            .iter()
            .map(|r| r.conn.closed())
            .collect::<FuturesUnordered<_>>();
        let result = tokio::select! {
            biased;
            _ = self.report.budget.exceeded.notified() => Err("coordinator SQL transfer limit exceeded".into()),
            Some(reason) = failures.next() => Err(worker_error(reason).into()),
            rows = self.answer.next_rows() => rows.transpose(),
        };
        let closed = self.remotes.iter().find_map(|r| r.conn.close_reason());
        if self.report.budget.traffic().exhausted {
            return Err("coordinator SQL transfer limit exceeded; discard partial rows".into());
        }
        if let Some(reason) = closed {
            return Err(format!("{}; discard partial rows", worker_error(reason)));
        }
        let rows = result.map_err(|e| format!("{e}; discard partial rows"))?;
        if let Some(batch) = &rows {
            self.report.rows += batch.len();
        }
        Ok(rows)
    }
    pub(crate) fn finish(&mut self, result: &Result<(), Option<String>>) {
        match result {
            Ok(()) => self.report.outcome = "success",
            Err(None) => self.report.outcome = "cancelled",
            Err(Some(e)) => self.report.failed(e),
        }
        for remote in &mut self.remotes {
            remote.completed = result.is_ok();
        }
    }
}

fn target(id: EndpointId) -> Url {
    Url::parse(&format!("http://{id}.invalid/")).unwrap()
}

impl Replication {
    pub(crate) fn shared(&self) -> std::io::Result<()> {
        let marker = self.dir.join(SHARED);
        if !marker.try_exists()? {
            std::fs::write(marker, [])?;
        }
        Ok(())
    }

    pub(crate) async fn sql(
        &self,
        sql: &str,
        readers: &Arc<Readers>,
        limits: QueryLimits,
    ) -> Result<Running, String> {
        let mut report = self.sql.report("requester", limits);
        let deadline = report.started + limits.time;
        match timeout_at(
            deadline,
            self.coordinate(sql, readers, limits, deadline, &mut report),
        )
        .await
        {
            Ok(Ok((answer, remotes, status))) => {
                report.costs.push(answer.cost.clone());
                Ok(Running {
                    status: if answer.rows_pending && matches!(status, QueryStatus::Local(_)) {
                        QueryStatus::Local(Some(true))
                    } else {
                        status
                    },
                    answer,
                    remotes,
                    report,
                })
            }
            Ok(Err(e)) => {
                let error = if report.budget.traffic().exhausted {
                    "coordinator SQL transfer limit exceeded".to_owned()
                } else {
                    format!("{e:#}")
                };
                report.failed(&error);
                Err(error)
            }
            Err(_) => {
                let error = limits.time_exceeded();
                report.failed(&error);
                Err(error)
            }
        }
    }

    async fn pending(&self) -> Option<bool> {
        let dir = self.dir.clone();
        tokio::task::spawn_blocking(move || super::catchup::pending(&dir).ok())
            .await
            .ok()
            .flatten()
    }

    async fn coordinate(
        &self,
        sql: &str,
        readers: &Arc<Readers>,
        limits: QueryLimits,
        deadline: Instant,
        report: &mut Report,
    ) -> Result<(Answer, Vec<Remote>, QueryStatus)> {
        let own = self.endpoint.id();
        let offers = self.neighbours.lock().unwrap().offers();
        let mut roots = self.offered_roots(&offers);
        if roots.keys().all(|id| *id == own)
            && let Some(&contact) = offers.keys().find(|id| **id != own)
        {
            roots.insert(contact, contact.into());
        }
        let remote_contact = roots.keys().any(|id| *id != own);
        let shared =
            remote_contact || self.inviter.is_some() || self.dir.join(SHARED).try_exists()?;
        let tables = owc_query::references(sql).map_err(anyhow::Error::msg)?;
        if tables == owc_query::Tables::Crawls && !shared {
            let answer = owc_query::ask(&self.dir, sql, limits, readers)
                .await
                .map_err(anyhow::Error::msg)?;
            return Ok((answer, vec![], QueryStatus::Summaries(false)));
        }
        if tables == owc_query::Tables::Crawls {
            let mut budget = limits.memory.min(owc_control::MAX_FRAME_BYTES / 2);
            if remote_contact {
                budget = budget.min(
                    Limits::read(&self.dir)
                        .map_err(anyhow::Error::msg)?
                        .memory_allowance() as usize,
                );
            }
            let recent = owc_query::recent_limit(sql).await;
            let catalogue = self
                .catalogue(None, recent, &roots, &mut Default::default(), &mut budget)
                .await?;
            let partial = catalogue.partial || (shared && !remote_contact);
            let summaries = catalogue.summaries();
            ensure!(!partial || !summaries.is_empty(), "incomplete crawl lookup");
            let answer = owc_query::ask_with_crawls(
                vec![],
                &summaries,
                sql,
                limits,
                deadline,
                readers.enter(),
            )
            .await
            .map_err(anyhow::Error::msg)?;
            return Ok((answer, vec![], QueryStatus::Summaries(partial)));
        }
        let shared = shared || !self.copies_on_disk()?.is_empty();
        if !shared {
            let answer = owc_query::ask(&self.dir, sql, limits, readers)
                .await
                .map_err(anyhow::Error::msg)?;
            return Ok((answer, vec![], QueryStatus::Local(self.pending().await)));
        }
        let mixed = tables == owc_query::Tables::Both;
        let question = distributed::question(sql, limits)
            .await
            .map_err(anyhow::Error::msg)?;
        let guard = readers.enter();
        if !question.reads_collection {
            let answer = owc_query::ask_snapshot(vec![], sql, limits, deadline, guard)
                .await
                .map_err(anyhow::Error::msg)?;
            return Ok((answer, vec![], QueryStatus::Local(self.pending().await)));
        }
        let selection = question.site().map_or(Selection::All, Selection::Site);
        let scope = if mixed { Scope::WithCrawls } else { Scope::Sql };
        let coverage = self.coverage(selection, roots, scope).await?;
        let summaries = &coverage.summaries;
        let keys = mixed.then(|| {
            summaries
                .iter()
                .map(|s| s.crawl.as_str())
                .collect::<BTreeSet<_>>()
        });
        let mut work = coverage.assign(own)?;
        let status = QueryStatus::Shared(coverage.visits.context("missing SQL coverage")?);
        if !remote_contact {
            let own = own.to_string();
            ensure!(
                coverage.plan.views.iter().any(|v| v
                    .reachable
                    .iter()
                    .flatten()
                    .any(|id| *id != own)),
                "incomplete SQL coverage: no other member is reachable"
            );
        }
        if !question.needs_rows() && !mixed {
            let answer = owc_query::ask_snapshot(vec![], sql, limits, deadline, guard)
                .await
                .map_err(anyhow::Error::msg)?;
            return Ok((answer, vec![], status));
        }
        let parts = if let Some(local) = work.remove(&own) {
            let parts = self
                .open_assigned(local, Some(&coverage), &guard, deadline.into_std())
                .await?;
            if let Some(keys) = &keys {
                let (parts, required) = required_crawls(parts, &guard)
                    .await?
                    .context("SQL crawl key limit exceeded")?;
                check_summaries(keys, &required)?;
                parts
            } else {
                parts
            }
        } else {
            vec![]
        };
        if work.is_empty() {
            let answer = owc_query::ask_with_crawls(parts, summaries, sql, limits, deadline, guard)
                .await
                .map_err(anyhow::Error::msg)?;
            return Ok((answer, vec![], status));
        }
        ensure!(work.len() <= CONTACTS, "SQL worker limit exceeded");
        let plan = question.distribute(summaries).map_err(anyhow::Error::msg)?;
        report.pattern = pattern(&plan.fragments);
        report.operations = plan.operations.clone();
        report.workers = work.len();
        let local = if parts.is_empty() || plan.fragments.is_empty() {
            None
        } else {
            let holder = plan
                .local(parts, limits, &guard)
                .await
                .map_err(anyhow::Error::msg)?;
            report.costs.extend(holder.costs);
            Some((target(own), holder.worker))
        };
        let buffer = (limits.memory / 4 / work.len() / plan.fragments.len().max(1))
            .min(distributed::MAX_MESSAGE);
        let mut jobs = Vec::new();
        for (id, work) in work {
            let request = Request::SqlV2(Job {
                work,
                fragments: plan.fragments.clone(),
                check_crawls: mixed,
                message_bytes: buffer,
            });
            let bytes = serde_json::to_vec(&request)?.len();
            ensure!(bytes <= MAX_METADATA, "SQL request limit exceeded");
            report.budget.charge(bytes, true)?;
            jobs.push(self.connect_sql(
                coverage.servers[&id].clone(),
                request,
                report.budget.clone(),
                buffer,
                keys.as_ref(),
            ));
        }
        let remotes = try_join_all(jobs).await?;
        let (sessions, channels): (Vec<_>, Vec<_>) = remotes.into_iter().unzip();
        let channels = channels.into_iter().flatten().collect();
        let answer = plan
            .execute(channels, local, limits, deadline, guard)
            .await
            .map_err(anyhow::Error::msg)?;
        #[cfg(test)]
        self.sql.plans.lock().unwrap().push(answer.cost.display());
        Ok((answer, sessions, status))
    }

    async fn connect_sql(
        &self,
        addr: EndpointAddr,
        request: Request,
        budget: Arc<Budget>,
        buffer: usize,
        keys: Option<&BTreeSet<&str>>,
    ) -> Result<(Remote, Option<(Url, BoxCloneSyncChannel)>)> {
        let url = target(addr.id);
        let coverage_only = matches!(&request, Request::SqlV2(job) if job.fragments.is_empty());
        let (conn, reply) = self
            .begin(addr, &request)
            .await
            .context("SQL holder unavailable")?;
        let remote = Remote {
            conn,
            completed: false,
        };
        let response = budget
            .reply(reply, if keys.is_some() { MAX_METADATA } else { 128 })
            .await
            .with_context(|| {
                remote
                    .conn
                    .close_reason()
                    .map_or("reading SQL holder reply", worker_error)
            })?;
        match serde_json::from_slice(&response)? {
            Reply::Ready if keys.is_none() => (),
            Reply::SqlCrawls(required) if let Some(keys) = keys => {
                check_summaries(keys, &required)?
            }
            Reply::SqlError(failure) => anyhow::bail!(failure.message()),
            Reply::Stale => anyhow::bail!("SQL snapshot is stale or missing"),
            _ => anyhow::bail!(
                "worker refused SQL: check permission, capacity and supported operations"
            ),
        }
        if coverage_only {
            return Ok((remote, None));
        }
        let wire = Wire(remote.conn.open_bi().await?, budget, remote.conn.clone());
        let channel = grpc::channel(wire, buffer).await?;
        Ok((remote, Some((url, channel))))
    }

    pub(super) fn worker_limits(&self) -> Result<QueryLimits> {
        let offer = Limits::read(&self.dir)
            .map_err(anyhow::Error::msg)?
            .after_storing(self.used());
        ensure!(offer.allows_capture(SQL, MIN_MEMORY));
        let mut limits = QueryLimits::of_this_machine().map_err(anyhow::Error::msg)?;
        limits.memory = limits.memory.min(offer.memory_allowance() as usize) / stats::CAPACITY;
        limits.scratch =
            limits.scratch.min(offer.space(&self.dir).unwrap_or(0)) / stats::CAPACITY as u64;
        #[cfg(test)]
        {
            limits.time = limits.time.min(std::time::Duration::from_millis(
                self.sql.deadline_ms.load(super::Ordering::Relaxed),
            ));
        }
        Ok(limits)
    }

    pub(super) async fn serve_sql(
        &self,
        conn: Connection,
        mut tx: SendStream,
        job: Job,
        size: usize,
    ) -> Result<()> {
        let (Ok(_permit), Ok(limits), Some(readers)) = (
            self.sql.workers.try_acquire(),
            self.worker_limits(),
            self.readers(),
        ) else {
            self.sql.refused(pattern(&job.fragments));
            send(&mut tx, &Reply::Refused).await?;
            timeout(HANDSHAKE, tx.stopped()).await??;
            return Ok(());
        };
        let mut report = self.sql.report("holder", limits);
        report.workers = 1;
        report.pattern = pattern(&job.fragments);
        let deadline = report.started + limits.time;
        let budget = report.budget.clone();
        let run = async {
            let guard = readers.enter();
            report.budget.charge(size, false)?;
            let prepare = async {
                if job.fragments.len() > distributed::MAX_INPUTS {
                    return Err(Reply::SqlError(Failure::Streams));
                }
                if !job.check_crawls && job.fragments.is_empty() {
                    return Err(Reply::Refused);
                }
                let parts = self
                    .open_assigned(job.work, None, &guard, deadline.into_std())
                    .await
                    .map_err(|_| Reply::Stale)?;
                let (parts, reply) = if job.check_crawls {
                    let (parts, crawls) = required_crawls(parts, &guard)
                        .await
                        .map_err(|_| Reply::Stale)?
                        .ok_or(Reply::SqlError(Failure::CrawlKeys))?;
                    (parts, Reply::SqlCrawls(crawls))
                } else {
                    (parts, Reply::Ready)
                };
                let holder = if job.fragments.is_empty() {
                    None
                } else {
                    Some(
                        distributed::holder(
                            &job.fragments,
                            parts,
                            limits,
                            &guard,
                            job.message_bytes,
                        )
                        .await
                        .map_err(preparation_error)?,
                    )
                };
                Ok::<_, Reply>((holder, reply))
            };
            let (holder, ready) = match prepare.await {
                Ok(prepared) => prepared,
                Err(reply) => {
                    if let Reply::SqlError(failure) = reply {
                        report.failed(failure.message());
                    }
                    report
                        .budget
                        .charge(serde_json::to_vec(&reply)?.len(), true)?;
                    send(&mut tx, &reply).await?;
                    timeout(HANDSHAKE, tx.stopped()).await??;
                    anyhow::bail!("SQL task rejected")
                }
            };
            report
                .budget
                .charge(serde_json::to_vec(&ready)?.len(), true)?;
            send(&mut tx, &ready).await?;
            if let Some(holder) = holder {
                #[cfg(test)]
                self.sql
                    .plans
                    .lock()
                    .unwrap()
                    .extend(holder.costs.iter().map(distributed::Cost::display));
                report.costs.extend(holder.costs);
                report.operations = holder.operations;
                let wire = Wire(
                    timeout(HANDSHAKE, conn.accept_bi()).await??,
                    report.budget.clone(),
                    conn.clone(),
                );
                grpc::serve(
                    wire,
                    holder.worker,
                    target(self.endpoint.id()).to_string(),
                    job.fragments.len(),
                )
                .await?;
            }
            std::future::pending::<Result<()>>().await
        };
        let result = tokio::select! {
            biased;
            _ = budget.exceeded.notified() => Ok(()),
            reason = conn.closed() => {
                if matches!(reason, ConnectionError::ApplicationClosed(e) if e.error_code.into_inner() == 0) {
                    report.outcome = "success";
                }
                Ok(())
            }
            result = timeout_at(deadline, run) => match result {
                Ok(result) => {
                    report.outcome = "failed";
                    result
                }
                Err(_) => {
                    report.failed("worker SQL time limit exceeded");
                    conn.close(3u8.into(), b"SQL time limit");
                    Ok(())
                }
            }
        };
        if budget.traffic().exhausted {
            conn.close(2u8.into(), b"SQL transfer limit");
        }
        #[cfg(test)]
        {
            let t = report.budget.traffic();
            self.sql
                .incoming
                .lock()
                .unwrap()
                .push((conn.remote_id(), t.sent + t.received));
        }
        result
    }
}

#[cfg(test)]
impl Running {
    pub fn bytes(&self) -> (usize, usize) {
        let t = self.report.budget.traffic();
        (t.sent, t.received)
    }
    pub fn workers(&self) -> Vec<EndpointId> {
        self.remotes.iter().map(|r| r.conn.remote_id()).collect()
    }
}
