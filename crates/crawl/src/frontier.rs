use crate::{CEILING, CrawlRequest, work::ResultPage};
use anyhow::{Result, ensure};
use owc_parse::normal_form;
use rusqlite::{Connection, OptionalExtension, params};
use std::sync::{Arc, Mutex};
use url::Url;

pub struct Frontier {
    db: Mutex<Connection>,
    changed: tokio::sync::watch::Sender<()>,
}

pub struct Want {
    frontier: Arc<Frontier>,
    id: i64,
    left: u64,
    pub capped: bool,
}

pub struct Handoff {
    pub linked: Url,
    pub follows: Option<[u8; 32]>,
}

pub struct Address {
    pub url: Url,
    pub linked: Url,
    pub follows: Option<[u8; 32]>,
    pub previous: Option<ResultPage>,
}

impl Frontier {
    pub fn open() -> Result<Arc<Self>> {
        let db = Connection::open("")?;
        db.execute_batch("PRAGMA cache_size=-2048;
            CREATE TABLE pages(address TEXT PRIMARY KEY, linked TEXT NOT NULL, follows BLOB, result BLOB);
            CREATE TABLE interests(want INTEGER, address TEXT, done INTEGER DEFAULT 0, UNIQUE(want,address));
            CREATE INDEX ready ON interests(want,done);
            CREATE INDEX wanted ON interests(address);")?;
        Ok(Arc::new(Self {
            db: Mutex::new(db),
            changed: tokio::sync::watch::Sender::new(()),
        }))
    }

    pub fn register(self: &Arc<Self>, request: &CrawlRequest) -> Result<Want> {
        ensure!((1..=CEILING).contains(&request.limit), "invalid want limit");
        let mut db = self.db.lock().unwrap();
        let id = db.query_row("SELECT coalesce(max(want),0)+1 FROM interests", [], |row| {
            row.get(0)
        })?;
        let start = request
            .from
            .clone()
            .unwrap_or_else(|| request.pattern.start());
        let tx = db.transaction()?;
        add(&tx, id, &start, None)?;
        tx.commit()?;
        Ok(Want {
            frontier: self.clone(),
            id,
            left: request.limit - 1,
            capped: false,
        })
    }
}

fn add(db: &Connection, id: i64, linked: &Url, follows: Option<[u8; 32]>) -> Result<bool> {
    let url = normal_form(linked);
    db.execute(
        "INSERT OR IGNORE INTO pages(address,linked,follows) VALUES (?,?,?)",
        params![url.as_str(), linked.as_str(), follows],
    )?;
    Ok(db.execute(
        "INSERT OR IGNORE INTO interests(want,address) VALUES (?,?)",
        params![id, url.as_str()],
    )? == 1)
}

impl Want {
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
                "SELECT address,linked,follows,result FROM interests JOIN pages USING(address)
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
                    ))
                },
            )
            .optional()?;
        row.map(|(url, linked, follows, result)| {
            db.execute(
                "UPDATE interests SET done=NULL WHERE want=? AND address=?",
                params![self.id, url],
            )?;
            Ok(Address {
                url: url.parse()?,
                linked: linked.parse()?,
                follows,
                previous: result.as_deref().map(ResultPage::decode).transpose()?,
            })
        })
        .transpose()
    }

    pub fn accept(&mut self, request: &CrawlRequest, page: &ResultPage) -> Result<Vec<Handoff>> {
        let mut db = self.frontier.db.lock().unwrap();
        let tx = db.transaction()?;
        let url = &page.capture.address;
        ensure!(
            tx.execute(
                "UPDATE interests SET done=1 WHERE want=? AND address=? AND done IS NULL",
                params![self.id, url.as_str()]
            )? == 1
        );
        tx.execute(
            "UPDATE pages SET result=? WHERE address=? AND result IS NULL",
            params![page.encode()?, url.as_str()],
        )?;
        self.capped |= page.capture.truncated;
        let site = owc_fetcher::site(url);
        let mut handoffs = Vec::new();
        let mut known = tx.prepare("SELECT 1 FROM interests WHERE want=? AND address IN (?,?)")?;
        page.candidates(|linked, jump| {
            if self.left == 0 && self.capped {
                return Ok(());
            }
            let address = normal_form(&linked);
            if !request.pattern.matches(&address) {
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
            if self.left == 0 {
                self.capped = true;
                return Ok(());
            }
            let follows = if jump { page.capture.id } else { None };
            if owc_fetcher::site(&address) == site {
                ensure!(add(&tx, self.id, &linked, follows)?);
            } else {
                tx.execute(
                    "INSERT INTO interests(want,address,done) VALUES (?,?,1)",
                    params![self.id, address.as_str()],
                )?;
                handoffs.push(Handoff { linked, follows });
            }
            self.left -= 1;
            Ok(())
        })?;
        drop(known);
        tx.commit()?;
        self.frontier.changed.send_replace(());
        Ok(handoffs)
    }
}

impl Drop for Want {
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
    fn ending_a_want_keeps_a_shared_page_and_the_other_wants_next_address() -> Result<()> {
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
            attempt: 1,
            observed_at_millis: 0,
            status: Some(200),
            flag: None,
            id: Some([1; 32]),
            archive: Archive::NotKept,
            permission: None,
            count: 0,
            truncated: false,
        }
    }

    #[test]
    fn a_duplicate_handoff_leaves_one_place_for_a_local_link_but_not_two() -> Result<()> {
        let frontier = Frontier::open()?;
        let request = CrawlRequest {
            pattern: Pattern::parse("http://*.test/*")?,
            from: Some("http://a.test/".parse()?),
            limit: 3,
        };
        let mut want = frontier.register(&request)?;
        let page = ResultPage::new(
            report(want.next_address()?.unwrap().url),
            &request.pattern,
            [
                ("http://b.test/one".parse()?, false),
                ("http://b.test/one".parse()?, true),
                ("http://a.test/two".parse()?, false),
                ("http://c.test/three".parse()?, false),
            ]
            .into_iter(),
        )?;
        let links = want.accept(&request, &page)?;
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].linked.as_str(), "http://b.test/one");
        assert_eq!(
            want.next_address()?.unwrap().url.as_str(),
            "http://a.test/two"
        );
        assert!(want.capped);
        Ok(())
    }
}
