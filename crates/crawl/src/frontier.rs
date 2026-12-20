use crate::{CEILING, CrawlRequest, work::ResultPage};
use anyhow::{Result, ensure};
use owc_parse::normal_form;
use rusqlite::{Connection, OptionalExtension, params};
use std::sync::{Arc, Mutex};
use url::Url;

struct Candidate {
    linked: Url,
    jump: bool,
    follows: Option<[u8; 32]>,
    front: bool,
}

pub struct Frontier {
    db: Mutex<Connection>,
    changed: tokio::sync::watch::Sender<()>,
}

pub struct Crawl {
    frontier: Arc<Frontier>,
    id: i64,
    left: u64,
    front: Option<Url>,
    pub capped: bool,
}

pub struct Handoff {
    pub jump: bool,
    pub keep: bool,
    pub linked: Url,
    pub follows: Option<[u8; 32]>,
}

pub struct Address {
    pub url: Url,
    pub linked: Url,
    pub follows: Option<[u8; 32]>,
    pub keep: bool,
    pub previous: Option<ResultPage>,
}

impl Frontier {
    pub fn open() -> Result<Arc<Self>> {
        let db = Connection::open("")?;
        db.execute_batch("PRAGMA cache_size=-2048;
            CREATE TABLE pages(address TEXT PRIMARY KEY, linked TEXT NOT NULL, follows BLOB, result BLOB);
            CREATE TABLE interests(want INTEGER, address TEXT, keep INTEGER, jump INTEGER DEFAULT 0, done INTEGER DEFAULT 0, UNIQUE(want,address));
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

    pub fn register(self: &Arc<Self>, request: &CrawlRequest, is_start: bool) -> Result<Crawl> {
        ensure!(
            (1..=CEILING).contains(&request.limit),
            "invalid crawl limit"
        );
        let mut db = self.db.lock().unwrap();
        let id = db.query_row("SELECT coalesce(max(want),0)+1 FROM interests", [], |row| {
            row.get(0)
        })?;
        let start = request
            .from
            .clone()
            .unwrap_or_else(|| request.pattern.start());
        let keep = request.pattern.matches(&normal_form(&start));
        ensure!(is_start || keep, "handed link outside the pattern");
        let tx = db.transaction()?;
        add(&tx, id, &start, None, keep, false)?;
        tx.commit()?;
        Ok(Crawl {
            frontier: self.clone(),
            id,
            left: request.limit - u64::from(keep),
            front: (is_start && request.pattern.has_wildcard()).then_some(start),
            capped: false,
        })
    }
}

fn add(
    db: &Connection,
    id: i64,
    linked: &Url,
    follows: Option<[u8; 32]>,
    keep: bool,
    jump: bool,
) -> Result<bool> {
    let url = normal_form(linked);
    db.execute(
        "INSERT OR IGNORE INTO pages(address,linked,follows) VALUES (?,?,?)",
        params![url.as_str(), linked.as_str(), follows],
    )?;
    Ok(db.execute(
        "INSERT OR IGNORE INTO interests(want,address,keep,jump) VALUES (?,?,?,?)",
        params![id, url.as_str(), keep, jump],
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

    pub fn accept(&mut self, request: &CrawlRequest, page: &ResultPage) -> Result<Vec<Handoff>> {
        let frontier = self.frontier.clone();
        let mut db = frontier.db.lock().unwrap();
        let tx = db.transaction()?;
        let url = &page.capture.address;
        ensure!(
            tx.execute(
                "UPDATE interests SET done=1 WHERE want=? AND address=? AND done IS NULL",
                params![self.id, url.as_str()]
            )? == 1
        );
        tx.execute(
            "UPDATE pages SET result=? WHERE address=?",
            params![page.encode()?, url.as_str()],
        )?;
        self.capped |= page.capture.truncated;
        let front = self.front.take().filter(|_| page.capture.flag.is_some());
        let links = self.discover(&tx, request, front, |consider| {
            page.candidates(|linked, jump| {
                consider(Candidate {
                    linked,
                    jump,
                    front: false,
                    follows: if jump && request.pattern.matches(url) {
                        page.capture.id
                    } else {
                        None
                    },
                })
            })
        })?;
        tx.commit()?;
        self.frontier.changed.send_replace(());
        Ok(links)
    }

    fn discover(
        &mut self,
        tx: &Connection,
        request: &CrawlRequest,
        front: Option<Url>,
        visit: impl FnOnce(&mut dyn FnMut(Candidate) -> Result<()>) -> Result<()>,
    ) -> Result<Vec<Handoff>> {
        let site = owc_fetcher::site(
            &request
                .from
                .clone()
                .unwrap_or_else(|| request.pattern.start()),
        );
        let mut handoffs = Vec::new();
        let mut known = tx.prepare("SELECT 1 FROM interests WHERE want=? AND address IN (?,?)")?;
        let mut consider = |Candidate {
                                linked,
                                jump,
                                follows,
                                front,
                            }: Candidate|
         -> Result<()> {
            if !front && self.left == 0 && self.capped {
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
                self.capped = true;
                return Ok(());
            }
            if owc_fetcher::site(&address) == site {
                ensure!(add(tx, self.id, &linked, follows, keep, jump)?);
            } else {
                tx.execute(
                    "INSERT INTO interests(want,address,keep,done) VALUES (?,?,1,1)",
                    params![self.id, address.as_str()],
                )?;
                handoffs.push(Handoff {
                    jump,
                    linked,
                    follows,
                    keep,
                });
            }
            self.left -= u64::from(keep);
            Ok(())
        };
        if let Some(mut front) = front {
            front.set_path("/");
            front.set_query(None);
            front.set_fragment(None);
            consider(Candidate {
                linked: front,
                jump: false,
                follows: None,
                front: true,
            })?;
        }
        visit(&mut consider)?;
        Ok(handoffs)
    }
}

impl Crawl {
    pub fn pending(&self) -> Result<Vec<Handoff>> {
        let db = self.frontier.db.lock().unwrap();
        let mut select = db.prepare("SELECT linked,follows,keep,jump FROM interests JOIN pages USING(address) WHERE want=? AND done IS NOT 1 ORDER BY interests.rowid")?;
        let mut rows = select.query([self.id])?;
        let mut pending = Vec::new();
        while let Some(row) = rows.next()? {
            pending.push(Handoff {
                jump: row.get(3)?,
                linked: row.get::<_, String>(0)?.parse()?,
                follows: row.get(1)?,
                keep: row.get(2)?,
            });
        }
        Ok(pending)
    }

    pub fn restore<'a>(
        &mut self,
        request: &CrawlRequest,
        visited: impl Iterator<Item = &'a String>,
        matched: u64,
        pending: impl Iterator<Item = Handoff>,
    ) -> Result<Vec<Handoff>> {
        let mut db = self.frontier.db.lock().unwrap();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM interests WHERE want=?", [self.id])?;
        self.left = request
            .limit
            .checked_sub(matched)
            .ok_or_else(|| anyhow::anyhow!("invalid checkpoint count"))?;
        for address in visited {
            self.front = None;
            tx.execute(
                "INSERT INTO interests(want,address,keep,done) VALUES (?,?,0,1)",
                params![self.id, address],
            )?;
        }
        let start = request
            .from
            .clone()
            .unwrap_or_else(|| request.pattern.start());
        let mut links = Vec::new();
        for link in pending {
            ensure!(request.pattern.matches(&normal_form(&link.linked)) == link.keep);
            if link.keep {
                ensure!(self.left > 0);
                self.left -= 1;
            }
            if owc_fetcher::site(&link.linked) == owc_fetcher::site(&start) {
                ensure!(add(
                    &tx,
                    self.id,
                    &link.linked,
                    link.follows,
                    link.keep,
                    link.jump
                )?);
            } else {
                ensure!(link.keep);
                tx.execute(
                    "INSERT INTO interests(want,address,keep,done) VALUES (?,?,1,1)",
                    params![self.id, normal_form(&link.linked).as_str()],
                )?;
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
            name: None,
            pattern: Pattern::parse("example.com/*")?,
            from: None,
            limit: 2,
        };
        let mut first = frontier.register(&request, true)?;
        let mut other = frontier.register(&request, true)?;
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
                .register(&request, true)?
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
            attempt: 1,
            observed_at_millis: 0,
            status: Some(200),
            flag: None,
            id: Some([1; 32]),
            archive: Archive::NotKept,
            count: 0,
            truncated: false,
        }
    }

    #[test]
    fn broken_and_oversized_reports_are_not_treated_as_empty_link_lists() -> Result<()> {
        use crate::work::MAX_REPORT;
        use flate2::{Compression, write::GzEncoder};
        use std::io::Write;

        let frontier = Frontier::open()?;
        let request = CrawlRequest {
            name: None,
            pattern: Pattern::parse("example.com/*")?,
            from: None,
            limit: 2,
        };
        let mut crawl = frontier.register(&request, true)?;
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
            name: None,
            pattern: Pattern::parse("example.com/item*")?,
            from: Some("https://example.com/".parse()?),
            limit: 1,
        };
        let mut discovery = frontier.register(&request, true)?;
        let start = discovery.next_address()?.unwrap();
        assert!(!start.keep);
        let mut capture = report(start.url);
        capture.id = None;
        let page = ResultPage::new(capture, &request.pattern, std::iter::empty())?;
        discovery.accept(&request, &page)?;
        let matching = CrawlRequest {
            name: None,
            pattern: Pattern::parse("example.com/*")?,
            ..request
        };
        let other = frontier.register(&matching, true)?;
        assert!(frontier.needs_capture(&page.capture.address)?);
        assert!(other.next_address()?.unwrap().previous.is_none());
        Ok(())
    }

    #[test]
    fn a_duplicate_handoff_leaves_one_place_for_a_local_link_but_not_two() -> Result<()> {
        let frontier = Frontier::open()?;
        let request = CrawlRequest {
            name: None,
            pattern: Pattern::parse("http://*.test/*")?,
            from: Some("http://a.test/".parse()?),
            limit: 3,
        };
        let mut crawl = frontier.register(&request, true)?;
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
        let links = crawl.accept(&request, &page)?;
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].linked.as_str(), "http://b.test/one");
        assert_eq!(
            crawl.next_address()?.unwrap().url.as_str(),
            "http://a.test/two"
        );
        assert!(crawl.capped);
        Ok(())
    }
}
