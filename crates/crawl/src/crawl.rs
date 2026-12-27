use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::frontier::Tally;
use crate::work::{Archive, CaptureReport, Job, MAX_URL, ResultPage};
use anyhow::{Context, Result, ensure};
use minicbor::bytes::ByteArray;
use owc_fetcher::{AddressCheck, Capture, Fetcher, Format, Lookup, RenderHint, site};
use owc_store::{
    CaptureRecord, Readable, Readers, SignedCapture, Store, first_header, header, readable,
};
use tokio::sync::{Semaphore, mpsc, watch};
use url::Url;

use crate::archival::Archival;
use crate::pattern::Pattern;
use owc_parse::{
    LinkKind, LinkRow, ParseLimits, normal_form, parse_links, refresh_address, resolve,
};

pub const CEILING: u64 = 1_000_000;

#[derive(Clone, Debug)]
pub struct CrawlRequest {
    pub pattern: Pattern,
    pub from: Option<Url>,
    pub limit: u64,
}

impl CrawlRequest {
    pub fn starting_address(&self) -> Url {
        self.from.clone().unwrap_or_else(|| self.pattern.start())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Ending {
    Finished,
    Capped,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Report {
    pub ended: Option<i64>,
    pub places: u64,
    pub captured: u64,
    pub redirects: u64,
    pub flagged: u64,
    pub moved: Option<Url>,
    pub lost: bool,
    pub ending: Ending,
}

impl Report {
    pub fn pages(&self) -> u64 {
        self.captured
            .saturating_sub(self.redirects)
            .saturating_sub(self.flagged)
    }
}

impl From<Tally> for Report {
    fn from(tally: Tally) -> Self {
        Self {
            ended: None,
            places: tally.matched,
            captured: tally.captured,
            redirects: tally.redirects,
            flagged: tally.flagged,
            moved: tally.moved,
            lost: tally.lost,
            ending: if tally.capped {
                Ending::Capped
            } else {
                Ending::Finished
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Waiting {
    Dispatcher,
    Fetcher,
    DamagedFile,
    Memory { needed: u64, available: u64 },
}

impl std::fmt::Display for Waiting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Dispatcher => f.write_str("waiting for a dispatcher"),
            Self::Fetcher => f.write_str("waiting for a fetcher"),
            Self::DamagedFile => f.write_str(
                "waiting for an archiver because a file is damaged (run owc status on the archiver)",
            ),
            Self::Memory { needed, available } => write!(
                f,
                "waiting for memory ({} MiB needed, {} MiB available to fetch)",
                needed >> 20,
                available >> 20
            ),
        }
    }
}

impl std::error::Error for Waiting {}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub enum Update {
    Waiting(Waiting),
    CatchUp,
    Page(Box<CaptureReport>),
    Saved {
        name: String,
        copies: usize,
        holders: usize,
        local: bool,
    },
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
    let mut record =
        CaptureRecord::new(item.address.as_str(), nanoseconds(capture.observed_at), "")
            .in_segment(item.segment);
    record.requested_url = item.linked.to_string();
    record.fetch_method = capture.fetch_method.clone();
    record.fetch_browser = capture.fetch_browser.clone();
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
    Links(Option<Vec<LinkRow>>),
    Failed(&'static str),
    Cancelled,
}

struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn parse_slots() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(
        std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1)
            .clamp(1, 4),
    ))
}

async fn parse_page(
    limits: ParseLimits,
    slots: &Arc<Semaphore>,
    record: &CaptureRecord,
    document: Option<&[u8]>,
    page: &Url,
    cancel: &mut Option<watch::Receiver<Signal>>,
) -> Parsed {
    let Some(readable) = page_readable(record, document) else {
        return Parsed::Links(None);
    };
    let permit = tokio::select! {
        biased;
        _ = wait_cancelled(cancel) => return Parsed::Cancelled,
        permit = Arc::clone(slots).acquire_owned() => match permit {
            Ok(permit) => permit,
            Err(_) => return Parsed::Failed("parse_crashed"),
        },
    };
    let document = readable.document.to_vec();
    let format = readable.format;
    let content_type = readable.content_type;
    let page = page.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let _stop_on_drop = StopOnDrop(Arc::clone(&stop));
    let stopping = Arc::clone(&stop);
    let mut handle = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        parse_links(
            &document,
            format,
            content_type.as_deref(),
            &page,
            limits,
            Some(&stopping),
        )
    });
    tokio::select! {
        biased;
        _ = wait_cancelled(cancel) => {
            stop.store(true, Ordering::Relaxed);
            Parsed::Cancelled
        }
        parsed = &mut handle => match parsed {
            Ok(Some(Ok(links))) => Parsed::Links(Some(links)),
            Ok(Some(Err(error))) => Parsed::Failed(error.as_str()),
            Ok(None) => Parsed::Cancelled,
            Err(_) => Parsed::Failed("parse_crashed"),
        },
    }
}

fn found(record: &CaptureRecord, page: &Url, rows: Option<Vec<LinkRow>>) -> Found {
    let mut found = Found {
        links: Vec::new(),
        jumps: Vec::new(),
    };
    for row in rows.into_iter().flatten() {
        match row.kind {
            LinkKind::Refresh => found.jumps.push(row.resolved),
            LinkKind::Other => found.links.push(row.resolved),
        }
    }
    let refresh = first_header(record, b"refresh").map(String::from_utf8_lossy);
    found.jumps.extend(
        refresh
            .as_deref()
            .and_then(refresh_address)
            .and_then(|address| resolve(page, address)),
    );
    found
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CrawlOutcome {
    Finished(Report),
    Cancelled,
}

pub struct CrawlStore {
    network: Option<Arc<dyn Archival>>,
    inner: Mutex<Store>,
    parse_limits: ParseLimits,
    parse_slots: Arc<Semaphore>,
    readers: Arc<Readers>,
}

impl CrawlStore {
    pub fn new(mut store: Store, readers: Arc<Readers>) -> CrawlStore {
        store.track_publications(Arc::clone(&readers));
        CrawlStore {
            network: None,
            inner: Mutex::new(store),
            parse_limits: ParseLimits::default(),
            parse_slots: parse_slots(),
            readers,
        }
    }

    pub fn with_parse_limits(mut self, parse_limits: ParseLimits) -> Self {
        self.parse_limits = parse_limits;
        self
    }

    pub fn with_network(mut self, network: Arc<dyn Archival>) -> Self {
        self.network = Some(network);
        self
    }

    pub fn readers(&self) -> &Arc<Readers> {
        &self.readers
    }

    pub fn with_store<R>(&self, action: impl FnOnce(&mut Store) -> R) -> R {
        self.readers
            .check_replacements(|id| self.lock().open_hash(id));
        action(&mut self.lock())
    }

    fn lock(&self) -> MutexGuard<'_, Store> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn seal_due(&self) -> io::Result<()> {
        self.lock().seal_due()
    }

    pub fn is_broken(&self) -> bool {
        self.lock().is_broken()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Running,
    Shutdown,
    Cancel,
}

async fn wait_cancelled(cancel: &mut Option<watch::Receiver<Signal>>) {
    match cancel {
        Some(receiver) => {
            let _ = receiver.wait_for(|s| *s != Signal::Running).await;
        }
        None => std::future::pending::<()>().await,
    }
}

fn log_fetch(
    crawl: &str,
    site: &str,
    capture: &Capture,
    parsed: Duration,
    parse_error: Option<&str>,
) {
    let largest = capture.transfer.as_ref().map(|transfer| {
        transfer
            .largest
            .iter()
            .map(|(url, bytes)| format!("{bytes} {url}"))
            .collect::<Vec<_>>()
            .join(", ")
    });
    macro_rules! fetched {
        ($level:expr) => {
            tracing::event!(
                $level,
                crawl = (!crawl.is_empty()).then_some(crawl),
                site,
                address = %capture.url,
                method = %capture.fetch_method,
                browser = capture.fetch_browser.as_deref(),
                status = capture.http_status,
                problem = capture.flag.map(|flag| flag.as_str()),
                loaded_bytes = capture.transfer.as_ref().map(|transfer| transfer.bytes),
                largest_downloads = largest.as_deref(),
                parse_error,
                waited_ms = millis(capture.waited),
                took_ms = millis(capture.took),
                parse_ms = millis(parsed),
                "fetch"
            )
        };
    }
    let failed = capture.http_status.is_some_and(|status| status >= 400)
        || capture.flag.is_some()
        || parse_error.is_some();
    if failed {
        fetched!(tracing::Level::WARN);
    } else {
        fetched!(tracing::Level::INFO);
    }
}

fn millis(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 1_000_000.0).round() / 1000.0
}

impl Found {
    fn candidates(self) -> impl Iterator<Item = (Url, bool)> {
        self.links
            .into_iter()
            .map(|url| (url, false))
            .chain(self.jumps.into_iter().map(|url| (url, true)))
    }
}

impl CrawlStore {
    pub async fn borrow<L: Lookup, C: AddressCheck>(
        &self,
        fetcher: &Fetcher<L, C>,
        job: Job,
        clock: owc_fetcher::fetch::CaptureClock,
    ) -> Result<(ResultPage, SignedCapture, owc_fetcher::rate::Outcome)> {
        ensure!(normal_form(&job.linked) == job.address);
        let site = site(&job.address).context("no site")?;
        let hint = job.render_hint.unwrap_or(RenderHint::MustRender);
        let (fetched, feedback, render) = fetcher.lent_with_hint(&job.address, clock, hint).await;
        let mut record = record_of(&fetched, &job);
        let parse_started = Instant::now();
        let (rows, parse_error) = match parse_page(
            self.parse_limits,
            &self.parse_slots,
            &record,
            fetched.document.as_deref(),
            &job.address,
            &mut None,
        )
        .await
        {
            Parsed::Links(rows) => (rows, None),
            Parsed::Failed(error) => (None, Some(error)),
            Parsed::Cancelled => unreachable!(),
        };
        log_fetch(
            &job.crawl,
            &site,
            &fetched,
            parse_started.elapsed(),
            parse_error,
        );
        let links = found(&record, &job.address, rows);
        let capture = CaptureReport {
            crawl: job.crawl,
            address: job.address,
            observed_at_millis: record.observed_at.max(0) as u64 / 1_000_000,
            status: record.http_status,
            flag: record.flags().into_iter().next(),
            id: None,
            archive: Archive::NotKept,
            redirect: record.redirect_url.clone().map(|url| {
                if url.len() <= MAX_URL {
                    url
                } else {
                    String::new()
                }
            }),
            count: 0,
            truncated: false,
            render,
        };
        let mut page = if capture.redirect.is_some() {
            ResultPage::filtered(capture, None, std::iter::empty())?
        } else {
            ResultPage::filtered(capture, None, links.candidates())?
        };
        record.fetch_country = self.network.as_ref().and_then(|network| network.country());
        let signed =
            self.with_store(|s| s.prepare_bytes(record, fetched.body, fetched.document))?;
        page.capture.id = Some(signed.id());
        Ok((page, signed, feedback))
    }
}

pub async fn crawl_shared(
    store: &CrawlStore,
    request: &CrawlRequest,
    cancel: watch::Receiver<Signal>,
    disconnected: impl Future<Output = ()>,
    log: impl FnMut(&Update),
) -> io::Result<CrawlOutcome> {
    let network = store
        .network
        .as_ref()
        .ok_or_else(|| io::Error::other("peer not running"))?;
    let (tx, mut rx) = mpsc::channel(8);
    let mut log = log;
    let mut cancel = Some(cancel);
    let mut result = network.register(request, tx);
    tokio::pin!(disconnected);
    loop {
        tokio::select! {
            report=&mut result=>{
                while let Ok(page)=rx.try_recv(){log(&page);}
                return report.map(CrawlOutcome::Finished).map_err(io::Error::other);
            }
            Some(page)=rx.recv()=>log(&page),
            _=&mut disconnected, if !rx.is_closed()=>rx.close(),
            _=wait_cancelled(&mut cancel)=>return Ok(CrawlOutcome::Cancelled),
        }
    }
}

#[cfg(test)]
mod tests {
    use owc_parse::ParseLimits;

    use super::*;

    #[tokio::test]
    async fn a_page_whose_parse_is_stopped_gives_no_links_but_its_refresh_is_followed() {
        let limits = ParseLimits {
            dom_nodes: 1_000,
            ..ParseLimits::default()
        };
        let found = |breaks: usize| async move {
            let mut record = CaptureRecord::new("https://example.com/", 1, "c");
            record.format = Some(Format::Html.as_str().to_owned());
            record.response_headers = vec![header(b"Refresh", b"0; url=/refreshed")];
            let document = format!("{}<a href='/linked'>x</a>", "<br>".repeat(breaks));
            let page = Url::parse(&record.url).unwrap();
            let slots = parse_slots();
            let result = parse_page(
                limits,
                &slots,
                &record,
                Some(document.as_bytes()),
                &page,
                &mut None,
            )
            .await;
            let rows = match result {
                Parsed::Links(rows) => rows,
                Parsed::Failed(error) => {
                    assert_eq!(error, "parse_limit_exceeded");
                    None
                }
                Parsed::Cancelled => panic!("parse was not cancelled"),
            };
            let found = found(&record, &page, rows);
            let strings = |urls: Vec<Url>| urls.iter().map(Url::to_string).collect::<Vec<_>>();
            (strings(found.links), strings(found.jumps))
        };
        let jumps = ["https://example.com/refreshed".to_owned()];
        assert_eq!(
            found(10).await,
            (
                vec!["https://example.com/linked".to_owned()],
                jumps.to_vec()
            )
        );
        assert_eq!(found(2_000).await, (Vec::new(), jumps.to_vec()));
    }
}
