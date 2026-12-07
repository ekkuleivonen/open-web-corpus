use std::collections::{HashSet, VecDeque};
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use minicbor::bytes::ByteArray;
use owc_fetcher::{AddressCheck, Capture, Fetcher, Format, Lookup, site};
use owc_store::{CaptureRecord, Part, Store, header};
use url::Url;

use crate::file::{CrawlFile, State};
use crate::links::{html_links, refresh_target, resolve};
use crate::normal::normal_form;
use crate::pattern::Pattern;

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

struct Crawl<'a> {
    request: &'a CrawlRequest,
    start: Url,
    seen: HashSet<String>,
    queue: VecDeque<Queued>,
    kept: u64,
}

fn nanoseconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos() as i64)
}

impl Crawl<'_> {
    fn queue_link(&mut self, linked: Url, follows: Option<[u8; 32]>) {
        let address = normal_form(&linked);
        if self.request.pattern.matches(&address) && self.seen.insert(address.to_string()) {
            self.queue.push_back(Queued {
                address,
                linked,
                follows,
                keep: true,
                role: Role::Link,
            });
        }
    }

    fn discover(
        &mut self,
        page: &Url,
        html: Option<&[u8]>,
        redirect: Option<Url>,
        refresh: Option<&str>,
        capture_id: Option<[u8; 32]>,
    ) {
        for link in html
            .map(|document| html_links(document, page))
            .unwrap_or_default()
        {
            self.queue_link(link, None);
        }
        let jumps = redirect.into_iter().chain(
            refresh
                .and_then(refresh_target)
                .and_then(|target| resolve(page, target)),
        );
        for target in jumps {
            self.queue_link(target, capture_id);
        }
    }

    fn queue_front_page(&mut self) {
        let mut front = self.start.clone();
        front.set_path("/");
        front.set_query(None);
        front.set_fragment(None);
        let address = normal_form(&front);
        if address == normal_form(&self.start) || self.seen.contains(address.as_str()) {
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
    record.error = capture.error.map(|error| error.as_str().to_owned());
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
    record
}

fn refresh_header(record: &CaptureRecord) -> Option<String> {
    record
        .response_headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(b"refresh"))
        .map(|(_, value)| String::from_utf8_lossy(value).into_owned())
}

pub async fn crawl<L: Lookup, C: AddressCheck>(
    fetcher: &Fetcher<L, C>,
    store: &mut Store,
    data: &Path,
    request: &CrawlRequest,
    mut log: impl FnMut(&Capture),
) -> io::Result<Report> {
    let start = request
        .from
        .clone()
        .unwrap_or_else(|| request.pattern.start());
    let site = site(&request.pattern.start())
        .ok_or_else(|| io::Error::other("the pattern has no host"))?;
    let part = Part::whole_site(&site);
    let wanted = CrawlFile {
        id: String::new(),
        pattern: request.pattern.to_string(),
        from: request.from.as_ref().map(Url::to_string),
        limit: request.limit,
        state: State::Running,
    };
    let unfinished = CrawlFile::all(data)?.into_iter().find(|file| {
        file.state == State::Running
            && file.pattern == wanted.pattern
            && file.from == wanted.from
            && file.limit == wanted.limit
    });
    let carried_on = unfinished.is_some();
    let mut file = match unfinished {
        Some(file) => file,
        None => {
            let started = nanoseconds(SystemTime::now());
            let file = CrawlFile {
                id: format!("{started:x}p{}", std::process::id()),
                ..wanted
            };
            file.write(data)?;
            file
        }
    };
    let mut crawl = Crawl {
        request,
        start,
        seen: HashSet::new(),
        queue: VecDeque::new(),
        kept: 0,
    };
    if carried_on {
        let stored: Vec<_> = if store.parts().contains(&part) {
            store
                .captures(&part)?
                .into_iter()
                .filter(|stored| stored.record.crawl == file.id)
                .collect()
        } else {
            Vec::new()
        };
        for stored in &stored {
            crawl.kept += 1;
            crawl.seen.insert(stored.record.url.clone());
        }
        for stored in &stored {
            let page = Url::parse(&stored.record.url).map_err(io::Error::other)?;
            let html = (stored.record.format.as_deref() == Some(Format::Html.as_str()))
                .then_some(stored.document.as_deref())
                .flatten();
            let redirect = stored
                .record
                .redirect_url
                .as_deref()
                .and_then(|target| Url::parse(target).ok());
            let refresh = refresh_header(&stored.record);
            crawl.discover(
                &page,
                html,
                redirect,
                refresh.as_deref(),
                Some(stored.capture_id),
            );
        }
        let start_address = normal_form(&crawl.start);
        let start_stored = stored
            .iter()
            .find(|stored| stored.record.url == start_address.as_str());
        match start_stored {
            Some(stored) if stored.record.error.is_none() => {}
            Some(_) if request.pattern.has_wildcard() => crawl.queue_front_page(),
            Some(_) => {}
            None => crawl.queue_start(),
        }
    } else {
        crawl.queue_start();
    }
    let ending = loop {
        if crawl.queue.is_empty() {
            break Ending::Finished;
        }
        if crawl.kept >= request.limit {
            break Ending::Capped;
        }
        let item = crawl.queue.pop_front().expect("the queue is not empty");
        let capture = fetcher.fetch(&item.address).await;
        log(&capture);
        let capture_id = if item.keep {
            let record = record_of(&capture, &item, &file.id);
            let kept = store.record(&part, record, capture.document.as_deref())?;
            crawl.kept += 1;
            Some(kept.capture_id)
        } else {
            None
        };
        let html = (capture.format == Some(Format::Html))
            .then_some(capture.document.as_deref())
            .flatten();
        let refresh = capture
            .response_headers
            .get("refresh")
            .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
        crawl.discover(
            &item.address,
            html,
            capture.redirect_url.clone(),
            refresh.as_deref(),
            capture_id,
        );
        if item.role == Role::Start && !capture.is_complete() && request.pattern.has_wildcard() {
            crawl.queue_front_page();
        }
    };
    store.seal(&part)?;
    file.state = match ending {
        Ending::Finished => State::Finished,
        Ending::Capped => State::Capped,
    };
    file.write(data)?;
    Ok(Report {
        crawl: file.id,
        captured: crawl.kept,
        ending,
        carried_on,
    })
}
