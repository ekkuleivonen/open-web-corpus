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
                        disk_bytes: Some(0),
                        ..Default::default()
                    }
                    .save(b.dir.path())?;
                }
                Limits {
                    disk_bytes: Some(0),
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
