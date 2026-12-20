use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::work::{Archive, CaptureReport, Job, ResultPage};
use anyhow::{Context, Result, ensure};
use minicbor::bytes::ByteArray;
use owc_fetcher::{AddressCheck, Capture, Fetcher, Format, Lookup, site};
use owc_logs::{Line, Logs};
use owc_store::{
    CaptureRecord, Readable, Readers, SignedCapture, Store, first_header, header, readable,
};
use tokio::sync::{mpsc, oneshot, watch};
use url::Url;

use crate::archival::Archival;
use crate::pattern::Pattern;
use owc_parse::{LinkKind, ParseProgram, Rows, normal_form, refresh_address, resolve};

pub const CEILING: u64 = 1_000_000;

#[derive(Clone, Debug)]
pub struct CrawlRequest {
    pub name: Option<String>,
    pub pattern: Pattern,
    pub from: Option<Url>,
    pub limit: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Ending {
    Existing,
    Finished,
    Capped,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Report {
    pub captured: u64,
    pub ending: Ending,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub enum Update {
    Page(Box<CaptureReport>),
    Saved {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        existing: Option<Box<owc_store::SavedCrawl>>,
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
    found.jumps.extend(jumps(record, page));
    found
}

pub(crate) fn jumps(record: &CaptureRecord, page: &Url) -> impl Iterator<Item = Url> {
    let redirect = record
        .redirect_url
        .as_deref()
        .and_then(|target| Url::parse(target).ok());
    let refresh = first_header(record, b"refresh").map(String::from_utf8_lossy);
    let refreshed = refresh
        .as_deref()
        .and_then(refresh_address)
        .and_then(|address| resolve(page, address));
    redirect.into_iter().chain(refreshed)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CrawlOutcome {
    Finished(Report),
    Cancelled,
}

pub struct CrawlStore {
    network: Option<Arc<dyn Archival>>,
    inner: Mutex<Store>,
    program: ParseProgram,
    readers: Arc<Readers>,
}

impl CrawlStore {
    pub fn new(mut store: Store, program: ParseProgram, readers: Arc<Readers>) -> CrawlStore {
        store.track_publications(Arc::clone(&readers));
        CrawlStore {
            network: None,
            inner: Mutex::new(store),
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

impl CrawlStore {
    pub async fn borrow<L: Lookup, C: AddressCheck>(
        &self,
        fetcher: &Fetcher<L, C>,
        job: Job,
        clock: owc_fetcher::fetch::CaptureClock,
        logs: &Logs,
    ) -> Result<(ResultPage, SignedCapture, owc_fetcher::rate::Outcome)> {
        ensure!(normal_form(&job.linked) == job.address);
        let site = site(&job.address).context("no site")?;
        let (fetched, feedback) = fetcher.lent(&job.address, clock).await;
        let mut record = record_of(&fetched, &job);
        let parse_started = Instant::now();
        let Parsed::Rows(rows) = parse_page(
            &self.program,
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
            fetch_line(&job.crawl, &site, &fetched).millis("parse_ms", parse_started.elapsed());
        if rows.is_none() && page_readable(&record, fetched.document.as_deref()).is_some() {
            line = line.text("parse_error", "no links from document parser");
        }
        logs.write(line);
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
        };
        let mut page = ResultPage::filtered(capture, None, links.candidates())?;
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
    loop {
        tokio::select! {
            report=&mut result=>{
                while let Ok(page)=rx.try_recv(){log(&page);}
                return report.map(CrawlOutcome::Finished).map_err(io::Error::other);
            }
            Some(page)=rx.recv()=>log(&page),
            _=wait_cancelled(&mut cancel)=>return Ok(CrawlOutcome::Cancelled),
        }
    }
}

#[cfg(test)]
mod tests {
    use owc_parse::ParseLimits;

    use crate::parse_program::parse_program;

    use super::*;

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
                let page = Url::parse(&record.url).unwrap();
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
