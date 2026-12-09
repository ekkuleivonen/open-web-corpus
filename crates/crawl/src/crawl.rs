use std::collections::{HashSet, VecDeque};
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use minicbor::bytes::ByteArray;
use owc_fetcher::{AddressCheck, Capture, Fetcher, Format, Lookup, site};
use owc_store::{CaptureRecord, Part, Store, header};
use url::Url;

use crate::file::{CrawlFile, State};
use crate::pattern::Pattern;
use owc_parse::{LIMITS, LinkKind, characters, dom, links, normal_form, refresh_address, resolve};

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

    fn carry_on(&mut self, store: &Store, part: &Part, crawl_id: &str) -> io::Result<()> {
        let start_address = normal_form(&self.start);
        let mut start_complete = None;
        if store.parts().contains(part) {
            store.each_record(part, |stored| {
                if stored.record.crawl == crawl_id {
                    self.kept += 1;
                    if stored.record.url == start_address.as_str() {
                        start_complete = Some(stored.record.error.is_none());
                    }
                    self.seen.insert(stored.record.url);
                }
                Ok(())
            })?;
            store.each_capture(part, |stored| {
                if stored.record.crawl == crawl_id {
                    let found = found_on(&stored.record, stored.document.as_deref())?;
                    self.queue_found(found, Some(stored.capture_id));
                }
                Ok(())
            })?;
        }
        match start_complete {
            Some(true) => {}
            Some(false) if self.request.pattern.has_wildcard() => self.queue_front_page(),
            Some(false) => {}
            None => self.queue_start(),
        }
        Ok(())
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

fn first_header<'a>(record: &'a CaptureRecord, name: &[u8]) -> Option<&'a [u8]> {
    record
        .response_headers
        .iter()
        .find(|(header, _)| header.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_slice())
}

fn in_document(record: &CaptureRecord, document: &[u8], page: &Url) -> Found {
    let mut found = Found {
        links: Vec::new(),
        jumps: Vec::new(),
    };
    let format = match record.format.as_deref() {
        Some(format) if format == Format::Html.as_str() => Format::Html,
        Some(format) if format == Format::Xml.as_str() => Format::Xml,
        _ => return found,
    };
    let content_type = first_header(record, b"content-type").map(String::from_utf8_lossy);
    let characters = characters(document, format, content_type.as_deref());
    let tree = match format {
        Format::Html => dom::html(&characters, &LIMITS),
        _ => dom::xml(&characters, &LIMITS),
    };
    let rows = tree.and_then(|tree| links(&tree, page, &LIMITS));
    for row in rows.into_iter().flatten() {
        match row.kind {
            LinkKind::Refresh => found.jumps.push(row.resolved),
            LinkKind::Other => found.links.push(row.resolved),
        }
    }
    found
}

fn found_on(record: &CaptureRecord, document: Option<&[u8]>) -> io::Result<Found> {
    let page = Url::parse(&record.url).map_err(io::Error::other)?;
    let mut found = match document {
        Some(document) => in_document(record, document, &page),
        None => Found {
            links: Vec::new(),
            jumps: Vec::new(),
        },
    };
    let redirect = record
        .redirect_url
        .as_deref()
        .and_then(|target| Url::parse(target).ok());
    let refresh = first_header(record, b"refresh").map(String::from_utf8_lossy);
    let refreshed = refresh
        .as_deref()
        .and_then(refresh_address)
        .and_then(|address| resolve(&page, address));
    found.jumps.extend(redirect.into_iter().chain(refreshed));
    Ok(found)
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
        left_out: false,
    };
    if carried_on {
        crawl.carry_on(store, &part, &file.id)?;
    } else {
        crawl.queue_start();
    }
    let ending = loop {
        if crawl.queue.is_empty() {
            break if crawl.left_out {
                Ending::Capped
            } else {
                Ending::Finished
            };
        }
        if crawl.kept >= request.limit {
            break Ending::Capped;
        }
        let item = crawl.queue.pop_front().expect("the queue is not empty");
        let capture = fetcher.fetch(&item.address).await;
        log(&capture);
        let record = record_of(&capture, &item, &file.id);
        let found = found_on(&record, capture.document.as_deref())?;
        let capture_id = if item.keep {
            let kept = store.record(&part, record, capture.document.as_deref())?;
            crawl.kept += 1;
            Some(kept.capture_id)
        } else {
            None
        };
        crawl.queue_found(found, capture_id);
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

#[cfg(test)]
mod tests {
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

    #[test]
    fn links_skip_the_other_scheme_but_a_redirect_to_it_is_followed_once() {
        let data = tempfile::tempdir().unwrap();
        let mut store = Store::open(data.path()).unwrap();
        let part = Part::whole_site("example.com");
        let mut page = CaptureRecord::new("http://example.com/a", 1, "c");
        page.format = Some(Format::Html.as_str().to_owned());
        let links =
            br#"<a href="https://example.com/a">a</a> <a href="https://example.com/b">b</a>"#;
        store.record(&part, page, Some(links)).unwrap();
        let mut upgrade = CaptureRecord::new("http://example.com/c", 2, "c");
        upgrade.redirect_url = Some("https://example.com/c".to_owned());
        store.record(&part, upgrade, None).unwrap();
        let mut moved = CaptureRecord::new("http://example.com/d", 3, "c");
        moved.format = Some(Format::Html.as_str().to_owned());
        let refresh = br#"<meta http-equiv="refresh" content="0; url=https://example.com/d">"#;
        store.record(&part, moved, Some(refresh)).unwrap();
        let request = CrawlRequest {
            pattern: Pattern::parse("example.com/*").unwrap(),
            from: None,
            limit: 10,
        };
        let mut crawl = crawl_of(&request, "http://example.com/a");
        crawl.carry_on(&store, &part, "c").unwrap();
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

    #[test]
    fn a_page_over_a_limit_gives_no_links_but_its_redirect_and_refresh_are_followed() {
        let found = |levels: usize| {
            let mut record = CaptureRecord::new("https://example.com/", 1, "c");
            record.format = Some(Format::Html.as_str().to_owned());
            record.redirect_url = Some("https://example.com/moved".to_owned());
            record.response_headers = vec![header(b"Refresh", b"0; url=/refreshed")];
            let page = format!("{}<a href='/linked'>x</a>", "<div>".repeat(levels));
            let found = found_on(&record, Some(page.as_bytes())).unwrap();
            let strings = |urls: Vec<Url>| urls.iter().map(Url::to_string).collect::<Vec<_>>();
            (strings(found.links), strings(found.jumps))
        };
        let jumps = [
            "https://example.com/moved".to_owned(),
            "https://example.com/refreshed".to_owned(),
        ];
        assert_eq!(
            found(10),
            (
                vec!["https://example.com/linked".to_owned()],
                jumps.to_vec()
            )
        );
        assert_eq!(found(LIMITS.depth + 10), (Vec::new(), jumps.to_vec()));
    }
}
