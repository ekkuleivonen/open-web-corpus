use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::index::{Index, Phase};
use crate::queue::Queue;
use crate::work::{Archive, CaptureReport, Job, Pull, ResultPage, SILENCE};
use anyhow::{Context, Result, ensure};
use iroh_base::{EndpointAddr, EndpointId};
use minicbor::bytes::ByteArray;
use owc_fetcher::{AddressCheck, Capture, Fetcher, Format, Lookup, site};
use owc_logs::{Line, Logs};
use owc_store::{
    CaptureRecord, Part, PartSnapshot, Readable, ReaderGuard, Readers, SignedCapture, Store,
    first_header, header, hex, readable,
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant as Tick, sleep_until};
use url::Url;

use crate::archival::{Archival, ArchiveError, Indexing, WriteResult};
use crate::file::{CrawlFile, State};
use crate::pattern::Pattern;
use owc_parse::{LinkKind, ParseProgram, Rows, normal_form, refresh_address, resolve};

pub const CEILING: u64 = 1_000_000;

#[derive(Clone, Debug)]
pub struct CrawlRequest {
    pub pattern: Pattern,
    pub from: Option<Url>,
    pub limit: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Ending {
    Finished,
    Capped,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Report {
    pub crawl: String,
    pub captured: u64,
    pub ending: Ending,
    pub carried_on: bool,
}

struct Found {
    links: Vec<Url>,
    jumps: Vec<Url>,
}

fn nanoseconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos() as i64)
}

fn record_of(capture: &Capture, item: &Job) -> CaptureRecord {
    let mut record = CaptureRecord::new(
        item.address.as_str(),
        nanoseconds(capture.observed_at),
        &item.crawl,
    );
    record.requested_url = item.linked.to_string();
    record.http_status = capture.http_status;
    record.flag = capture.flag.map(|flag| flag.as_str().to_owned());
    record.request_headers = capture
        .request_headers
        .iter()
        .map(|(name, value)| header(name.as_str().as_bytes(), value.as_bytes()))
        .collect();
    record.response_headers = capture
        .response_headers
        .iter()
        .map(|(name, value)| header(name.as_str().as_bytes(), value.as_bytes()))
        .collect();
    record.redirect_url = capture.redirect_url.as_ref().map(Url::to_string);
    record.follows = item.follows.map(ByteArray::from);
    record.media_type = capture.media_type.clone();
    record.format = capture.format.map(|format| format.as_str().to_owned());
    record.byte_length = capture.byte_length;
    record.response_time = capture
        .http_status
        .map(|_| u64::try_from(capture.took.as_millis()).unwrap_or(u64::MAX));
    record
}

fn page_readable<'a>(record: &CaptureRecord, document: Option<&'a [u8]>) -> Option<Readable<'a>> {
    readable(record, document)
        .filter(|readable| matches!(readable.format, Format::Html | Format::Xml))
}

enum Parsed {
    Rows(Option<Rows>),
    Cancelled,
}

async fn parse_page(
    program: &ParseProgram,
    record: &CaptureRecord,
    document: Option<&[u8]>,
    page: &Url,
    cancel: &mut Option<watch::Receiver<Signal>>,
) -> Parsed {
    let Some(readable) = page_readable(record, document) else {
        return Parsed::Rows(None);
    };
    let (sender, parsed) = oneshot::channel();
    let _running = program.start(
        readable.document,
        readable.format,
        readable.content_type.as_deref(),
        page,
        move |rows| {
            let _ = sender.send(rows);
        },
    );
    tokio::select! {
        biased;
        _ = wait_cancelled(cancel) => Parsed::Cancelled,
        parsed = parsed => Parsed::Rows(parsed.ok().and_then(Result::ok).and_then(Result::ok)),
    }
}

fn page_of(record: &CaptureRecord) -> io::Result<Url> {
    Url::parse(&record.url).map_err(io::Error::other)
}

fn found(record: &CaptureRecord, page: &Url, rows: Option<Rows>) -> Found {
    let mut found = Found {
        links: Vec::new(),
        jumps: Vec::new(),
    };
    for row in rows.into_iter().flat_map(|rows| rows.links) {
        match row.kind {
            LinkKind::Refresh => found.jumps.push(row.resolved),
            LinkKind::Other => found.links.push(row.resolved),
        }
    }
    let redirect = record
        .redirect_url
        .as_deref()
        .and_then(|target| Url::parse(target).ok());
    let refresh = first_header(record, b"refresh").map(String::from_utf8_lossy);
    let refreshed = refresh
        .as_deref()
        .and_then(refresh_address)
        .and_then(|address| resolve(page, address));
    found.jumps.extend(redirect.into_iter().chain(refreshed));
    found
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CrawlOutcome {
    Finished(Report),
    Cancelled,
}

struct SharedState {
    store: Store,
    active: HashSet<String>,
    last_id: u64,
}

pub struct CrawlStore {
    network: Option<Arc<dyn Archival>>,
    inner: Mutex<SharedState>,
    program: ParseProgram,
    readers: Arc<Readers>,
}

impl CrawlStore {
    pub fn new(mut store: Store, program: ParseProgram, readers: Arc<Readers>) -> CrawlStore {
        store.track_publications(Arc::clone(&readers));
        CrawlStore {
            network: None,
            inner: Mutex::new(SharedState {
                store,
                active: HashSet::new(),
                last_id: 0,
            }),
            program,
            readers,
        }
    }

    pub fn with_network(mut self, network: Arc<dyn Archival>) -> Self {
        self.network = Some(network);
        self
    }

    pub fn readers(&self) -> &Arc<Readers> {
        &self.readers
    }

    pub fn with_store<R>(&self, action: impl FnOnce(&mut Store) -> R) -> R {
        action(&mut self.lock().store)
    }

    fn lock(&self) -> MutexGuard<'_, SharedState> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn seal_due(&self) -> io::Result<()> {
        self.lock().store.seal_due()
    }

    pub fn is_broken(&self) -> bool {
        self.lock().store.is_broken()
    }
}

trait StoreLock {
    fn network(&self) -> Option<Arc<dyn Archival>> {
        None
    }
    fn with_state<R>(
        &mut self,
        action: impl FnOnce(&mut Store, &mut HashSet<String>, &mut u64) -> R,
    ) -> R;
    fn mark_active(&mut self, id: String);
    fn enter_reader(&self) -> Option<Arc<ReaderGuard>>;
}

struct ExclusiveLock<'a> {
    store: &'a mut Store,
    active: HashSet<String>,
    last_id: u64,
}

impl StoreLock for ExclusiveLock<'_> {
    fn with_state<R>(
        &mut self,
        action: impl FnOnce(&mut Store, &mut HashSet<String>, &mut u64) -> R,
    ) -> R {
        action(self.store, &mut self.active, &mut self.last_id)
    }

    fn mark_active(&mut self, id: String) {
        self.active.insert(id);
    }

    fn enter_reader(&self) -> Option<Arc<ReaderGuard>> {
        None
    }
}

struct SharedLock<'a> {
    store: &'a CrawlStore,
    active_id: Option<String>,
}

impl Drop for SharedLock<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.active_id.take() {
            self.store.lock().active.remove(&id);
        }
    }
}

impl StoreLock for SharedLock<'_> {
    fn network(&self) -> Option<Arc<dyn Archival>> {
        self.store.network.clone()
    }

    fn with_state<R>(
        &mut self,
        action: impl FnOnce(&mut Store, &mut HashSet<String>, &mut u64) -> R,
    ) -> R {
        let mut guard = self.store.lock();
        let SharedState {
            store,
            active,
            last_id,
        } = &mut *guard;
        action(store, active, last_id)
    }

    fn mark_active(&mut self, id: String) {
        self.active_id = Some(id);
    }

    fn enter_reader(&self) -> Option<Arc<ReaderGuard>> {
        Some(self.store.readers.enter())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Running,
    Shutdown,
    Cancel,
}

fn is_cancelled(cancel: &Option<watch::Receiver<Signal>>) -> bool {
    cancel
        .as_ref()
        .is_some_and(|receiver| *receiver.borrow() != Signal::Running)
}

async fn wait_cancelled(cancel: &mut Option<watch::Receiver<Signal>>) {
    match cancel {
        Some(receiver) => {
            let _ = receiver.wait_for(|s| *s != Signal::Running).await;
        }
        None => std::future::pending::<()>().await,
    }
}

struct Ended<'a> {
    logs: &'a Logs,
    crawl: String,
    started: Instant,
    ending: &'static str,
    captured: u64,
}

impl Drop for Ended<'_> {
    fn drop(&mut self) {
        self.logs.write(
            Line::new("crawl_ended")
                .text("crawl", &self.crawl)
                .text("ending", self.ending)
                .number("captured", self.captured)
                .took(self.started.elapsed()),
        );
    }
}

fn fetch_line(crawl: &str, site: &str, capture: &Capture) -> Line {
    let line = Line::new("fetch")
        .text("crawl", crawl)
        .text("site", site)
        .text("address", &capture.url);
    let line = match capture.http_status {
        Some(status) => line.number("status", u64::from(status)),
        None => line,
    };
    let line = match capture.flag {
        Some(flag) => line.text("problem", flag.as_str()),
        None => line,
    };
    line.millis("waited_ms", capture.waited).took(capture.took)
}

impl Found {
    fn candidates(self) -> impl Iterator<Item = (Url, bool)> {
        self.links
            .into_iter()
            .map(|url| (url, false))
            .chain(self.jumps.into_iter().map(|url| (url, true)))
    }
}

fn log_discovery(logs: &Logs, capture: &CaptureReport) {
    if capture.truncated {
        logs.write(
            Line::new("crawl_links_capped")
                .text("crawl", &capture.crawl)
                .text("address", &capture.address)
                .number("candidates", capture.count as u64)
                .text("problem", "not all candidate links could be returned"),
        );
    }
}

fn log_archive(logs: &Logs, fetcher: EndpointId, capture: &CaptureReport) {
    let Some(id) = capture.id else { return };
    let line = Line::new("archive")
        .text("fetcher", fetcher)
        .text("address", &capture.address)
        .text("crawl", &capture.crawl)
        .text("capture_id", hex(&id));
    logs.write(match &capture.archive {
        Archive::NotKept => return,
        Archive::Confirmed(peer) => line.text("peer", peer).text("outcome", "confirmed"),
        Archive::Unconfirmed(peer) => line
            .text("peer", peer.id)
            .text("outcome", "unconfirmed")
            .text("problem", "repeat this crawl to check the same capture"),
        Archive::Failed(reason) => line.text("outcome", "failed").text("problem", reason),
    });
}

fn check_archive(
    capture: &CaptureReport,
    queue: &mut Queue,
    helper: Option<EndpointId>,
) -> Result<()> {
    let Some(id) = capture.id else { return Ok(()) };
    let outcome = match &capture.archive {
        Archive::Failed(problem) => {
            if let Some(peer) = helper {
                queue.retry(peer)?;
            }
            format!("failed for {}: {problem}", hex(&id))
        }
        Archive::Unconfirmed(_) => format!(
            "unconfirmed for {}: repeat this crawl to check the same capture",
            hex(&id)
        ),
        _ => return Ok(()),
    };
    Err(ArchiveError {
        retire: helper.is_none() && matches!(capture.archive, Archive::Failed(_)),
        message: format!("archive {outcome} ({} confirmed)", queue.saved),
    }
    .into())
}

fn write_outcome(peer: EndpointAddr, result: WriteResult) -> Archive {
    match result {
        WriteResult::Busy => Archive::Failed("archive peer busy".into()),
        WriteResult::Confirmed => Archive::Confirmed(peer.id),
        WriteResult::Failed(reason) => Archive::Failed(reason.into()),
        WriteResult::Unconfirmed => Archive::Unconfirmed(peer),
    }
}

struct Worker<'a, L, C, S> {
    fetcher: &'a Fetcher<L, C>,
    store: &'a mut S,
    logs: &'a Logs,
    program: &'a ParseProgram,
    queue: Option<&'a Mutex<Queue>>,
    indexing: Option<&'a dyn Indexing>,
}

impl<L: Lookup, C: AddressCheck, S: StoreLock> Worker<'_, L, C, S> {
    async fn archive(
        &mut self,
        part: &Part,
        signed: &mut SignedCapture,
        page: &mut ResultPage,
    ) -> Result<Archive> {
        let own = self.store.with_state(|s, _, _| s.peer());
        page.capture.id = Some(signed.id());
        page.capture.archive = Archive::Unconfirmed(own.into());
        if let Some(queue) = self.queue {
            queue.lock().unwrap().stage(own, page)?;
        }
        let network = self.store.network();
        let local = match &network {
            Some(network) => network.local(part, signed).await,
            None => self
                .store
                .with_state(|store, _, _| store.archive(part, signed).map(|_| true)),
        };
        match local {
            Ok(true) => Ok(Archive::Confirmed(own)),
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists
                    && network.as_ref().is_some_and(|n| n.follows_pieces()) =>
            {
                page.capture.archive = Archive::Confirmed(own);
                log_archive(self.logs, own, &page.capture);
                if let Some(queue) = self.queue {
                    ensure!(queue.lock().unwrap().accept(own, page)?);
                }
                Err(ArchiveError {
                    retire: true,
                    message: error.to_string(),
                }
                .into())
            }
            Err(error) if self.store.with_state(|s, _, _| s.unconfirmed()) => {
                self.logs
                    .write(Line::new("archive_error").text("problem", error));
                Ok(Archive::Unconfirmed(own.into()))
            }
            Err(error) => {
                let Some(queue) = self.queue else {
                    return Ok(Archive::Failed(error.to_string()));
                };
                page.capture.archive = Archive::Failed(error.to_string());
                log_archive(self.logs, own, &page.capture);
                Err(ArchiveError {
                    retire: false,
                    message: format!(
                        "local archive failed for {}: {error} ({} confirmed)",
                        hex(&signed.id()),
                        queue.lock().unwrap().saved
                    ),
                }
                .into())
            }
            Ok(false) => {
                let network = network.unwrap();
                let bytes = SignedCapture::space_for(signed.encoded().len(), signed.body().len())?;
                let Some(destination) = network.destination(bytes).await else {
                    return Ok(Archive::Failed(
                        "no peer contributes enough archive space".into(),
                    ));
                };
                if let Some(queue) = self.queue {
                    page.capture.archive = Archive::Unconfirmed(destination.clone());
                    queue.lock().unwrap().stage(own, page)?;
                }
                Ok(write_outcome(
                    destination.clone(),
                    network.send(destination, signed).await,
                ))
            }
        }
    }

    async fn capture(&mut self, job: Job) -> Result<ResultPage> {
        let pattern = Pattern::parse(&job.pattern)?;
        let site =
            site(&pattern.start()).ok_or_else(|| anyhow::anyhow!("the pattern has no host"))?;
        let keep = pattern.matches(&job.address);
        ensure!(normal_form(&job.linked) == job.address);
        if self.queue.is_none() {
            ensure!(keep && crate::file::valid_id(&job.crawl) && job.crawl.len() <= 64);
        }
        let _collecting = if keep && let Some(network) = self.store.network() {
            network.collecting(&Part::of(&job.address)?.site)?
        } else {
            None
        };
        let (mut page, signed, _) = self.visit(job, &site, Some(&pattern), keep).await?;
        if let Some(mut signed) = signed {
            let outcome = self
                .archive(&Part::of(&page.capture.address)?, &mut signed, &mut page)
                .await;
            if let Some(indexing) = self.indexing {
                indexing.submit(signed, self.logs);
            }
            page.capture.archive = outcome?;
            log_archive(
                self.logs,
                self.store.with_state(|s, _, _| s.peer()),
                &page.capture,
            );
        }
        Ok(page)
    }

    async fn visit(
        &mut self,
        job: Job,
        site: &str,
        pattern: Option<&Pattern>,
        keep: bool,
    ) -> Result<(
        ResultPage,
        Option<SignedCapture>,
        owc_fetcher::rate::Outcome,
    )> {
        let (fetched, feedback) = if pattern.is_some() {
            self.fetcher.measured(&job.address).await
        } else {
            self.fetcher.lent(&job.address).await
        };
        let mut record = record_of(&fetched, &job);
        let parse_started = Instant::now();
        let Parsed::Rows(rows) = parse_page(
            self.program,
            &record,
            fetched.document.as_deref(),
            &job.address,
            &mut None,
        )
        .await
        else {
            unreachable!()
        };
        let mut line =
            fetch_line(&job.crawl, site, &fetched).millis("parse_ms", parse_started.elapsed());
        if rows.is_none() && page_readable(&record, fetched.document.as_deref()).is_some() {
            line = line.text("parse_error", "no links from document parser");
        }
        self.logs.write(line);
        let links = found(&record, &job.address, rows);
        let capture = CaptureReport {
            crawl: job.crawl,
            attempt: job.attempt,
            address: job.address,
            observed_at_millis: record.observed_at.max(0) as u64 / 1_000_000,
            status: record.http_status,
            flag: record.flag.clone(),
            id: None,
            archive: Archive::NotKept,
            count: 0,
            truncated: false,
            permission: None,
        };
        let page = ResultPage::filtered(capture, pattern, links.candidates())?;
        let signed =
            if keep {
                record.fetch_country = self.store.network().and_then(|network| network.country());
                Some(self.store.with_state(|s, _, _| {
                    s.prepare_bytes(record, fetched.body, fetched.document)
                })?)
            } else {
                None
            };
        Ok((page, signed, feedback))
    }
}

impl CrawlStore {
    pub fn indexing(&self) -> Option<Box<dyn Indexing>> {
        self.network.clone().map(|network| network.indexing())
    }

    pub async fn borrow<L: Lookup, C: AddressCheck>(
        &self,
        fetcher: &Fetcher<L, C>,
        job: Job,
        logs: &Logs,
    ) -> Result<(ResultPage, SignedCapture, owc_fetcher::rate::Outcome)> {
        ensure!(normal_form(&job.linked) == job.address);
        let site = site(&job.address).context("no site")?;
        let mut lock = SharedLock {
            store: self,
            active_id: None,
        };
        let (mut page, signed, feedback) = Worker {
            fetcher,
            store: &mut lock,
            program: &self.program,
            queue: None,
            logs,
            indexing: None,
        }
        .visit(job, &site, None, true)
        .await?;
        let signed = signed.context("missing signed capture")?;
        page.capture.id = Some(signed.id());
        Ok((page, signed, feedback))
    }

    pub async fn help<L: Lookup, C: AddressCheck>(
        &self,
        fetcher: &Fetcher<L, C>,
        job: Job,
        logs: &Logs,
        indexing: &dyn Indexing,
    ) -> Result<ResultPage> {
        let mut lock = SharedLock {
            store: self,
            active_id: None,
        };
        Worker {
            fetcher,
            store: &mut lock,
            program: &self.program,
            queue: None,
            logs,
            indexing: Some(indexing),
        }
        .capture(job)
        .await
    }
}

async fn recover_checks(store: &mut impl StoreLock, queue: &mut Queue, logs: &Logs) -> Result<()> {
    let own = store.with_state(|s, _, _| s.peer());
    while let Some((fetcher, mut page)) = queue.checking()? {
        let (Some(id), Archive::Unconfirmed(peer)) = (page.capture.id, &page.capture.archive)
        else {
            anyhow::bail!("invalid pending capture");
        };
        let part = Part::of(&page.capture.address)?;
        let result = if fetcher != own || peer.id != own {
            let permission = page
                .capture
                .permission
                .map(|signature| (fetcher, signature));
            let result = match store.network() {
                Some(network) if fetcher == own || permission.is_some() => {
                    network
                        .check(peer.clone(), &part.site, permission, id)
                        .await
                }
                _ => WriteResult::Unconfirmed,
            };
            write_outcome(peer.clone(), result)
        } else {
            let network = store.network().is_some_and(|peer| !peer.follows_pieces());
            let present = store.with_state(|s, _, _| {
                if network {
                    s.has_received(&part.site, own, id)
                } else {
                    s.has_original(&part, id)
                }
            })?;
            if !present {
                queue.retry(own)?;
                continue;
            }
            Archive::Confirmed(own)
        };
        page.capture.archive = result;
        log_archive(logs, fetcher, &page.capture);
        check_archive(&page.capture, queue, (fetcher != own).then_some(fetcher))?;
        ensure!(queue.accept(fetcher, &page)?);
        log_discovery(logs, &page.capture);
    }
    Ok(())
}

async fn import_unfinished(
    snapshot: PartSnapshot,
    file: &CrawlFile,
    logs: &Logs,
    queue: &mut Queue,
    store: &mut impl StoreLock,
    program: &ParseProgram,
    cancel: &mut Option<watch::Receiver<Signal>>,
) -> Result<bool> {
    let own = store.with_state(|s, _, _| s.peer());
    let (tx, mut rx) = mpsc::channel(1);
    let id = file.id.clone();
    let reader = tokio::task::spawn_blocking(move || {
        snapshot.each_capture(|stored| {
            if stored.record.crawl == id {
                tx.blocking_send(stored)
                    .map_err(|_| io::Error::other("cancelled"))?;
            }
            Ok(())
        })
    });
    let pattern = Pattern::parse(&file.pattern)?;
    let mut checked = matches!(file.state, State::Running);
    loop {
        let stored = tokio::select! {
            _ = wait_cancelled(cancel) => return Ok(false),
            stored = rx.recv() => stored,
        };
        let Some(stored) = stored else { break };
        let record = stored.record;
        let address = page_of(&record)?;
        let mut archive = Archive::Confirmed(own);
        if let State::Unconfirmed { peer, id } = &file.state
            && stored.capture_id == *id
        {
            let site = site(&address).ok_or_else(|| anyhow::anyhow!("missing site"))?;
            let result = match store.network() {
                Some(network) => {
                    network
                        .check(peer.endpoint_addr().clone(), &site, None, *id)
                        .await
                }
                None => WriteResult::Unconfirmed,
            };
            archive = write_outcome(peer.endpoint_addr().clone(), result);
            checked = true;
        }
        let Parsed::Rows(rows) = parse_page(
            program,
            &record,
            stored.document.as_deref(),
            &address,
            cancel,
        )
        .await
        else {
            return Ok(false);
        };
        let links = found(&record, &address, rows);
        let capture = CaptureReport {
            crawl: file.id.clone(),
            attempt: 0,
            address,
            observed_at_millis: record.observed_at.max(0) as u64 / 1_000_000,
            status: record.http_status,
            flag: record.flag,
            id: Some(stored.capture_id),
            archive,
            count: 0,
            truncated: false,
            permission: None,
        };
        if !matches!(capture.archive, Archive::Confirmed(_)) {
            log_archive(logs, own, &capture);
        }
        check_archive(&capture, queue, None)?;
        let page = ResultPage::new(capture, &pattern, links.candidates())?;
        queue.import(own, &page)?;
        log_discovery(logs, &page.capture);
    }
    reader.await??;
    if !checked && let State::Unconfirmed { id, .. } = file.state {
        let message = format!(
            "archive failed for {}: interrupted before sending the capture",
            hex(&id)
        );
        logs.write(
            Line::new("archive")
                .text("crawl", &file.id)
                .text("capture_id", hex(&id))
                .text("outcome", "failed")
                .text("problem", &message),
        );
        return Err(ArchiveError {
            retire: true,
            message,
        }
        .into());
    }
    Ok(true)
}

#[derive(Default)]
struct Invitations {
    delays: HashMap<EndpointId, (Tick, Duration)>,
    interrupted: HashSet<EndpointId>,
}

impl Invitations {
    fn postpone(&mut self, peer: EndpointId, declined: bool) {
        let delay = match self.delays.get(&peer) {
            Some((_, delay)) if declined => (*delay * 2).min(SILENCE),
            _ => Duration::from_secs(1),
        };
        self.delays.insert(peer, (Tick::now() + delay, delay));
    }

    fn ready(&self, peer: &EndpointId, now: Tick, wake: &mut Option<Tick>) -> bool {
        if self.interrupted.contains(peer) {
            return false;
        }
        if let Some(&(at, _)) = self.delays.get(peer)
            && at > now
        {
            *wake = Some(wake.map_or(at, |current| current.min(at)));
            return false;
        }
        true
    }
}

#[allow(clippy::too_many_arguments)]
async fn drive<L: Lookup, C: AddressCheck, S: StoreLock>(
    worker: &mut Worker<'_, L, C, S>,
    queue: &Mutex<Queue>,
    own: EndpointId,
    site: &str,
    cancel: &mut Option<watch::Receiver<Signal>>,
    ended: &mut Ended<'_>,
    mut log: impl FnMut(&CaptureReport),
) -> Result<Option<Ending>> {
    let (pulls, mut incoming) = mpsc::channel::<Pull>(1);
    let mut helpers = worker.store.network().map(|n| n.fetchers(site, pulls));
    let mut sessions = JoinSet::new();
    let mut connected = HashSet::new();
    let mut invitations = Invitations::default();
    let mut waited = false;
    loop {
        if is_cancelled(cancel) {
            return Ok(None);
        }
        let fetcher = worker.fetcher;
        let (mine, cooling) = {
            let mut q = queue.lock().unwrap();
            q.expire(Tick::now(), ended.logs)?;
            if let Some(ending) = q.ending()? {
                return Ok(Some(ending));
            }
            let cooling =
                !waited && q.ready > 0 && q.saved > 0 && !fetcher.ready(site) && helpers.is_some();
            waited = false;
            let mine = if cooling { None } else { q.assign(own, false)? };
            (mine, cooling)
        };
        let busy = mine.is_some();
        let local = async {
            match mine {
                Some(job) => worker.capture(job).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(local);
        loop {
            if is_cancelled(cancel) {
                return Ok(None);
            }
            let deadline = {
                let q = queue.lock().unwrap();
                if !busy && ((q.ready > 0 && !cooling) || (q.ready == 0 && q.due.is_empty())) {
                    break;
                }
                let mut wake = q.due.values().min().copied();
                if let Some(helpers) = &mut helpers {
                    let starting = connected.iter().filter(|p| !q.due.contains_key(*p)).count();
                    let wanted = q.ready.saturating_sub(starting);
                    drop(q);
                    let now = Tick::now();
                    for (peer, run) in helpers.recruit(wanted, &mut |p| {
                        !connected.contains(p)
                            && !queue.lock().unwrap().due.contains_key(p)
                            && invitations.ready(p, now, &mut wake)
                    }) {
                        connected.insert(peer);
                        sessions.spawn(async move { (peer, run.await) });
                    }
                }
                wake
            };
            let expiry = async {
                match deadline {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            let (peer, page, pull) = tokio::select! {
                biased;
                _ = wait_cancelled(cancel) => return Ok(None),
                _ = fetcher.wait_ready(site), if cooling => {
                    waited = true;
                    break;
                }
                result = &mut local => (own,Some(result?),None),
                Some(mut pull) = incoming.recv() => (pull.peer,pull.page.take(),Some(pull)),
                _ = async {
                    match &mut helpers {
                        Some(helpers) => helpers.discovery().await,
                        None => std::future::pending().await,
                    }
                } => continue,
                _ = expiry => {
                    queue.lock().unwrap().expire(Tick::now(), ended.logs)?;
                    continue;
                }
                Some(joined) = sessions.join_next(), if !sessions.is_empty() => {
                    let (peer, result) = joined?;
                    connected.remove(&peer);
                    if let Err(error) = &result && queue.lock().unwrap().due.contains_key(&peer) {
                        invitations.interrupted.insert(peer);
                        ended.logs.write(Line::new("crawl_interrupted")
                            .text("crawl", &ended.crawl).text("fetcher", peer).text("problem", error));
                    } else {
                        invitations.postpone(peer, result.is_err());
                    }
                    continue;
                }
            };
            let mut q = queue.lock().unwrap();
            let accepting = Tick::now();
            if let Some(page) = page {
                if !q.accept(peer, &page).with_context(|| {
                    format!(
                        "incomplete crawl report from {peer} for {}",
                        page.capture.address
                    )
                })? {
                    continue;
                }
                ended.captured = q.saved;
                log_discovery(ended.logs, &page.capture);
                log(&page.capture);
                if peer != own {
                    log_archive(ended.logs, peer, &page.capture);
                }
                check_archive(&page.capture, &mut q, (peer != own).then_some(peer))?;
            }
            let Some(pull) = pull else { break };
            let ready = q.ready > usize::from(!busy && !cooling);
            drop(q);
            let processing = pull.decode.map(|elapsed| elapsed + accepting.elapsed());
            let capacity = helpers.as_ref().is_some_and(|h| h.can_assign(processing));
            let job = if capacity && pull.ready && !is_cancelled(cancel) && ready {
                queue.lock().unwrap().assign(peer, true)?
            } else {
                None
            };
            let _ = pull.reply.send(job);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn crawl_with<L: Lookup, C: AddressCheck, S: StoreLock>(
    fetcher: &Fetcher<L, C>,
    store: &mut S,
    data: &Path,
    request: &CrawlRequest,
    program: &ParseProgram,
    mut cancel: Option<watch::Receiver<Signal>>,
    logs: &Logs,
    log: impl FnMut(&CaptureReport),
) -> Result<CrawlOutcome> {
    if is_cancelled(&cancel) {
        return Ok(CrawlOutcome::Cancelled);
    }
    let site = site(&request.pattern.start())
        .ok_or_else(|| io::Error::other("the pattern has no host"))?;
    let archive_part = Part::whole_site(&site);
    let wanted = CrawlFile {
        id: String::new(),
        pattern: request.pattern.to_string(),
        from: request.from.as_ref().map(Url::to_string),
        limit: request.limit,
        state: State::Running,
    };
    let reader_guard = store.enter_reader();
    let (mut file, carried_on, snapshot, path, own, fleet) =
        store.with_state(|store, active, last_id| -> io::Result<_> {
            if store.is_broken() {
                return Err(io::Error::other(
                    "an earlier write failed: the store must be opened again",
                ));
            }
            let unfinished = CrawlFile::all(data)?.into_iter().find(|file| {
                matches!(file.state, State::Running | State::Unconfirmed { .. })
                    && !active.contains(&file.id)
                    && file.pattern == wanted.pattern
                    && file.from == wanted.from
                    && file.limit == wanted.limit
            });
            let carried_on = unfinished.is_some();
            let file = match unfinished {
                Some(file) => file,
                None => {
                    let now = nanoseconds(SystemTime::now()).max(0) as u64;
                    let started = now.max(last_id.saturating_add(1));
                    *last_id = started;
                    let file = CrawlFile {
                        id: format!("{started:x}p{}", std::process::id()),
                        ..wanted
                    };
                    file.write(data)?;
                    file
                }
            };
            let path = data.join("crawls").join(format!("{}.sqlite", file.id));
            let snapshot = if carried_on && !path.try_exists()? {
                if let Some(index) = Index::read(data).map_err(io::Error::other)?
                    && index.record(&file.id).map_err(io::Error::other)?.is_some()
                {
                    return Err(io::Error::other(format!("missing queue for {}", file.id)));
                }
                Some(store.crawl_snapshot(&archive_part, &file.id)?)
            } else {
                None
            };
            active.insert(file.id.clone());
            Ok((
                file,
                carried_on,
                snapshot,
                path,
                store.peer(),
                store.fleet_binding(),
            ))
        })?;
    store.mark_active(file.id.clone());
    let started = Line::new(if carried_on {
        "crawl_carried_on"
    } else {
        "crawl_started"
    })
    .text("crawl", &file.id)
    .text("pattern", &file.pattern)
    .number("limit", file.limit);
    logs.write(match &file.from {
        Some(from) => started.text("from", from),
        None => started,
    });
    let mut ended = Ended {
        logs,
        crawl: file.id.clone(),
        started: Instant::now(),
        ending: "stopped",
        captured: 0,
    };
    let run = async {
        if !carried_on || snapshot.is_some() {
            let dir = path.parent().unwrap();
            let building = tempfile::Builder::new()
                .prefix(&format!(".queue-{}-", file.id))
                .tempdir_in(dir)?;
            let importing = building.path().join("queue");
            let mut queue = Queue::open(&importing, &file.id, request, SystemTime::now())?;
            if let Some(snapshot) = snapshot
                && !import_unfinished(
                    snapshot,
                    &file,
                    logs,
                    &mut queue,
                    store,
                    program,
                    &mut cancel,
                )
                .await?
            {
                return Ok(None);
            }
            drop(queue);
            ensure!(
                !path.try_exists()?,
                "queue already exists for crawl {}",
                file.id
            );
            std::fs::rename(importing, &path)?;
            std::fs::File::open(dir)?.sync_all()?;
        }
        drop(reader_guard);
        let mut queue = Queue::open(&path, &file.id, request, SystemTime::now())?;
        file.state = State::Running;
        queue.track(data, &path, &file, own, fleet)?;
        store.with_state(|_, _, _| -> io::Result<()> {
            let marker = data.join("crawls").join(&file.id);
            if marker.try_exists()? {
                std::fs::remove_file(marker)?;
            }
            Ok(())
        })?;
        ended.captured = queue.saved;
        recover_checks(store, &mut queue, logs).await?;
        ended.captured = queue.saved;
        let queue = Mutex::new(queue);
        let indexing = store.network().map(|network| network.indexing());
        let mut worker = Worker {
            fetcher,
            store,
            logs,
            program,
            queue: Some(&queue),
            indexing: indexing.as_deref(),
        };
        let result = drive(
            &mut worker,
            &queue,
            own,
            &site,
            &mut cancel,
            &mut ended,
            log,
        )
        .await?;
        if result.is_some() {
            for part in queue.into_inner().unwrap().parts()? {
                store.with_state(|s, _, _| s.finish_index(&part))?;
            }
        }
        Ok(result)
    }
    .await;
    let (phase, reason) = match &run {
        Ok(Some(ending)) => (
            match ending {
                Ending::Finished => Phase::Finished,
                Ending::Capped => Phase::Capped,
            },
            None,
        ),
        Ok(None)
            if cancel
                .as_ref()
                .is_some_and(|rx| *rx.borrow() == Signal::Cancel) =>
        {
            (Phase::Cancelled, Some("cancelled by user".to_owned()))
        }
        Ok(None) => return Ok(CrawlOutcome::Cancelled),
        Err(error)
            if error
                .downcast_ref::<ArchiveError>()
                .is_some_and(|e| e.retire) =>
        {
            (Phase::Failed, Some(error.to_string()))
        }
        Err(_) => return Err(run.unwrap_err()),
    };
    let mut index = Index::open(data)?;
    index.start(&file, own, fleet)?;
    let evidence = if let Some(problem) = &reason {
        let checks = if path.try_exists()? {
            Queue::evidence(&path)?
        } else {
            Vec::new()
        };
        logs.write(
            Line::new("crawl_retired")
                .text("crawl", &file.id)
                .text("problem", problem)
                .number("archive_checks", checks.len() as u64),
        );
        (!checks.is_empty())
            .then(|| serde_json::to_vec(&checks))
            .transpose()?
    } else {
        None
    };
    store.with_state(|store, _, _| -> Result<()> {
        index.phase(&file.id, phase, reason.as_deref(), evidence.as_deref())?;
        store.clear_progress(&file.id)?;
        for old in [path, data.join("crawls").join(&file.id)] {
            if old.try_exists()? {
                std::fs::remove_file(old)?;
            }
        }
        Ok(())
    })?;
    let Some(ending) = run? else {
        ended.ending = "cancelled";
        return Ok(CrawlOutcome::Cancelled);
    };
    ended.ending = match ending {
        Ending::Finished => "finished",
        Ending::Capped => "capped",
    };
    Ok(CrawlOutcome::Finished(Report {
        crawl: file.id,
        captured: ended.captured,
        ending,
        carried_on,
    }))
}

fn crawl_error(error: anyhow::Error) -> io::Error {
    match error.downcast::<ArchiveError>() {
        Ok(error) => io::Error::other(error),
        Err(error) => io::Error::other(error),
    }
}

pub async fn crawl<L: Lookup, C: AddressCheck>(
    fetcher: &Fetcher<L, C>,
    store: &mut Store,
    data: &Path,
    request: &CrawlRequest,
    program: &ParseProgram,
    log: impl FnMut(&CaptureReport),
) -> io::Result<Report> {
    let mut lock = ExclusiveLock {
        store,
        active: HashSet::new(),
        last_id: 0,
    };
    match crawl_with(
        fetcher,
        &mut lock,
        data,
        request,
        program,
        None,
        &Logs::default(),
        log,
    )
    .await
    .map_err(crawl_error)?
    {
        CrawlOutcome::Finished(report) => Ok(report),
        CrawlOutcome::Cancelled => unreachable!(),
    }
}

pub async fn crawl_shared<L: Lookup, C: AddressCheck>(
    fetcher: &Fetcher<L, C>,
    store: &CrawlStore,
    data: &Path,
    request: &CrawlRequest,
    cancel: watch::Receiver<Signal>,
    logs: &Logs,
    log: impl FnMut(&CaptureReport),
) -> io::Result<CrawlOutcome> {
    if let Some(network) = store.network.as_ref().filter(|n| n.follows_pieces()) {
        let (tx, mut rx) = mpsc::channel(8);
        let mut log = log;
        let mut cancel = Some(cancel);
        let mut result = network.register(request, tx);
        loop {
            tokio::select! {
                report=&mut result=>{
                    while let Ok(page)=rx.try_recv(){log(&page);}
                    return report.map(CrawlOutcome::Finished).map_err(crawl_error);
                }
                Some(page)=rx.recv()=>log(&page),
                _=wait_cancelled(&mut cancel)=>return Ok(CrawlOutcome::Cancelled),
            }
        }
    }
    let mut lock = SharedLock {
        store,
        active_id: None,
    };
    crawl_with(
        fetcher,
        &mut lock,
        data,
        request,
        &store.program,
        Some(cancel),
        logs,
        log,
    )
    .await
    .map_err(crawl_error)
}

#[cfg(test)]
mod tests {
    use owc_parse::ParseLimits;

    use crate::parse_program::parse_program;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_declining_peer_gets_fewer_invitations_and_a_lost_report_stops_them() -> Result<()> {
        let data = crate::test_peer::folder()?;
        let peer = Store::open(data.path())?.peer();
        let mut invites = Invitations::default();
        for seconds in [1, 2, 4, 8, 16, 32, 64, 120, 120] {
            invites.postpone(peer, true);
            let mut wake = None;
            assert!(!invites.ready(&peer, Tick::now(), &mut wake));
            let wait = Duration::from_secs(seconds);
            assert_eq!(wake, Some(Tick::now() + wait));
            tokio::time::advance(wait).await;
            assert!(invites.ready(&peer, Tick::now(), &mut None));
        }
        invites.postpone(peer, false);
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(invites.ready(&peer, Tick::now(), &mut None));
        invites.interrupted.insert(peer);
        assert!(!invites.ready(&peer, Tick::now() + SILENCE, &mut None));
        Ok(())
    }

    #[tokio::test]
    async fn a_page_whose_parse_is_stopped_gives_no_links_but_its_redirect_and_refresh_are_followed()
     {
        let program = parse_program(ParseLimits {
            memory: 16 << 20,
            ..ParseLimits::default()
        });
        let found = |breaks: usize| {
            let program = program.clone();
            async move {
                let mut record = CaptureRecord::new("https://example.com/", 1, "c");
                record.format = Some(Format::Html.as_str().to_owned());
                record.redirect_url = Some("https://example.com/moved".to_owned());
                record.response_headers = vec![header(b"Refresh", b"0; url=/refreshed")];
                let document = format!("{}<a href='/linked'>x</a>", "<br>".repeat(breaks));
                let page = page_of(&record).unwrap();
                let Parsed::Rows(rows) = parse_page(
                    &program,
                    &record,
                    Some(document.as_bytes()),
                    &page,
                    &mut None,
                )
                .await
                else {
                    panic!("parse was not cancelled");
                };
                let found = found(&record, &page, rows);
                let strings = |urls: Vec<Url>| urls.iter().map(Url::to_string).collect::<Vec<_>>();
                (strings(found.links), strings(found.jumps))
            }
        };
        let jumps = [
            "https://example.com/moved".to_owned(),
            "https://example.com/refreshed".to_owned(),
        ];
        assert_eq!(
            found(10).await,
            (
                vec!["https://example.com/linked".to_owned()],
                jumps.to_vec()
            )
        );
        assert_eq!(found(300_000).await, (Vec::new(), jumps.to_vec()));
    }
}
