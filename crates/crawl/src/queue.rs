use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, SystemTime};

use anyhow::{Result, ensure};
use iroh_base::EndpointId;
use owc_logs::{Line, Logs};
use owc_parse::normal_form;
use rusqlite::{Connection, OptionalExtension, params};
use tokio::time::Instant;
use url::Url;

use crate::file::CrawlFile;
use crate::index::{Index, Phase};
use crate::work::{Archive, CaptureReport, Job, ResultPage, SILENCE};
use crate::{CrawlRequest, Ending};

pub(crate) struct Queue {
    db: Connection,
    index: Option<Index>,
    id: String,
    request: CrawlRequest,
    total: u64,
    pub ready: usize,
    pub saved: u64,
    pub due: HashMap<EndpointId, Instant>,
}

fn insert(
    db: &Connection,
    address: &Url,
    linked: &Url,
    follows: Option<[u8; 32]>,
    keep: bool,
    start: bool,
) -> Result<()> {
    db.prepare("INSERT INTO pages(address, linked, follows, keep, start) VALUES(?,?,?,?,?)")?
        .execute(params![
            address.as_str(),
            linked.as_str(),
            follows,
            keep,
            start
        ])?;
    Ok(())
}

fn known(db: &Connection, address: &Url, jump: bool) -> Result<bool> {
    let mut other = address.clone();
    if !jump {
        let scheme = if address.scheme() == "http" {
            "https"
        } else {
            "http"
        };
        let _ = other.set_scheme(scheme);
    }
    Ok(db
        .prepare("SELECT 1 FROM pages WHERE address IN (?,?)")?
        .exists([address.as_str(), other.as_str()])?)
}

pub(crate) fn reconcile(
    data: &Path,
    path: &Path,
    file: &CrawlFile,
    peer: EndpointId,
    fleet: owc_keys::FleetBinding,
) -> Result<Index> {
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    ensure!(
        db.prepare("SELECT 1 FROM progress WHERE crawl=?")?
            .exists([&file.id])?
    );
    let mut index = Index::open(data)?;
    index.start(file, peer, fleet)?;
    let saved: u64 = db.query_row("SELECT count(*) FROM pages WHERE done AND keep", [], |r| {
        r.get(0)
    })?;
    let mut stmt = db.prepare("SELECT capture FROM pages WHERE done AND keep ORDER BY rowid")?;
    index.restore(&file.id, stmt.query_map([], |r| r.get(0))?, Some(saved))?;
    Ok(index)
}

impl Queue {
    pub fn track(
        &mut self,
        data: &Path,
        path: &Path,
        file: &CrawlFile,
        peer: EndpointId,
        fleet: owc_keys::FleetBinding,
    ) -> Result<()> {
        self.db.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS accepted ON pages(capture) WHERE capture IS NOT NULL")?;
        self.index = Some(reconcile(data, path, file, peer, fleet)?);
        Ok(())
    }

    pub fn open(path: &Path, id: &str, request: &CrawlRequest, now: SystemTime) -> Result<Self> {
        let create = !path.try_exists()?;
        let mut db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA cache_size=-2048;",
        )?;
        if create {
            let tx = db.transaction()?;
            tx.execute_batch("CREATE TABLE pages(
                address TEXT NOT NULL UNIQUE, linked TEXT NOT NULL, follows BLOB, keep INTEGER NOT NULL,
                start INTEGER NOT NULL, attempt INTEGER NOT NULL DEFAULT 0, owner TEXT, expires INTEGER,
                done INTEGER NOT NULL DEFAULT 0, capture BLOB, checking BLOB);
                CREATE INDEX ready ON pages(done,owner) WHERE done=0;
                CREATE UNIQUE INDEX busy ON pages(owner) WHERE done=0 AND owner IS NOT NULL;
                CREATE TABLE progress(crawl TEXT NOT NULL, capped INTEGER NOT NULL);")?;
            tx.execute("INSERT INTO progress VALUES(?,0)", [id])?;
            let start = request
                .from
                .clone()
                .unwrap_or_else(|| request.pattern.start());
            let address = normal_form(&start);
            insert(
                &tx,
                &address,
                &start,
                None,
                request.pattern.matches(&address),
                true,
            )?;
            tx.commit()?;
        }
        ensure!(
            db.prepare("SELECT 1 FROM progress WHERE crawl=?")?
                .exists([id])?,
            "wrong queue for crawl {id}"
        );
        db.execute(
            "UPDATE pages SET owner=NULL WHERE done=0 AND owner IS NOT NULL AND expires IS NULL AND checking IS NULL",
            [],
        )?;
        let mut due = HashMap::new();
        {
            let mut stmt =
                db.prepare("SELECT owner,expires FROM pages WHERE done=0 AND expires IS NOT NULL")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let peer = row.get::<_, String>(0)?.parse()?;
                let at = SystemTime::UNIX_EPOCH + Duration::from_nanos(row.get(1)?);
                due.insert(
                    peer,
                    Instant::now() + at.duration_since(now).unwrap_or_default().min(SILENCE),
                );
            }
        }
        let (total, ready, saved) = db.query_row(
            "SELECT count(*) FILTER (WHERE keep),
                    count(*) FILTER (WHERE NOT done AND owner IS NULL),
                    count(*) FILTER (WHERE done AND keep) FROM pages",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        Ok(Self {
            db,
            index: None,
            id: id.into(),
            request: request.clone(),
            total,
            ready,
            saved,
            due,
        })
    }

    pub fn import(&mut self, owner: EndpointId, page: &ResultPage) -> Result<()> {
        let address = page.capture.address.as_str();
        if self.db.execute(
            "UPDATE pages SET owner=? WHERE done=0 AND address=?",
            params![owner.to_string(), address],
        )? == 0
        {
            self.db.execute(
                "INSERT INTO pages(address,linked,keep,start,owner) VALUES(?,?,1,0,?)",
                params![address, address, owner.to_string()],
            )?;
            self.total += 1;
        } else {
            self.ready -= 1;
        }
        ensure!(self.accept(owner, page)?);
        Ok(())
    }

    pub fn parts(&self) -> Result<std::collections::BTreeSet<owc_store::Part>> {
        let pattern = &self.request.pattern;
        if !pattern.any_subdomain() {
            return Ok([owc_store::Part::of(&pattern.start())?].into());
        }
        let mut parts = std::collections::BTreeSet::new();
        let mut statement = self
            .db
            .prepare("SELECT address FROM pages WHERE done AND keep")?;
        for row in statement.query_map([], |row| row.get::<_, String>(0))? {
            parts.insert(owc_store::Part::of(&Url::parse(&row?)?)?);
        }
        Ok(parts)
    }

    pub fn ending(&self) -> Result<Option<Ending>> {
        if self.ready > 0
            || !self.due.is_empty()
            || self
                .db
                .prepare("SELECT 1 FROM pages WHERE done=0")?
                .exists([])?
        {
            return Ok(None);
        }
        let capped = self
            .db
            .query_row("SELECT capped FROM progress", [], |r| r.get::<_, bool>(0))?;
        Ok(Some(if capped {
            Ending::Capped
        } else {
            Ending::Finished
        }))
    }

    pub fn expire(&mut self, now: Instant, logs: &Logs) -> Result<()> {
        while let Some(peer) = self
            .due
            .iter()
            .find_map(|(peer, at)| (*at <= now).then_some(*peer))
        {
            let address: String = self.db.query_row(
                "SELECT address FROM pages WHERE done=0 AND owner=?",
                [peer.to_string()],
                |r| r.get(0),
            )?;
            self.retry(peer)?;
            logs.write(
                Line::new("crawl_retry")
                    .text("crawl", &self.id)
                    .text("fetcher", peer)
                    .text("address", address)
                    .text("problem", "no complete report in 120 seconds"),
            );
        }
        Ok(())
    }

    pub fn retry(&mut self, peer: EndpointId) -> Result<()> {
        self.ready += self.db.execute(
            "UPDATE pages SET owner=NULL, expires=NULL, checking=NULL
             WHERE done=0 AND owner=?",
            [peer.to_string()],
        )?;
        self.due.remove(&peer);
        if let Some(index) = &mut self.index {
            index.phase(&self.id, Phase::Crawling, None, None)?;
        }
        Ok(())
    }

    pub fn assign(&mut self, peer: EndpointId, remote: bool) -> Result<Option<Job>> {
        if self.ready == 0 || self.due.contains_key(&peer) {
            return Ok(None);
        }
        let expires = if remote {
            Some(
                (SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)? + SILENCE).as_nanos()
                    as u64,
            )
        } else {
            None
        };
        let next = self
            .db
            .prepare(
                "UPDATE pages SET owner=?, expires=?, attempt=attempt+1
             WHERE rowid=(SELECT rowid FROM pages WHERE done=0 AND owner IS NULL
                          AND (keep OR NOT ?) ORDER BY rowid LIMIT 1)
             RETURNING address,linked,follows,attempt",
            )?
            .query_row(params![peer.to_string(), expires, remote], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get(2)?,
                    r.get(3)?,
                ))
            })
            .optional()?;
        let Some((address, linked, follows, attempt)) = next else {
            return Ok(None);
        };
        self.ready -= 1;
        if remote {
            self.due.insert(peer, Instant::now() + SILENCE);
        }
        Ok(Some(Job {
            crawl: self.id.clone(),
            pattern: self.request.pattern.to_string(),
            address: address.parse()?,
            linked: linked.parse()?,
            follows,
            attempt,
        }))
    }

    fn assigned(&self, peer: EndpointId, capture: &CaptureReport) -> Result<Option<bool>> {
        if capture.crawl != self.id {
            return Ok(None);
        }
        let row = self.db.query_row(
            "SELECT start, keep FROM pages WHERE done=0 AND owner=? AND address=? AND attempt=?",
            params![peer.to_string(), capture.address.as_str(), capture.attempt],
            |r| Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?)),
        ).optional()?;
        let Some((start, keep)) = row else {
            return Ok(None);
        };
        ensure!(
            keep == capture.id.is_some() && keep != matches!(capture.archive, Archive::NotKept),
            "invalid archive report"
        );
        Ok(Some(start))
    }

    pub fn stage(&mut self, peer: EndpointId, page: &ResultPage) -> Result<()> {
        ensure!(self.assigned(peer, &page.capture)?.is_some());
        self.db.execute(
            "UPDATE pages SET checking=?, expires=NULL WHERE done=0 AND owner=?",
            params![page.encode()?, peer.to_string()],
        )?;
        self.due.remove(&peer);
        if self.ready == 0
            && self.due.is_empty()
            && page.capture.count == 0
            && !self
                .db
                .prepare("SELECT 1 FROM pages WHERE done=0 AND checking IS NULL")?
                .exists([])?
            && let Some(index) = &mut self.index
        {
            index.phase(&self.id, Phase::Archiving, None, None)?;
        }
        Ok(())
    }

    pub fn evidence(path: &Path) -> Result<Vec<(EndpointId, CaptureReport)>> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        let mut stmt =
            db.prepare("SELECT owner, checking FROM pages WHERE done=0 AND checking IS NOT NULL")?;
        let mut rows = stmt.query([])?;
        let mut checks = Vec::new();
        while let Some(row) = rows.next()? {
            checks.push((
                row.get::<_, String>(0)?.parse()?,
                ResultPage::decode(row.get_ref(1)?.as_blob()?)?.capture,
            ));
        }
        Ok(checks)
    }

    pub fn checking(&self) -> Result<Option<(EndpointId, ResultPage)>> {
        let row = self
            .db
            .query_row(
                "SELECT owner, checking FROM pages WHERE done=0 AND checking IS NOT NULL LIMIT 1",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)),
            )
            .optional()?;
        let Some((peer, page)) = row else {
            return Ok(None);
        };
        Ok(Some((peer.parse()?, ResultPage::decode(&page)?)))
    }

    pub fn accept(&mut self, peer: EndpointId, page: &ResultPage) -> Result<bool> {
        let capture = &page.capture;
        let Some(start) = self.assigned(peer, capture)? else {
            return Ok(false);
        };
        match capture.archive {
            Archive::Unconfirmed(_) => {
                if self.due.contains_key(&peer) {
                    self.stage(peer, page)?;
                }
                return Ok(true);
            }
            Archive::Failed(_) => return Ok(true),
            _ => {}
        }
        let tx = self.db.transaction()?;
        tx.execute(
            "UPDATE pages SET done=1, capture=?, expires=NULL, checking=NULL
             WHERE done=0 AND owner=?",
            params![capture.id, peer.to_string()],
        )?;
        let mut total = self.total;
        let mut queued = 0;
        let mut capped = false;
        let pattern = &self.request.pattern;
        let mut add = |linked: Url, jump: bool, front: bool| -> Result<()> {
            if capped {
                return Ok(());
            }
            let address = normal_form(&linked);
            let keep = pattern.matches(&address);
            if (!keep && !front) || known(&tx, &address, jump)? {
                return Ok(());
            }
            if keep && total >= self.request.limit {
                capped = true;
                return Ok(());
            }
            insert(
                &tx,
                &address,
                &linked,
                if jump { capture.id } else { None },
                keep,
                false,
            )?;
            total += u64::from(keep);
            queued += 1;
            Ok(())
        };
        if start && capture.flag.is_some() && pattern.has_wildcard() {
            let mut front = self.request.from.clone().unwrap_or_else(|| pattern.start());
            front.set_path("/");
            front.set_query(None);
            front.set_fragment(None);
            add(front, false, true)?;
        }
        page.candidates(|url, jump| add(url, jump, false))?;
        if capped || capture.truncated {
            tx.execute("UPDATE progress SET capped=1", [])?;
        }
        tx.commit()?;
        self.due.remove(&peer);
        if let Some(index) = &mut self.index
            && let Some(id) = capture.id
        {
            index.append(&self.id, [Ok(id)])?;
        }
        self.saved += u64::from(capture.id.is_some());
        self.total = total;
        self.ready += queued;
        if queued > 0
            && let Some(index) = &mut self.index
        {
            index.phase(&self.id, Phase::Crawling, None, None)?;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Pattern, work::MAX_REPORT};
    use owc_store::{CaptureRecord, Part, Store};
    use std::io::Write;

    fn request() -> CrawlRequest {
        CrawlRequest {
            pattern: Pattern::parse("example.com/*").unwrap(),
            from: None,
            limit: 100,
        }
    }

    fn answer(job: &Job, store: &mut Store, links: &[&str]) -> Result<ResultPage> {
        let mut record = CaptureRecord::new(job.address.as_str(), job.attempt as i64, &job.crawl);
        record.http_status = Some(200);
        let kept = store.record_response(&Part::whole_site("example.com"), record, None, None)?;
        ResultPage::new(
            CaptureReport {
                crawl: job.crawl.clone(),
                attempt: job.attempt,
                address: job.address.clone(),
                observed_at_millis: 1,
                status: Some(200),
                flag: None,
                id: Some(kept.capture_id),
                archive: Archive::Confirmed(store.peer()),
                count: 0,
                truncated: false,
                permission: None,
            },
            &request().pattern,
            links
                .iter()
                .map(|link| (job.address.join(link).unwrap(), false)),
        )
    }

    #[test]
    fn restart_reconciles_an_accepted_capture_but_not_a_substituted_queue() -> Result<()> {
        let dir = crate::test_peer::folder()?;
        let mut store = Store::open(dir.path())?;
        let peer = store.peer();
        let file = CrawlFile {
            id: "1p1".into(),
            pattern: request().pattern.to_string(),
            from: None,
            limit: 100,
            state: crate::file::State::Running,
        };
        let path = dir.path().join("crawls/1p1.sqlite");
        std::fs::create_dir_all(path.parent().unwrap())?;
        let mut queue = Queue::open(&path, &file.id, &request(), SystemTime::now())?;
        Index::open(dir.path())?.start(&file, peer, store.fleet_binding())?;
        let job = queue.assign(peer, false)?.unwrap();
        let page = answer(&job, &mut store, &[])?;
        assert!(queue.accept(peer, &page)?);
        assert!(!queue.accept(peer, &page)?);
        drop(queue);
        CrawlFile::recover(dir.path(), &mut store)?;
        let index = Index::read(dir.path())?.unwrap();
        let expected = index.record(&file.id)?.unwrap().0;
        assert_eq!(
            index.batch(&expected, 0, 1, false)?,
            [(0, page.capture.id.unwrap())]
        );
        Connection::open(&path)?.execute("UPDATE pages SET capture=?", [[99u8; 32]])?;
        assert!(CrawlFile::recover(dir.path(), &mut store).is_err());
        assert_eq!(index.record(&file.id)?.unwrap().0, expected);
        index.verify(&expected)?;
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn the_last_missing_fetch_can_be_replaced_after_two_minutes_but_neither_capture_is_lost()
    -> Result<()> {
        for late_first in [true, false] {
            let data = crate::test_peer::folder()?;
            let away = crate::test_peer::folder()?;
            let mut here = Store::open(data.path())?;
            let mut there = Store::open(away.path())?;
            let path = data.path().join("queue");
            let mut q = Queue::open(&path, "1p1", &request(), SystemTime::now())?;
            for n in 1..100 {
                let job = q.assign(here.peer(), false)?.unwrap();
                let page = answer(&job, &mut here, &[&format!("/{n}")])?;
                assert!(q.accept(here.peer(), &page)?);
            }
            let job = q.assign(there.peer(), true)?.unwrap();
            let late = answer(&job, &mut there, &["/would-cap-the-crawl"])?;
            assert_eq!(q.saved, 99);
            assert_eq!(q.ending()?, None);
            let start = Instant::now();
            tokio::time::advance(Duration::from_millis(119_999)).await;
            q.expire(Instant::now(), &Logs::default())?;
            assert!(q.assign(here.peer(), false)?.is_none());
            assert_eq!(q.ending()?, None);
            tokio::time::advance(Duration::from_millis(1)).await;
            assert_eq!(start.elapsed(), Duration::from_secs(120));
            q.expire(Instant::now(), &Logs::default())?;
            let replacement = q.assign(here.peer(), false)?.unwrap();
            assert_eq!(job.address, replacement.address);
            assert_ne!(job.attempt, replacement.attempt);
            let fresh = answer(&replacement, &mut here, &[])?;
            if late_first {
                assert!(!q.accept(there.peer(), &late)?);
                assert!(!q.accept(here.peer(), &late)?);
                assert_eq!(q.saved, 99);
            }
            assert!(q.accept(here.peer(), &fresh)?);
            drop(q);
            let mut q = Queue::open(&path, "1p1", &request(), SystemTime::now())?;
            assert!(!q.accept(here.peer(), &fresh)?);
            assert!(!q.accept(there.peer(), &late)?);
            assert_eq!(q.ending()?, Some(Ending::Finished));
            assert_eq!(q.saved, 100);
            assert_eq!(here.verify()? + there.verify()?, 101);
            assert_ne!(fresh.capture.id, late.capture.id);
        }
        Ok(())
    }

    #[test]
    fn recovery_waits_for_the_original_deadline_but_never_expires_a_reported_write() -> Result<()> {
        let data = crate::test_peer::folder()?;
        let mut store = Store::open(data.path())?;
        let peer = store.peer();
        let path = data.path().join("queue");
        let now = SystemTime::now();
        let mut q = Queue::open(&path, "1p1", &request(), now)?;
        let job = q.assign(peer, true)?.unwrap();
        drop(q);
        let mut q = Queue::open(&path, "1p1", &request(), now + Duration::from_secs(90))?;
        q.expire(Instant::now() + Duration::from_secs(29), &Logs::default())?;
        assert_eq!(q.ready, 0);
        let mut page = answer(&job, &mut store, &["/next"])?;
        page.capture.archive = Archive::Unconfirmed(peer.into());
        let mut broken = page.encode()?;
        broken.pop();
        let notice = ResultPage::from_helper(&broken)?;
        assert!(matches!(notice.capture.archive, Archive::Unconfirmed(_)));
        assert!(notice.capture.truncated);
        assert!(notice.links.is_empty());
        assert!(q.accept(peer, &page)?);
        drop(q);
        let mut q = Queue::open(&path, "1p1", &request(), now + Duration::from_secs(900))?;
        q.expire(Instant::now(), &Logs::default())?;
        assert_eq!((q.ready, q.saved, q.ending()?), (0, 0, None));
        let (signer, mut recovered) = q.checking()?.unwrap();
        assert_eq!(signer, peer);
        assert!(matches!(&recovered.capture.archive, Archive::Unconfirmed(addr) if addr.id==peer));
        recovered.capture.archive = Archive::Confirmed(peer);
        assert!(q.accept(peer, &recovered)?);
        assert_eq!((q.saved, q.ready), (1, 1));
        Ok(())
    }

    #[test]
    fn retirement_keeps_every_unconfirmed_write_but_no_confirmed_one() -> Result<()> {
        let dirs = [
            crate::test_peer::folder()?,
            crate::test_peer::folder()?,
            crate::test_peer::folder()?,
        ];
        let [mut here, mut left, mut right] =
            dirs.each_ref().map(|d| Store::open(d.path()).unwrap());
        let path = dirs[0].path().join("queue");
        let mut q = Queue::open(&path, "1p1", &request(), SystemTime::now())?;
        let seed = q.assign(here.peer(), false)?.unwrap();
        q.accept(
            here.peer(),
            &answer(&seed, &mut here, &["/left", "/right"])?,
        )?;
        let mut expected = std::collections::BTreeMap::new();
        for helper in [&mut left, &mut right] {
            let job = q.assign(helper.peer(), true)?.unwrap();
            let mut page = answer(&job, helper, &[])?;
            page.capture.archive = Archive::Unconfirmed(here.peer().into());
            expected.insert(helper.peer(), page.capture.id.unwrap());
            q.accept(helper.peer(), &page)?;
        }
        drop(q);
        let checks = Queue::evidence(&path)?;
        assert_eq!(checks.len(), 2);
        for (peer, capture) in checks {
            assert_eq!(expected.remove(&peer), capture.id);
            assert!(
                matches!(capture.archive, Archive::Unconfirmed(addr) if addr.id == here.peer())
            );
        }
        Ok(())
    }

    #[test]
    fn two_helpers_find_the_same_new_page_while_the_last_place_is_outstanding() -> Result<()> {
        let dirs = [
            crate::test_peer::folder()?,
            crate::test_peer::folder()?,
            crate::test_peer::folder()?,
        ];
        let [mut here, mut left, mut right] =
            dirs.each_ref().map(|d| Store::open(d.path()).unwrap());
        let mut request = request();
        request.limit = 4;
        let path = dirs[0].path().join("queue");
        let mut q = Queue::open(&path, "1p1", &request, SystemTime::now())?;
        let seed = q.assign(here.peer(), false)?.unwrap();
        assert!(q.accept(
            here.peer(),
            &answer(&seed, &mut here, &["/left", "/right"])?
        )?);
        let a = q.assign(left.peer(), true)?.unwrap();
        let b = q.assign(right.peer(), true)?.unwrap();
        let a = answer(&a, &mut left, &["/common"])?;
        assert!(!q.accept(right.peer(), &a)?);
        assert!(q.accept(left.peer(), &a)?);
        let last = q.assign(here.peer(), false)?.unwrap();
        assert_eq!(last.address.path(), "/common");
        let b = answer(&b, &mut right, &["/common?utm_source=x", "/extra"])?;
        assert!(q.accept(right.peer(), &b)?);
        assert!(q.assign(right.peer(), true)?.is_none());
        assert_eq!(q.ending()?, None);
        assert!(q.accept(here.peer(), &answer(&last, &mut here, &[])?)?);
        assert_eq!((q.saved, q.ending()?), (4, Some(Ending::Capped)));
        Ok(())
    }

    #[test]
    fn a_body_link_does_not_hide_a_redirect_to_the_other_scheme() -> Result<()> {
        let data = crate::test_peer::folder()?;
        let mut store = Store::open(data.path())?;
        let peer = store.peer();
        let mut q = Queue::open(
            &data.path().join("queue"),
            "1p1",
            &request(),
            SystemTime::now(),
        )?;
        let job = q.assign(peer, true)?.unwrap();
        let capture = answer(&job, &mut store, &[])?.capture;
        let target: Url = "http://example.com/".parse()?;
        let page = ResultPage::new(
            capture,
            &request().pattern,
            [false, false, true, true]
                .into_iter()
                .map(|jump| (target.clone(), jump)),
        )?;
        assert!(q.accept(peer, &ResultPage::decode(&page.encode()?)?)?);
        assert_eq!(q.ready, 1);
        let jump = q.assign(peer, false)?.unwrap();
        assert_eq!(jump.address, target);
        assert_eq!(jump.follows, page.capture.id);
        Ok(())
    }

    #[test]
    fn skipping_an_overlong_link_caps_even_a_crawl_below_its_limit() -> Result<()> {
        let data = crate::test_peer::folder()?;
        let mut store = Store::open(data.path())?;
        let peer = store.peer();
        let mut q = Queue::open(
            &data.path().join("queue"),
            "1p1",
            &request(),
            SystemTime::now(),
        )?;
        let job = q.assign(peer, false)?.unwrap();
        let page = answer(&job, &mut store, &[&"x".repeat(65536), "/next"])?;
        assert!(q.accept(peer, &ResultPage::decode(&page.encode()?)?)?);
        let next = q.assign(peer, false)?.unwrap();
        assert_eq!(next.address.path(), "/next");
        assert!(q.accept(peer, &answer(&next, &mut store, &[])?)?);
        assert_eq!((q.saved, q.ending()?), (2, Some(Ending::Capped)));
        Ok(())
    }

    #[test]
    fn only_a_complete_in_scope_report_expands_the_assigned_page() -> Result<()> {
        let data = crate::test_peer::folder()?;
        let mut store = Store::open(data.path())?;
        let peer = store.peer();
        let mut q = Queue::open(
            &data.path().join("queue"),
            "1p1",
            &request(),
            SystemTime::now(),
        )?;
        let job = q.assign(peer, true)?.unwrap();
        let mut page = answer(
            &job,
            &mut store,
            &["/next?utm_source=a", "/next", "https://foreign.test/"],
        )?;
        assert_eq!(page.capture.count, 1);
        let bytes = page.encode()?;
        assert!(ResultPage::decode(&vec![0; MAX_REPORT + 1]).is_err());
        page.links.pop();
        assert!(q.accept(peer, &page).is_err());
        page.links.clear();
        assert!(q.accept(peer, &page).is_err());
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(&vec![b'x'; (8 << 20) + 1])?;
        page.links = gzip.finish()?;
        assert_eq!(
            q.accept(peer, &page)
                .unwrap_err()
                .downcast::<std::io::Error>()?
                .kind(),
            std::io::ErrorKind::FileTooLarge
        );
        assert_eq!((q.ready, q.saved, q.ending()?), (0, 0, None));
        let mut valid = ResultPage::decode(&bytes)?;
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(b"+https://foreign.test/\n+http://example.com/\n+https://example.com/next?utm_source=a\n+https://example.com/next\n>http://example.com/\n")?;
        valid.links = gzip.finish()?;
        valid.capture.count = 5;
        assert!(q.accept(peer, &valid)?);
        assert_eq!(q.ready, 2);
        let next = q.assign(peer, true)?.unwrap();
        assert_eq!(next.address.as_str(), "https://example.com/next");
        assert_eq!(next.linked.query(), Some("utm_source=a"));
        assert!(q.assign(peer, true)?.is_none());
        let page = answer(&next, &mut store, &[])?;
        assert!(q.accept(peer, &page)?);
        let jump = q.assign(peer, true)?.unwrap();
        assert_eq!(jump.address.as_str(), "http://example.com/");
        assert_eq!(jump.follows, valid.capture.id);
        Ok(())
    }
}
