use std::collections::{HashSet, VecDeque};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use iroh_base::EndpointId;
use minicbor::bytes::ByteArray;
use owc_diary::{Diary, Line};
use owc_fetcher::{AddressCheck, Capture, Fetcher, Format, Lookup, site};
use owc_store::{
    CaptureRecord, Part, PartSnapshot, Readable, ReaderGuard, Readers, SignedCapture, Store,
    first_header, header, hex, readable,
};
use tokio::sync::{mpsc, oneshot, watch};
use url::Url;

use crate::archival::{Archival, ArchiveError, WriteResult};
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Finished,
    Capped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub crawl: String,
    pub captured: u64,
    pub ending: Ending,
    pub carried_on: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Start,
    Fallback,
    Link,
}

struct Queued {
    address: Url,
    linked: Url,
    follows: Option<[u8; 32]>,
    keep: bool,
    role: Role,
}

struct Found {
    links: Vec<Url>,
    jumps: Vec<Url>,
}

struct Crawl<'a> {
    request: &'a CrawlRequest,
    start: Url,
    seen: HashSet<String>,
    queue: VecDeque<Queued>,
    kept: u64,
    left_out: bool,
}

fn other_scheme(address: &Url) -> Option<Url> {
    let mut other = address.clone();
    let scheme = if address.scheme() == "http" {
        "https"
    } else {
        "http"
    };
    other.set_scheme(scheme).ok()?;
    Some(other)
}

fn nanoseconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos() as i64)
}

impl Crawl<'_> {
    fn known(&self, address: &Url) -> bool {
        self.seen.contains(address.as_str())
            || other_scheme(address).is_some_and(|other| self.seen.contains(other.as_str()))
    }

    fn queue_link(&mut self, linked: Url) {
        let address = normal_form(&linked);
        if !self.known(&address) {
            self.queue(address, linked, None);
        }
    }

    fn queue_jump(&mut self, target: Url, follows: Option<[u8; 32]>) {
        let address = normal_form(&target);
        if !self.seen.contains(address.as_str()) {
            self.queue(address, target, follows);
        }
    }

    fn queue(&mut self, address: Url, linked: Url, follows: Option<[u8; 32]>) {
        if !self.request.pattern.matches(&address) {
            return;
        }
        if self.kept + (self.queue.len() as u64) >= self.request.limit {
            self.left_out = true;
            return;
        }
        self.seen.insert(address.to_string());
        self.queue.push_back(Queued {
            address,
            linked,
            follows,
            keep: true,
            role: Role::Link,
        });
    }

    fn queue_found(&mut self, found: Found, capture_id: Option<[u8; 32]>) {
        for link in found.links {
            self.queue_link(link);
        }
        for target in found.jumps {
            self.queue_jump(target, capture_id);
        }
    }

    async fn carry_on(
        &mut self,
        snapshot: Option<PartSnapshot>,
        crawl_id: &str,
        program: &ParseProgram,
        cancel: &mut Option<watch::Receiver<bool>>,
    ) -> io::Result<bool> {
        let start_address = normal_form(&self.start);
        let mut start_flagged = None;
        if let Some(snapshot) = snapshot {
            let records_snapshot = snapshot.clone();
            let records_crawl = crawl_id.to_owned();
            let records_start = start_address.to_string();
            let records_cancel = cancel.clone();
            let summary = tokio::task::spawn_blocking(move || {
                let mut kept = 0u64;
                let mut start_flagged = None;
                let mut seen = HashSet::new();
                let mut checked = 0u64;
                let mut stopped = false;
                let result = records_snapshot.each_record(|stored| {
                    if checked.is_multiple_of(64) && is_cancelled(&records_cancel) {
                        stopped = true;
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
                    }
                    checked += 1;
                    if stored.record.crawl == records_crawl {
                        kept += 1;
                        if stored.record.url == records_start {
                            start_flagged = Some(stored.record.flag.is_some());
                        }
                        seen.insert(stored.record.url);
                    }
                    Ok(())
                });
                match result {
                    Ok(_) => Ok(Some((kept, start_flagged, seen))),
                    Err(_) if stopped => Ok(None),
                    Err(error) => Err(error),
                }
            })
            .await
            .map_err(io::Error::other)??;
            let Some((kept, flagged, seen)) = summary else {
                return Ok(false);
            };
            self.kept += kept;
            start_flagged = flagged;
            self.seen.extend(seen);
            if kept > 0 {
                if is_cancelled(cancel) {
                    return Ok(false);
                }
                let (tx, mut rx) = mpsc::channel(8);
                let captures_crawl = crawl_id.to_owned();
                let captures_cancel = cancel.clone();
                let reader = tokio::task::spawn_blocking(move || {
                    let mut checked = 0u64;
                    let mut stopped = false;
                    let result = snapshot.each_capture(|stored| {
                        if checked.is_multiple_of(16) && is_cancelled(&captures_cancel) {
                            stopped = true;
                            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
                        }
                        checked += 1;
                        if stored.record.crawl == captures_crawl
                            && tx.blocking_send(Ok(stored)).is_err()
                        {
                            stopped = true;
                            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
                        }
                        Ok(())
                    });
                    if let Err(error) = result
                        && !stopped
                    {
                        let _ = tx.blocking_send(Err(error));
                    }
                });
                let mut outcome = Ok(true);
                loop {
                    let next = tokio::select! {
                        biased;
                        _ = wait_cancelled(cancel) => {
                            outcome = Ok(false);
                            break;
                        }
                        next = rx.recv() => next,
                    };
                    let Some(stored) = next else {
                        break;
                    };
                    let stored = match stored {
                        Ok(stored) => stored,
                        Err(error) => {
                            outcome = Err(error);
                            break;
                        }
                    };
                    let page = match page_of(&stored.record) {
                        Ok(page) => page,
                        Err(error) => {
                            outcome = Err(error);
                            break;
                        }
                    };
                    let rows = match parse_page(
                        program,
                        &stored.record,
                        stored.document.as_deref(),
                        &page,
                        cancel,
                    )
                    .await
                    {
                        Parsed::Rows(rows) => rows,
                        Parsed::Cancelled => {
                            outcome = Ok(false);
                            break;
                        }
                    };
                    self.queue_found(found(&stored.record, &page, rows), Some(stored.capture_id));
                }
                drop(rx);
                let reader_ended = reader.await;
                if !outcome? {
                    return Ok(false);
                }
                reader_ended.map_err(io::Error::other)?;
            }
        }
        match start_flagged {
            Some(false) => {}
            Some(true) if self.request.pattern.has_wildcard() => self.queue_front_page(),
            Some(true) => {}
            None => self.queue_start(),
        }
        Ok(true)
    }

    fn queue_front_page(&mut self) {
        let mut front = self.start.clone();
        front.set_path("/");
        front.set_query(None);
        front.set_fragment(None);
        let address = normal_form(&front);
        if address == normal_form(&self.start) || self.known(&address) {
            return;
        }
        let keep = self.request.pattern.matches(&address);
        if keep {
            self.seen.insert(address.to_string());
        }
        self.queue.push_front(Queued {
            address,
            linked: front,
            follows: None,
            keep,
            role: Role::Fallback,
        });
    }

    fn queue_start(&mut self) {
        let address = normal_form(&self.start);
        let keep = self.request.pattern.matches(&address);
        if keep {
            self.seen.insert(address.to_string());
        }
        self.queue.push_front(Queued {
            address,
            linked: self.start.clone(),
            follows: None,
            keep,
            role: Role::Start,
        });
    }
}

fn record_of(capture: &Capture, item: &Queued, crawl: &str) -> CaptureRecord {
    let mut record = CaptureRecord::new(
        item.address.as_str(),
        nanoseconds(capture.observed_at),
        crawl,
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
    cancel: &mut Option<watch::Receiver<bool>>,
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

fn is_cancelled(cancel: &Option<watch::Receiver<bool>>) -> bool {
    cancel.as_ref().is_some_and(|receiver| *receiver.borrow())
}

async fn wait_cancelled(cancel: &mut Option<watch::Receiver<bool>>) {
    match cancel {
        Some(receiver) => {
            let _ = receiver.wait_for(|cancelled| *cancelled).await;
        }
        None => std::future::pending::<()>().await,
    }
}

struct Ended<'a> {
    diary: &'a Diary,
    crawl: String,
    started: Instant,
    ending: &'static str,
    captured: u64,
}

impl Drop for Ended<'_> {
    fn drop(&mut self) {
        self.diary.write(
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

fn report_write(
    store: &mut impl StoreLock,
    data: &Path,
    file: &mut CrawlFile,
    diary: &Diary,
    id: [u8; 32],
    peer: Option<EndpointId>,
    result: WriteResult,
) -> io::Result<()> {
    let id = hex(&id);
    let mut line = Line::new("archive")
        .text("crawl", &file.id)
        .text("capture_id", &id);
    if let Some(peer) = peer {
        line = line.text("peer", peer);
    }
    let (outcome, problem, state) = match result {
        WriteResult::Confirmed => ("confirmed", None, State::Running),
        WriteResult::Failed(reason) => ("failed", Some(reason), State::Failed),
        WriteResult::Unconfirmed => (
            "unconfirmed",
            Some("repeat this crawl to check the same visit"),
            file.state.clone(),
        ),
    };
    if let Some(reason) = problem {
        line = line.text("problem", reason);
    }
    diary.write(line.text("outcome", outcome));
    if file.state != state {
        file.state = state;
        store.with_state(|_, _, _| file.write(data))?;
    }
    if matches!(result, WriteResult::Failed(_)) {
        store.with_state(|store, _, _| store.clear_progress(&file.id))?;
    }
    if let Some(reason) = problem {
        return Err(io::Error::other(ArchiveError(format!(
            "archive {outcome} for {id}: {reason}"
        ))));
    }
    Ok(())
}

async fn archive_capture(
    store: &mut impl StoreLock,
    data: &Path,
    file: &mut CrawlFile,
    diary: &Diary,
    part: &Part,
    signed: &mut SignedCapture,
) -> io::Result<()> {
    let network = store.network();
    let own = store.with_state(|store, _, _| store.peer());
    let id = signed.id();
    let local = match &network {
        Some(network) => network.local(part, signed).await,
        None => store.with_state(|store, _, _| store.archive(part, signed).map(|_| true)),
    };
    let (peer, result) = match local {
        Err(error) => {
            let outcome = store.with_state(|store, _, _| {
                if store.unconfirmed() {
                    "unconfirmed"
                } else {
                    "failed"
                }
            });
            diary.write(
                Line::new("archive")
                    .text("crawl", &file.id)
                    .text("capture_id", hex(&id))
                    .text("outcome", outcome)
                    .text("problem", &error),
            );
            return Err(io::Error::new(
                error.kind(),
                format!("local archive {outcome}: {error}"),
            ));
        }
        Ok(true) => (Some(own), WriteResult::Confirmed),
        Ok(false) => {
            let network = network.unwrap();
            let bytes = SignedCapture::space_for(signed.encoded().len(), signed.body().len())?;
            let destination = network.destination(bytes).await;
            let peer = destination.as_ref().map(|addr| addr.id);
            file.state = destination
                .clone()
                .map_or(State::Failed, |addr| State::Unconfirmed {
                    peer: addr.into(),
                    id,
                });
            let staged = store.with_state(|store, _, _| {
                file.write(data)?;
                if destination.is_some() {
                    store.stage(signed)
                } else {
                    Ok(false)
                }
            })?;
            let result = match destination {
                Some(_) if !staged => WriteResult::Failed("not enough space for crawl recovery"),
                Some(addr) => network.send(addr, signed).await,
                None => WriteResult::Failed("no peer offers enough archive space"),
            };
            (peer, result)
        }
    };
    report_write(store, data, file, diary, id, peer, result)
}

#[allow(clippy::too_many_arguments)]
async fn crawl_with<L: Lookup, C: AddressCheck, S: StoreLock>(
    fetcher: &Fetcher<L, C>,
    store: &mut S,
    data: &Path,
    request: &CrawlRequest,
    program: &ParseProgram,
    mut cancel: Option<watch::Receiver<bool>>,
    diary: &Diary,
    mut log: impl FnMut(&Capture),
) -> io::Result<CrawlOutcome> {
    if is_cancelled(&cancel) {
        return Ok(CrawlOutcome::Cancelled);
    }
    let start = request
        .from
        .clone()
        .unwrap_or_else(|| request.pattern.start());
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
    let mut crawl = Crawl {
        request,
        start,
        seen: HashSet::new(),
        queue: VecDeque::new(),
        kept: 0,
        left_out: false,
    };
    let reader_guard = store.enter_reader();
    let (mut file, carried_on, snapshot) =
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
            let snapshot = if carried_on {
                Some(store.crawl_snapshot(&archive_part, &file.id)?)
            } else {
                None
            };
            active.insert(file.id.clone());
            Ok((file, carried_on, snapshot))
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
    diary.write(match &file.from {
        Some(from) => started.text("from", from),
        None => started,
    });
    let mut ended = Ended {
        diary,
        crawl: file.id.clone(),
        started: Instant::now(),
        ending: "stopped",
        captured: 0,
    };
    if let State::Unconfirmed { peer, id } = &file.state {
        let id = *id;
        let peer = peer.endpoint_addr();
        let receiver = peer.id;
        let records = snapshot.clone();
        let crawl_id = file.id.clone();
        let original_site = tokio::task::spawn_blocking(move || {
            let mut original = None;
            if let Some(records) = records {
                records.each_record(|stored| {
                    if stored.capture_id == id && stored.record.crawl == crawl_id {
                        original = owc_fetcher::site(&page_of(&stored.record)?);
                    }
                    Ok(())
                })?;
            }
            Ok::<_, io::Error>(original)
        })
        .await
        .map_err(io::Error::other)??;
        let result = match (store.network(), original_site) {
            (Some(network), Some(original)) => network.check(peer.clone(), &original, id).await,
            (_, None) => WriteResult::Failed("interrupted before sending the visit"),
            _ => WriteResult::Unconfirmed,
        };
        report_write(store, data, &mut file, diary, id, Some(receiver), result)?;
    }
    if carried_on {
        let ready = crawl
            .carry_on(snapshot, &file.id, program, &mut cancel)
            .await;
        drop(reader_guard);
        ended.captured = crawl.kept;
        if !ready? {
            return Ok(CrawlOutcome::Cancelled);
        }
    } else {
        drop(reader_guard);
        crawl.queue_start();
    }
    let indexing = store.network().map(|network| network.indexing());
    let ending = loop {
        if is_cancelled(&cancel) {
            return Ok(CrawlOutcome::Cancelled);
        }
        if crawl.queue.is_empty() {
            break if crawl.left_out {
                Ending::Capped
            } else {
                Ending::Finished
            };
        }
        let item = crawl.queue.pop_front().expect("the queue is not empty");
        if item.keep && crawl.kept >= request.limit {
            break Ending::Capped;
        }
        let capture = tokio::select! {
            biased;
            _ = wait_cancelled(&mut cancel) => return Ok(CrawlOutcome::Cancelled),
            capture = fetcher.fetch(&item.address) => capture,
        };
        log(&capture);
        let line = fetch_line(&file.id, &site, &capture);
        let mut record = record_of(&capture, &item, &file.id);
        let page = page_of(&record)?;
        let capture_id = if item.keep {
            record.fetch_country = store.network().and_then(|network| network.country());
            let mut signed = store.with_state(|store, _, _| {
                store.prepare_bytes(
                    record.clone(),
                    capture.body.clone(),
                    capture.document.clone(),
                )
            })?;
            let id = signed.id();
            let result =
                archive_capture(store, data, &mut file, diary, &archive_part, &mut signed).await;
            if let Some(indexing) = &indexing {
                indexing.submit(signed, diary);
            }
            if let Err(error) = result {
                diary.write(line);
                return Err(error);
            }
            crawl.kept += 1;
            ended.captured = crawl.kept;
            Some(id)
        } else {
            None
        };
        let parse_started = Instant::now();
        let rows = match parse_page(
            program,
            &record,
            capture.document.as_deref(),
            &page,
            &mut cancel,
        )
        .await
        {
            Parsed::Rows(rows) => rows,
            Parsed::Cancelled => return Ok(CrawlOutcome::Cancelled),
        };
        diary.write(line.millis("parse_ms", parse_started.elapsed()));
        let found = found(&record, &page, rows);
        crawl.queue_found(found, capture_id);
        if item.role == Role::Start && capture.is_flagged() && request.pattern.has_wildcard() {
            crawl.queue_front_page();
        }
    };
    store.with_state(|store, _, _| -> io::Result<()> {
        store.finish_index(&archive_part)?;
        file.state = match ending {
            Ending::Finished => State::Finished,
            Ending::Capped => State::Capped,
        };
        file.write(data)?;
        store.clear_progress(&file.id)
    })?;
    ended.ending = match ending {
        Ending::Finished => "finished",
        Ending::Capped => "capped",
    };
    drop(ended);
    Ok(CrawlOutcome::Finished(Report {
        crawl: file.id,
        captured: crawl.kept,
        ending,
        carried_on,
    }))
}

pub async fn crawl<L: Lookup, C: AddressCheck>(
    fetcher: &Fetcher<L, C>,
    store: &mut Store,
    data: &Path,
    request: &CrawlRequest,
    program: &ParseProgram,
    log: impl FnMut(&Capture),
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
        &Diary::default(),
        log,
    )
    .await?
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
    cancel: watch::Receiver<bool>,
    diary: &Diary,
    log: impl FnMut(&Capture),
) -> io::Result<CrawlOutcome> {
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
        diary,
        log,
    )
    .await
}

#[cfg(test)]
mod tests {
    use owc_parse::ParseLimits;

    use crate::parse_program::parse_program;

    use super::*;

    fn crawl_of<'a>(request: &'a CrawlRequest, start: &str) -> Crawl<'a> {
        Crawl {
            request,
            start: Url::parse(start).unwrap(),
            seen: HashSet::new(),
            queue: VecDeque::new(),
            kept: 0,
            left_out: false,
        }
    }

    #[test]
    fn nothing_is_queued_beyond_the_limit() {
        let request = CrawlRequest {
            pattern: Pattern::parse("example.com/*").unwrap(),
            from: None,
            limit: 3,
        };
        let mut crawl = crawl_of(&request, "https://example.com/");
        crawl.kept = 1;
        for page in ["a", "b", "c", "d"] {
            crawl.queue_link(Url::parse(&format!("https://example.com/{page}")).unwrap());
        }
        assert_eq!(crawl.queue.len(), 2);
    }

    #[tokio::test]
    async fn links_skip_the_other_scheme_but_a_redirect_to_it_is_followed_once() {
        let data = tempfile::tempdir().unwrap();
        let mut store = Store::open(data.path()).unwrap();
        let part = Part::whole_site("example.com");
        let mut page = CaptureRecord::new("http://example.com/a", 1, "c");
        page.format = Some(Format::Html.as_str().to_owned());
        let links =
            br#"<a href="https://example.com/a">a</a> <a href="https://example.com/b">b</a>"#;
        page.http_status = Some(200);
        store
            .record_response(&part, page, Some(links), Some(links))
            .unwrap();
        let mut upgrade = CaptureRecord::new("http://example.com/c", 2, "c");
        upgrade.redirect_url = Some("https://example.com/c".to_owned());
        upgrade.http_status = Some(301);
        store.record_response(&part, upgrade, None, None).unwrap();
        let mut moved = CaptureRecord::new("http://example.com/d", 3, "c");
        moved.format = Some(Format::Html.as_str().to_owned());
        let refresh = br#"<meta http-equiv="refresh" content="0; url=https://example.com/d">"#;
        moved.http_status = Some(200);
        store
            .record_response(&part, moved, Some(refresh), Some(refresh))
            .unwrap();
        let request = CrawlRequest {
            pattern: Pattern::parse("example.com/*").unwrap(),
            from: None,
            limit: 10,
        };
        let mut crawl = crawl_of(&request, "http://example.com/a");
        let snapshot = store.part_snapshot(&part).unwrap();
        assert!(
            crawl
                .carry_on(
                    snapshot,
                    "c",
                    &parse_program(ParseLimits::default()),
                    &mut None,
                )
                .await
                .unwrap()
        );
        crawl.queue_link(Url::parse("http://example.com/b").unwrap());
        crawl.queue_jump(Url::parse("http://example.com/c").unwrap(), None);
        let queued: Vec<&str> = crawl
            .queue
            .iter()
            .map(|item| item.address.as_str())
            .collect();
        assert_eq!(
            queued,
            [
                "https://example.com/b",
                "https://example.com/c",
                "https://example.com/d"
            ]
        );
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
