use super::*;

const SITE: &str = "resume.test";

fn enable(peer: &Peer, server: &TestServer) -> Result<(Arc<CrawlStore>, RowsBuilder)> {
    peer.service.enable_crawling(Arc::new(server.fetcher()));
    writer(&peer.service, None)
}

fn dispatched(peer: &RunningPeer, site: &str) -> bool {
    peer.keep
        .pace(site, peer.policy.site_requests_per_second)
        .snapshot()
        .0
        != 0
}

fn request(server: &TestServer) -> Result<CrawlRequest> {
    Ok(CrawlRequest {
        pattern: Pattern::parse(&server.pattern("resume.test/*"))?,
        from: None,
        limit: 2,
    })
}

async fn saved_name(
    rx: &mut tokio::sync::mpsc::Receiver<owc_crawl::Update>,
    site: &str,
) -> Result<String> {
    while let Some(update) = rx.recv().await {
        if let owc_crawl::Update::Saved { name, .. } = update {
            return Ok(name
                .strip_prefix(&format!("{site}/"))
                .ok_or_else(|| anyhow::anyhow!("unexpected crawl key"))?
                .to_owned());
        }
    }
    anyhow::bail!("missing saved update")
}

async fn wait(peer: &Peer, site: &str, name: &str, count: u64, ended: bool) -> Result<()> {
    loop {
        if peer
            .service
            .local_dispatch(site, name)
            .await?
            .is_some_and(|c| c.checkpoint.matched == count && c.end.is_some() == ended)
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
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
async fn failed_and_cancelled_starts_give_back_their_place_in_the_crawl_list() -> Result<()> {
    let lookup = MemoryLookup::new();
    let peer = Peer::new(&Network::new(None).unwrap(), &lookup).await;
    let server = TestServer::start().await;
    let request = request(&server)?;
    let silent = SecretKey::generate().public();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    lookup.add_endpoint_info(EndpointAddr::new(silent).with_ip_addr(socket.local_addr()?));
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    for _ in 0..=1024 {
        peer.service.keep.refresh(offers(&[silent]));
        assert!(futures::poll!(Box::pin(peer.service.register(&request, tx.clone()))).is_pending());
        peer.service.keep.refresh(offers(&[]));
        let error = peer
            .service
            .register(&request, tx.clone())
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "no dispatcher for resume.test");
    }
    assert!(peer.service.crawls.keys().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_crawl_started_in_the_future_can_finish_without_misdating_captures() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let peer = Peer::new(&net, &lookup).await;
    peer.service.keep.refresh(offers(&[peer.id()]));
    let (store, _rows) = enable(&peer, &server)?;
    let request = request(&server)?;
    let began = peer.service.dispatcher_date()? + 26 * 3600 * 1_000_000_000;
    let name = format!("{:032x}", 1);
    let state = peer.service.new_dispatch(owc_store::SavedCrawl {
        name: name.clone(),
        pattern: request.pattern.to_string(),
        from: request.starting_address().to_string(),
        limit: request.limit,
        began,
    });
    peer.service.save_dispatch(&state).await?;
    let check = async {
        wait(&peer, SITE, &name, 2, true).await?;
        let saved = peer.service.local_dispatch(SITE, &name).await?.unwrap();
        assert_eq!(saved.end.unwrap().ended, began);
        assert!(saved.checkpoint.clock < began);
        let pages = store.with_store(|s| s.captures(&Segment::from_key(SITE)))?;
        assert_eq!(pages.len(), 2);
        assert!(pages.iter().all(|page| page.record.observed_at < began));
        anyhow::Ok(())
    };
    tokio::select! {_=peer.service.run()=>unreachable!(),r=timeout(Duration::from_secs(10),check)=>r?}
}

#[tokio::test]
async fn alone_after_restart() -> Result<()> {
    resume_alone(false, 26 * 3600).await
}

#[tokio::test]
async fn a_damaged_crawl_list_does_not_stop_or_repeat_a_saved_crawl() -> Result<()> {
    resume_alone(true, 26 * 3600).await
}

#[tokio::test]
async fn a_small_step_back_keeps_the_site_date_after_restart() -> Result<()> {
    resume_alone(false, 240).await
}

async fn resume_alone(damaged: bool, seconds: i64) -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.test_settings.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &lookup).await;
    let board = [a.id()];
    a.service.keep.refresh(offers(&board));
    let name = {
        let (_store, _rows) = enable(&a, &server)?;
        let request = request(&server)?;
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let service = a.service.run();
        tokio::pin!(service);
        let run = a.service.register(&request, tx);
        tokio::pin!(run);
        let name = tokio::select! {
            _ = &mut service => unreachable!(),
            r = &mut run => panic!("early end {r:?}"),
            r = timeout(Duration::from_secs(10), saved_name(&mut rx, SITE)) => r??,
        };
        tokio::select! {
            _ = &mut service => unreachable!(),
            r = &mut run => panic!("early end {r:?}"),
            r = timeout(Duration::from_secs(10), wait(&a, SITE, &name, 1, false)) => r??,
        }
        name
    };
    let mut saved = a.service.local_dispatch(SITE, &name).await?.unwrap();
    let ahead = seconds * 1_000_000;
    saved.checkpoint.clock += ahead * 1000;
    saved.checkpoint.next_at += ahead;
    for release in &mut saved.checkpoint.releases {
        *release += ahead;
    }
    a.service.commit_dispatch(&saved, &board).await?;
    if damaged {
        fs::write(a.dir.path().join("crawls.json"), b"[")?;
    }
    let a = with_board(a, &board, &net, &lookup).await?;
    let (store, _rows) = enable(&a, &server)?;
    let check = async {
        wait(&a, SITE, &name, 2, true).await?;
        if damaged {
            assert!(a.service.list_crawls().await?.is_empty());
            let error = a
                .service
                .crawl_status(&format!("{SITE}/{name}"))
                .await
                .unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<owc_control::ControlError>()
                    .unwrap()
                    .error_code(),
                owc_control::ErrorCode::CrawlStatusLost
            );
            let kept = fs::read_dir(a.dir.path())?
                .flatten()
                .find(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("crawls.damaged-")
                })
                .unwrap()
                .path();
            assert_eq!(fs::read(&kept)?, b"[");
            assert!(
                a.doctor()
                    .await?
                    .problems
                    .iter()
                    .any(|p| p.detail.contains(kept.to_str().unwrap()))
            );
            return Ok(());
        }
        let key = format!("{SITE}/{name}");
        while a.service.crawl_status(&key).await?.ready_captures != 2 {
            tokio::task::yield_now().await;
        }
        let status = a.service.crawl_status(&key).await?;
        assert_eq!(status.captures, 2);
        let pages = store.with_store(|s| s.captures(&Segment::from_key(SITE)))?;
        assert_eq!(pages.len(), 2);
        if seconds == 240 {
            assert_eq!(pages[1].record.observed_at, saved.checkpoint.clock);
            assert_eq!(status.ended, Some(saved.checkpoint.clock));
        } else {
            assert!(status.ended.unwrap() < saved.checkpoint.clock);
            assert!(
                pages
                    .iter()
                    .all(|page| page.record.observed_at < saved.checkpoint.clock)
            );
        }
        assert!(status.ended.is_some() && !status.last_known && !status.ready_last_known);
        anyhow::Ok(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),r=timeout(Duration::from_secs(10),check)=>r??}
    once(&server).await;
    Ok(())
}

#[tokio::test]
async fn starting_a_crawl_does_not_wait_for_a_sleeping_dispatcher() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Peer::new(&net, &lookup).await;
    let starter = Peer::new(&net, &lookup).await;
    let silent = SecretKey::generate().public();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    lookup.add_endpoint_info(EndpointAddr::new(silent).with_ip_addr(socket.local_addr()?));
    let board = offers(&[first.id(), silent]);
    for p in [&first, &starter] {
        p.service.keep.refresh(board.clone());
    }
    let site = (0..)
        .map(|i| format!("site-{i}.test"))
        .find(|site| first.service.keep.dispatchers(site)[0] == first.id())
        .unwrap();
    let server = TestServer::start().await;
    let (_store, _rows) = enable(&first, &server)?;
    let request = CrawlRequest {
        pattern: Pattern::parse(&server.pattern(&format!("{site}/*")))?,
        from: None,
        limit: 1,
    };
    let (tx, mut updates) = tokio::sync::mpsc::channel(8);
    tokio::select! {
        _ = first.service.run() => unreachable!(),
        result = starter.service.register(&request, tx) => panic!("no receipt: {result:?}"),
        update = timeout(protocol::HANDSHAKE / 2, updates.recv()) => {
            assert!(matches!(update?, Some(owc_crawl::Update::Saved {
                copies: 1, holders: 2, local: false, ..
            })));
        }
    }
    Ok(())
}

async fn two_fetchers(
    limits: owc_fetcher::Limits,
    own_cores: u64,
    own_noted: bool,
    check: impl AsyncFnOnce(&Peer, &Peer, &TestServer) -> Result<()>,
) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let own = Peer::new(&net, &lookup).await;
    let noted = Peer::new(&net, &lookup).await;
    let mut board = offers(&[own.id(), noted.id()]);
    board[0].no_answer = own_noted;
    board[1].no_answer = true;
    let mut stores = Vec::new();
    for (peer, cores) in [(&own, own_cores), (&noted, 2)] {
        peer.service.keep.refresh(board.clone());
        peer.service
            .enable_crawling(Arc::new(server.fetcher_with(limits)));
        stores.push(writer(&peer.service, None)?);
        let capacity = crate::contribution::Capacity::controlled(cores * 2000, 8 << 30);
        assert!(peer.service.capacity.set(capacity).is_ok());
    }
    tokio::select! {
        _ = own.service.run() => unreachable!(),
        _ = noted.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(30), check(&own, &noted, &server)) => result?,
    }
}

async fn fetch_page(own: &Peer, server: &TestServer, page: &str) -> Result<()> {
    let address = server.url(&format!("{SITE}/{page}"));
    let job = owc_crawl::work::Job {
        address: address.clone(),
        linked: address,
        crawl: String::new(),
        follows: None,
        segment: 0,
        render_hint: None,
    };
    own.service.visit(job, true, &Default::default()).await?;
    Ok(())
}

fn fill(peer: &Peer) -> Vec<crawl::FetchPermit<'_>> {
    let limit = crawl::fetch_concurrency(&peer.service.capacity().unwrap());
    (0..limit)
        .map(|_| peer.service.fetching.try_acquire(limit).unwrap())
        .collect()
}

fn loans(peer: &Peer) -> usize {
    let loans = &peer.service.keep.loans;
    loans.load(std::sync::atomic::Ordering::Relaxed)
}

#[tokio::test]
async fn a_page_waits_for_a_full_fetcher_and_never_goes_to_one_with_a_note() -> Result<()> {
    two_fetchers(Default::default(), 2, false, async |own, noted, server| {
        let full = fill(own);
        let release = async {
            tokio::time::sleep(protocol::HANDSHAKE + Duration::from_secs(1)).await;
            drop(full);
        };
        tokio::join!(fetch_page(own, server, "waits"), release).0?;
        assert_eq!(loans(noted), 0);
        let _full = fill(own);
        let back = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            own.service.keep.refresh(offers(&[own.id(), noted.id()]));
        };
        tokio::join!(fetch_page(own, server, "comes-back"), back).0?;
        assert_eq!(loans(noted), 1);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_page_goes_to_a_fetcher_with_a_note_when_no_other_can_fetch() -> Result<()> {
    for (own_cores, own_noted) in [(0, false), (0, true)] {
        let limits = owc_fetcher::Limits::default();
        two_fetchers(limits, own_cores, own_noted, async |own, noted, server| {
            fetch_page(own, server, "only-one").await?;
            assert_eq!(loans(noted), 1);
            Ok(())
        })
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_page_stops_waiting_for_a_fetcher_that_stays_full() -> Result<()> {
    let limits = owc_fetcher::Limits {
        connect: Duration::from_millis(150),
        response: Duration::from_millis(200),
        ..Default::default()
    };
    two_fetchers(limits, 2, false, async |own, noted, server| {
        let _full = fill(own);
        let error = fetch_page(own, server, "stays-full").await.unwrap_err();
        assert!(error.is::<owc_crawl::Waiting>());
        assert_eq!(loans(noted), 0);
        Ok(())
    })
    .await
}

async fn dispatchers() -> Result<[Peer; 3]> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let mut peers = [
        Peer::new(&net, &lookup).await,
        Peer::new(&net, &lookup).await,
        Peer::new(&net, &lookup).await,
    ];
    let keep = &peers[0].service.keep;
    keep.refresh(offers(&peers.each_ref().map(Peer::id)));
    let order = keep.dispatchers(SITE);
    peers.sort_by_key(|p| order.iter().position(|id| *id == p.id()));
    let [first, _, last] = &peers;
    let board = offers(&[last.id(), first.id()]);
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
    }
    assert_eq!(
        first.service.keep.dispatchers(SITE),
        [first.id(), last.id()]
    );
    assert_eq!(first.service.keep.archivers(SITE), [last.id(), first.id()]);
    Ok(peers)
}

#[tokio::test]
async fn a_crawl_reaches_its_limit_without_a_second_dispatcher_reply() -> Result<()> {
    let [first, _, last] = dispatchers().await?;
    let server = TestServer::start().await;
    let (_store, _rows) = enable(&first, &server)?;
    let _archive = last.attach()?;
    let _held = last.service.reply_gate.lock().await;
    let work = async {
        let (tx, mut updates) = tokio::sync::mpsc::channel(8);
        let mut request = request(&server)?;
        request.limit = 1;
        let report = first.service.register(&request, tx).await?;
        assert_eq!(report.captured, request.limit);
        assert_eq!(report.ending, owc_crawl::Ending::Capped);
        last.service.reached_gate.notified().await;
        let mut counts = Vec::new();
        let mut key = None;
        while let Some(update) = updates.recv().await {
            if let owc_crawl::Update::Saved {
                name,
                copies,
                holders,
                ..
            } = update
            {
                key = Some(name);
                counts.push((copies, holders));
            }
        }
        assert_eq!(counts, [(1, 2)]);
        let status = first.service.crawl_status(&key.unwrap()).await?;
        assert_eq!(status.captures, 1);
        assert_eq!(server.log().await.len(), 1);
        Ok(())
    };
    tokio::select! {
        _ = first.service.run() => unreachable!(),
        _ = last.service.run() => unreachable!(),
        result = timeout(protocol::HANDSHAKE, work) => result?,
    }
}

#[tokio::test]
async fn the_starter_sees_the_second_dispatcher_save_without_another_checkpoint() -> Result<()> {
    let [first, starter, last] = dispatchers().await?;
    let server = TestServer::start().await;
    let (_store, _rows) = enable(&first, &server)?;
    let _archive = last.attach()?;
    let held = last.service.reply_gate.lock().await;
    let pause = last
        .service
        .live_bytes
        .acquire_many(LIVE_BYTES as u32)
        .await?;
    let work = async {
        let (tx, mut updates) = tokio::sync::mpsc::channel(8);
        let request = request(&server)?;
        let run = starter.service.register(&request, tx);
        let observe = async {
            let name = match updates.recv().await {
                Some(owc_crawl::Update::Saved {
                    name,
                    copies: 1,
                    holders: 2,
                    local: false,
                }) => name.strip_prefix(&format!("{SITE}/")).unwrap().to_owned(),
                other => panic!("unexpected update: {other:?}"),
            };
            last.service.reached_gate.notified().await;
            drop(held);
            assert!(matches!(
                updates.recv().await,
                Some(owc_crawl::Update::Saved {
                    copies: 2,
                    holders: 2,
                    local: false,
                    ..
                })
            ));
            name
        };
        tokio::pin!(run);
        let name = tokio::select! {
            result = &mut run => panic!("ended before the second copy: {result:?}"),
            name = observe => name,
        };
        wait(&last, SITE, &name, 0, false).await?;
        drop(pause);
        assert_eq!(run.await?.captured, request.limit);
        Ok(())
    };
    tokio::select! {
        _ = first.service.run() => unreachable!(),
        _ = last.service.run() => unreachable!(),
        result = timeout(protocol::HANDSHAKE, work) => result?,
    }
}

#[tokio::test]
async fn an_ended_crawl_reaches_a_returning_dispatcher_then_a_new_higher_rank() -> Result<()> {
    let [first, middle, last] = dispatchers().await?;
    let server = TestServer::start().await;
    let (_store, _rows) = enable(&first, &server)?;
    let version = &last.service.requests.other_version;
    version.store(true, Ordering::Relaxed);
    let work = async {
        let (tx, mut updates) = tokio::sync::mpsc::channel(8);
        let request = request(&server)?;
        assert_eq!(first.service.register(&request, tx).await?.captured, 2);
        let name = saved_name(&mut updates, SITE).await?;
        let saved = first.service.local_dispatch(SITE, &name).await?;
        assert!(saved.as_ref().unwrap().end.is_some());
        assert!(last.service.local_dispatch(SITE, &name).await?.is_none());
        version.store(false, Ordering::Relaxed);
        connect(&first.service, last.id());
        first.service.changed.notify_one();
        wait(&last, SITE, &name, 2, true).await?;
        assert_eq!(last.service.local_dispatch(SITE, &name).await?, saved);
        let order = [first.id(), middle.id(), last.id()];
        for peer in [&middle, &last, &first] {
            peer.service.keep.refresh(offers(&order));
        }
        assert_eq!(first.service.keep.dispatchers(SITE), order);
        wait(&middle, SITE, &name, 2, true).await?;
        assert_eq!(middle.service.local_dispatch(SITE, &name).await?, saved);
        once(&server).await;
        Ok(())
    };
    tokio::select! {
        _ = first.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(10), work) => result?,
    }
}

struct World {
    stores: Vec<(Arc<CrawlStore>, RowsBuilder)>,
    peers: Vec<Peer>,
    board: Vec<owc_ranking::Offer<String>>,
    server: TestServer,
}

impl World {
    async fn new() -> Result<Self> {
        Self::on_network(Network::new(None).unwrap()).await
    }

    async fn on_network(mut net: Network) -> Result<Self> {
        net.test_settings.site_requests_per_second = 1.try_into()?;
        let lookup = MemoryLookup::new();
        let server = TestServer::start().await;
        let mut peers = Vec::new();
        let mut stores = Vec::new();
        for n in [4, 5, 6, 7, 8, 9] {
            let peer = Peer::open(
                &net,
                &lookup,
                tempfile::tempdir()?,
                SecretKey::from_bytes(&[n; 32]),
            )
            .await;
            assert!(
                peer.service
                    .capacity
                    .set(Capacity::controlled(8000, 4 << 30))
                    .is_ok()
            );
            stores.push(enable(&peer, &server)?);
            peers.push(peer);
        }
        let mut board = offers(&peers.iter().map(Peer::id).collect::<Vec<_>>());
        for offer in &mut board[..3] {
            offer.storage = 1 << 55;
            offer.cpu_millicores = 0;
        }
        for p in &peers {
            p.service.keep.refresh(board.clone());
        }
        Ok(Self {
            peers,
            stores,
            board,
            server,
        })
    }
    fn peer(&self, id: EndpointId) -> &Peer {
        self.peers.iter().find(|p| p.id() == id).unwrap()
    }
    fn keep(&self) -> &keep::Keep {
        &self.peers[0].service.keep
    }
    async fn run(&self, except: Option<EndpointId>) {
        futures::future::join_all(
            self.peers
                .iter()
                .filter(|p| Some(p.id()) != except)
                .map(|p| p.service.run()),
        )
        .await;
    }
    async fn captures(&self, site: &str, count: usize) -> Result<()> {
        let initial_index = owc_ranking::choose(
            &owc_ranking::ranking_for(
                &self.board.clone().into(),
                owc_ranking::Job::Index,
                site.as_bytes(),
            ),
            |taken| taken.len() >= 3,
            |_| true,
        );
        for (p, (store, _)) in self.peers.iter().zip(&self.stores) {
            if self.keep().archivers(site).contains(&p.id()) {
                ends::wait_for(store, |s| {
                    s.captures(&Segment::from_key(site))
                        .is_ok_and(|pages| pages.len() == count)
                })
                .await?;
            } else if !self.keep().indexers(site).contains(&p.id())
                && !initial_index.iter().any(|id| id == &p.id().to_string())
            {
                assert!(!store.with_store(|s| s.has_site(site)));
                assert!(!p.dir.path().join("archive").exists());
            }
        }
        Ok(())
    }
}

#[tokio::test]
async fn archivers_receive_captures_and_the_first_free_fetcher_signs() -> Result<()> {
    let world = World::new().await?;
    let site = "other.test";
    let ranks = world.keep().dispatchers(site);
    let work = async {
        for (n, refuse) in [false, true].into_iter().enumerate() {
            let (url, fetch) = (n * 1000..)
                .find_map(|i| {
                    let url = world.server.url(&format!("other.test/item/{i}"));
                    let fetch = world.keep().fetch_ranking(url.as_str().as_bytes());
                    (fetch[2] == ranks[0]).then_some((url, fetch))
                })
                .unwrap();
            let first = &world.peer(fetch[0]).service;
            let before = first.keep.loans.load(std::sync::atomic::Ordering::Relaxed);
            let _guards: Vec<_> = if refuse {
                let limit = crawl::fetch_concurrency(&first.capacity()?);
                (0..limit)
                    .map(|_| first.fetching.try_acquire(limit).unwrap())
                    .collect()
            } else {
                Vec::new()
            };
            let request = CrawlRequest {
                pattern: Pattern::parse(url.as_str())?,
                from: None,
                limit: 1,
            };
            let (tx, mut rx) = tokio::sync::mpsc::channel(8);
            assert_eq!(
                world.peers[0]
                    .service
                    .register(&request, tx)
                    .await?
                    .captured,
                1
            );
            let name = saved_name(&mut rx, site).await?;
            assert_eq!(
                first.keep.loans.load(std::sync::atomic::Ordering::Relaxed),
                before + 1
            );
            world.captures(site, n + 1).await?;
            for (p, (store, _)) in world.peers.iter().zip(&world.stores) {
                if ranks.contains(&p.id()) {
                    loop {
                        if let Some(c) = p.service.local_dispatch(site, &name).await?
                            && c.end.is_some()
                        {
                            assert_eq!(c.checkpoint.matched, 1);
                            assert!(c.checkpoint.visited[url.as_str()].is_some());
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                } else {
                    assert!(p.service.dispatch_keys().await?.is_empty());
                    let pages = store.with_store(|s| s.captures(&Segment::from_key(site)))?;
                    assert_eq!(
                        *pages[n].record.peer,
                        *fetch[usize::from(refuse)].as_bytes()
                    );
                }
            }
        }
        assert_eq!(world.server.log().await.len(), 2);
        anyhow::Ok(())
    };
    tokio::select! {_=world.run(None)=>unreachable!(),r=timeout(Duration::from_secs(20),work)=>r?}
}

#[tokio::test]
async fn second_dispatcher_finishes_the_saved_frontier_without_an_archive() -> Result<()> {
    let world = World::new().await?;
    let site = "big.test";
    let ranks = world.keep().dispatchers(site);
    let first = world.peer(ranks[0]);
    let second = world.peer(ranks[1]);
    let now = first.service.dispatcher_date()?;
    let floor = now + 240 * 1_000_000_000;
    first.service.keep.clock(site).date(now, &[floor]);
    let request = CrawlRequest {
        pattern: Pattern::parse(&world.server.pattern("big.test/*"))?,
        from: None,
        limit: 3,
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let run = world.peers[0].service.register(&request, tx);
        tokio::pin!(run);
        let name = {
            let service = first.service.run();
            tokio::pin!(service);
            let name = tokio::select! {
                _ = &mut service => unreachable!(),
                r = &mut run => panic!("early end {r:?}"),
                r = saved_name(&mut rx, site) => r?,
            };
            tokio::select! {
                _ = &mut service => unreachable!(),
                r = &mut run => panic!("early end {r:?}"),
                r = wait(second, site, &name, 1, false) => r?,
            }
            name
        };
        first.router.shutdown().await?;
        let mut board = world.board.clone();
        board.retain(|p| p.id != first.id().to_string());
        for p in &world.peers {
            p.service.keep.refresh(board.clone());
        }
        let report = run.await?;
        assert_eq!(report.captured, 3);
        assert!(report.ended.is_some_and(|ended| ended >= floor));
        wait(second, site, &name, 3, true).await?;
        world.captures(site, 3).await?;
        let key = format!("{site}/{name}");
        while world.peers[0]
            .service
            .crawl_status(&key)
            .await?
            .ended
            .is_none()
        {
            tokio::task::yield_now().await;
        }
        assert_eq!(world.peers[0].service.crawl_status(&key).await?.captures, 3);
        assert_eq!(world.server.log().await.len(), 3);
        anyhow::Ok(())
    };
    tokio::select! {_=world.run(Some(first.id()))=>unreachable!(),r=timeout(Duration::from_secs(20),work)=>r?}
}

#[tokio::test]
async fn cross_site_redirect_uses_the_destination_dispatcher_and_archive() -> Result<()> {
    let world = World::new().await?;
    let request = CrawlRequest {
        pattern: Pattern::parse("http://*.test/*")?,
        from: Some(world.server.url("status.test/redirect/other-site")),
        limit: 2,
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let start = world.keep().dispatchers("status.test")[0];
        let dest = world.keep().dispatchers("other.test")[0];
        assert_ne!(start, dest);
        assert_eq!(
            world.peers[0]
                .service
                .register(&request, tx)
                .await?
                .captured,
            2
        );
        world.captures("status.test", 1).await?;
        world.captures("other.test", 1).await?;
        let key = format!("status.test/{}", saved_name(&mut rx, "status.test").await?);
        loop {
            let status = world.peers[0].service.crawl_status(&key).await?;
            if status.ready_captures == 2 && !status.ready_last_known {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(dispatched(&world.peer(dest).service, "other.test"));
        assert!(!dispatched(&world.peer(start).service, "other.test"));
        anyhow::Ok(())
    };
    tokio::select! {_=world.run(None)=>unreachable!(),r=timeout(Duration::from_secs(15),work)=>r?}
}

const PAUSED: &str =
    "Crawl paused: no dispatcher is available. Its saved progress resumes when one returns.";

#[tokio::test]
async fn the_last_dispatcher_saves_the_live_frontier_before_reporting_a_pause() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.test_settings.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let peer = Peer::new(&net, &lookup).await;
    peer.service.keep.refresh(offers(&[peer.id()]));
    let server = TestServer::start().await;
    let (_store, _rows) = enable(&peer, &server)?;
    let request = request(&server)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let run = peer.service.register(&request, tx);
        tokio::pin!(run);
        let name =
            tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=saved_name(&mut rx,SITE)=>r?};
        tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=wait(&peer,SITE,&name,1,false)=>r?}
        let before = peer.service.local_dispatch(SITE, &name).await?.unwrap();
        peer.service.keep.refresh(Vec::new());
        assert!(peer.service.keep.dispatchers(SITE).is_empty());
        assert_eq!(run.await.unwrap_err().to_string(), PAUSED);
        let saved = peer.service.local_dispatch(SITE, &name).await?.unwrap();
        assert!(saved.checkpoint.clock > before.checkpoint.clock);
        assert_eq!(saved.checkpoint.visited, before.checkpoint.visited);
        Ok(())
    };
    tokio::select! {
        _ = peer.service.run() => unreachable!(),
        result = timeout(protocol::HANDSHAKE, work) => result?,
    }
}

#[tokio::test]
async fn a_page_fetched_just_before_the_ranking_changes_is_not_fetched_again() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peer = Peer::new(&net, &lookup).await;
    let alone = offers(&[peer.id()]);
    let (silent, boards) = loop {
        let silent = SecretKey::generate().public();
        let boards = [
            offers(&[peer.id(), silent]),
            offers(&[peer.id(), silent, SecretKey::generate().public()]),
        ];
        if boards.iter().all(|board| {
            peer.service.keep.refresh(board.clone());
            peer.service.keep.dispatchers(SITE)[0] == silent
        }) {
            break (silent, boards);
        }
    };
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    lookup.add_endpoint_info(EndpointAddr::new(silent).with_ip_addr(socket.local_addr()?));
    peer.service.keep.refresh(alone.clone());
    let server = TestServer::start().await;
    let (_store, _rows) = enable(&peer, &server)?;
    let request = request(&server)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let run = peer.service.register(&request, tx);
        tokio::pin!(run);
        let name =
            tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=saved_name(&mut rx,SITE)=>r?};
        peer.service.keep.refresh(boards[1].clone());
        let change = async {
            while server.log().await.is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            for board in boards.iter().cycle().take(11) {
                peer.service.keep.refresh(board.clone());
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            peer.service.keep.refresh(alone);
        };
        let (report, ()) = tokio::join!(&mut run, change);
        assert_eq!(report?.captured, request.limit);
        wait(&peer, SITE, &name, request.limit, true).await?;
        once(&server).await;
        Ok(())
    };
    tokio::select! {
        _ = peer.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(40), work) => result?,
    }
}

#[tokio::test]
async fn a_displaced_dispatcher_waits_for_the_page_it_lent_before_handing_back() -> Result<()> {
    let world = World::new().await?;
    let (site, url, old, fetcher, board) = (0..)
        .find_map(|i| {
            let site = format!("site-{i}.test");
            let url = world.server.url(&format!("{site}/"));
            let old = world.keep().dispatchers(&site)[0];
            let fetcher = world.keep().fetch_ranking(url.as_str().as_bytes())[0];
            let mut board = world.board.clone();
            board
                .iter_mut()
                .find(|offer| offer.id == old.to_string())?
                .cpu_millicores = 1;
            let next = owc_ranking::ranking_for(
                &board.clone().into(),
                owc_ranking::Job::Dispatch,
                site.as_bytes(),
            );
            (fetcher != old && next[0] != old.to_string())
                .then_some((site, url, old, fetcher, board))
        })
        .unwrap();
    let request = CrawlRequest {
        pattern: Pattern::parse(url.as_str())?,
        from: None,
        limit: 1,
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let gate = world.peer(fetcher).service.reply_gate.lock().await;
        let run = world.peer(old).service.register(&request, tx);
        tokio::pin!(run);
        let name =
            tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=saved_name(&mut rx,&site)=>r?};
        tokio::select! {
            r = &mut run => panic!("early end {r:?}"),
            _ = async {
                while world.server.log().await.is_empty() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            } => (),
        }
        for peer in &world.peers {
            peer.service.keep.refresh(board.clone());
        }
        let release = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            drop(gate);
        };
        let (report, ()) = tokio::join!(&mut run, release);
        assert_eq!(report?.captured, 1);
        let first = world.peer(world.keep().dispatchers(&site)[0]);
        wait(first, &site, &name, 1, true).await?;
        let ended = first.service.local_dispatch(&site, &name).await?.unwrap();
        assert_eq!(ended.author, old);
        assert_eq!(world.server.log().await.len(), 1);
        Ok(())
    };
    tokio::select! {
        _ = world.run(None) => unreachable!(),
        result = timeout(Duration::from_secs(30), work) => result?,
    }
}

#[tokio::test]
async fn dispatchers_wait_for_a_page_lent_by_one_that_left_the_ranking() -> Result<()> {
    let world = World::new().await?;
    let site = "big.test";
    let ranks = world.keep().dispatchers(site);
    let old = &world.peers[0];
    let fetcher = world.peer(ranks[2]);
    let mut board = world.board.clone();
    board[0].cpu_millicores = 100_000;
    board[0].memory_bytes = 200 << 30;
    for peer in &world.peers {
        peer.service.keep.refresh(board.clone());
    }
    assert_eq!(world.keep().dispatchers(site)[..2], [old.id(), ranks[0]]);
    assert!(!ranks.contains(&old.id()));
    let url = (0..)
        .map(|i| world.server.url(&format!("{site}/{i}")))
        .find(|url| world.keep().fetch_ranking(url.as_str().as_bytes())[0] == fetcher.id())
        .unwrap();
    let request = CrawlRequest {
        pattern: Pattern::parse(url.as_str())?,
        from: None,
        limit: 1,
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let gate = fetcher.service.reply_gate.lock().await;
        let run = old.service.register(&request, tx);
        tokio::pin!(run);
        let name =
            tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=saved_name(&mut rx,site)=>r?};
        tokio::select! {
            r = &mut run => panic!("early end {r:?}"),
            r = async {
                wait(world.peer(ranks[0]), site, &name, 0, false).await?;
                while world.server.log().await.is_empty() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                anyhow::Ok(())
            } => r?,
        }
        for peer in &world.peers {
            peer.service.keep.refresh(world.board.clone());
        }
        let release = async {
            tokio::time::sleep(Duration::from_secs(7)).await;
            assert_eq!(world.server.log().await.len(), 1);
            drop(gate);
        };
        let (report, ()) = tokio::join!(&mut run, release);
        assert_eq!(report?.captured, 1);
        wait(world.peer(ranks[0]), site, &name, 1, true).await?;
        assert_eq!(world.server.log().await.len(), 1);
        Ok(())
    };
    tokio::select! {
        _ = world.run(None) => unreachable!(),
        result = timeout(Duration::from_secs(40), work) => result?,
    }
}

#[tokio::test]
async fn a_crawl_stopped_by_full_progress_ends_when_it_is_handed_back() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.test_settings.checkpoint_bytes = (4 << 20).try_into()?;
    let world = World::on_network(net).await?;
    let site = "size.test";
    let ranks = world.keep().dispatchers(site);
    let old = &world.peers[0];
    let mut board = world.board.clone();
    board[0].cpu_millicores = 100_000;
    board[0].memory_bytes = 200 << 30;
    for peer in &world.peers {
        peer.service.keep.refresh(board.clone());
    }
    let request = CrawlRequest {
        pattern: Pattern::parse(&world.server.pattern("size.test/*"))?,
        from: Some(world.server.url("size.test/links/count")),
        limit: owc_crawl::CEILING,
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let _logs = tracing::subscriber::set_default(owc_logs::subscriber(old.dir.path())?);
    let work = async {
        let run = old.service.register(&request, tx);
        tokio::pin!(run);
        let name =
            tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=saved_name(&mut rx,site)=>r?};
        tokio::select! {
            r = &mut run => panic!("early end {r:?}"),
            r = async {
                loop {
                    let entries = owc_logs::recent(old.dir.path(), 50, tracing::Level::WARN)?;
                    if entries.iter().any(|entry| entry.line.contains("saved progress is full")) {
                        return anyhow::Ok(());
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            } => r?,
        }
        for peer in &world.peers {
            peer.service.keep.refresh(world.board.clone());
        }
        let report = run.await?;
        assert_eq!(report.ending, owc_crawl::Ending::Capped);
        assert!(world.server.log().await.len() <= 2);
        let first = world.peer(ranks[0]);
        loop {
            if let Some(state) = first.service.local_dispatch(site, &name).await?
                && state.end.is_some()
            {
                assert!(state.checkpoint.pending.is_empty());
                assert_eq!(state.author, old.id());
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        _ = world.run(None) => unreachable!(),
        result = timeout(Duration::from_secs(60), work) => result?,
    }
}

#[tokio::test]
async fn a_paused_crawl_resumes_from_the_saved_frontier_when_dispatchers_return() -> Result<()> {
    let world = World::new().await?;
    let ranks = world.keep().dispatchers(SITE);
    let old = world.peer(ranks[1]);
    for peer in &world.peers {
        peer.service.keep.refresh(offers(&[old.id()]));
    }
    let request = request(&world.server)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let run = old.service.register(&request, tx);
        tokio::pin!(run);
        let name =
            tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=saved_name(&mut rx,SITE)=>r?};
        tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=wait(old,SITE,&name,1,false)=>r?}
        for peer in &world.peers {
            peer.service.keep.refresh(Vec::new());
        }
        assert!(world.keep().dispatchers(SITE).is_empty());
        assert_eq!(run.await.unwrap_err().to_string(), PAUSED);
        let saved = old.service.local_dispatch(SITE, &name).await?.unwrap();
        assert!(saved.end.is_none());
        assert_eq!(saved.checkpoint.matched, 1);
        assert_eq!(saved.checkpoint.pending.len(), 1);
        assert_eq!(saved.checkpoint.pending[0].linked.path(), "/next");
        assert_eq!(world.server.log().await.len(), 1);

        for peer in &world.peers {
            peer.service.keep.refresh(world.board.clone());
        }
        let first = world.peer(ranks[0]);
        wait(first, SITE, &name, request.limit, true).await?;
        let finished = first.service.local_dispatch(SITE, &name).await?.unwrap();
        assert_eq!(finished.crawl, saved.crawl);
        for &id in &ranks[1..] {
            let peer = world.peer(id);
            wait(peer, SITE, &name, request.limit, true).await?;
            let copy = peer.service.local_dispatch(SITE, &name).await?.unwrap();
            assert_eq!(copy.end, finished.end);
        }
        once(&world.server).await;
        Ok(())
    };
    tokio::select! {
        _ = world.run(None) => unreachable!(),
        result = timeout(Duration::from_secs(20), work) => result?,
    }
}

#[tokio::test]
async fn the_starter_follows_the_crawl_when_the_first_dispatcher_disconnects_during_handback()
-> Result<()> {
    interrupted_handback(true).await
}

#[tokio::test]
async fn the_starter_reports_a_paused_crawl_when_the_last_dispatcher_leaves_the_board() -> Result<()>
{
    interrupted_handback(false).await
}

async fn interrupted_handback(first_returns: bool) -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.test_settings.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let board = offers(&[a.id(), b.id()]);
    a.service.keep.refresh(board.clone());
    let (first, old) = if a.service.keep.dispatchers(SITE)[0] == a.id() {
        (a, b)
    } else {
        (b, a)
    };
    let ranks = [first.id(), old.id()];
    old.service.keep.refresh(offers(&[old.id()]));
    first.service.keep.refresh(board.clone());
    let server = TestServer::start().await;
    let (_store, _rows) = enable(&old, &server)?;
    let request = request(&server)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let run = old.service.register(&request, tx);
        tokio::pin!(run);
        let name =
            tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=saved_name(&mut rx,SITE)=>r?};
        tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=wait(&old,SITE,&name,1,false)=>r?}
        let before = old.service.local_dispatch(SITE, &name).await?.unwrap();
        let repair = old.service.run_dispatch();
        tokio::pin!(repair);
        {
            let _held = first.service.reply_gate.lock().await;
            old.service.keep.refresh(board);
            tokio::select! {
                _ = &mut repair => unreachable!(),
                r = &mut run => panic!("no handback {r:?}"),
                _ = first.service.reached_gate.notified() => (),
            }
            old.service.keep.refresh(offers(&[first.id()]));
            first.router.shutdown().await?;
        }
        tokio::select! {
            _ = &mut repair => unreachable!(),
            r = &mut run => panic!("lost the starter {r:?}"),
            _ = old.service.reached_gate.notified() => (),
        }
        let saved = old.service.local_dispatch(SITE, &name).await?.unwrap();
        assert!(saved.checkpoint.clock > before.checkpoint.clock);
        assert_eq!(saved.checkpoint.visited, before.checkpoint.visited);
        if !first_returns {
            old.service.keep.refresh(Vec::new());
            assert!(old.service.keep.dispatchers(SITE).is_empty());
            let result = tokio::select! {
                _ = &mut repair => unreachable!(),
                result = timeout(protocol::HANDSHAKE, &mut run) => result?,
            };
            assert_eq!(result.unwrap_err().to_string(), PAUSED);
            assert_eq!(old.service.local_dispatch(SITE, &name).await?, Some(saved));
            return Ok(());
        }
        let first = with_board(first, &ranks, &net, &lookup).await?;
        assert!(first.service.local_dispatch(SITE, &name).await?.is_none());
        let (_store, _rows) = enable(&first, &server)?;
        old.service.keep.refresh(offers(&ranks));
        tokio::select! {
            _ = &mut repair => unreachable!(),
            _ = first.service.run() => unreachable!(),
            result = &mut run => assert_eq!(result?.captured, request.limit),
        }
        assert!(
            first
                .service
                .local_dispatch(SITE, &name)
                .await?
                .unwrap()
                .end
                .is_some()
        );
        once(&server).await;
        Ok(())
    };
    tokio::select! {
        _ = old.service.keep.run(&old.service) => unreachable!(),
        result = timeout(Duration::from_secs(25), work) => result?,
    }
}

#[tokio::test]
async fn returning_first_dispatcher_takes_the_checkpoint_before_lending() -> Result<()> {
    let world = World::new().await?;
    let site = "big.test";
    let ranks = world.keep().dispatchers(site);
    let first = world.peer(ranks[0]);
    let second = world.peer(ranks[1]);
    let request = CrawlRequest {
        pattern: Pattern::parse(&world.server.pattern("big.test/*"))?,
        from: None,
        limit: 3,
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let mut board = world.board.clone();
    board.retain(|p| p.id != first.id().to_string());
    for p in &world.peers {
        p.service.keep.refresh(board.clone());
    }
    let work = async {
        let run = second.service.register(&request, tx);
        tokio::pin!(run);
        let name =
            tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=saved_name(&mut rx,site)=>r?};
        tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=wait(second,site,&name,1,false)=>r?}
        for p in &world.peers {
            p.service.keep.refresh(world.board.clone());
        }
        assert_eq!(run.await?.captured, 3);
        wait(first, site, &name, 3, true).await?;
        world.captures(site, 3).await?;
        assert_eq!(world.server.log().await.len(), 3);
        assert!(dispatched(&first.service, site));
        anyhow::Ok(())
    };
    tokio::select! {_=world.run(None)=>unreachable!(),r=timeout(Duration::from_secs(20),work)=>r?}
}

#[tokio::test]
async fn displaced_dispatcher_hands_the_live_frontier_to_the_new_first() -> Result<()> {
    let world = World::new().await?;
    let mut board = world.board[..3].to_vec();
    board[0].cpu_millicores = 1000;
    hand_back_live_frontier(&world, board, false).await
}

#[tokio::test]
async fn the_new_first_takes_the_live_frontier_over_its_older_checkpoint() -> Result<()> {
    let world = World::new().await?;
    let mut board = world.board.clone();
    board[0].cpu_millicores = 100_000;
    board[0].memory_bytes = 200 << 30;
    hand_back_live_frontier(&world, board, true).await
}

async fn hand_back_live_frontier(
    world: &World,
    board: Vec<owc_ranking::Offer<String>>,
    replicated: bool,
) -> Result<()> {
    let site = "big.test";
    let ranks = world.keep().dispatchers(site);
    let first = world.peer(ranks[0]);
    let old = &world.peers[0];
    assert_eq!(ranks.len(), 3);
    assert!(!ranks.contains(&old.id()));
    for p in &world.peers {
        p.service.keep.refresh(board.clone());
    }
    let previous = world.keep().dispatchers(site);
    assert_eq!(previous[0], old.id());
    if replicated {
        assert_eq!(previous[1..], ranks[..2]);
    } else {
        assert!(previous.iter().all(|id| !ranks.contains(id)));
    }
    let last = world.peer(ranks[2]);
    let request = CrawlRequest {
        pattern: Pattern::parse(&world.server.pattern("big.test/*"))?,
        from: None,
        limit: 3,
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let run = old.service.register(&request, tx);
        tokio::pin!(run);
        let name =
            tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=saved_name(&mut rx,site)=>r?};
        tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=wait(world.peer(previous[2]),site,&name,1,false)=>r?}
        assert!(last.service.local_dispatch(site, &name).await?.is_none());
        let before = old.service.local_dispatch(site, &name).await?.unwrap();
        for p in &world.peers {
            assert_eq!(p.service.keep.dispatchers(site), previous);
            p.service.keep.refresh(world.board.clone());
            assert_eq!(p.service.keep.dispatchers(site), ranks);
        }
        let handback = async {
            loop {
                if let Some(state) = first.service.local_dispatch(site, &name).await?
                    && state.checkpoint.clock > before.checkpoint.clock
                {
                    return anyhow::Ok(state);
                }
                tokio::task::yield_now().await;
            }
        };
        let handed = tokio::select! {r=&mut run=>panic!("failed handback {r:?}"),r=handback=>r?};
        assert_eq!(handed.checkpoint.matched, 1);
        assert_eq!(handed.checkpoint.visited, before.checkpoint.visited);
        assert_eq!(run.await?.captured, 3);
        wait(first, site, &name, 3, true).await?;
        wait(last, site, &name, 3, true).await?;
        assert!(dispatched(&first.service, site));
        assert_eq!(world.server.log().await.len(), 3);
        world.captures(site, 3).await
    };
    tokio::select! {_=world.run(None)=>unreachable!(),r=timeout(Duration::from_secs(20),work)=>r?}
}

async fn crawl_from(
    world: &World,
    pattern: &str,
    from: &str,
    limit: u64,
) -> Result<(owc_crawl::Report, owc_control::CrawlStatus)> {
    let request = CrawlRequest {
        pattern: Pattern::parse(&world.server.pattern(pattern))?,
        from: Some(world.server.url(from)),
        limit,
    };
    let site = owc_fetcher::site(&request.starting_address()).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let asker = &world.peers[5].service;
    let report = asker.register(&request, tx).await?;
    let name = saved_name(&mut rx, &site).await?;
    let status = asker.crawl_status(&format!("{site}/{name}")).await?;
    Ok((report, status))
}

#[tokio::test]
async fn a_chain_of_redirects_crosses_sites_and_each_site_keeps_its_own_step() -> Result<()> {
    let world = World::new().await?;
    let work = async {
        let start = "other.test/redirect/sites/3";
        let (report, status) = crawl_from(&world, start, start, 1).await?;
        assert_eq!((report.pages(), report.redirects), (1, 3));
        assert_eq!((report.moved, report.lost), (None, false));
        assert_eq!((status.captures, status.redirects), (4, 3));
        assert!(!status.last_known);
        assert!(status.text.contains("4 collected"), "{}", status.text);
        let mut before: Option<[u8; 32]> = None;
        for site in ["other.test", "site-2.test", "site-1.test", "site-0.test"] {
            world.captures(site, 1).await?;
            let archiver = world.keep().archivers(site)[0];
            let at = world.peers.iter().position(|p| p.id() == archiver).unwrap();
            let step = world.stores[at]
                .0
                .with_store(|s| s.captures(&Segment::from_key(site)))?
                .remove(0);
            assert_eq!(step.record.follows.as_deref().copied(), before);
            before = Some(step.capture_id);
            let dispatcher = &world.peer(world.keep().dispatchers(site)[0]).service;
            assert!(dispatched(dispatcher, site));
        }

        let start = "site-19.test/redirect/sites/19";
        let (report, status) = crawl_from(&world, start, start, 1).await?;
        assert_eq!((report.pages(), report.captured), (0, 11));
        assert!(report.lost && status.lost);
        assert!(
            status
                .text
                .contains("the redirects from the starting page do not lead to a page"),
            "{}",
            status.text
        );

        let (report, status) = crawl_from(
            &world,
            "site-18.test/*",
            "site-18.test/redirect/sites/8",
            100,
        )
        .await?;
        let moved = world.server.url("site-0.test/redirect/sites/0");
        assert_eq!((report.pages(), report.redirects), (1, 8));
        assert_eq!(report.moved, Some(moved.clone()));
        assert_eq!(status.moved, Some(moved.to_string()));
        assert!(
            status.text.contains("outside the pattern"),
            "{}",
            status.text
        );

        let on_the_way = || -> Result<usize> {
            let mut most = 0;
            for (store, _) in &world.stores {
                let site = Segment::from_key("site-1.test");
                most = most.max(store.with_store(|s| s.captures(&site))?.len());
            }
            Ok(most)
        };
        let before = on_the_way()?;
        assert!(before > 0);
        let start = "other.test/redirect/sites/2";
        let (report, status) = crawl_from(&world, "site-0.test/*", start, 5).await?;
        assert_eq!((report.pages(), report.captured), (1, 1));
        assert_eq!((report.moved, report.lost), (None, false));
        assert_eq!((status.captures, status.places), (1, 1));
        assert_eq!(on_the_way()?, before);
        Ok(())
    };
    tokio::select! {_=world.run(None)=>unreachable!(),r=timeout(Duration::from_secs(40),work)=>r?}
}

#[tokio::test]
async fn the_next_dispatcher_follows_the_rest_of_a_chain_of_redirects() -> Result<()> {
    let world = World::new().await?;
    let site = "status.test";
    let ranks = world.keep().dispatchers(site);
    let (first, second) = (world.peer(ranks[0]), world.peer(ranks[1]));
    let request = CrawlRequest {
        pattern: Pattern::parse(&world.server.pattern("status.test/redirect/chain/4"))?,
        from: None,
        limit: 1,
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let saved = |name: String| async move { second.service.local_dispatch(site, &name).await };
    let work = async {
        let name = {
            let service = first.service.run();
            tokio::pin!(service);
            let run = first.service.register(&request, tx);
            tokio::pin!(run);
            let stopped = async {
                let name = saved_name(&mut rx, site).await?;
                while saved(name.clone())
                    .await?
                    .is_none_or(|c| c.checkpoint.redirects < 2)
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                anyhow::Ok(name)
            };
            tokio::select! {
                _ = &mut service => unreachable!(),
                r = &mut run => panic!("early end {r:?}"),
                name = stopped => name?,
            }
        };
        first.router.shutdown().await?;
        let mut board = world.board.clone();
        board.retain(|p| p.id != first.id().to_string());
        for p in &world.peers {
            p.service.keep.refresh(board.clone());
        }
        wait(second, site, &name, 1, true).await?;
        let crawl = saved(name).await?.unwrap();
        assert_eq!(crawl.checkpoint.redirects, 4);
        assert_eq!(crawl.checkpoint.visited.len(), 5);
        assert!(crawl.checkpoint.visited.values().all(Option::is_some));
        assert!(!crawl.checkpoint.lost);
        Ok(())
    };
    tokio::select! {_=world.run(Some(first.id()))=>unreachable!(),r=timeout(Duration::from_secs(30),work)=>r?}
}

#[tokio::test]
async fn a_redirect_to_a_private_address_is_never_followed() -> Result<()> {
    let world = World::new().await?;
    let work = async {
        let names = [
            "loopback",
            "localhost",
            "loopback-v6",
            "private-10",
            "link-local-metadata",
            "link-local-v6",
        ];
        for name in names {
            let start = format!("status.test/redirect/private/{name}");
            let (report, _) = crawl_from(&world, &start, &start, 1).await?;
            assert_eq!(report.pages(), 0, "{name}: {report:?}");
        }
        let log = world.server.log().await;
        assert_eq!(log.len(), names.len());
        assert!(log.iter().all(|r| r["scenario"] == "status"));
        Ok(())
    };
    tokio::select! {_=world.run(None)=>unreachable!(),r=timeout(Duration::from_secs(40),work)=>r?}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_questions_and_one_page_crawls_do_not_wait_again_for_silent_peers() -> Result<()> {
    use super::super::sealed::distributed::{collect, start};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let mut request = request(&server)?;
    request.limit = 1;
    let peers = [
        Peer::new(&net, &lookup).await,
        Peer::new(&net, &lookup).await,
        Peer::new(&net, &lookup).await,
    ];
    let mut stores = Vec::new();
    for peer in &peers {
        stores.push(enable(peer, &server)?);
        peer.service.post_for_test();
    }
    for peer in &peers {
        for other in &peers {
            if peer.id() != other.id() {
                share_report(other, peer)?;
            }
        }
    }
    let ranks = peers[0].service.keep.dispatchers(SITE);
    let [first, second, last] =
        [0, 1, 2].map(|i| peers.iter().find(|p| p.id() == ranks[i]).unwrap());
    let mut run_first = std::pin::pin!(first.service.run());
    let mut run_second = std::pin::pin!(second.service.run());
    let mut run_last = std::pin::pin!(last.service.run());
    let question = async |expected| {
        let run = start(last, "SELECT count(*) FROM captures").await?;
        assert!(
            matches!(&run.status, owc_control::QueryStatus::Holders { answered, expected: 3, .. } if *answered == expected),
            "{}",
            run.status
        );
        collect(run).await?;
        anyhow::Ok(())
    };
    for silent in 0..=2 {
        if silent > 0 {
            [first, second][silent - 1].router.shutdown().await?;
        }
        let work = async {
            let expected = (3 - silent) as u64;
            let started = std::time::Instant::now();
            question(expected).await?;
            let initial = started.elapsed();
            if silent == 1 {
                share_report(last, second)?;
            }
            let started = std::time::Instant::now();
            timeout(protocol::HANDSHAKE / 2, question(expected)).await??;
            let repeated = started.elapsed();
            let (tx, _rx) = tokio::sync::mpsc::channel(8);
            let started = std::time::Instant::now();
            let report =
                timeout(protocol::HANDSHAKE, last.service.register(&request, tx)).await??;
            assert_eq!(report.captured, 1);
            println!(
                "{silent} silent, first {initial:?}, repeated {repeated:?}, one page {:?}",
                started.elapsed()
            );
            anyhow::Ok(())
        };
        tokio::select! {
            _ = &mut run_first, if silent == 0 => unreachable!(),
            _ = &mut run_second, if silent < 2 => unreachable!(),
            _ = &mut run_last => unreachable!(),
            result = work => result?,
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_wrong_note_about_the_running_dispatcher_does_not_lend_an_address_twice() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.test_settings.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let _stores = [enable(&a, &server)?, enable(&b, &server)?];
    post_to(&a, &b)?;
    post_to(&b, &a)?;
    let (first, second) = if a.service.keep.dispatchers(SITE)[0] == a.id() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    let request = request(&server)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let run = first.service.register(&request, tx);
        tokio::pin!(run);
        let name = tokio::select! { result = &mut run => panic!("early end {result:?}"), name = saved_name(&mut rx, SITE) => name? };
        tokio::select! { result = &mut run => panic!("early end {result:?}"), result = wait(second, SITE, &name, 1, false) => result? }
        second
            .service
            .no_answer(first.id(), second.service.renewal_number(first.id()));
        assert_eq!(
            second
                .service
                .keep
                .ask_first(owc_ranking::Job::Dispatch, SITE.as_bytes())[0],
            second.id()
        );
        share_report(second, first)?;
        first.service.post_for_test();
        share_report(first, second)?;
        assert!(second.service.resume_dispatch(SITE, &name).await.is_err());
        assert_eq!(run.await?.captured, 2);
        once(&server).await;
        anyhow::Ok(())
    };
    tokio::select! {
        _ = a.service.run() => unreachable!(),
        _ = b.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(20), work) => result?,
    }
}

#[tokio::test]
async fn the_second_dispatcher_hands_back_a_new_crawl_when_the_noted_first_answers() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.test_settings.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let _stores = [enable(&a, &server)?, enable(&b, &server)?];
    post_to(&a, &b)?;
    post_to(&b, &a)?;
    let (first, second) = if a.service.keep.dispatchers(SITE)[0] == a.id() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    second
        .service
        .no_answer(first.id(), second.service.renewal_number(first.id()));
    share_report(second, first)?;
    let work = async {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let report = second.service.register(&request(&server)?, tx).await?;
        assert_eq!(report.captured, 2);
        let name = saved_name(&mut rx, SITE).await?;
        let latest = first.service.local_dispatch(SITE, &name).await?.unwrap();
        assert_eq!(latest.author, first.id());
        assert!(latest.end.is_some());
        once(&server).await;
        anyhow::Ok(())
    };
    tokio::select! {
        _ = a.service.run() => unreachable!(),
        _ = b.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(20), work) => result?,
    }
}

async fn memory_wait(
    rx: &mut tokio::sync::mpsc::Receiver<owc_crawl::Update>,
    site: &str,
) -> Result<(String, String)> {
    let key = format!("{site}/{}", saved_name(rx, site).await?);
    while let Some(update) = rx.recv().await {
        if let owc_crawl::Update::Waiting(reason) = update {
            assert_eq!(
                reason.to_string(),
                "waiting for memory (768 MiB needed, 512 MiB available to fetch)"
            );
            return Ok((key, reason.to_string()));
        }
    }
    anyhow::bail!("no memory wait")
}

#[tokio::test]
async fn the_dispatcher_reports_a_memory_shortage_until_it_can_fetch() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let starter = Peer::new(&net, &lookup).await;
    let dispatcher = Peer::new(&net, &lookup).await;
    let server = TestServer::start().await;
    let service = &dispatcher.service;
    assert!(
        service
            .capacity
            .set(Capacity::controlled(4000, 4 << 30))
            .is_ok()
    );
    let dir = dispatcher.dir.path();
    let limit = |bytes| Limits {
        memory_bytes: Some(bytes),
        ..Default::default()
    };
    limit(512 << 20).save(dir)?;
    let (_store, _rows) = enable(&dispatcher, &server)?;
    for peer in [&starter, &dispatcher] {
        peer.service.keep.refresh(offers(&[dispatcher.id()]));
    }
    let request = request(&server)?;
    let work = async {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let mut run = Box::pin(starter.service.register(&request, tx));
        let (key, reason) = tokio::select! {
            r = &mut run => panic!("early end {r:?}"),
            r = memory_wait(&mut rx, SITE) => r?,
        };
        let expected = Some(reason);
        assert_eq!(starter.service.crawl_status(&key).await?.reason, expected);
        assert_eq!(starter.service.crawl_status(&key).await?.reason, expected);
        assert!(server.log().await.is_empty());
        let (_, name) = key.split_once('/').unwrap();
        let state = service.local_dispatch(SITE, name).await?.unwrap();
        assert_eq!(state.checkpoint.clock, 0, "nothing new to save");
        limit(2 << 30).replace(dir)?;
        assert_eq!(run.await?.captured, 2);
        tokio::time::sleep(Duration::from_secs(2)).await;
        let status = starter.service.crawl_status(&key).await?;
        assert!(status.reason.is_none() && !status.last_known && status.ended.is_some());
        assert_eq!(status.captures, 2);
        once(&server).await;
        Ok(())
    };
    tokio::select! { _=service.run()=>unreachable!(), r=timeout(Duration::from_secs(15),work)=>r? }
}

#[tokio::test]
async fn a_remote_crawl_stays_queryable_after_the_client_leaves_and_the_starter_restarts()
-> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.test_settings.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let dispatcher = Peer::new(&net, &lookup).await;
    let starter = Peer::new(&net, &lookup).await;
    let board = [dispatcher.id()];
    for peer in [&starter, &dispatcher] {
        peer.service.keep.refresh(offers(&board));
    }
    let (store, _rows) = enable(&dispatcher, &server)?;
    let request = CrawlRequest {
        pattern: Pattern::parse(&server.pattern("big.test/*"))?,
        from: None,
        limit: 6,
    };
    let check = async {
        let key = {
            let (tx, mut rx) = tokio::sync::mpsc::channel(1);
            let observe = async {
                let key = format!("big.test/{}", saved_name(&mut rx, "big.test").await?);
                drop(rx);
                loop {
                    let status = starter.service.crawl_status(&key).await?;
                    assert!(status.ended.is_none());
                    if status.captures >= 2
                        && status.ready_captures == status.captures
                        && !status.ready_last_known
                    {
                        let rows = query(
                            &dispatcher.service,
                            &store,
                            "SELECT capture_id FROM captures WHERE site = 'big.test'",
                        )
                        .await;
                        if rows.len() as u64 == status.ready_captures {
                            break;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                loop {
                    let path = starter.dir.path().join("crawls.json");
                    if let Ok(bytes) = fs::read(path)
                        && serde_json::from_slice::<serde_json::Value>(&bytes)?[0]["ready"]
                            .as_u64()
                            .is_some_and(|ready| ready >= 2)
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                anyhow::Ok(key)
            };
            tokio::select! {
                _ = starter.service.follow_crawls() => unreachable!(),
                r = starter.service.register(&request, tx) => panic!("early end {r:?}"),
                r = observe => r?,
            }
        };
        let starter = with_board(starter, &[], &net, &lookup).await?;
        let last = starter.service.crawl_status(&key).await?;
        assert!(last.last_known && last.ready_last_known);
        assert!(last.captures >= 2 && last.ready_captures >= 2);
        assert_eq!(last.text.matches("(last known)").count(), 2);
        assert_eq!(last.reason.as_deref(), Some("waiting for a dispatcher"));
        starter.service.keep.refresh(offers(&board));
        loop {
            let status = starter.service.crawl_status(&key).await?;
            if status.ended.is_some() && status.ready_captures == 6 {
                assert_eq!(status.captures, 6);
                assert!(!status.last_known && !status.ready_last_known);
                assert_eq!(starter.service.list_crawls().await?, [status]);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(dispatcher.service.list_crawls().await?.is_empty());
        assert_eq!(server.log().await.len(), 6);
        anyhow::Ok(())
    };
    tokio::select! { _ = dispatcher.service.run() => unreachable!(), r = timeout(Duration::from_secs(25), check) => r? }
}

#[tokio::test]
async fn a_redirect_reports_the_destination_dispatchers_memory_shortage() -> Result<()> {
    let world = World::new().await?;
    let dest = world.peer(world.keep().dispatchers("other.test")[0]);
    let start = world.peer(world.keep().dispatchers("status.test")[0]);
    assert_ne!(start.id(), dest.id());
    dest.service.keep.refresh(offers(&[dest.id()]));
    Limits {
        memory_bytes: Some(512 << 20),
        ..Default::default()
    }
    .save(dest.dir.path())?;
    let request = CrawlRequest {
        pattern: Pattern::parse("http://*.test/*")?,
        from: Some(world.server.url("status.test/redirect/other-site")),
        limit: 2,
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let starter = &world.peers[0].service;
        let mut run = Box::pin(starter.register(&request, tx));
        let (key, reason) = tokio::select! {
            r = &mut run => panic!("early end {r:?}"),
            r = memory_wait(&mut rx, "status.test") => r?,
        };
        assert_eq!(starter.crawl_status(&key).await?.reason, Some(reason));
        Limits {
            memory_bytes: Some(2 << 30),
            ..Default::default()
        }
        .replace(dest.dir.path())?;
        dest.service.keep.refresh(world.board.clone());
        assert!(run.await?.captured >= 2);
        Ok(())
    };
    tokio::select! {_=world.run(None)=>unreachable!(),r=timeout(Duration::from_secs(20),work)=>r?}
}

#[tokio::test]
async fn a_silent_fetcher_and_a_shortage_do_not_confirm_a_wait_for_memory() -> Result<()> {
    let [first, _middle, last] = dispatchers().await?;
    let server = TestServer::start().await;
    let (_store, _rows) = enable(&first, &server)?;
    Limits {
        memory_bytes: Some(512 << 20),
        ..Default::default()
    }
    .save(first.dir.path())?;
    last.router.shutdown().await?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let request = request(&server)?;
    let work = async {
        let error = first.service.register(&request, tx).await.unwrap_err();
        assert_eq!(error.to_string(), "waiting for a fetcher");
        let key = format!("{SITE}/{}", saved_name(&mut rx, SITE).await?);
        assert_eq!(
            first.service.crawl_status(&key).await?.reason.as_deref(),
            Some("waiting for a fetcher")
        );
        Ok(())
    };
    tokio::select! { _=first.service.run()=>unreachable!(), r=timeout(Duration::from_secs(20),work)=>r? }
}

#[tokio::test]
async fn the_starter_catches_up_after_the_observer_fills_without_delaying_collection() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let dispatcher = Peer::new(&net, &lookup).await;
    let starter = Peer::new(&net, &lookup).await;
    for p in [&dispatcher, &starter] {
        p.service.keep.refresh(offers(&[dispatcher.id()]));
    }
    let (_store, _rows) = enable(&dispatcher, &server)?;
    let request = request(&server)?;
    let crawl = owc_store::SavedCrawl {
        name: format!("{:032x}", 1),
        pattern: request.pattern.to_string(),
        from: request.starting_address().to_string(),
        limit: request.limit,
        began: 1,
    };
    let work = dispatcher::collect_with_full_observer(&dispatcher.service, &starter.service, crawl);
    tokio::select! {_=dispatcher.service.run()=>unreachable!(),r=timeout(Duration::from_secs(15),work)=>r?}
}

#[tokio::test]
async fn handover_stops_checking_when_the_command_leaves() -> Result<()> {
    handover_wait(Handover::Closed).await
}

#[tokio::test]
async fn handover_checks_every_few_seconds_and_passes_on_a_fetch_wait() -> Result<()> {
    handover_wait(Handover::Waiting).await
}

#[tokio::test]
async fn handover_waits_for_a_minute_of_missing_replies_before_ending() -> Result<()> {
    handover_wait(Handover::Missing).await
}

enum Handover {
    Closed,
    Waiting,
    Missing,
}

async fn handover_wait(case: Handover) -> Result<()> {
    let seconds = if matches!(case, Handover::Missing) {
        75
    } else {
        12
    };
    let listening = !matches!(case, Handover::Closed);
    let mut net = Network::new(None).unwrap();
    net.test_settings.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let old = Peer::new(&net, &lookup).await;
    let next = Peer::new(&net, &lookup).await;
    let starter = Peer::new(&net, &lookup).await;
    let server = TestServer::start().await;
    let (_store, _rows) = enable(&old, &server)?;
    old.service.keep.refresh(offers(&[old.id()]));
    starter.service.keep.refresh(offers(&[old.id()]));
    next.service.keep.refresh(offers(&[next.id()]));
    let request = request(&server)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let mut run = Box::pin(starter.service.register(&request, tx));
        let name =
            tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=saved_name(&mut rx,SITE)=>r?};
        tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=wait(&old,SITE,&name,1,false)=>r?}
        if !listening {
            rx.close();
        }
        starter.service.keep.refresh(offers(&[next.id()]));
        old.service.keep.refresh(offers(&[next.id()]));
        tokio::select! {
            r=&mut run=>panic!("early end {r:?}"),
            _=next.service.reached_gate.notified()=>{}
        }
        if !listening {
            assert!(timeout(Duration::from_secs(2), run).await?.is_err());
            wait(&next, SITE, &name, 1, false).await?;
            assert!(
                timeout(
                    Duration::from_millis(2600),
                    next.service.reached_gate.notified()
                )
                .await
                .is_err()
            );
            return Ok(());
        }
        if matches!(case, Handover::Missing) {
            starter.service.keep.refresh(offers(&[starter.id()]));
            assert!(timeout(Duration::from_secs(3), &mut run).await.is_err());
            let key = format!("{SITE}/{name}");
            let status = starter.service.saved_status(&key)?;
            assert_eq!(status.reason.as_deref(), Some("waiting for a dispatcher"));
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(61)).await;
            tokio::time::resume();
            assert_eq!(
                timeout(Duration::from_secs(5), run)
                    .await?
                    .unwrap_err()
                    .to_string(),
                "No computer has this crawl any more."
            );
            let status = starter.service.saved_status(&key)?;
            assert_eq!(serde_json::to_value(status.state)?, "gone");
            assert!(status.last_known && status.ready_last_known);
            assert_eq!(starter.service.list_crawls().await?, [status]);
            return Ok(());
        }
        next.service.dispatch.activity.lock().unwrap().insert(
            (SITE.into(), name.clone()),
            crate::running_peer::dispatch::Activity::Waiting(owc_crawl::Waiting::Fetcher),
        );
        let start = tokio::time::Instant::now();
        tokio::select! {r=&mut run=>panic!("early end {r:?}"),_=next.service.reached_gate.notified()=>{}}
        assert!(start.elapsed() >= Duration::from_millis(1500));
        assert_eq!(run.await.unwrap_err().to_string(), "waiting for a fetcher");
        let status = starter.service.saved_status(&format!("{SITE}/{name}"))?;
        assert_eq!(status.reason.as_deref(), Some("waiting for a fetcher"));
        Ok(())
    };
    tokio::select! {_=old.service.keep.run(&old.service)=>unreachable!(),result=timeout(Duration::from_secs(seconds),work)=>result?}
}

#[tokio::test]
async fn a_damaged_open_file_explains_a_solo_wait_and_the_next_archiver_can_save() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peer = Peer::new(&net, &lookup).await;
    let other = Peer::new(&net, &lookup).await;
    let server = TestServer::start().await;
    let file = {
        let mut store = Store::open(peer.dir.path())?;
        store.record_response(
            &Segment::from_key(SITE),
            CaptureRecord::new("http://resume.test/old", 1, "old"),
            None,
            None,
        )?;
        let id = store.open_chunk(SITE).unwrap().id;
        peer.dir.path().join(format!("archive/open-{id}.warc.gz"))
    };
    let mut damaged = fs::read(&file)?;
    let at = damaged.len() / 2;
    damaged[at] ^= 1;
    fs::write(&file, &damaged)?;
    let store = peer.attach()?;
    assert!(
        store
            .with_store(|s| s.captures(&Segment::from_key(SITE)))
            .is_err()
    );
    let warnings = store.with_store(|s| s.damaged_files());
    let report = peer.doctor().await?;
    let path = file.to_str().unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].1.contains(path) && warnings[0].1.contains("restart"));
    assert_eq!(
        report
            .problems
            .iter()
            .filter(|p| p.detail.contains(path))
            .count(),
        1,
        "{:?}",
        report.problems
    );
    let _other = other.attach()?;
    peer.service.enable_crawling(Arc::new(server.fetcher()));
    peer.service.keep.refresh(offers(&[peer.id()]));
    let work = async {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let error = peer
            .service
            .register(&request(&server)?, tx)
            .await
            .unwrap_err();
        let key = format!("{SITE}/{}", saved_name(&mut rx, SITE).await?);
        assert!(error.to_string().contains("damaged"), "{error:#}");
        assert_eq!(
            peer.service.crawl_status(&key).await?.reason,
            Some(error.to_string())
        );
        for p in [&peer, &other] {
            p.service.keep.refresh(offers(&[peer.id(), other.id()]));
        }
        assert_eq!(peer.service.keep.archivers(SITE)[0], peer.id());
        let capture = prepare_capture(&store, "http://resume.test/new", 2);
        let (holder, ..) = peer.service.deliver_capture(&capture).await?;
        assert_eq!(holder, other.id());
        other.service.keep.refresh(offers(&[peer.id()]));
        other.service.enable_crawling(Arc::new(server.fetcher()));
        let url = server.url("resume.test/loan");
        let job = owc_crawl::work::Job {
            address: url.clone(),
            linked: url,
            crawl: "loan".into(),
            follows: None,
            segment: 0,
            render_hint: None,
        };
        let sent = std::time::SystemTime::UNIX_EPOCH.elapsed()?.as_nanos() as i64;
        let started = tokio::time::Instant::now();
        let request = protocol::FrontierRequest::Borrow(Box::new(job), sent, true);
        let (_conn, mut rx) = peer
            .service
            .frontier_request(other.id().into(), request)
            .await?;
        let error = RunningPeer::loan_reply(&mut rx, sent, started)
            .await
            .err()
            .expect("expected the fetcher to report damage");
        assert_eq!(
            error.downcast_ref::<owc_crawl::Waiting>(),
            Some(&owc_crawl::Waiting::DamagedFile),
            "{error:#}"
        );
        other.router.shutdown().await?;
        let capture = prepare_capture(&store, "http://resume.test/next", 3);
        let error = peer.service.deliver_capture(&capture).await.unwrap_err();
        assert_eq!(
            error.downcast_ref::<owc_crawl::Waiting>(),
            Some(&owc_crawl::Waiting::DamagedFile),
            "{error:#}"
        );
        assert_eq!(fs::read(file)?, damaged);
        anyhow::Ok(())
    };
    tokio::select! { _=peer.service.run()=>unreachable!(), _=other.service.run()=>unreachable!(), r=timeout(Duration::from_secs(15),work)=>r? }
}

#[tokio::test]
async fn a_damaged_sealed_chunk_does_not_stop_the_crawl_of_a_peer_on_its_own() -> Result<()> {
    let net = Network::new(None).unwrap();
    let peer = Peer::new(&net, &MemoryLookup::new()).await;
    let server = TestServer::start().await;
    let path = {
        let mut store = Store::open(peer.dir.path())?;
        let old = CaptureRecord::new("http://resume.test/old", 1, "old");
        store.record_response(&Segment::from_key(SITE), old, None, None)?;
        store.seal()?.unwrap()
    };
    let mut damaged = fs::read(&path)?;
    damaged[20..60].iter_mut().for_each(|byte| *byte ^= 0xff);
    fs::write(&path, &damaged)?;
    let store = peer.attach()?;
    peer.service.enable_crawling(Arc::new(server.fetcher()));
    peer.service.keep.refresh(offers(&[peer.id()]));
    let work = async {
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let watch = async { while rx.recv().await.is_some() {} };
        let request = request(&server)?;
        let (report, ()) = tokio::join!(peer.service.register(&request, tx), watch);
        let report = report?;
        assert!(report.captured > 0);
        let next = Segment::from_key(&owc_ranking::segment_key(SITE, 1));
        let saved = store.with_store(|s| s.captures(&next))?.len();
        assert_eq!(saved as u64, report.captured);
        assert_eq!(peer.service.segment_count(SITE).await?, 2);
        assert_eq!(fs::read(&path)?, damaged);
        anyhow::Ok(())
    };
    tokio::select! {
        _ = peer.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(20), work) => result?,
    }
}

const LONG: &str = "big.test";
const PAGES: u64 = 300;

async fn quick_peer(net: &Network, lookup: &MemoryLookup) -> Peer {
    let peer = Peer::new(net, lookup).await;
    let capacity = Capacity::controlled(24_000, 24 << 30);
    assert!(peer.service.capacity.set(capacity).is_ok());
    peer
}

fn long_request(server: &TestServer) -> Result<CrawlRequest> {
    Ok(CrawlRequest {
        pattern: Pattern::parse(&server.pattern("big.test/*"))?,
        from: None,
        limit: PAGES,
    })
}

async fn save_reaches_the_lock(peer: &Peer, site: &str, name: &str) {
    while !peer.service.dispatch.save_waits_for_lock(site, name) {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

async fn page_is_lent(peer: &Peer) {
    while peer.service.fetching.try_acquire(1).is_some() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn first_and_next(site: &str, net: &Network, lookup: &MemoryLookup) -> [Peer; 2] {
    let mut peers = [quick_peer(net, lookup).await, quick_peer(net, lookup).await];
    let board = offers(&peers.each_ref().map(Peer::id));
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
    }
    let first = peers[0].service.keep.dispatchers(site)[0];
    peers.sort_by_key(|peer| peer.id() != first);
    peers
}

fn one_page(server: &TestServer, address: &str) -> Result<CrawlRequest> {
    Ok(CrawlRequest {
        pattern: Pattern::parse(&server.pattern(address))?,
        from: None,
        limit: 1,
    })
}

async fn collect_after_a_slow_save(peer: &Peer, server: &TestServer, name: &str) -> Result<()> {
    let state = || async { anyhow::Ok(peer.service.local_dispatch(LONG, name).await?.unwrap()) };
    while state().await?.checkpoint.visited.len() < 10 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let guard = peer.service.dispatch_lock(LONG, name).await;
    let before = state().await?;
    save_reaches_the_lock(peer, LONG, name).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    drop(guard);
    let saved = loop {
        let now = state().await?;
        if now != before {
            break now;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    };
    while server.log().await.len() < saved.checkpoint.visited.len() + 40 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(state().await? == saved, "saved again during the wait");
    Ok(())
}

async fn everything_requested_is_saved(peer: &Peer, server: &TestServer, name: &str) -> Result<()> {
    let requested = server.log().await.len();
    let saved = async {
        loop {
            if let Some(state) = peer.service.local_dispatch(LONG, name).await?
                && state.checkpoint.visited.len() >= requested
            {
                return anyhow::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(8), saved).await?
}

async fn each_page_was_fetched_once(server: &TestServer) {
    let log = server.log().await;
    let targets = log.iter().map(|r| r["target"].as_str().unwrap());
    let unique = targets.collect::<std::collections::BTreeSet<_>>();
    assert_eq!((unique.len(), log.len()), (PAGES as usize, PAGES as usize));
}

#[tokio::test]
async fn a_handover_soon_after_a_slow_save_loses_nothing() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let old = quick_peer(&net, &lookup).await;
    let new = quick_peer(&net, &lookup).await;
    let _stores = [enable(&old, &server)?, enable(&new, &server)?];
    let lead = |first: usize| {
        let mut board = offers(&[old.id(), new.id()]);
        for offer in &mut board {
            offer.storage = 1 << 55;
        }
        board[first].cpu_millicores = 100_000_000;
        board[first].memory_bytes = 1 << 50;
        for peer in [&old, &new] {
            peer.service.keep.refresh(board.clone());
        }
        old.service.keep.dispatchers(LONG)[0]
    };
    assert_eq!(lead(0), old.id());
    let request = long_request(&server)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(PAGES as usize * 2);
    let work = async {
        let mut run = Box::pin(old.service.register(&request, tx));
        let handed = async {
            let name = saved_name(&mut rx, LONG).await?;
            collect_after_a_slow_save(&old, &server, &name).await?;
            assert_eq!(lead(1), new.id());
            everything_requested_is_saved(&new, &server, &name).await?;
            anyhow::Ok(name)
        };
        let name = tokio::select! { r = &mut run => panic!("early end {r:?}"), r = handed => r? };
        assert_eq!(run.await?.captured, PAGES);
        wait(&new, LONG, &name, PAGES, true).await?;
        each_page_was_fetched_once(&server).await;
        Ok(())
    };
    tokio::select! {
        _ = old.service.run() => unreachable!(),
        _ = new.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(40), work) => result?,
    }
}

#[tokio::test]
async fn a_memory_shortage_soon_after_a_slow_save_loses_nothing() -> Result<()> {
    let net = Network::new(None).unwrap();
    let server = TestServer::start().await;
    let peer = quick_peer(&net, &MemoryLookup::new()).await;
    peer.service.keep.refresh(offers(&[peer.id()]));
    let _store = enable(&peer, &server)?;
    let request = long_request(&server)?;
    let limit = |bytes| Limits {
        memory_bytes: Some(bytes),
        ..Default::default()
    };
    limit(12 << 30).save(peer.dir.path())?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(PAGES as usize * 2);
    let work = async {
        let mut run = Box::pin(peer.service.register(&request, tx));
        let paused = async {
            let name = saved_name(&mut rx, LONG).await?;
            collect_after_a_slow_save(&peer, &server, &name).await?;
            limit(512 << 20).replace(peer.dir.path())?;
            while !matches!(rx.recv().await, Some(owc_crawl::Update::Waiting(_))) {}
            everything_requested_is_saved(&peer, &server, &name).await?;
            limit(12 << 30).replace(peer.dir.path())?;
            anyhow::Ok(())
        };
        tokio::select! { r = &mut run => panic!("early end {r:?}"), r = paused => r? };
        assert_eq!(run.await?.captured, PAGES);
        each_page_was_fetched_once(&server).await;
        Ok(())
    };
    tokio::select! {
        _ = peer.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(40), work) => result?,
    }
}

#[tokio::test]
async fn a_failed_save_is_reported_even_when_the_crawl_was_already_pausing() -> Result<()> {
    let net = Network::new(None).unwrap();
    let server = TestServer::start().await;
    let peer = quick_peer(&net, &MemoryLookup::new()).await;
    peer.service.keep.refresh(offers(&[peer.id()]));
    let _store = enable(&peer, &server)?;
    let request = long_request(&server)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(PAGES as usize * 2);
    let work = async {
        let mut run = Box::pin(peer.service.register(&request, tx));
        let full = async {
            let name = saved_name(&mut rx, LONG).await?;
            collect_after_a_slow_save(&peer, &server, &name).await?;
            Limits {
                memory_bytes: Some(512 << 20),
                disk_bytes: Some(1),
                ..Default::default()
            }
            .save(peer.dir.path())?;
            anyhow::Ok(())
        };
        tokio::select! { r = &mut run => panic!("early end {r:?}"), r = full => r? };
        let error = run.await.unwrap_err().to_string();
        assert!(
            error.contains("could not save the crawl’s progress"),
            "{error}"
        );
        assert!(error.contains("waiting for"), "{error}");
        Ok(())
    };
    tokio::select! {
        _ = peer.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(20), work) => result?,
    }
}

#[tokio::test]
async fn a_pausing_crawl_gives_its_reason_while_it_waits_for_slow_pages() -> Result<()> {
    let net = Network::new(None).unwrap();
    let server = TestServer::start().await;
    let peer = Peer::new(&net, &MemoryLookup::new()).await;
    assert!(
        peer.service
            .capacity
            .set(Capacity::controlled(4_000, 4 << 30))
            .is_ok()
    );
    peer.service.keep.refresh(offers(&[peer.id()]));
    let _store = enable(&peer, &server)?;
    let request = CrawlRequest {
        limit: 9,
        ..one_page(&server, "slow.test/*")?
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let work = async {
        let mut run = Box::pin(peer.service.register(&request, tx));
        let told = async {
            let name = saved_name(&mut rx, "slow.test").await?;
            let state = || async {
                anyhow::Ok(
                    peer.service
                        .local_dispatch("slow.test", &name)
                        .await?
                        .unwrap(),
                )
            };
            while state().await?.checkpoint.visited.is_empty()
                || peer.service.fetching.try_acquire(2).is_some()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Limits {
                memory_bytes: Some(512 << 20),
                ..Default::default()
            }
            .save(peer.dir.path())?;
            while !matches!(rx.recv().await, Some(owc_crawl::Update::Waiting(_))) {}
            assert!(peer.service.dispatch.active.lock().unwrap().len() == 1);
            let status = peer
                .service
                .crawl_status(&format!("slow.test/{name}"))
                .await?;
            assert!(status.reason.unwrap().starts_with("waiting for memory"));
            anyhow::Ok(())
        };
        tokio::select! { r = &mut run => panic!("early end {r:?}"), r = told => r }
    };
    tokio::select! {
        _ = peer.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(10), work) => result?,
    }
}

#[tokio::test]
async fn no_page_is_lent_after_a_higher_dispatcher_returns() -> Result<()> {
    let site = "slow.test";
    let mut net = Network::new(None).unwrap();
    net.test_settings.site_requests_per_second = 2.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let [new, old] = first_and_next(site, &net, &lookup).await;
    old.service.keep.refresh(offers(&[old.id()]));
    let _stores = [enable(&old, &server)?, enable(&new, &server)?];
    let request = CrawlRequest {
        limit: 3,
        ..one_page(&server, "slow.test/*")?
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let work = async {
        let name = saved_name(&mut rx, site).await?;
        wait(&old, site, &name, 1, false).await?;
        page_is_lent(&old).await;
        assert!(old.service.fetching.try_acquire(2).is_some());
        old.service.keep.refresh(offers(&[new.id(), old.id()]));
        let another = async {
            while old.service.fetching.try_acquire(2).is_some()
                && new.service.fetching.try_acquire(1).is_some()
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        assert!(timeout(Duration::from_millis(1700), another).await.is_err());
        anyhow::Ok(())
    };
    tokio::select! {
        _ = old.service.run() => unreachable!(),
        r = old.service.register(&request, tx) => panic!("{r:?}"),
        result = timeout(Duration::from_secs(20), work) => result?,
    }
}
