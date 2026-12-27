use crate::{
    CEILING, CrawlRequest,
    work::{CaptureReport, ResultPage},
};
use anyhow::{Context, Result, ensure};
use owc_parse::normal_form;
use rusqlite::{Connection, OptionalExtension, params};
use std::sync::{Arc, Mutex};
use url::Url;

pub const MAX_REDIRECTS: u8 = 10;

pub struct Frontier {
    db: Mutex<Connection>,
    changed: tokio::sync::watch::Sender<()>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Tally {
    pub matched: u64,
    pub captured: u64,
    pub redirects: u64,
    pub flagged: u64,
    pub capped: bool,
    pub moved: Option<Url>,
    pub lost: bool,
}

pub struct Crawl {
    frontier: Arc<Frontier>,
    id: i64,
    left: u64,
    front: Option<Url>,
    stopped: bool,
    pub tally: Tally,
}

#[derive(Clone)]
pub struct Handoff {
    pub jump: bool,
    pub keep: bool,
    pub linked: Url,
    pub follows: Option<[u8; 32]>,
    pub redirects: u8,
    pub start: bool,
}

pub struct Accepted {
    pub kept: bool,
    pub links: Vec<Handoff>,
}

pub struct Address {
    pub url: Url,
    pub linked: Url,
    pub follows: Option<[u8; 32]>,
    pub keep: bool,
    pub previous: Option<ResultPage>,
}

struct Visited {
    keep: bool,
    redirects: u8,
    start: bool,
}

impl Frontier {
    pub fn open() -> Result<Arc<Self>> {
        let db = Connection::open("")?;
        db.execute_batch("PRAGMA cache_size=-2048;
            CREATE TABLE pages(address TEXT PRIMARY KEY, result BLOB);
            CREATE TABLE interests(want INTEGER, address TEXT, linked TEXT, follows BLOB, keep INTEGER, jump INTEGER, redirects INTEGER, start INTEGER, done INTEGER DEFAULT 0, UNIQUE(want,address));
            CREATE INDEX ready ON interests(want,done);
            CREATE INDEX wanted ON interests(address);")?;
        Ok(Arc::new(Self {
            db: Mutex::new(db),
            changed: tokio::sync::watch::Sender::new(()),
        }))
    }

    pub fn needs_capture(&self, url: &Url) -> Result<bool> {
        Ok(self
            .db
            .lock()
            .unwrap()
            .prepare("SELECT 1 FROM interests WHERE address=? AND keep AND done=0")?
            .exists([url.as_str()])?)
    }

    pub fn register(self: &Arc<Self>, request: &CrawlRequest) -> Result<Crawl> {
        ensure!(
            (1..=CEILING).contains(&request.limit),
            "invalid crawl limit"
        );
        let linked = request.starting_address();
        let keep = request.pattern.matches(&normal_form(&linked));
        let mut crawl = self.add_crawl(&Handoff {
            jump: false,
            keep,
            linked: linked.clone(),
            follows: None,
            redirects: 0,
            start: true,
        })?;
        crawl.left = request.limit - u64::from(keep);
        crawl.front = request.pattern.has_wildcard().then_some(linked);
        Ok(crawl)
    }

    pub fn register_link(
        self: &Arc<Self>,
        linked: Url,
        follows: Option<[u8; 32]>,
        keep: bool,
    ) -> Result<Crawl> {
        self.add_crawl(&Handoff {
            jump: false,
            keep,
            linked,
            follows,
            redirects: 0,
            start: false,
        })
    }

    fn add_crawl(self: &Arc<Self>, start: &Handoff) -> Result<Crawl> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let id = tx.query_row("SELECT coalesce(max(want),0)+1 FROM interests", [], |row| {
            row.get(0)
        })?;
        add(&tx, id, start)?;
        tx.commit()?;
        Ok(Crawl {
            frontier: self.clone(),
            id,
            left: 0,
            front: None,
            stopped: false,
            tally: Tally::default(),
        })
    }
}

fn add(db: &Connection, id: i64, link: &Handoff) -> Result<bool> {
    db.execute(
        "INSERT OR IGNORE INTO pages(address) VALUES (?)",
        [normal_form(&link.linked).as_str()],
    )?;
    want(db, id, link, 0)
}

fn want(db: &Connection, id: i64, link: &Handoff, done: u8) -> Result<bool> {
    Ok(db.execute(
        "INSERT OR IGNORE INTO interests(want,address,linked,follows,keep,jump,redirects,start,done) VALUES (?,?,?,?,?,?,?,?,?)",
        params![
            id,
            normal_form(&link.linked).as_str(),
            link.linked.as_str(),
            link.follows,
            link.keep,
            link.jump,
            link.redirects,
            link.start,
            done
        ],
    )? == 1)
}

impl Crawl {
    pub fn changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.frontier.changed.subscribe()
    }

    pub fn waiting(&self) -> Result<bool> {
        Ok(self.frontier.db.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM interests WHERE want=? AND done=0)",
            [self.id],
            |row| row.get(0),
        )?)
    }

    pub fn next_address(&self) -> Result<Option<Address>> {
        let db = self.frontier.db.lock().unwrap();
        let row = db
            .query_row(
                "SELECT address,linked,follows,result,keep FROM interests JOIN pages USING(address)
            WHERE want=? AND done=0 AND NOT EXISTS (
                SELECT 1 FROM interests busy WHERE busy.address=pages.address AND busy.done IS NULL
            ) ORDER BY interests.rowid LIMIT 1",
                [self.id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get(2)?,
                        row.get::<_, Option<Vec<u8>>>(3)?,
                        row.get::<_, bool>(4)?,
                    ))
                },
            )
            .optional()?;
        row.map(|(url, linked, follows, result, keep)| {
            db.execute(
                "UPDATE interests SET done=NULL WHERE want=? AND address=?",
                params![self.id, url],
            )?;
            Ok(Address {
                url: url.parse()?,
                linked: linked.parse()?,
                follows,
                keep,
                previous: result
                    .as_deref()
                    .map(ResultPage::decode)
                    .transpose()?
                    .filter(|page| !keep || page.capture.id.is_some()),
            })
        })
        .transpose()
    }

    pub fn accept(&mut self, request: &CrawlRequest, page: &ResultPage) -> Result<Accepted> {
        let frontier = self.frontier.clone();
        let mut db = frontier.db.lock().unwrap();
        let tx = db.transaction()?;
        self.finish(&tx, page)?;
        let visited = self.visited(&tx, &page.capture.address)?;
        let front = self.front.take().filter(|_| page.capture.flag.is_some());
        let mut links = Vec::from_iter(self.follow(&tx, request, &page.capture, &visited)?);
        if page.capture.redirect.is_none() && !self.stopped {
            self.tally.capped |= page.capture.truncated;
            self.discover(&tx, request, page, &visited, front, &mut links)?;
        }
        tx.commit()?;
        frontier.changed.send_replace(());
        Ok(Accepted {
            kept: visited.keep,
            links,
        })
    }

    pub fn accept_handed(
        &mut self,
        request: &CrawlRequest,
        capture: &CaptureReport,
    ) -> Result<Accepted> {
        let frontier = self.frontier.clone();
        let mut db = frontier.db.lock().unwrap();
        let tx = db.transaction()?;
        let visited = self.visited(&tx, &capture.address)?;
        let links = Vec::from_iter(self.follow(&tx, request, capture, &visited)?);
        tx.commit()?;
        frontier.changed.send_replace(());
        Ok(Accepted {
            kept: visited.keep,
            links,
        })
    }

    pub fn stop(&mut self) -> Result<usize> {
        self.stopped = true;
        self.front = None;
        self.tally.capped = true;
        Ok(self
            .frontier
            .db
            .lock()
            .unwrap()
            .execute("DELETE FROM interests WHERE want=? AND done=0", [self.id])?)
    }

    pub fn release_in_flight(&self) -> Result<()> {
        self.frontier.db.lock().unwrap().execute(
            "UPDATE interests SET done=0 WHERE want=? AND done IS NULL",
            [self.id],
        )?;
        self.frontier.changed.send_replace(());
        Ok(())
    }

    pub fn share(&self, page: &ResultPage) -> Result<()> {
        self.finish(&self.frontier.db.lock().unwrap(), page)?;
        self.frontier.changed.send_replace(());
        Ok(())
    }

    fn finish(&self, db: &Connection, page: &ResultPage) -> Result<()> {
        let url = page.capture.address.as_str();
        ensure!(
            db.execute(
                "UPDATE interests SET done=1 WHERE want=? AND address=? AND done IS NULL",
                params![self.id, url]
            )? == 1
        );
        db.execute(
            "UPDATE pages SET result=? WHERE address=?",
            params![page.encode()?, url],
        )?;
        Ok(())
    }

    fn visited(&self, db: &Connection, address: &Url) -> Result<Visited> {
        db.query_row(
            "SELECT keep,redirects,start FROM interests WHERE want=? AND address=?",
            params![self.id, address.as_str()],
            |row| {
                Ok(Visited {
                    keep: row.get(0)?,
                    redirects: row.get(1)?,
                    start: row.get(2)?,
                })
            },
        )
        .context("address was not asked for")
    }

    fn follow(
        &mut self,
        tx: &Connection,
        request: &CrawlRequest,
        capture: &CaptureReport,
        visited: &Visited,
    ) -> Result<Option<Handoff>> {
        let next = match &capture.redirect {
            Some(target) => self.redirected(tx, request, capture, target, visited)?,
            None => {
                if visited.start && visited.redirects > 0 {
                    self.landed(request, capture, visited);
                }
                None
            }
        };
        if visited.keep {
            self.tally.captured += 1;
            self.tally.matched += u64::from(next.is_none());
            if capture.redirect.is_some() {
                self.tally.redirects += 1;
            } else if capture.flag.is_some() {
                self.tally.flagged += 1;
            }
        }
        let Some(link) = next else {
            return Ok(None);
        };
        if owc_fetcher::site(&link.linked) == owc_fetcher::site(&request.starting_address()) {
            ensure!(add(tx, self.id, &link)?);
            return Ok(None);
        }
        ensure!(want(tx, self.id, &link, 1)?);
        Ok(Some(link))
    }

    fn landed(&mut self, request: &CrawlRequest, capture: &CaptureReport, visited: &Visited) {
        let read_here = !visited.keep
            && owc_fetcher::site(&capture.address)
                == owc_fetcher::site(&request.starting_address());
        if capture.flag.is_some() {
            self.tally.lost = true;
        } else if request.pattern.has_wildcard()
            && !request.pattern.matches(&capture.address)
            && !read_here
        {
            self.tally.moved = Some(capture.address.clone());
        }
    }

    fn redirected(
        &mut self,
        tx: &Connection,
        request: &CrawlRequest,
        capture: &CaptureReport,
        target: &str,
        visited: &Visited,
    ) -> Result<Option<Handoff>> {
        if self.stopped {
            return Ok(None);
        }
        let target = Url::parse(target)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .filter(|url| owc_fetcher::site(url).is_some());
        let Some(linked) = target else {
            self.tally.lost |= visited.start;
            return Ok(None);
        };
        let address = normal_form(&linked);
        let matches = request.pattern.matches(&address);
        if !matches && !visited.start {
            return Ok(None);
        }
        if visited.redirects >= MAX_REDIRECTS || self.known(tx, &address)? {
            self.tally.lost |= visited.start;
            return Ok(None);
        }
        if matches && !visited.keep {
            if self.left == 0 {
                self.tally.capped = true;
                return Ok(None);
            }
            self.left -= 1;
        }
        Ok(Some(Handoff {
            jump: true,
            keep: visited.keep || matches,
            linked,
            follows: capture.id.filter(|_| visited.keep),
            redirects: visited.redirects + 1,
            start: visited.start,
        }))
    }

    fn known(&self, db: &Connection, address: &Url) -> Result<bool> {
        Ok(db
            .prepare("SELECT 1 FROM interests WHERE want=? AND address=?")?
            .exists(params![self.id, address.as_str()])?)
    }

    fn discover(
        &mut self,
        tx: &Connection,
        request: &CrawlRequest,
        page: &ResultPage,
        visited: &Visited,
        front: Option<Url>,
        handoffs: &mut Vec<Handoff>,
    ) -> Result<()> {
        let site = owc_fetcher::site(&request.starting_address());
        let mut known = tx.prepare("SELECT 1 FROM interests WHERE want=? AND address IN (?,?)")?;
        let mut consider = |linked: Url, jump: bool, front: bool| -> Result<()> {
            if !front && self.left == 0 && self.tally.capped {
                return Ok(());
            }
            let address = normal_form(&linked);
            let keep = request.pattern.matches(&address);
            if !keep && !front {
                return Ok(());
            }
            let mut other = address.clone();
            if !jump {
                let _ = other.set_scheme(if address.scheme() == "http" {
                    "https"
                } else {
                    "http"
                });
            }
            if known.exists(params![self.id, address.as_str(), other.as_str()])? {
                return Ok(());
            }
            if keep && self.left == 0 {
                self.tally.capped = true;
                return Ok(());
            }
            let link = Handoff {
                jump,
                keep,
                linked,
                follows: page.capture.id.filter(|_| jump && visited.keep),
                redirects: 0,
                start: false,
            };
            if owc_fetcher::site(&address) == site {
                ensure!(add(tx, self.id, &link)?);
            } else {
                ensure!(want(tx, self.id, &link, 1)?);
                handoffs.push(link);
            }
            self.left -= u64::from(keep);
            Ok(())
        };
        if let Some(mut front) = front {
            front.set_path("/");
            front.set_query(None);
            front.set_fragment(None);
            consider(front, false, true)?;
        }
        page.candidates(|linked, jump| consider(linked, jump, false))
    }
}

impl Crawl {
    pub fn pending(&self) -> Result<Vec<Handoff>> {
        let db = self.frontier.db.lock().unwrap();
        let mut select = db.prepare("SELECT linked,follows,keep,jump,redirects,start FROM interests WHERE want=? AND done IS NOT 1 ORDER BY interests.rowid")?;
        let mut rows = select.query([self.id])?;
        let mut pending = Vec::new();
        while let Some(row) = rows.next()? {
            pending.push(Handoff {
                linked: row.get::<_, String>(0)?.parse()?,
                follows: row.get(1)?,
                keep: row.get(2)?,
                jump: row.get(3)?,
                redirects: row.get(4)?,
                start: row.get(5)?,
            });
        }
        Ok(pending)
    }

    pub fn restore<'a>(
        &mut self,
        request: &CrawlRequest,
        visited: impl Iterator<Item = &'a String>,
        tally: Tally,
        pending: impl Iterator<Item = Handoff>,
    ) -> Result<Vec<Handoff>> {
        let mut db = self.frontier.db.lock().unwrap();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM interests WHERE want=?", [self.id])?;
        self.left = request
            .limit
            .checked_sub(tally.matched)
            .context("invalid checkpoint count")?;
        self.tally = tally;
        let start = normal_form(&request.starting_address());
        let mut fresh = true;
        for address in visited {
            fresh = false;
            self.front = None;
            tx.execute(
                "INSERT INTO interests(want,address,keep,done) VALUES (?,?,0,1)",
                params![self.id, address],
            )?;
        }
        let site = owc_fetcher::site(&request.starting_address());
        let mut links = Vec::new();
        for mut link in pending {
            link.start |= fresh && normal_form(&link.linked) == start;
            ensure!(link.start || request.pattern.matches(&normal_form(&link.linked)) == link.keep);
            if link.keep {
                ensure!(self.left > 0);
                self.left -= 1;
            }
            if owc_fetcher::site(&link.linked) == site {
                ensure!(add(&tx, self.id, &link)?);
            } else {
                ensure!((link.keep || link.start) && want(&tx, self.id, &link, 1)?);
                links.push(link);
            }
        }
        tx.commit()?;
        Ok(links)
    }
}

impl Drop for Crawl {
    fn drop(&mut self) {
        let db = self.frontier.db.lock().unwrap();
        let _ = db.execute("DELETE FROM interests WHERE want=?", [self.id]);
        self.frontier.changed.send_replace(());
        let _ = db.execute(
            "DELETE FROM pages WHERE NOT EXISTS(
                SELECT 1 FROM interests WHERE interests.address=pages.address)",
            [],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Pattern,
        work::{Archive, CaptureReport},
    };

    #[test]
    fn ending_a_crawl_keeps_a_shared_page_and_the_other_crawls_next_address() -> Result<()> {
        let frontier = Frontier::open()?;
        let request = CrawlRequest {
            pattern: Pattern::parse("example.com/*")?,
            from: None,
            limit: 2,
        };
        let mut first = frontier.register(&request)?;
        let mut other = frontier.register(&request)?;
        let start = first.next_address()?.unwrap().url;
        assert!(other.next_address()?.is_none());
        assert!(other.waiting()?);
        let report = report(start);
        let page = ResultPage::new(
            report,
            &request.pattern,
            [("https://example.com/next".parse()?, false)].into_iter(),
        )?;
        first.accept(&request, &page)?;
        drop(first);
        let shared = other.next_address()?.unwrap().previous.unwrap();
        other.accept(&request, &shared)?;
        assert_eq!(other.next_address()?.unwrap().url.path(), "/next");
        drop(other);
        assert!(
            frontier
                .register(&request)?
                .next_address()?
                .unwrap()
                .previous
                .is_none()
        );
        Ok(())
    }
    fn report(start: Url) -> CaptureReport {
        CaptureReport {
            address: start,
            crawl: String::new(),
            observed_at_millis: 0,
            status: Some(200),
            flag: None,
            id: Some([1; 32]),
            archive: Archive::NotKept,
            redirect: None,
            count: 0,
            truncated: false,
            render: None,
        }
    }

    #[test]
    fn broken_and_oversized_reports_are_not_treated_as_empty_link_lists() -> Result<()> {
        use crate::work::MAX_REPORT;
        use flate2::{Compression, write::GzEncoder};
        use std::io::Write;

        let frontier = Frontier::open()?;
        let request = CrawlRequest {
            pattern: Pattern::parse("example.com/*")?,
            from: None,
            limit: 2,
        };
        let mut crawl = frontier.register(&request)?;
        let mut page = ResultPage::filtered(
            report(crawl.next_address()?.unwrap().url),
            None,
            [("https://example.com/next".parse()?, false)].into_iter(),
        )?;
        let mut oversized = page.encode()?;
        oversized.resize(MAX_REPORT + 1, 0);
        assert!(ResultPage::decode(&oversized).is_err());
        page.capture.count = 2;
        assert!(crawl.accept(&request, &page).is_err());
        page.capture.count = 1;
        page.links = b"broken gzip".to_vec();
        assert!(crawl.accept(&request, &page).is_err());
        for (count, lines) in [
            (1, "+https://example.com/next".to_owned()),
            (
                1,
                format!("+https://example.com/{}\n", "x".repeat(64 << 10)),
            ),
            (
                256,
                format!("+https://example.com/{}\n", "x".repeat(32 << 10)).repeat(256),
            ),
        ] {
            page.capture.count = count;
            let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
            gzip.write_all(lines.as_bytes())?;
            page.links = gzip.finish()?;
            assert!(crawl.accept(&request, &page).is_err());
        }
        Ok(())
    }

    #[test]
    fn a_crawl_to_keep_the_start_cannot_reuse_a_result_with_only_links() -> Result<()> {
        let frontier = Frontier::open()?;
        let request = CrawlRequest {
            pattern: Pattern::parse("example.com/item*")?,
            from: Some("https://example.com/".parse()?),
            limit: 1,
        };
        let mut discovery = frontier.register(&request)?;
        let start = discovery.next_address()?.unwrap();
        assert!(!start.keep);
        let mut capture = report(start.url);
        capture.id = None;
        let page = ResultPage::new(capture, &request.pattern, std::iter::empty())?;
        discovery.accept(&request, &page)?;
        let matching = CrawlRequest {
            pattern: Pattern::parse("example.com/*")?,
            ..request
        };
        let other = frontier.register(&matching)?;
        assert!(frontier.needs_capture(&page.capture.address)?);
        assert!(other.next_address()?.unwrap().previous.is_none());
        Ok(())
    }

    #[test]
    fn a_duplicate_handoff_leaves_one_place_for_a_local_link_but_not_two() -> Result<()> {
        let frontier = Frontier::open()?;
        let request = CrawlRequest {
            pattern: Pattern::parse("http://*.test/*")?,
            from: Some("http://a.test/".parse()?),
            limit: 3,
        };
        let mut crawl = frontier.register(&request)?;
        let page = ResultPage::new(
            report(crawl.next_address()?.unwrap().url),
            &request.pattern,
            [
                ("http://b.test/one".parse()?, false),
                ("http://b.test/one".parse()?, true),
                ("http://a.test/two".parse()?, false),
                ("http://c.test/three".parse()?, false),
            ]
            .into_iter(),
        )?;
        let links = crawl.accept(&request, &page)?.links;
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].linked.as_str(), "http://b.test/one");
        assert_eq!(
            crawl.next_address()?.unwrap().url.as_str(),
            "http://a.test/two"
        );
        assert!(crawl.tally.capped);
        Ok(())
    }

    fn request(pattern: &str, from: Option<&str>, limit: u64) -> Result<CrawlRequest> {
        Ok(CrawlRequest {
            pattern: Pattern::parse(pattern)?,
            from: from.map(str::parse).transpose()?,
            limit,
        })
    }

    fn answer(address: Url, redirect: Option<&str>, links: &[&str]) -> Result<ResultPage> {
        let mut capture = report(address);
        capture.redirect = redirect.map(str::to_owned);
        let links = links
            .iter()
            .map(|link| Ok((link.parse()?, false)))
            .collect::<Result<Vec<_>>>()?;
        ResultPage::filtered(capture, None, links.into_iter())
    }

    #[test]
    fn a_starting_address_is_followed_across_sites_for_ten_redirects_and_uses_one_place()
    -> Result<()> {
        for (redirects, lost) in [(10, false), (11, true)] {
            let frontier = Frontier::open()?;
            let request = request("https://a.test/0", None, 1)?;
            let mut crawl = frontier.register(&request)?;
            let mut handed: Option<Handoff> = None;
            let mut fetched = 0;
            loop {
                let address = match handed.take() {
                    Some(link) => {
                        assert!(link.keep);
                        link.linked
                    }
                    None => match crawl.next_address()? {
                        Some(address) => address.url,
                        None => break,
                    },
                };
                let own = address.host_str() == Some("a.test");
                let host = if own { "b.test" } else { "a.test" };
                let next = format!("https://{host}/{}", fetched + 1);
                let page = answer(address, (fetched < redirects).then_some(&next), &[&next])?;
                let accepted = if own {
                    crawl.accept(&request, &page)?
                } else {
                    crawl.accept_handed(&request, &page.capture)?
                };
                assert!(accepted.kept);
                handed = accepted.links.into_iter().next();
                fetched += 1;
            }
            let tally = &crawl.tally;
            assert_eq!(fetched, 11);
            assert_eq!((tally.captured, tally.matched), (11, 1));
            assert_eq!(tally.redirects, redirects.min(11));
            assert_eq!((tally.lost, tally.capped), (lost, false));
            assert_eq!(tally.moved, None);
        }
        Ok(())
    }

    #[test]
    fn redirects_that_come_back_or_cannot_be_fetched_end_without_a_page() -> Result<()> {
        for target in [
            "https://a.test/start",
            "https://a.test/start#again",
            "ftp://a.test/file",
            "not an address",
            "",
        ] {
            let frontier = Frontier::open()?;
            let request = request("https://a.test/start", None, 5)?;
            let mut crawl = frontier.register(&request)?;
            let start = crawl.next_address()?.unwrap().url;
            let accepted = crawl.accept(&request, &answer(start, Some(target), &[])?)?;
            assert!(accepted.links.is_empty() && !crawl.waiting()?, "{target}");
            assert!(crawl.tally.lost, "{target}");
            assert_eq!(crawl.tally.matched, 1);
        }
        Ok(())
    }

    #[test]
    fn every_link_uses_its_place_even_when_its_redirect_leads_nowhere_new() -> Result<()> {
        let frontier = Frontier::open()?;
        let request = request("https://a.test/*", None, 4)?;
        let mut crawl = frontier.register(&request)?;
        let start = crawl.next_address()?.unwrap().url;
        let links = ["/out", "/again", "/on", "/never"].map(|path| format!("https://a.test{path}"));
        let links: Vec<&str> = links.iter().map(String::as_str).collect();
        crawl.accept(&request, &answer(start, None, &links)?)?;
        let mut seen = Vec::new();
        while let Some(address) = crawl.next_address()? {
            seen.push(address.url.path().to_owned());
            let redirect = match address.url.path() {
                "/out" => Some("https://b.test/"),
                "/again" => Some("https://a.test/"),
                "/on" => Some("https://a.test/new"),
                _ => None,
            };
            crawl.accept(&request, &answer(address.url, redirect, &[])?)?;
        }
        assert_eq!(seen, ["/out", "/again", "/on", "/new"]);
        let tally = &crawl.tally;
        assert_eq!((tally.captured, tally.redirects, tally.matched), (5, 3, 4));
        assert!(tally.capped && !tally.lost && tally.moved.is_none());
        Ok(())
    }

    #[test]
    fn a_site_that_has_moved_gives_the_page_it_moved_to_and_none_of_its_links() -> Result<()> {
        let frontier = Frontier::open()?;
        let request = request("https://a.test/*", None, 100)?;
        let mut crawl = frontier.register(&request)?;
        let start = crawl.next_address()?.unwrap().url;
        let link = crawl
            .accept(&request, &answer(start, Some("https://b.test/"), &[])?)?
            .links
            .pop()
            .unwrap();
        assert_eq!(link.follows, Some([1; 32]));
        let page = answer(link.linked, None, &["https://b.test/more"])?;
        let accepted = crawl.accept_handed(&request, &page.capture)?;
        assert!(accepted.kept && accepted.links.is_empty() && !crawl.waiting()?);
        assert_eq!(crawl.tally.moved, Some("https://b.test/".parse()?));
        assert_eq!((crawl.tally.captured, crawl.tally.matched), (2, 1));
        Ok(())
    }

    #[test]
    fn a_start_read_only_for_links_is_followed_and_gives_its_place_to_no_redirect() -> Result<()> {
        for (target, kept) in [
            ("https://a.test/items/1", true),
            ("https://a.test/home", false),
        ] {
            let frontier = Frontier::open()?;
            let request = request("https://a.test/items/*", Some("https://a.test/"), 1)?;
            let mut crawl = frontier.register(&request)?;
            let start = crawl.next_address()?.unwrap();
            assert!(!start.keep);
            let accepted = crawl.accept(&request, &answer(start.url, Some(target), &[])?)?;
            assert!(!accepted.kept && accepted.links.is_empty());
            let next = crawl.next_address()?.unwrap();
            assert_eq!(next.keep, kept, "{target}");
            let links = ["https://a.test/items/2"];
            crawl.accept(&request, &answer(next.url, None, &links)?)?;
            assert_eq!(crawl.next_address()?.is_some(), !kept);
            assert_eq!(crawl.tally.captured, u64::from(kept));
            assert_eq!((&crawl.tally.moved, crawl.tally.lost), (&None, false));
        }
        Ok(())
    }

    #[test]
    fn a_start_read_only_for_links_is_followed_through_another_site() -> Result<()> {
        for (last, captured, moved) in [
            (Some("https://a.test/items/1"), 1, None),
            (None, 0, Some("https://b.test/hop")),
        ] {
            let frontier = Frontier::open()?;
            let request = request("https://a.test/items/*", Some("https://a.test/"), 1)?;
            let mut crawl = frontier.register(&request)?;
            let start = crawl.next_address()?.unwrap().url;
            let hop = "https://b.test/hop";
            let link = crawl
                .accept(&request, &answer(start, Some(hop), &[])?)?
                .links
                .pop()
                .unwrap();
            assert!(!link.keep);
            let page = answer(link.linked, last, &[])?;
            let accepted = crawl.accept_handed(&request, &page.capture)?;
            assert!(!accepted.kept && accepted.links.is_empty());
            while let Some(address) = crawl.next_address()? {
                assert!(address.keep);
                crawl.accept(&request, &answer(address.url, None, &[])?)?;
            }
            assert_eq!(crawl.tally.captured, captured);
            assert_eq!(crawl.tally.moved, moved.map(str::parse).transpose()?);
            assert!(!crawl.tally.lost);
        }
        Ok(())
    }

    #[test]
    fn a_start_that_leads_to_a_flagged_capture_has_not_moved() -> Result<()> {
        let frontier = Frontier::open()?;
        let request = request("https://a.test/*", None, 5)?;
        let mut crawl = frontier.register(&request)?;
        let start = crawl.next_address()?.unwrap().url;
        let link = crawl
            .accept(&request, &answer(start, Some("https://b.test/"), &[])?)?
            .links
            .pop()
            .unwrap();
        let mut page = answer(link.linked, None, &[])?;
        page.capture.flag = Some("refused".to_owned());
        crawl.accept_handed(&request, &page.capture)?;
        assert_eq!((&crawl.tally.moved, crawl.tally.lost), (&None, true));
        assert_eq!((crawl.tally.redirects, crawl.tally.flagged), (1, 1));
        Ok(())
    }

    #[test]
    fn a_crawl_keeps_its_own_way_to_an_address_when_another_crawl_leaves() -> Result<()> {
        let frontier = Frontier::open()?;
        let direct = request("https://a.test/new", None, 1)?;
        let moved = request("https://a.test/old", None, 1)?;
        let first = frontier.register(&direct)?;
        let mut second = frontier.register(&moved)?;
        let old = second.next_address()?.unwrap().url;
        second.accept(&moved, &answer(old, Some("https://a.test/new#part"), &[])?)?;
        drop(first);
        let next = second.next_address()?.unwrap();
        assert_eq!(next.follows, Some([1; 32]));
        assert_eq!(next.linked.as_str(), "https://a.test/new#part");
        Ok(())
    }

    #[test]
    fn a_stopped_crawl_counts_what_is_still_being_fetched_and_takes_no_more() -> Result<()> {
        let frontier = Frontier::open()?;
        let request = request("https://a.test/*", None, 100)?;
        let mut crawl = frontier.register(&request)?;
        let start = crawl.next_address()?.unwrap().url;
        let links = ["https://a.test/1", "https://a.test/2", "https://a.test/3"];
        crawl.accept(&request, &answer(start, None, &links)?)?;
        let first = crawl.next_address()?.unwrap().url;
        let second = crawl.next_address()?.unwrap().url;
        assert_eq!(crawl.stop()?, 1);
        assert_eq!(crawl.pending()?.len(), 2);
        crawl.accept(&request, &answer(first, None, &["https://a.test/4"])?)?;
        crawl.accept(&request, &answer(second, Some("https://a.test/5"), &[])?)?;
        assert!(!crawl.waiting()? && crawl.pending()?.is_empty());
        let tally = &crawl.tally;
        assert_eq!((tally.captured, tally.matched), (3, 3));
        assert!(tally.capped);
        Ok(())
    }

    #[test]
    fn a_start_saved_before_redirects_were_counted_is_still_the_start() -> Result<()> {
        let frontier = Frontier::open()?;
        let request = request("https://a.test/old", None, 1)?;
        let mut crawl = frontier.register(&request)?;
        let mut pending = crawl.pending()?;
        pending[0].start = false;
        crawl.restore(
            &request,
            std::iter::empty(),
            Tally::default(),
            pending.into_iter(),
        )?;
        let old = crawl.next_address()?.unwrap().url;
        crawl.accept(&request, &answer(old, Some("https://a.test/new"), &[])?)?;
        assert_eq!(crawl.next_address()?.unwrap().url.path(), "/new");
        Ok(())
    }

    #[test]
    fn a_restored_crawl_carries_on_counting_redirects_from_its_start() -> Result<()> {
        let frontier = Frontier::open()?;
        let request = request("https://a.test/0", None, 1)?;
        let mut crawl = frontier.register(&request)?;
        let mut tally = Tally::default();
        let mut pending = crawl.pending()?;
        let mut visited: Vec<String> = Vec::new();
        for step in 1..=11 {
            crawl = frontier.register(&request)?;
            crawl.restore(
                &request,
                visited.iter(),
                tally.clone(),
                pending.clone().into_iter(),
            )?;
            let address = crawl.next_address()?.unwrap().url;
            visited.push(address.to_string());
            let next = format!("https://a.test/{step}");
            crawl.accept(&request, &answer(address, Some(&next), &[])?)?;
            pending = crawl.pending()?;
            tally = crawl.tally.clone();
        }
        assert!(pending.is_empty() && tally.lost);
        assert_eq!((tally.redirects, tally.matched), (11, 1));
        Ok(())
    }
}
