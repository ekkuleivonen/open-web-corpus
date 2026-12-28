use super::routes::CONTACTS;
use std::sync::Weak;
mod grpc;
mod sites;
pub(super) use sites::{Count, Counted, LISTED, Progress};
mod stats;
mod wire;

use anyhow::{Context, Result, ensure};
use futures::{StreamExt, future::try_join_all, stream::FuturesUnordered};
use iroh::{
    EndpointAddr, EndpointId,
    endpoint::{Connection, ConnectionError, SendStream},
};
use owc_control::QueryStatus;
use owc_sql::{
    Answer, QueryLimits, Value,
    distributed::{self, BoxCloneSyncChannel, Fragment, Unreadable},
};
use owc_store::Readers;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tokio::time::{Instant, timeout, timeout_at};
use url::Url;

use super::{
    Reply, RunningPeer, Session,
    protocol::{HANDSHAKE, MAX_METADATA, send},
};
use stats::Report;
pub(super) use stats::Service;
use wire::{Budget, Wire};

pub(super) const MIN_MEMORY: u64 = 32 << 20;

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Indexer {
    pub weight: owc_ranking::Weight,
    pub taking_part: bool,
    pub not_ready: bool,
}

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Indexers {
    pub copies: usize,
    pub peers: BTreeMap<EndpointId, Indexer>,
}

pub(super) type Displaced = BTreeMap<EndpointId, BTreeSet<String>>;

#[derive(Serialize, Deserialize, Clone)]
#[serde(untagged)]
pub(super) enum Work {
    Sites {
        sites: BTreeSet<String>,
    },
    All {
        indexers: Arc<Indexers>,
        #[serde(default)]
        retry_read: bool,
        #[serde(default)]
        displaced: Arc<Displaced>,
    },
}

struct Tasks {
    plan: distributed::Distributed,
    segments: Vec<owc_store::SegmentFiles>,
    guard: Arc<owc_store::ReaderGuard>,
    work: BTreeMap<EndpointId, (EndpointAddr, Work)>,
    status: QueryStatus,
}

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Job {
    pub work: Work,
    pub fragments: Vec<Fragment>,
    pub message_bytes: usize,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
pub(super) enum Failure {
    Memory,
    Scratch,
    Streams,
    Unfinished,
}

impl Failure {
    fn message(self) -> &'static str {
        match self {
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
    fn failed(&self, own: EndpointId) -> Vec<EndpointId> {
        let unreadable = self.answer.unreadable();
        let failed = self.remotes.iter().filter_map(|remote| {
            let id = remote.conn.remote_id();
            let reason = remote.conn.close_reason();
            let disconnected = reason
                .is_some_and(|reason| worker_error(reason) == "required SQL worker disconnected");
            let named = matches!(unreadable, Some(Unreadable::Indexer(indexer)) if *indexer == id.to_string());
            (disconnected || named).then_some(id)
        });
        let here = unreadable == Some(&Unreadable::Here);
        failed.chain(here.then_some(own)).collect()
    }

    pub(crate) async fn restart(
        mut self,
        peer: &RunningPeer,
        sql: &str,
        readers: &Arc<Readers>,
        limits: QueryLimits,
        error: String,
    ) -> Result<Self, String> {
        let retry = !self.report.retry_read && self.answer.unreadable().is_some();
        let before = self.report.unavailable.len();
        if retry {
            self.report.retry_read = true;
        } else {
            let failed = self.failed(peer.endpoint.id());
            self.report.unavailable.extend(failed);
        }
        if !matches!(self.status, QueryStatus::Holders { .. })
            || (!retry && self.report.unavailable.len() == before)
            || self.report.budget.traffic().exhausted
        {
            self.report.failed(&error);
            return Err(error);
        }
        drop(self.answer);
        drop(self.remotes);
        self.report.rows = 0;
        self.report.let_go_of_plans();
        peer.attempt(sql, readers, limits, self.report)
            .await
            .map_err(|again| format!("{again:#}; {error}"))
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

impl RunningPeer {
    pub(super) fn readers(&self) -> Option<std::sync::Arc<owc_store::Readers>> {
        self.writer
            .get()
            .and_then(Weak::upgrade)
            .map(|s| s.readers().clone())
    }

    pub(crate) async fn sql(
        &self,
        sql: &str,
        readers: &Arc<Readers>,
        limits: QueryLimits,
    ) -> Result<Running, String> {
        let report = self.sql.report("requester", limits);
        let run = self.attempt(sql, readers, limits, report).await;
        run.map_err(|error| format!("{error:#}"))
    }

    async fn attempt(
        &self,
        sql: &str,
        readers: &Arc<Readers>,
        limits: QueryLimits,
        mut report: Report,
    ) -> Result<Running> {
        let deadline = report.started + limits.time;
        match timeout_at(
            deadline,
            self.coordinate(sql, readers, limits, deadline, &mut report),
        )
        .await
        {
            Ok(Ok((answer, remotes, mut status))) => {
                if let QueryStatus::Holders {
                    captures,
                    unchecked_versions,
                    ..
                } = &mut status
                {
                    *unchecked_versions = report.unchecked_versions
                        || report.later > 0
                            && report.checked.as_ref().is_some_and(|(later, archived)| {
                                *later != report.later || archived.iter().ne([&captures.archived])
                            });
                }
                report.moving = status.moving_warning().is_some();
                report.costs.push(answer.cost.clone());
                Ok(Running {
                    status,
                    answer,
                    remotes,
                    report,
                })
            }
            Ok(Err(e)) => {
                let error = if report.budget.traffic().exhausted {
                    anyhow::anyhow!("coordinator SQL transfer limit exceeded")
                } else {
                    e
                };
                report.failed(&format!("{error:#}"));
                Err(error)
            }
            Err(_) => {
                let error = limits.time_exceeded();
                report.failed(&error);
                Err(anyhow::Error::msg(error))
            }
        }
    }

    async fn coordinate(
        &self,
        sql: &str,
        readers: &Arc<Readers>,
        limits: QueryLimits,
        deadline: Instant,
        report: &mut Report,
    ) -> Result<(Answer, Vec<Remote>, QueryStatus)> {
        let mut earlier: Option<anyhow::Error> = None;
        loop {
            let result = self.ask_sites(sql, readers, limits, deadline, report).await;
            let error = match result {
                Ok(answer) => return Ok(answer),
                Err(error) => error,
            };
            if let Some(&id) = error.downcast_ref::<EndpointId>()
                && report.assigned.is_none()
                && report.unavailable.insert(id)
            {
                earlier = Some(error);
                report.let_go_of_plans();
                continue;
            }
            return Err(match earlier {
                Some(earlier) => anyhow::anyhow!("{error:#}; {earlier:#}"),
                None => error,
            });
        }
    }
    async fn execute_tasks(
        &self,
        tasks: Tasks,
        limits: QueryLimits,
        deadline: Instant,
        report: &mut Report,
    ) -> Result<(Answer, Vec<Remote>, QueryStatus)> {
        let Tasks {
            plan,
            segments,
            guard,
            work,
            mut status,
        } = tasks;
        let own = self.endpoint.id();
        report.pattern = pattern(&plan.fragments);
        report.operations = plan.operations.clone();
        report.workers = work.len();
        let local = if segments.is_empty() || plan.fragments.is_empty() {
            None
        } else {
            let holder = plan
                .local(segments, limits, &guard)
                .await
                .map_err(anyhow::Error::msg)?;
            report.costs.extend(holder.costs);
            Some((target(own), holder.worker))
        };
        let buffer = (limits.memory / 4 / work.len().max(1) / plan.fragments.len().max(1))
            .min(distributed::MAX_MESSAGE);
        let mut jobs = Vec::new();
        for (_, (address, work)) in work {
            let request = Session::Sql(Job {
                work,
                fragments: plan.fragments.clone(),
                message_bytes: buffer,
            });
            let bytes = serde_json::to_vec(&request)?.len();
            ensure!(bytes <= MAX_METADATA, "SQL request limit exceeded");
            report.budget.charge(bytes, true)?;
            jobs.push(self.connect_sql(address, request, report.budget.clone(), buffer));
        }
        let remotes = try_join_all(jobs).await?;
        for remote in &remotes {
            if let Some(progress) = &remote.progress {
                progress.add_to(&mut status)?;
                report.later += progress.later;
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
    ) -> Result<Remote> {
        let coverage_only = matches!(&request, Session::Sql(job) if job.fragments.is_empty());
        let id = addr.id;
        let unavailable = |e: anyhow::Error| e.context(id);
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
        match ready(reply, &budget).await {
            Ok(progress) => {
                remote.progress = Some(progress);
            }
            Err(error) => {
                if error.is::<std::io::Error>() || error.is::<Refusal>() {
                    return Err(unavailable(error));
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

    pub(crate) fn query_limits(&self) -> Result<QueryLimits, String> {
        let mut limits = QueryLimits::of_this_machine()?;
        let allowance = self
            .settings
            .read()
            .map_err(|error| error.to_string())?
            .memory_allowance();
        limits.memory = usize::try_from(allowance).unwrap_or(usize::MAX);
        Ok(limits)
    }

    pub(super) fn worker_limits(&self) -> Result<QueryLimits> {
        let contribution = self.settings.write_limits()?;
        let contribution = contribution.after_storing(self.used());
        let mut limits = self.query_limits().map_err(anyhow::Error::msg)?;
        ensure!(limits.memory as u64 >= MIN_MEMORY);
        limits.memory /= stats::CAPACITY;
        limits.scratch = limits
            .scratch
            .min(contribution.space(&self.dir, 0).unwrap_or(0))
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
                let (segments, progress) = self
                    .site_inputs(
                        job.work,
                        job.fragments.iter().any(|fragment| fragment.searches),
                        &guard,
                    )
                    .await
                    .map_err(|_| Reply::Stale)?;
                let holder = if job.fragments.is_empty() {
                    None
                } else {
                    Some(
                        distributed::holder(
                            &job.fragments,
                            segments,
                            limits,
                            &guard,
                            job.message_bytes,
                            self.endpoint.id().to_string(),
                        )
                        .await
                        .map_err(preparation_error)?,
                    )
                };
                Ok::<_, Reply>((holder, progress))
            };
            let (holder, progress) = match prepare.await {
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
            let reply = Reply::Answering(progress);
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
                    super::reports::LIMIT,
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

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
#[derive(Debug)]
pub(super) struct Refusal(&'static str);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

async fn ready(rx: impl AsyncRead + Unpin, budget: &Budget) -> Result<Progress> {
    let max = 512;
    let mut input = BufReader::new(budget.reader(rx));
    let mut bytes = Vec::new();
    (&mut input)
        .take(max as u64 + 1)
        .read_until(b'\n', &mut bytes)
        .await?;
    ensure!(bytes.len() <= max, "SQL reply message limit exceeded");
    if bytes.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "incomplete SQL holder reply",
        )
        .into());
    }
    let more = bytes.ends_with(b"\n");
    match serde_json::from_slice(&bytes)? {
        Reply::Answering(progress) if !more => Ok(progress),
        Reply::SqlError(failure) => anyhow::bail!(failure.message()),
        Reply::Stale => anyhow::bail!(Refusal("SQL snapshot is stale or missing")),
        Reply::Refused | Reply::Busy => anyhow::bail!(Refusal(
            "worker refused SQL: check permission, capacity and supported operations"
        )),
        _ => {
            anyhow::bail!("worker refused SQL: check permission, capacity and supported operations")
        }
    }
}
