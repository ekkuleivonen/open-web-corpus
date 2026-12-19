mod crawls;
mod grpc;
mod sites;
pub(super) use sites::Progress;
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
use owc_store::Readers;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tokio::time::{Instant, timeout, timeout_at};
use url::Url;

use super::{
    Limits, Replication, Reply, Session,
    parsed::{Assignment, SQL, Scope},
    protocol::{HANDSHAKE, MAX_METADATA, send},
    routes::CONTACTS,
};
use stats::Report;
pub(super) use stats::Service;
use wire::{Budget, Wire};

pub(super) const COVERAGE_BYTES: usize = 64 << 20;
pub(super) const MIN_MEMORY: u64 = 32 << 20;
const SHARED: &str = "network-shared";

#[derive(Serialize, Deserialize, Clone)]
#[serde(untagged)]
pub(super) enum Work {
    Published(Vec<Assignment>),
    Sites {
        sites: BTreeSet<String>,
    },
    All {
        peers: Arc<BTreeMap<EndpointId, u64>>,
    },
}

struct Tasks<'a> {
    plan: distributed::Distributed,
    parts: Vec<owc_store::PartFiles>,
    guard: Arc<owc_store::ReaderGuard>,
    work: BTreeMap<EndpointId, (EndpointAddr, Work)>,
    keys: Option<BTreeSet<&'a str>>,
    status: QueryStatus,
}

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Job {
    pub work: Work,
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
    Unreadable,
}

impl Failure {
    fn message(self) -> &'static str {
        match self {
            Self::CrawlKeys => "worker SQL crawl key limit exceeded",
            Self::InvalidCrawl => "invalid crawl ID in SQL snapshot",
            Self::Memory => "worker SQL memory limit exceeded",
            Self::Scratch => "worker SQL temporary storage limit exceeded",
            Self::Streams => "SQL input stream limit exceeded",
            Self::Unreadable => "could not read SQL snapshot metadata",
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

fn pattern(fragments: &[Fragment]) -> &'static str {
    match fragments {
        [] => "coverage",
        [one] => one.pattern(),
        _ => "multiple",
    }
}

struct Remote {
    conn: Connection,
    channel: Option<BoxCloneSyncChannel>,
    completed: bool,
    progress: Option<Progress>,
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
    pub(crate) async fn restart(
        mut self,
        peer: &Replication,
        sql: &str,
        readers: &Arc<Readers>,
        limits: QueryLimits,
        error: String,
    ) -> Result<Self, String> {
        let disconnected = self.remotes.iter().filter_map(|remote| {
            let reason = remote.conn.close_reason()?;
            (worker_error(reason) == "required SQL worker disconnected")
                .then(|| remote.conn.remote_id())
        });
        let before = self.report.unavailable.len();
        self.report.unavailable.extend(disconnected);
        if !matches!(self.status, QueryStatus::Holders { .. })
            || self.report.unavailable.len() == before
            || self.report.budget.traffic().exhausted
        {
            self.report.failed(&error);
            return Err(error);
        }
        drop(self.answer);
        drop(self.remotes);
        self.report.rows = 0;
        peer.attempt(sql, readers, limits, self.report).await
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
    pub(crate) fn mark_shared(dir: &std::path::Path) -> std::io::Result<()> {
        let marker = dir.join(SHARED);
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
        self.attempt(sql, readers, limits, self.sql.report("requester", limits))
            .await
    }

    async fn attempt(
        &self,
        sql: &str,
        readers: &Arc<Readers>,
        limits: QueryLimits,
        mut report: Report,
    ) -> Result<Running, String> {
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
        if self.keep.is_some() {
            loop {
                let result = self.ask_sites(sql, readers, limits, deadline, report).await;
                if let Err(error) = &result
                    && let Some(&id) = error.downcast_ref::<EndpointId>()
                    && report.unavailable.insert(id)
                {
                    continue;
                }
                return result;
            }
        }
        let own = self.endpoint.id();
        let contributions = self.neighbours.lock().unwrap().contributions();
        let mut roots = self.index_roots(&contributions);
        if roots.keys().all(|id| *id == own)
            && let Some(&contact) = contributions.keys().find(|id| **id != own)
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
        let status = QueryStatus::Shared(coverage.captures.context("missing SQL coverage")?);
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
            let version = mixed.then(|| crawls::version(&local)).transpose()?;
            let parts = self
                .open_assigned(local, Some(&coverage), &guard, deadline.into_std())
                .await?;
            if let (Some(keys), Some(version)) = (&keys, version) {
                let (parts, required) = self
                    .sql
                    .crawls
                    .required(version, parts, &guard, limits.memory)
                    .await
                    .map_err(|e| match e {
                        Failure::CrawlKeys => anyhow::anyhow!("SQL crawl key limit exceeded"),
                        _ => anyhow::anyhow!(e.message()),
                    })?;
                crawls::check(keys, &required)?;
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
        let work = work
            .into_iter()
            .map(|(id, assignments)| {
                (
                    id,
                    (coverage.servers[&id].clone(), Work::Published(assignments)),
                )
            })
            .collect();
        self.execute_tasks(
            Tasks {
                plan,
                parts,
                guard,
                work,
                keys,
                status,
            },
            limits,
            deadline,
            report,
        )
        .await
    }

    async fn execute_tasks(
        &self,
        tasks: Tasks<'_>,
        limits: QueryLimits,
        deadline: Instant,
        report: &mut Report,
    ) -> Result<(Answer, Vec<Remote>, QueryStatus)> {
        let Tasks {
            plan,
            parts,
            guard,
            work,
            keys,
            mut status,
        } = tasks;
        let own = self.endpoint.id();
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
        for (_, (address, work)) in work {
            let request = Session::SqlV2(Job {
                work,
                fragments: plan.fragments.clone(),
                check_crawls: keys.is_some(),
                message_bytes: buffer,
            });
            let bytes = serde_json::to_vec(&request)?.len();
            ensure!(bytes <= MAX_METADATA, "SQL request limit exceeded");
            report.budget.charge(bytes, true)?;
            jobs.push(self.connect_sql(
                address,
                request,
                report.budget.clone(),
                buffer,
                keys.as_ref(),
            ));
        }
        let remotes = try_join_all(jobs).await?;
        for remote in &remotes {
            if let Some(progress) = &remote.progress {
                progress.add_to(&mut status)?;
            }
        }
        let channels = remotes
            .iter()
            .filter_map(|remote| {
                let channel = remote.channel.clone()?;
                Some((target(remote.conn.remote_id()), channel))
            })
            .collect();
        let answer = plan
            .execute(channels, local, limits, deadline, guard)
            .await
            .map_err(anyhow::Error::msg)?;
        #[cfg(test)]
        self.sql.plans.lock().unwrap().push(answer.cost.display());
        Ok((answer, remotes, status))
    }

    async fn connect_sql(
        &self,
        addr: EndpointAddr,
        request: Session,
        budget: Arc<Budget>,
        buffer: usize,
        keys: Option<&BTreeSet<&str>>,
    ) -> Result<Remote> {
        let coverage_only = matches!(&request, Session::SqlV2(job) if job.fragments.is_empty());
        let id = addr.id;
        let sites = matches!(
            &request,
            Session::SqlV2(Job {
                work: Work::Sites { .. } | Work::All { .. },
                ..
            })
        );
        let unavailable = |e: anyhow::Error| if sites { e.context(id) } else { e };
        let (conn, reply) = self
            .begin(addr, &request)
            .await
            .context("SQL holder unavailable")
            .map_err(unavailable)?;
        let mut remote = Remote {
            conn,
            channel: None,
            completed: false,
            progress: None,
        };
        match crawls::ready(reply, &budget, keys).await {
            Ok(progress) => {
                ensure!(progress.is_some() == sites, "wrong SQL coverage reply");
                remote.progress = progress;
            }
            Err(error) => {
                if sites && (error.is::<std::io::Error>() || error.is::<crawls::Refusal>()) {
                    return Err(unavailable(error));
                }
                if error.is::<std::io::Error>()
                    && let Some(reason) = remote.conn.close_reason()
                {
                    anyhow::bail!(worker_error(reason));
                }
                return Err(error);
            }
        }
        if coverage_only {
            return Ok(remote);
        }
        let wire = Wire(
            remote
                .conn
                .open_bi()
                .await
                .map_err(|e| unavailable(e.into()))?,
            budget,
            remote.conn.clone(),
        );
        remote.channel = Some(grpc::channel(wire, buffer).await.map_err(unavailable)?);
        Ok(remote)
    }

    pub(super) fn worker_limits(&self) -> Result<QueryLimits> {
        let contribution = Limits::read(&self.dir)
            .map_err(anyhow::Error::msg)?
            .after_storing(self.used());
        ensure!(contribution.allows_capture(SQL, MIN_MEMORY));
        let mut limits = QueryLimits::of_this_machine().map_err(anyhow::Error::msg)?;
        limits.memory =
            limits.memory.min(contribution.memory_allowance() as usize) / stats::CAPACITY;
        limits.scratch = limits
            .scratch
            .min(contribution.space(&self.dir).unwrap_or(0))
            / stats::CAPACITY as u64;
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
                if !job.check_crawls
                    && job.fragments.is_empty()
                    && matches!(job.work, Work::Published(_))
                {
                    return Err(Reply::Refused);
                }
                let (parts, version, progress) = match job.work {
                    Work::Published(work) if self.keep.is_none() => {
                        let version = job
                            .check_crawls
                            .then(|| crawls::version(&work))
                            .transpose()
                            .map_err(|_| Reply::Refused)?;
                        let parts = self
                            .open_assigned(work, None, &guard, deadline.into_std())
                            .await
                            .map_err(|_| Reply::Stale)?;
                        (parts, version, None)
                    }
                    work @ (Work::Sites { .. } | Work::All { .. })
                        if !job.check_crawls && self.keep.is_some() =>
                    {
                        let (parts, progress) = self
                            .site_inputs(work, &guard, deadline)
                            .await
                            .map_err(|_| Reply::Stale)?;
                        (parts, None, Some(progress))
                    }
                    _ => return Err(Reply::Refused),
                };
                let (parts, required) = if let Some(version) = version {
                    let (parts, required) = self
                        .sql
                        .crawls
                        .required(version, parts, &guard, limits.memory)
                        .await
                        .map_err(Reply::SqlError)?;
                    (parts, Some(required))
                } else {
                    (parts, None)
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
                Ok::<_, Reply>((holder, required, progress))
            };
            let (holder, required, progress) = match prepare.await {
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
            if let Some(required) = required {
                crawls::send(&mut tx, &report.budget, &required).await?;
            }
            let reply = progress.map_or(Reply::Ready, Reply::Answering);
            report
                .budget
                .charge(serde_json::to_vec(&reply)?.len(), true)?;
            send(&mut tx, &reply).await?;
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
                    if self.keep.is_some() {
                        super::reports::LIMIT
                    } else {
                        CONTACTS + 1
                    },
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
