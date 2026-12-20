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

async fn wait(peer: &Peer, site: &str, count: u64, ended: bool) -> Result<()> {
    loop {
        if peer
            .service
            .local_dispatch(site, "first")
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
async fn alone_after_restart() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.protection.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &lookup).await;
    let board = [a.id()];
    a.service.keep.refresh(offers(&board));
    {
        let (_store, _rows) = enable(&a, &server)?;
        let request = request(&server, "first")?;
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        tokio::select! {_=a.service.run()=>unreachable!(),r=a.service.register(&request,tx)=>panic!("early end {r:?}"),r=timeout(Duration::from_secs(10),wait(&a,SITE,1,false))=>r??}
    }
    let a = with_board(a, &board, &net, &lookup).await?;
    let (_store, _rows) = enable(&a, &server)?;
    tokio::select! {_=a.service.run()=>unreachable!(),r=timeout(Duration::from_secs(10),wait(&a,SITE,2,true))=>r??}
    once(&server).await;
    Ok(())
}

struct World {
    peers: Vec<Peer>,
    stores: Vec<(Arc<CrawlStore>, RowsBuilder)>,
    board: Vec<owc_ranking::Offer<String>>,
    server: TestServer,
}

impl World {
    async fn new() -> Result<Self> {
        let mut net = Network::new(None).unwrap();
        net.protection.site_requests_per_second = 1.try_into()?;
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
            &owc_ranking::ranking_for(&self.board, owc_ranking::Job::Index, site.as_bytes()),
            |taken| taken.len() >= 3,
            |_| true,
        );
        for (p, (store, _)) in self.peers.iter().zip(&self.stores) {
            if self.keep().archive_holders(site).contains(&p.id()) {
                ends::wait_for(store, |s| {
                    s.captures(&Part::whole_site(site))
                        .is_ok_and(|pages| pages.len() == count)
                })
                .await?;
            } else if !self.keep().index_holders(site).contains(&p.id())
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
async fn archive_holders_receive_captures_and_the_first_free_fetcher_signs() -> Result<()> {
    let world = World::new().await?;
    let site = "other.test";
    let ranks = world.keep().dispatch_holders(site);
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
            let _guard = if refuse {
                Some(first.fetching.lock().await)
            } else {
                None
            };
            let name = format!("page{n}");
            let request = CrawlRequest {
                name: Some(name.clone()),
                pattern: Pattern::parse(url.as_str())?,
                from: None,
                limit: 1,
            };
            let (tx, _rx) = tokio::sync::mpsc::channel(8);
            assert_eq!(
                world.peers[0]
                    .service
                    .register(&request, tx)
                    .await?
                    .captured,
                1
            );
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
                    let pages = store.with_store(|s| s.captures(&Part::whole_site(site)))?;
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
    let ranks = world.keep().dispatch_holders(site);
    let first = world.peer(ranks[0]);
    let second = world.peer(ranks[1]);
    let request = CrawlRequest {
        name: Some("first".into()),
        pattern: Pattern::parse(&world.server.pattern("big.test/*"))?,
        from: None,
        limit: 3,
    };
    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        tokio::select! {_=first.service.run()=>unreachable!(),r=first.service.register(&request,tx)=>panic!("early end {r:?}"),r=wait(second,site,1,false)=>r?}
        first.router.shutdown().await?;
        let mut board = world.board.clone();
        board.retain(|p| p.id != first.id().to_string());
        for p in &world.peers {
            p.service.keep.refresh(board.clone());
        }
        wait(second, site, 3, true).await?;
        world.captures(site, 3).await?;
        let answer = world.peers[0]
            .service
            .want_status("big.test/first")
            .await?
            .text;
        assert!(answer.contains("limit reached, 3 captures"), "{answer}");
        assert_eq!(world.server.log().await.len(), 3);
        anyhow::Ok(())
    };
    tokio::select! {_=world.run(Some(first.id()))=>unreachable!(),r=timeout(Duration::from_secs(20),work)=>r?}
}

#[tokio::test]
async fn cross_site_redirect_uses_the_destination_dispatcher_and_archive() -> Result<()> {
    let world = World::new().await?;
    let request = CrawlRequest {
        name: Some("first".into()),
        pattern: Pattern::parse("http://*.test/*")?,
        from: Some(world.server.url("status.test/redirect/other-site")),
        limit: 2,
    };
    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let start = world.keep().dispatch_holders("status.test")[0];
        let dest = world.keep().dispatch_holders("other.test")[0];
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
        assert!(
            world
                .peer(dest)
                .service
                .keep
                .clock("other.test")
                .load(std::sync::atomic::Ordering::Relaxed)
                > 0
        );
        assert_eq!(
            world
                .peer(start)
                .service
                .keep
                .clock("other.test")
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        anyhow::Ok(())
    };
    tokio::select! {_=world.run(None)=>unreachable!(),r=timeout(Duration::from_secs(15),work)=>r?}
}

#[tokio::test]
async fn returning_first_dispatcher_takes_the_checkpoint_before_lending() -> Result<()> {
    let world = World::new().await?;
    let site = "big.test";
    let ranks = world.keep().dispatch_holders(site);
    let first = world.peer(ranks[0]);
    let second = world.peer(ranks[1]);
    let request = CrawlRequest {
        name: Some("first".into()),
        pattern: Pattern::parse(&world.server.pattern("big.test/*"))?,
        from: None,
        limit: 3,
    };
    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    let mut board = world.board.clone();
    board.retain(|p| p.id != first.id().to_string());
    for p in &world.peers {
        p.service.keep.refresh(board.clone());
    }
    let work = async {
        let run = second.service.register(&request, tx);
        tokio::pin!(run);
        tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=wait(second,site,1,false)=>r?}
        for p in &world.peers {
            p.service.keep.refresh(world.board.clone());
        }
        assert_eq!(run.await?.captured, 3);
        wait(first, site, 3, true).await?;
        world.captures(site, 3).await?;
        assert_eq!(world.server.log().await.len(), 3);
        assert!(
            first
                .service
                .keep
                .clock(site)
                .load(std::sync::atomic::Ordering::Relaxed)
                > 0
        );
        anyhow::Ok(())
    };
    tokio::select! {_=world.run(None)=>unreachable!(),r=timeout(Duration::from_secs(20),work)=>r?}
}

#[tokio::test]
async fn displaced_dispatcher_hands_the_live_frontier_to_the_new_first() -> Result<()> {
    let world = World::new().await?;
    let site = "big.test";
    let ranks = world.keep().dispatch_holders(site);
    let first = world.peer(ranks[0]);
    let old = &world.peers[0];
    assert_eq!(ranks.len(), 3);
    assert!(!ranks.contains(&old.id()));
    let mut board = world.board[..3].to_vec();
    board[0].cpu_millicores = 1000;
    for p in &world.peers {
        p.service.keep.refresh(board.clone());
    }
    let previous = world.keep().dispatch_holders(site);
    assert_eq!(previous[0], old.id());
    assert!(previous.iter().all(|id| !ranks.contains(id)));
    let request = CrawlRequest {
        name: Some("first".into()),
        pattern: Pattern::parse(&world.server.pattern("big.test/*"))?,
        from: None,
        limit: 3,
    };
    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let run = old.service.register(&request, tx);
        tokio::pin!(run);
        tokio::select! {r=&mut run=>panic!("early end {r:?}"),r=wait(old,site,1,false)=>r?}
        let before = old.service.local_dispatch(site, "first").await?.unwrap();
        for p in &world.peers {
            assert_eq!(p.service.keep.dispatch_holders(site), previous);
            p.service.keep.refresh(world.board.clone());
            assert_eq!(p.service.keep.dispatch_holders(site), ranks);
        }
        tokio::select! {r=&mut run=>panic!("failed handback {r:?}"),r=wait(first,site,1,false)=>r?}
        let handed = first.service.local_dispatch(site, "first").await?.unwrap();
        assert!(handed.checkpoint.clock > before.checkpoint.clock);
        assert_eq!(handed.checkpoint.visited, before.checkpoint.visited);
        assert_eq!(run.await?.captured, 3);
        wait(first, site, 3, true).await?;
        assert!(first.service.keep.clock(site).load(Ordering::Relaxed) > 0);
        assert_eq!(world.server.log().await.len(), 3);
        world.captures(site, 3).await
    };
    tokio::select! {_=world.run(None)=>unreachable!(),r=timeout(Duration::from_secs(20),work)=>r?}
}
