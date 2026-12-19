use super::*;

const SITE: &str = "resume.test";

fn enable(peer: &Peer, server: &TestServer) -> Result<(Arc<CrawlStore>, RowsBuilder)> {
    peer.service
        .enable_crawling(Arc::new(server.fetcher()), Default::default());
    writer(&peer.service, None)
}

fn request(server: &TestServer, name: &str) -> Result<CrawlRequest> {
    Ok(CrawlRequest {
        name: Some(name.into()),
        pattern: Pattern::parse(&server.pattern("resume.test/*"))?,
        from: None,
        limit: 2,
    })
}

async fn finished(store: &CrawlStore, count: usize) -> Result<()> {
    loop {
        let wants = store.with_store(|s| s.wants(SITE))?;
        if wants.len() == count
            && wants
                .iter()
                .all(|(_, end)| end.as_ref().is_some_and(|e| !e.capped))
        {
            return Ok(());
        }
        tokio::task::yield_now().await;
    }
}

async fn front(a: &Peer, store: &CrawlStore, server: &TestServer, b: Option<&Peer>) -> Result<()> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let request = request(server, "first")?;
    let mut receipts = a.service.keep.receipts(SITE);
    let check = async {
        while let Some(update) = rx.recv().await {
            if matches!(update, owc_crawl::Update::Page(_)) {
                break;
            }
        }
        let file = store.with_store(|s| s.open_archive(SITE)).unwrap();
        if let Some(b) = b {
            drop(receipts.wait_for(|r| r.get(&b.id()) == Some(&file)).await?);
        }
        assert_eq!(server.log().await.len(), 1);
        Ok(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),r=a.service.register(&request,tx)=>panic!("early end {r:?}"),r=check=>r}
}

async fn once(server: &TestServer) {
    let log = server.log().await;
    assert_eq!(
        log.iter()
            .map(|r| r["target"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["/", "/next"]
    );
}

#[tokio::test]
async fn alone_after_restart() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.protection.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &lookup).await;
    let board = [a.id()];
    a.service.keep.refresh(offers(&board));
    {
        let (store, _rows) = enable(&a, &server)?;
        timeout(Duration::from_secs(10), front(&a, &store, &server, None)).await??;
    }
    let a = with_board(a, &board, &net, &lookup).await?;
    let (store, _rows) = enable(&a, &server)?;
    tokio::select! {_=a.service.run()=>unreachable!(),r=timeout(Duration::from_secs(10),finished(&store,1))=>r??}
    once(&server).await;
    Ok(())
}

#[tokio::test]
async fn broken_feed_after_front_page() -> Result<()> {
    carry(false, false).await
}

#[tokio::test]
async fn one_failed_want_moves_both() -> Result<()> {
    carry(true, false).await
}

#[tokio::test]
async fn a_full_second_holder_passes_both_wants_to_the_third() -> Result<()> {
    carry(true, true).await
}

async fn carry(fail: bool, full_second: bool) -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.protection.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let board = [a.id(), b.id(), c.id()];
    for p in [&a, &b, &c] {
        p.service.keep.refresh(offers(&board));
    }
    let (b, c) = if a.service.keep.holders(SITE)[1] == b.id() {
        (b, c)
    } else {
        (c, b)
    };
    let (source, _ar) = enable(&a, &server)?;
    let (copy, _br) = enable(&b, &server)?;
    let (last, _cr) = enable(&c, &server)?;
    let destination = if full_second { &last } else { &copy };
    let check = async {
        if fail {
            let (tx, _rx) = tokio::sync::mpsc::channel(8);
            let first = request(&server, "first")?;
            let second = request(&server, "second")?;
            let mut receipts = a.service.keep.receipts(SITE);
            let hold = a
                .service
                .live_bytes
                .clone()
                .acquire_many_owned(crate::replication::LIVE_BYTES as u32)
                .await?;
            let mut second_receipts = b.service.keep.receipts(SITE);
            let fill = async {
                loop {
                    receipts.changed().await?;
                    if copy.with_store(|s| s.wants(SITE))?.len() == 2 {
                        break;
                    }
                }
                if full_second {
                    let file = copy.with_store(|s| s.open_archive(SITE)).unwrap();
                    drop(
                        second_receipts
                            .wait_for(|r| r.get(&c.id()) == Some(&file))
                            .await?,
                    );
                    Limits {
                        disk_bytes: Some(1),
                        ..Default::default()
                    }
                    .save(b.dir.path())?;
                }
                Limits {
                    disk_bytes: Some(1),
                    ..Default::default()
                }
                .save(a.dir.path())?;
                drop(hold);
                Ok::<_, anyhow::Error>(())
            };
            let (one, two, full) = tokio::join!(
                a.service.register(&first, tx.clone()),
                a.service.register(&second, tx),
                fill
            );
            full?;
            assert!(one.is_err() && two.is_err());
            finished(destination, 2).await?;
            assert!(
                source
                    .with_store(|s| s.wants(SITE))?
                    .iter()
                    .all(|(_, end)| end.is_none())
            );
            assert!(a.service.keep.may_write(SITE, a.id()).is_err());
            assert_eq!(server.log().await.len(), 3);
        } else {
            front(&a, &source, &server, Some(&b)).await?;
            let file = copy.with_store(|s| s.open_archive(SITE)).unwrap();
            a.router.shutdown().await?;
            finished(&copy, 1).await?;
            assert!(copy.with_store(|s| s.took_over(file))?);
            once(&server).await;
        }
        assert_eq!(
            destination
                .with_store(|s| s.records(&Part::whole_site(SITE)))?
                .len(),
            2
        );
        Ok(())
    };
    tokio::select! {_=a.service.run(),if fail=>unreachable!(),_=b.service.run()=>unreachable!(),_=c.service.run()=>unreachable!(),r=timeout(Duration::from_secs(20),check)=>r?}
}

#[tokio::test]
async fn a_matching_capture_spends_the_last_place_before_a_missing_start() -> Result<()> {
    let net = Network::new(None).unwrap();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    a.service.keep.refresh(offers(&[a.id()]));
    let (store, _rows) = enable(&a, &server)?;
    let saved = owc_store::SavedWant {
        name: "first".into(),
        pattern: server.pattern("resume.test/*"),
        from: server.pattern("resume.test/"),
        limit: 1,
        began: 10,
    };
    store.with_store(|s| s.save_want(&owc_store::WantRecord::Start(saved)))?;
    let next = prepare_capture(&store, &server.pattern("resume.test/next"), 11);
    store.with_store(|s| s.archive_group(&[next]))?;
    let check = async {
        loop {
            if let Some(end) = &store.with_store(|s| s.wants(SITE))?[0].1 {
                assert!(end.capped);
                assert!(server.log().await.is_empty());
                return Ok(());
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {_=a.service.run()=>unreachable!(),r=timeout(Duration::from_secs(10),check)=>r?}
}

#[tokio::test]
async fn a_submission_before_the_startup_claim_does_not_hide_older_work() -> Result<()> {
    submit_during_restart(true, false).await
}

#[tokio::test]
async fn a_submission_while_active_outlives_the_rebuilt_want() -> Result<()> {
    submit_during_restart(false, false).await
}

#[tokio::test]
async fn a_second_holder_finishes_a_new_submission_after_recovery() -> Result<()> {
    submit_during_restart(false, true).await
}

async fn submit_during_restart(before_claim: bool, fallback: bool) -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.protection.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &lookup).await;
    let starter = if fallback {
        let first = Peer::new(&net, &lookup).await;
        first.service.keep.refresh(offers(&[a.id(), first.id()]));
        Some(first)
    } else {
        None
    };
    let mut board = Vec::from_iter(starter.iter().map(Peer::id));
    board.push(a.id());
    let first = owc_store::SavedWant {
        name: "first".into(),
        pattern: server.pattern("resume.test/next"),
        from: server.pattern("resume.test/next"),
        limit: 1,
        began: 10,
    };
    a.attach()?
        .with_store(|s| s.save_want(&owc_store::WantRecord::Start(first)))?;
    let a = with_board(a, &board, &net, &lookup).await?;
    let (store, _rows) = enable(&a, &server)?;
    let peer = &a.service;
    let hold = peer
        .live_bytes
        .clone()
        .acquire_many_owned(crate::replication::LIVE_BYTES as u32)
        .await?;
    if before_claim {
        set_contribution(peer, SecretKey::generate().public(), 1);
        assert!(peer.network_view().catching_up);
    }
    let check = async {
        if !before_claim {
            while server.log().await.is_empty() {
                tokio::task::yield_now().await;
            }
        }
        let second = request(&server, "second")?;
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let release = async {
            assert!(matches!(
                rx.recv().await,
                Some(owc_crawl::Update::Saved { .. })
            ));
            if before_claim {
                let mut role = peer.keep.dispatch(SITE).subscribe();
                *peer.neighbours.lock().unwrap() = Default::default();
                peer.board_matched.notify_waiters();
                role.changed().await.unwrap();
            }
            drop(hold);
        };
        let sender = starter.as_ref().map_or(peer, |p| &p.service);
        if fallback {
            assert_eq!(peer.keep.holders(SITE)[1], a.id());
        }
        let (report, ()) = tokio::join!(sender.register(&second, tx), release);
        assert_eq!(report?.captured, 2);
        finished(&store, 2).await?;
        if fallback {
            assert!(peer.keep.may_write(SITE, a.id()).is_err());
        }
        Ok(())
    };
    tokio::select! {_=peer.run()=>unreachable!(),r=timeout(Duration::from_secs(10),check)=>r?}
}

struct HttpsPage(Logs);

impl crate::replication::crawl::Helper for HttpsPage {
    fn logs(&self) -> &Logs {
        &self.0
    }
    fn fetch_timeout(&self) -> Duration {
        Duration::from_secs(5)
    }
    fn ready(&self, _: &str) -> bool {
        true
    }
    fn borrow<'a>(
        &'a self,
        store: &'a CrawlStore,
        job: owc_crawl::work::Job,
        _: owc_fetcher::fetch::CaptureClock,
    ) -> owc_crawl::archival::Pending<'a, Result<crate::replication::dispatcher::Visit>> {
        Box::pin(async move {
            assert_eq!(job.address.as_str(), "https://example.test/");
            let mut record = CaptureRecord::new(job.address.as_str(), 12, "");
            record.follows = job.follows.map(Into::into);
            record.http_status = Some(200);
            let signed = store.with_store(|s| s.prepare(record, None, None))?;
            let mut bytes = serde_json::to_vec(&serde_json::json!({
                "crawl":"", "attempt":1, "address":job.address, "observed_at_millis":0,
                "status":200, "id":signed.id(), "archive":"NotKept", "count":0
            }))?;
            bytes.push(b'\n');
            Ok((
                owc_crawl::work::ResultPage::decode(&bytes)?,
                signed,
                owc_fetcher::rate::Outcome::Answered(Duration::ZERO),
            ))
        })
    }
}

#[tokio::test]
async fn a_restart_follows_an_html_refresh_to_https() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let board = [a.id()];
    let site = "example.test";
    let start = "http://example.test/";
    let store = a.attach()?;
    let saved = owc_store::SavedWant {
        name: "first".into(),
        pattern: format!("{start}*"),
        from: start.into(),
        limit: 2,
        began: 10,
    };
    store.with_store(|s| s.save_want(&owc_store::WantRecord::Start(saved)))?;
    let mut record = CaptureRecord::new(start, 11, "");
    record.http_status = Some(200);
    record.format = Some("html".into());
    let body = br#"<meta http-equiv="refresh" content="0;url=https://example.test/">"#;
    let page = store.with_store(|s| s.prepare(record, Some(body), Some(body)))?;
    let id = page.id();
    store.with_store(|s| s.archive_group(&[page]))?;
    drop(store);
    let a = with_board(a, &board, &net, &lookup).await?;
    assert!(
        a.service
            .helper
            .set(Box::new(HttpsPage(Default::default())))
            .is_ok()
    );
    let (store, _rows) = writer(&a.service, None)?;
    let check = async {
        while store.with_store(|s| s.wants(site))?[0].1.is_none() {
            tokio::task::yield_now().await;
        }
        let pages = store.with_store(|s| s.records(&Part::whole_site(site)))?;
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[1].record.url, "https://example.test/");
        assert_eq!(pages[1].record.follows, Some(id.into()));
        Ok(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),r=timeout(Duration::from_secs(10),check)=>r?}
}

#[tokio::test]
async fn handback_to_the_returning_writer() -> Result<()> {
    handback(true, Finish::Later).await
}

#[tokio::test]
async fn handback_to_a_new_first_holder() -> Result<()> {
    handback(false, Finish::Later).await
}

#[tokio::test]
async fn handback_with_a_last_end_note_lends_nothing() -> Result<()> {
    handback(true, Finish::During).await
}

#[tokio::test]
async fn handback_after_the_last_end_note_lends_nothing() -> Result<()> {
    handback(true, Finish::Before).await
}

#[derive(PartialEq)]
enum Finish {
    Before,
    During,
    Later,
}

async fn handback(returning: bool, finish: Finish) -> Result<()> {
    let ended = finish != Finish::Later;
    use owc_store::WantRecord;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let board = [a.id(), b.id(), c.id()];
    a.service.keep.refresh(offers(&board));
    let (b, c) = if a.service.keep.holders(SITE)[1] == b.id() {
        (b, c)
    } else {
        (c, b)
    };
    let before = offers(&[b.id(), c.id()]);
    for p in [&b, &c] {
        p.service.keep.refresh(before.clone());
    }
    let (middle, _br) = enable(&b, &server)?;
    let (last, _cr) = writer(&c.service, None)?;
    let saved = owc_store::SavedWant {
        name: "first".into(),
        pattern: server.pattern("resume.test/next"),
        from: server.pattern("resume.test/next"),
        limit: 1,
        began: 10,
    };
    let append = |store: &CrawlStore, n| {
        let page = prepare_capture(store, &server.pattern(&format!("resume.test/{n}")), n);
        store.with_store(|s| s.archive_group(&[page]))
    };
    let original = a.attach()?;
    original.with_store(|s| s.save_want(&WantRecord::Start(saved.clone())))?;
    for n in 11..=18 {
        append(&original, n)?;
    }
    let (eight, mut input) = original.with_store(|s| s.open_bytes(SITE))?.unwrap();
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut input, &mut bytes)?;
    middle.with_store(|s| s.follow(SITE, eight, 0, &bytes))?;
    append(&original, 19)?;
    drop(original);
    a.router.shutdown().await?;
    let hold = b
        .service
        .live_bytes
        .clone()
        .acquire_many_owned(crate::replication::LIVE_BYTES as u32)
        .await?;
    let check = async {
        while server.log().await.is_empty() {
            tokio::task::yield_now().await;
        }
        assert!(middle.with_store(|s| s.took_over(eight))?);
        append(&middle, 20)?;
        let next = middle.with_store(|s| s.open_archive(SITE)).unwrap();
        b.service.keep.written(SITE);
        let mut receipts = b.service.keep.receipts(SITE);
        drop(receipts.wait_for(|r| r.get(&c.id()) == Some(&next)).await?);
        let a = if returning {
            with_board(a, &board, &net, &lookup).await?
        } else {
            let new = Peer::new(&net, &lookup).await;
            new.service
                .keep
                .refresh(offers(&[new.id(), b.id(), c.id()]));
            new
        };
        let (source, _ar) = enable(&a, &server)?;
        let board = offers(&[a.id(), b.id(), c.id()]);
        let report = owc_crawl::Report {
            captured: 0,
            ending: owc_crawl::Ending::Finished,
        };
        if finish == Finish::Before {
            b.service.end_want(&saved, &report).await?;
        }
        let gate = a.service.keep.acceptance.lock().await;
        c.service.keep.refresh(board.clone());
        b.service.keep.refresh(board);
        let verify = async {
            if finish != Finish::Before {
                while source.with_store(|s| s.open_archive(SITE)) != Some(next) {
                    tokio::task::yield_now().await;
                }
                b.service.keep.may_write(SITE, b.id())?;
                assert!(source.with_store(|s| s.wants(SITE))?[0].1.is_none());
                if finish == Finish::During {
                    b.service.end_want(&saved, &report).await?;
                }
            }
            drop(gate);
            finished(&source, 1).await?;
            let sealed = |s: &mut Store| {
                s.sealed_archives(SITE)
                    .unwrap()
                    .iter()
                    .any(|f| f.id == next.id)
            };
            super::ends::wait_for(&source, sealed).await?;
            assert!(b.service.keep.may_write(SITE, b.id()).is_err());
            drop(hold);
            finished(&last, 1).await?;
            super::ends::wait_for(&last, sealed).await?;
            for store in [&source, &middle, &last] {
                let files = store.with_store(|s| s.sealed_archives(SITE))?;
                assert!(files.contains(&eight) && files.iter().any(|f| f.id == next.id));
                assert_eq!(
                    store
                        .with_store(|s| s.records(&Part::whole_site(SITE)))?
                        .len(),
                    if ended { 9 } else { 10 }
                );
            }
            assert_eq!(server.log().await.len(), if ended { 1 } else { 2 });
            Ok(())
        };
        tokio::select! {_=a.service.run()=>unreachable!(),r=verify=>r}
    };
    tokio::select! {_=b.service.run()=>unreachable!(),_=c.service.run()=>unreachable!(),r=timeout(Duration::from_secs(15),check)=>r?}
}

#[tokio::test]
async fn handback_of_a_live_submission_waits_for_acceptance() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let board = offers(&[a.id(), b.id()]);
    a.service.keep.refresh(board.clone());
    b.service.keep.refresh(offers(&[b.id()]));
    let (first, _ar) = enable(&a, &server)?;
    let (second, _br) = enable(&b, &server)?;
    let (tx, mut updates) = tokio::sync::mpsc::channel(8);
    let request = request(&server, "live")?;
    let hold = b
        .service
        .live_bytes
        .clone()
        .acquire_many_owned(crate::replication::LIVE_BYTES as u32)
        .await?;
    let check = async {
        let join = async {
            assert!(matches!(
                updates.recv().await,
                Some(owc_crawl::Update::Saved { .. })
            ));
            let gate = a.service.keep.acceptance.lock().await;
            b.service.keep.refresh(board);
            b.service.keep.may_write(SITE, b.id())?;
            while first.with_store(|s| s.wants(SITE))?.is_empty() {
                tokio::task::yield_now().await;
            }
            b.service.keep.may_write(SITE, b.id())?;
            drop(gate);
            finished(&first, 1).await?;
            assert!(b.service.keep.may_write(SITE, b.id()).is_err());
            drop(hold);
            finished(&second, 1).await
        };
        let (result, joined) = tokio::join!(b.service.register(&request, tx), join);
        joined?;
        assert!(result.is_err());
        Ok(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(),r=timeout(Duration::from_secs(15),check)=>r?}
}

#[tokio::test]
async fn interrupted_handback_before_acceptance() -> Result<()> {
    interrupted_handback(false).await
}

#[tokio::test]
async fn interrupted_handback_after_acceptance() -> Result<()> {
    interrupted_handback(true).await
}

async fn interrupted_handback(accepted: bool) -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.protection.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let board = offers(&[a.id(), b.id()]);
    a.service.keep.refresh(board.clone());
    b.service.keep.refresh(offers(&[b.id()]));
    let (first, _ar) = enable(&a, &server)?;
    let (second, _br) = enable(&b, &server)?;
    let (tx, mut updates) = tokio::sync::mpsc::channel(8);
    let request = request(&server, "live")?;
    let interrupt = async {
        loop {
            if matches!(updates.recv().await.unwrap(), owc_crawl::Update::Page(_)) {
                break;
            }
        }
        let file = second.with_store(|s| s.open_archive(SITE)).unwrap();
        let gate = a.service.keep.acceptance.lock().await;
        let (ready, reached) = tokio::sync::oneshot::channel();
        let (resume, wait) = tokio::sync::oneshot::channel();
        if accepted {
            *a.service.keep.final_comparison.lock().unwrap() = Some((ready, wait));
        }
        b.service.keep.refresh(board);
        super::ends::wait_for(&first, |s| s.open_archive(SITE) == Some(file)).await?;
        assert!(first.with_store(|s| s.wants(SITE))?[0].1.is_none());
        b.service.keep.may_write(SITE, b.id())?;
        if accepted {
            drop(gate);
            reached.await?;
            assert!(
                second
                    .with_store(|s| s.sealed_archives(SITE))?
                    .contains(&file)
            );
            b.router.shutdown().await?;
            resume.send(()).unwrap();
        } else {
            b.router.shutdown().await?;
            drop(gate);
        }
        Ok::<_, anyhow::Error>(())
    };
    let check = async {
        let run = async { tokio::join!(b.service.register(&request, tx), b.service.run()) };
        tokio::select! { _=run=>unreachable!(), r=interrupt=>r? }
        finished(&first, 1).await?;
        once(&server).await;
        Ok(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),r=timeout(Duration::from_secs(20),check)=>r?}
}

#[tokio::test]
async fn split_dispatchers_both_finish_and_status_counts_the_shared_front_page_once() -> Result<()>
{
    let mut net = Network::new(None).unwrap();
    net.protection.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let board = [a.id(), b.id()];
    for p in [&a, &b] {
        p.service.keep.refresh(offers(&board));
    }
    {
        let (store, _rows) = enable(&a, &server)?;
        let _copy = b.attach()?;
        timeout(
            Duration::from_secs(10),
            front(&a, &store, &server, Some(&b)),
        )
        .await??;
    }
    let a = with_board(a, &board[..1], &net, &lookup).await?;
    let c = Peer::new(&net, &lookup).await;
    let other = [b.id(), c.id()];
    let b = with_board(b, &other, &net, &lookup).await?;
    c.service.keep.refresh(offers(&other));
    let _copy = c.attach()?;
    let (left, _ar) = enable(&a, &server)?;
    let (right, _br) = enable(&b, &server)?;
    let check = async { tokio::try_join!(finished(&left, 1), finished(&right, 1)) };
    tokio::select! {_=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(),r=timeout(Duration::from_secs(15),check)=>r??};
    let log = server.log().await;
    assert_eq!(
        log.iter()
            .map(|r| r["target"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["/", "/next", "/next"]
    );
    for p in [&a, &b] {
        p.service.keep.refresh(offers(&board));
    }
    let answer = a.service.want_status("resume.test/first").await?;
    assert!(answer.contains("3 captures, 1 over limit"), "{answer}");
    Ok(())
}

#[tokio::test]
async fn returning_to_first_place_resumes_a_sealed_want() -> Result<()> {
    return_to_first(true).await
}

#[tokio::test]
async fn returning_to_first_place_resumes_a_followed_want() -> Result<()> {
    return_to_first(false).await
}

async fn return_to_first(seal: bool) -> Result<()> {
    let net = Network::new(None).unwrap();
    let server = TestServer::start().await;
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let peer = &a.service;
    peer.keep.refresh(offers(&[b.id()]));
    let (store, _rows) = enable(&a, &server)?;
    let running = peer.keep.run(peer);
    tokio::pin!(running);
    assert!(futures::poll!(&mut running).is_pending());
    let saved = owc_store::SavedWant {
        name: "first".into(),
        pattern: server.pattern("resume.test/*"),
        from: server.pattern("resume.test/"),
        limit: 3,
        began: 10,
    };
    let old = Peer::new(&net, &lookup).await;
    let source = old.attach()?;
    source.with_store(|s| s.save_want(&owc_store::WantRecord::Start(saved)))?;
    let (file, mut input) = source.with_store(|s| s.open_bytes(SITE))?.unwrap();
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut input, &mut bytes)?;
    store.with_store(|s| s.follow(SITE, file, 0, &bytes))?;
    if seal {
        store.with_store(|s| s.seal_site(SITE))?;
    }
    let _copy = b.attach()?;
    let board = offers(&[a.id(), b.id()]);
    b.service.keep.refresh(board.clone());
    peer.keep.refresh(board);
    tokio::select! {_=running=>unreachable!(),r=timeout(Duration::from_secs(10),finished(&store,1))=>r??}
    once(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_rejected_write_after_handback_does_not_pass_the_site_on() -> Result<()> {
    let net = Network::new(None).unwrap();
    let server = TestServer::start().await;
    let b = Peer::new(&net, &MemoryLookup::new()).await;
    let peer = &b.service;
    peer.keep
        .refresh(offers(&[SecretKey::generate().public(), b.id()]));
    let request = request(&server, "first")?;
    let work = owc_crawl::frontier::Resumed {
        saved: owc_store::SavedWant {
            name: "first".into(),
            pattern: server.pattern("resume.test/*"),
            from: server.pattern("resume.test/"),
            limit: 2,
            began: 10,
        },
        want: peer.keep.frontier(SITE)?.register(&request, true)?,
        request,
        links: Vec::new(),
    };
    assert!(peer.keep.may_write(SITE, b.id()).is_err());
    assert!(peer.resume_wants(vec![work]).await.is_err());
    peer.keep.refresh(offers(&[b.id()]));
    peer.keep.may_write(SITE, b.id())?;
    Ok(())
}

#[tokio::test]
async fn a_failing_second_holder_offers_the_site_to_the_first() -> Result<()> {
    let net = Network::new(None).unwrap();
    let server = TestServer::start().await;
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let (first, _ar) = enable(&a, &server)?;
    let (_second, _br) = enable(&b, &server)?;
    let saved = owc_store::WantRecord::Start(owc_store::SavedWant {
        name: "first".into(),
        pattern: server.pattern("resume.test/*"),
        from: server.pattern("resume.test/"),
        limit: 2,
        began: 10,
    });
    first.with_store(|s| s.save_want(&saved))?;
    let peer = &b.service;
    peer.keep.refresh(offers(&[b.id()]));
    let running = peer.run();
    tokio::pin!(running);
    assert!(futures::poll!(&mut running).is_pending());
    peer.keep.save_record(peer, saved).await?;
    let board = offers(&[a.id(), b.id()]);
    a.service.keep.refresh(board.clone());
    peer.keep.refresh(board);
    let mut role = a.service.keep.dispatch(SITE).subscribe();
    assert!(peer.keep.fail_if_writer(SITE, b.id()));
    tokio::select! {_=running=>unreachable!(),r=timeout(Duration::from_secs(5),role.changed())=>r??}
    Ok(())
}
