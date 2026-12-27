use super::super::sealed::distributed::{collect, start};
use super::*;
use crate::running_peer::dispatch::{Checkpoint, Kept, Pending};
use anyhow::Context;
use owc_ranking::{Board, Job, Offer, job_order};
use owc_store::{EndNote, SavedCrawl};
use std::collections::BTreeSet;

const SITE: &str = "resume.test";
const WAIT: Duration = Duration::from_secs(30);

struct Task(tokio::task::JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct LivePeer {
    peer: Peer,
    store: Arc<CrawlStore>,
    _rows: RowsBuilder,
    _text: owc_store::TextBuilder,
    task: Task,
}

impl LivePeer {
    async fn start(
        network: &Network,
        lookup: &MemoryLookup,
        server: &TestServer,
        dir: TempDir,
        key: SecretKey,
    ) -> Result<Self> {
        let peer = Peer::open(network, lookup, dir, key).await;
        peer.service.keep.hurry.store(true, Ordering::Relaxed);
        peer.service.enable_crawling(Arc::new(server.fetcher()));
        let store = peer.attach()?;
        let rows = RowsBuilder::start_with(
            peer.dir.path().into(),
            store.readers().clone(),
            peer.service.rows_policy(),
            |e| panic!("{e}"),
        );
        let text =
            owc_store::TextBuilder::start(peer.dir.path().into(), store.readers().clone(), |e| {
                panic!("{e}")
            });
        store.with_store(|s| s.tell_when_changed(rows.waker()));
        let service = peer.service.clone();
        let task = Task(tokio::spawn(async move { service.run().await }));
        Ok(Self {
            peer,
            store,
            _rows: rows,
            _text: text,
            task,
        })
    }

    async fn stop(self) -> (TempDir, SecretKey) {
        let key = self.peer.service.endpoint.secret_key().clone();
        drop(self.task);
        let _ = self.peer.router.shutdown().await;
        self.peer.service.save_board(true);
        let dir = self.peer.dir;
        drop(self.store);
        drop(self._rows);
        drop(self._text);
        (dir, key)
    }

    fn id(&self) -> EndpointId {
        self.peer.id()
    }
}

fn ranked_four_keys(site: &str) -> [SecretKey; 4] {
    for seed in 0u32.. {
        let keys: [SecretKey; 4] = std::array::from_fn(|i| {
            let mut bytes = [0u8; 32];
            bytes[..4].copy_from_slice(&seed.to_le_bytes());
            bytes[4] = i as u8;
            SecretKey::from_bytes(&bytes)
        });
        let board = Board::from(
            keys.iter()
                .map(|key| {
                    let id = key.public().to_string();
                    Offer {
                        id: id.clone(),
                        fleet: id,
                        storage: 1 << 40,
                        cpu_millicores: 2000,
                        memory_bytes: 4 << 30,
                        renders_pages: true,
                        reliability_step: Some(1),
                        total_step: None,
                        holds_archive: None,
                        holds_index: None,
                        displaced: false,
                        not_ready: Vec::new(),
                        no_answer: false,
                        data_centre: false,
                        connection: None,
                        slow_disk: false,
                    }
                })
                .collect::<Vec<_>>(),
        );
        let fourth = keys[3].public().to_string();
        if [Job::Dispatch, Job::Archive, Job::Index]
            .into_iter()
            .all(|job| {
                let planned = job_order(&board, job, site.as_bytes());
                planned.len() == 3 && !planned.iter().any(|offer| offer.id == fourth)
            })
        {
            return keys;
        }
    }
    unreachable!()
}

fn share_all(peers: &[&Peer]) -> Result<()> {
    for peer in peers {
        peer.service.post_for_test();
    }
    for peer in peers {
        for other in peers {
            if peer.id() != other.id() {
                share_report(peer, other)?;
            }
        }
    }
    Ok(())
}

async fn until(mut done: impl FnMut() -> bool) -> Result<()> {
    timeout(WAIT, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;
    Ok(())
}

fn crawl_request(server: &TestServer, limit: u64) -> Result<CrawlRequest> {
    Ok(CrawlRequest {
        pattern: Pattern::parse(&server.pattern("resume.test/*"))?,
        from: None,
        limit,
    })
}

async fn run_crawl(
    peer: &Peer,
    server: &TestServer,
    limit: u64,
) -> Result<(String, owc_crawl::Report)> {
    let request = crawl_request(server, limit)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let mut name = None;
    let register = peer.service.register(&request, tx);
    tokio::pin!(register);
    let report = loop {
        tokio::select! {
            result = &mut register => break result?,
            Some(update) = rx.recv() => {
                if let owc_crawl::Update::Saved { name: key, .. } = update {
                    name = Some(key);
                }
            }
        }
    };
    while let Ok(update) = rx.try_recv() {
        if let owc_crawl::Update::Saved { name: key, .. } = update {
            name = Some(key);
        }
    }
    let key = name.context("missing crawl key")?;
    let (_, crawl_name) = key.split_once('/').context("invalid crawl key")?;
    Ok((crawl_name.to_owned(), report))
}

async fn query_counts(peer: &Peer, sql: &str) -> Result<(i64, i64, bool)> {
    let run = start(peer, sql).await?;
    let complete = run.status.is_complete();
    let (rows, _) = collect(run).await?;
    let [Value::Integer(total), Value::Integer(distinct)] = rows[0].as_slice() else {
        anyhow::bail!("unexpected rows: {rows:?}");
    };
    Ok((*total, *distinct, complete))
}

#[tokio::test]
async fn the_last_peer_crawls_saves_searches_and_queries_a_site_where_it_ranks_fourth_and_hands_everything_back()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let keys = ranked_four_keys(SITE);
    let mut nodes = Vec::new();
    for key in keys {
        nodes.push(LivePeer::start(&net, &lookup, &server, tempfile::tempdir()?, key).await?);
    }
    let refs: Vec<&Peer> = nodes.iter().map(|n| &n.peer).collect();
    share_all(&refs)?;
    let survivor = nodes.pop().unwrap();
    assert_eq!(survivor.peer.service.keep.dispatchers(SITE).len(), 3);
    assert!(
        !survivor
            .peer
            .service
            .keep
            .dispatchers(SITE)
            .contains(&survivor.id())
    );
    assert!(
        !survivor
            .peer
            .service
            .keep
            .archivers(SITE)
            .contains(&survivor.id())
    );
    assert!(
        !survivor
            .peer
            .service
            .keep
            .indexers(SITE)
            .contains(&survivor.id())
    );

    let mut stopped = Vec::new();
    for node in nodes {
        stopped.push(node.stop().await);
    }

    let (first_crawl, report) = run_crawl(&survivor.peer, &server, 2).await?;
    assert_eq!(report.captured, 2);

    until(|| {
        survivor.store.with_store(|s| s.indexed(SITE)) && survivor.peer.service.has_displaced()
    })
    .await
    .context("waiting for survivor index and displaced flag")?;

    let crawl_key = format!("{SITE}/{first_crawl}");
    timeout(WAIT, async {
        loop {
            if survivor
                .peer
                .service
                .crawl_status(&crawl_key)
                .await
                .is_ok_and(|s| s.captures == 2 && s.ready_captures == 2 && s.ended.is_some())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("waiting for first crawl status")?;

    let (total, distinct, complete) = query_counts(
        &survivor.peer,
        "SELECT count(*), count(DISTINCT capture_id) FROM captures WHERE site = 'resume.test'",
    )
    .await?;
    assert_eq!((total, distinct), (2, 2));
    assert!(!complete);

    let run = start(&survivor.peer, "SELECT count(*) FROM pages").await?;
    assert!(!run.status.is_complete());
    let (rows, _) = collect(run).await?;
    assert_eq!(rows, [vec![Value::Integer(2)]]);

    timeout(WAIT, async {
        loop {
            if let Ok(run) = start(&survivor.peer, "SELECT count(*) FROM search('Start')").await {
                assert!(!run.status.is_complete());
                if let Ok((rows, _)) = collect(run).await
                    && rows == [vec![Value::Integer(1)]]
                {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("waiting for first search")?;

    let (_, order) = survivor
        .peer
        .service
        .keep
        .dispatch_order(SITE, survivor.id());
    assert_eq!(order[0], survivor.id());

    let fast = timeout(protocol::HANDSHAKE / 2, async {
        let (second_crawl, report) = run_crawl(&survivor.peer, &server, 1)
            .await
            .context("second crawl")?;
        assert_eq!(report.captured, 1);
        loop {
            let (total, distinct, complete) = query_counts(
                &survivor.peer,
                "SELECT count(*), count(DISTINCT capture_id) FROM captures WHERE site = 'resume.test'",
            )
            .await
            .context("second query_counts")?;
            assert!(!complete);
            if total == 3 {
                assert_eq!(distinct, 3);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let status = survivor
            .peer
            .service
            .crawl_status(&format!("{SITE}/{second_crawl}"))
            .await?;
        assert_eq!(status.captures, 1);
        assert!(status.ended.is_some());
        let run = start(&survivor.peer, "SELECT count(*) FROM search('Start')")
            .await
            .context("second search")?;
        assert!(!run.status.is_complete());
        let (rows, _) = collect(run).await?;
        assert_eq!(rows, [vec![Value::Integer(1)]]);
        anyhow::Ok(second_crawl)
    })
    .await
    .context("waiting for fast second crawl")??;

    let mut returned = Vec::new();
    for (dir, key) in stopped {
        returned.push(LivePeer::start(&net, &lookup, &server, dir, key).await?);
    }
    let all_refs: Vec<&Peer> = returned
        .iter()
        .map(|n| &n.peer)
        .chain([&survivor.peer])
        .collect();
    for n in &returned {
        let _ = n
            .peer
            .service
            .ask(
                survivor.peer.service.endpoint.addr(),
                Request::CanAnswer(Vec::new()),
            )
            .await;
    }
    share_all(&all_refs)?;

    until(|| {
        for n in &returned {
            n.peer.service.check_copies(&n.store);
        }
        let archived = returned
            .iter()
            .all(|n| n.store.with_store(|s| s.verify().unwrap_or(0) == 3));
        let indexed = returned
            .iter()
            .all(|n| n.store.with_store(|s| s.indexed(SITE)) && !n.peer.service.moving());
        let survivor_clean = !survivor.store.with_store(|s| s.has_site(SITE))
            && !survivor.peer.service.has_displaced();
        archived && indexed && survivor_clean
    })
    .await
    .context("waiting for handover to returning holders")?;

    timeout(WAIT, async {
        loop {
            let mut all_dispatches = true;
            for n in &returned {
                for name in [&first_crawl, &fast] {
                    let saved = n.peer.service.local_dispatch(SITE, name).await?;
                    all_dispatches &= saved.is_some_and(|c| c.end.is_some());
                }
            }
            let survivor_empty = survivor
                .peer
                .service
                .local_dispatch(SITE, &first_crawl)
                .await?
                .is_none()
                && survivor
                    .peer
                    .service
                    .local_dispatch(SITE, &fast)
                    .await?
                    .is_none();
            if all_dispatches && survivor_empty {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        anyhow::Ok(())
    })
    .await
    .context("waiting for dispatch handover")??;

    share_all(&all_refs)?;

    for asker in [&returned[0].peer, &survivor.peer] {
        let (total, distinct, complete) = query_counts(
            asker,
            "SELECT count(*), count(DISTINCT capture_id) FROM captures WHERE site = 'resume.test'",
        )
        .await?;
        assert_eq!((total, distinct), (3, 3));
        assert!(complete);
        let run = start(asker, "SELECT count(*) FROM search('Start')").await?;
        let (rows, _) = collect(run).await?;
        assert_eq!(rows, [vec![Value::Integer(1)]]);
        timeout(WAIT, async {
            loop {
                if let Ok(run) = start(asker, "SELECT count(*) FROM search('Start')").await
                    && run.status.is_complete()
                    && let Ok((rows, _)) = collect(run).await
                    && rows == [vec![Value::Integer(1)]]
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_stand_in_dispatcher_hands_back_an_active_crawl_when_a_usual_dispatcher_returns()
-> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.test_settings.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let keys = ranked_four_keys(SITE);
    let mut nodes = Vec::new();
    for key in keys {
        nodes.push(LivePeer::start(&net, &lookup, &server, tempfile::tempdir()?, key).await?);
    }
    let refs: Vec<&Peer> = nodes.iter().map(|n| &n.peer).collect();
    share_all(&refs)?;
    let survivor = nodes.pop().unwrap();
    let top_id = survivor.peer.service.keep.dispatchers(SITE)[0];
    let top_index = nodes.iter().position(|n| n.id() == top_id).unwrap();

    let mut stopped = Vec::new();
    for node in nodes {
        let id = node.id();
        stopped.push(node.stop().await);
        survivor
            .peer
            .service
            .no_answer(id, survivor.peer.service.renewal_number(id));
    }
    let (top_dir, top_key) = stopped.swap_remove(top_index);

    let request = crawl_request(&server, 2)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let crawl = survivor.peer.service.register(&request, tx);
    tokio::pin!(crawl);

    let name = loop {
        tokio::select! {
            result = &mut crawl => panic!("early end {result:?}"),
            Some(update) = rx.recv() => {
                if let owc_crawl::Update::Saved { name, .. } = update {
                    break name.strip_prefix(&format!("{SITE}/")).unwrap().to_owned();
                }
            }
        }
    };

    timeout(WAIT, async {
        loop {
            if survivor
                .peer
                .service
                .local_dispatch(SITE, &name)
                .await?
                .is_some_and(|c| c.checkpoint.matched == 1 && c.end.is_none())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        anyhow::Ok(())
    })
    .await??;

    let top = LivePeer::start(&net, &lookup, &server, top_dir, top_key).await?;
    share_all(&[&top.peer, &survivor.peer])?;

    let report = timeout(WAIT, crawl).await??;
    assert_eq!(report.captured, 2);

    let latest = top
        .peer
        .service
        .local_dispatch(SITE, &name)
        .await?
        .context("missing crawl on returning top dispatcher")?;
    assert_eq!(latest.author, top.id());
    assert!(latest.end.is_some());

    let log = server.log().await;
    assert_eq!(
        log.iter()
            .map(|r| r["target"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["/", "/next"]
    );
    Ok(())
}

#[tokio::test]
async fn a_stand_in_dispatcher_resumes_when_handback_confirmation_fails() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.test_settings.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let keys = ranked_four_keys(SITE);
    let mut nodes = Vec::new();
    for key in keys {
        nodes.push(LivePeer::start(&net, &lookup, &server, tempfile::tempdir()?, key).await?);
    }
    let refs: Vec<&Peer> = nodes.iter().map(|n| &n.peer).collect();
    share_all(&refs)?;
    let survivor = nodes.pop().unwrap();
    let top_id = survivor.peer.service.keep.dispatchers(SITE)[0];
    let top_index = nodes.iter().position(|n| n.id() == top_id).unwrap();

    let mut stopped = Vec::new();
    for node in nodes {
        let id = node.id();
        stopped.push(node.stop().await);
        survivor
            .peer
            .service
            .no_answer(id, survivor.peer.service.renewal_number(id));
    }
    let (top_dir, top_key) = stopped.swap_remove(top_index);

    let request = crawl_request(&server, 2)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let crawl = survivor.peer.service.register(&request, tx);
    tokio::pin!(crawl);

    let name = loop {
        tokio::select! {
            result = &mut crawl => panic!("early end {result:?}"),
            Some(update) = rx.recv() => {
                if let owc_crawl::Update::Saved { name, .. } = update {
                    break name.strip_prefix(&format!("{SITE}/")).unwrap().to_owned();
                }
            }
        }
    };

    timeout(WAIT, async {
        loop {
            if survivor
                .peer
                .service
                .local_dispatch(SITE, &name)
                .await?
                .is_some_and(|c| c.checkpoint.matched == 1 && c.end.is_none())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        anyhow::Ok(())
    })
    .await??;

    let top = Peer::open(&net, &lookup, top_dir, top_key).await;
    top.service.enable_crawling(Arc::new(server.fetcher()));
    let _top_store = top.attach()?;
    survivor.peer.service.traffic.lock().unwrap().clear();
    {
        let gate = top.service.reply_gate.lock().await;
        let reached = top.service.reached_gate.notified();
        tokio::pin!(reached);
        share_all(&[&top, &survivor.peer])?;

        tokio::select! {
            result = &mut crawl => panic!("early end before handback attempt {result:?}"),
            ready = timeout(WAIT, &mut reached) => ready?,
        }
        assert!(
            survivor
                .peer
                .service
                .traffic
                .lock()
                .unwrap()
                .iter()
                .any(|(id, bytes)| *id == top.id() && *bytes > 0)
        );
        assert!(top.service.local_dispatch(SITE, &name).await?.is_none());
        let _ = top.router.shutdown().await;
        drop(gate);
    }
    assert!(top.service.local_dispatch(SITE, &name).await?.is_none());
    drop(top);

    let report = timeout(WAIT, crawl).await??;
    assert_eq!(report.captured, 2);

    let latest = survivor
        .peer
        .service
        .local_dispatch(SITE, &name)
        .await?
        .context("missing crawl on resumed stand-in")?;
    assert_eq!(latest.author, survivor.id());
    assert!(latest.end.is_some());

    let log = server.log().await;
    assert_eq!(
        log.iter()
            .map(|r| r["target"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["/", "/next"]
    );
    Ok(())
}

#[tokio::test]
async fn a_planned_fallback_dispatcher_resumes_without_panicking_after_earlier_handback_fails()
-> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.test_settings.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let keys = ranked_four_keys(SITE);
    let mut nodes = Vec::new();
    for key in keys {
        nodes.push(LivePeer::start(&net, &lookup, &server, tempfile::tempdir()?, key).await?);
    }
    let refs: Vec<&Peer> = nodes.iter().map(|n| &n.peer).collect();
    share_all(&refs)?;
    let order = nodes[0].peer.service.keep.dispatchers(SITE);
    let top_index = nodes.iter().position(|n| n.id() == order[0]).unwrap();
    let top_node = nodes.remove(top_index);
    let second_index = nodes.iter().position(|n| n.id() == order[1]).unwrap();
    let second = nodes.remove(second_index);
    let top_id = top_node.id();
    let (top_dir, top_key) = top_node.stop().await;
    let _rest = nodes;

    let top = Peer::open(&net, &lookup, top_dir, top_key).await;
    top.service.enable_crawling(Arc::new(server.fetcher()));
    let _top_store = top.attach()?;
    second
        .peer
        .service
        .no_answer(top_id, second.peer.service.renewal_number(top_id));

    let request = crawl_request(&server, 2)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let crawl = second.peer.service.register(&request, tx);
    tokio::pin!(crawl);

    let name = {
        let gate = top.service.reply_gate.lock().await;
        let reached = top.service.reached_gate.notified();
        tokio::pin!(reached);

        let name = loop {
            tokio::select! {
                result = &mut crawl => panic!("early end {result:?}"),
                Some(update) = rx.recv() => {
                    if let owc_crawl::Update::Saved { name, .. } = update {
                        break name.strip_prefix(&format!("{SITE}/")).unwrap().to_owned();
                    }
                }
            }
        };

        tokio::select! {
            result = &mut crawl => panic!("early end before handback {result:?}"),
            ready = timeout(WAIT, &mut reached) => ready?,
        }
        assert!(top.service.local_dispatch(SITE, &name).await?.is_none());
        let _ = top.router.shutdown().await;
        drop(gate);
        name
    };
    drop(top);

    let report = timeout(WAIT, crawl).await??;
    assert_eq!(report.captured, 2);

    let latest = second
        .peer
        .service
        .local_dispatch(SITE, &name)
        .await?
        .context("missing crawl on resumed planned fallback")?;
    assert_eq!(latest.author, second.id());
    assert!(latest.end.is_some());

    let log = server.log().await;
    assert_eq!(
        log.iter()
            .map(|r| r["target"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["/", "/next"]
    );
    Ok(())
}

#[tokio::test]
async fn a_network_split_with_stand_ins_merges_all_captures_and_settles_to_the_plan() -> Result<()>
{
    let mut net = Network::new(None).unwrap();
    net.test_settings.segment_archive_bytes = 250.try_into()?;
    net.test_settings.site_requests_per_second = 1.try_into()?;
    let side_a = MemoryLookup::new();
    let side_b = MemoryLookup::new();
    let server = TestServer::start().await;
    let keys = ranked_four_keys(SITE);

    let mut planned = Vec::new();
    for key in &keys[..3] {
        planned.push(
            LivePeer::start(&net, &side_a, &server, tempfile::tempdir()?, key.clone()).await?,
        );
    }
    let stand_in = LivePeer::start(
        &net,
        &side_b,
        &server,
        tempfile::tempdir()?,
        keys[3].clone(),
    )
    .await?;

    let all_refs: Vec<&Peer> = planned
        .iter()
        .map(|n| &n.peer)
        .chain([&stand_in.peer])
        .collect();
    share_all(&all_refs)?;
    let dispatch_order = planned[0].peer.service.keep.dispatchers(SITE);
    planned.sort_by_key(|n| dispatch_order.iter().position(|id| *id == n.id()));
    assert!(
        !stand_in
            .peer
            .service
            .keep
            .dispatchers(SITE)
            .contains(&stand_in.id())
    );
    assert!(
        !stand_in
            .peer
            .service
            .keep
            .archivers(SITE)
            .contains(&stand_in.id())
    );
    assert!(
        !stand_in
            .peer
            .service
            .keep
            .indexers(SITE)
            .contains(&stand_in.id())
    );

    let (crawl_a, report_a) = run_crawl(&planned[0].peer, &server, 2).await?;
    assert_eq!(report_a.captured, 2);
    let (crawl_b, report_b) = run_crawl(&stand_in.peer, &server, 2).await?;
    assert_eq!(report_b.captured, 2);

    until(|| {
        stand_in.store.with_store(|s| s.indexed(SITE)) && stand_in.peer.service.has_displaced()
    })
    .await?;

    assert!(stand_in.peer.service.used() > 250);
    assert_eq!(stand_in.peer.service.segment_count_to_read(SITE).await?, 1);

    timeout(WAIT, async {
        loop {
            let (total_b, distinct_b, complete_b) = query_counts(
                &stand_in.peer,
                "SELECT count(*), count(DISTINCT capture_id) FROM captures WHERE site = 'resume.test'",
            )
            .await?;
            assert!(!complete_b);
            if total_b == 2 {
                assert_eq!(distinct_b, 2);
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        anyhow::Ok(())
    })
    .await??;
    assert_eq!(stand_in.peer.service.segment_count_to_read(SITE).await?, 1);

    let request = crawl_request(&server, 2)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let active_crawl = stand_in.peer.service.register(&request, tx);
    tokio::pin!(active_crawl);

    let active_name = loop {
        tokio::select! {
            result = &mut active_crawl => panic!("early end {result:?}"),
            Some(update) = rx.recv() => {
                if let owc_crawl::Update::Saved { name, .. } = update {
                    break name.strip_prefix(&format!("{SITE}/")).unwrap().to_owned();
                }
            }
        }
    };

    timeout(WAIT, async {
        loop {
            if stand_in
                .peer
                .service
                .local_dispatch(SITE, &active_name)
                .await?
                .is_some_and(|c| c.checkpoint.matched == 1 && c.end.is_none())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        anyhow::Ok(())
    })
    .await??;

    side_a.set_endpoint_info(stand_in.peer.service.endpoint.addr());
    for node in &planned {
        side_b.set_endpoint_info(node.peer.service.endpoint.addr());
    }
    let all_refs: Vec<&Peer> = planned
        .iter()
        .map(|n| &n.peer)
        .chain([&stand_in.peer])
        .collect();
    share_all(&all_refs)?;

    let active_report = timeout(WAIT, active_crawl).await??;
    assert_eq!(active_report.captured, 2);

    let handed = planned[0]
        .peer
        .service
        .local_dispatch(SITE, &active_name)
        .await?
        .context("missing handed-back active crawl on top dispatcher")?;
    assert_eq!(handed.author, planned[0].id());
    assert!(handed.end.is_some());

    until(|| {
        for n in &planned {
            n.peer.service.check_copies(&n.store);
        }
        let archived = planned
            .iter()
            .all(|n| n.store.with_store(|s| s.verify().unwrap_or(0) == 6));
        let indexed = planned
            .iter()
            .all(|n| n.store.with_store(|s| s.indexed(SITE)));
        let stand_in_clean = !stand_in.store.with_store(|s| s.has_site(SITE))
            && !stand_in.peer.service.has_displaced();
        archived && indexed && stand_in_clean
    })
    .await?;

    timeout(WAIT, async {
        loop {
            let mut all_dispatches = true;
            for n in &planned {
                for name in [&crawl_a, &crawl_b, &active_name] {
                    let saved = n.peer.service.local_dispatch(SITE, name).await?;
                    all_dispatches &= saved.is_some_and(|c| c.end.is_some());
                }
            }
            let stand_in_clean = stand_in
                .peer
                .service
                .local_dispatch(SITE, &crawl_b)
                .await?
                .is_none()
                && stand_in
                    .peer
                    .service
                    .local_dispatch(SITE, &active_name)
                    .await?
                    .is_none();
            if all_dispatches && stand_in_clean {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        anyhow::Ok(())
    })
    .await??;

    share_all(&all_refs)?;

    let mut ids = BTreeSet::new();
    for asker in [&planned[0].peer, &stand_in.peer] {
        let (total, distinct, complete) = query_counts(
            asker,
            "SELECT count(*), count(DISTINCT capture_id) FROM captures WHERE site = 'resume.test'",
        )
        .await?;
        assert_eq!((total, distinct), (6, 6));
        assert!(complete);
        let (all_total, all_distinct, all_complete) = query_counts(
            asker,
            "SELECT count(*), count(DISTINCT capture_id) FROM captures",
        )
        .await?;
        assert_eq!((all_total, all_distinct), (6, 6));
        assert!(all_complete);
    }
    let segments = planned[0].peer.service.segment_count_to_read(SITE).await?;
    for segment in 0..segments {
        let key = if segment == 0 {
            SITE.to_owned()
        } else {
            format!("{SITE}#{segment}")
        };
        for node in planned.iter().chain([&stand_in]) {
            if node.store.with_store(|s| s.has_site(&key)) {
                for capture in node
                    .store
                    .with_store(|s| s.captures(&Segment::from_key(&key)))?
                {
                    ids.insert(capture.capture_id);
                }
            }
        }
    }
    assert_eq!(ids.len(), 6);
    Ok(())
}

fn saved_crawl(name: &str) -> SavedCrawl {
    SavedCrawl {
        name: name.into(),
        pattern: format!("https://{SITE}/*"),
        from: format!("https://{SITE}/"),
        limit: 2,
        began: 1,
    }
}

fn progress_checkpoint(clock: i64) -> Checkpoint {
    Checkpoint {
        visited: [(
            format!("https://{SITE}/"),
            Some(Kept::First([1; 32].into())),
        )]
        .into(),
        matched: 1,
        pending: vec![Pending {
            linked: format!("https://{SITE}/next").parse().unwrap(),
            jump: true,
            keep: true,
            follows: Some(Hash::from([1; 32])),
            redirects: 0,
            start: false,
        }],
        clock,
        next_at: 3,
        interval_micros: 1000,
        ..Default::default()
    }
}

fn end_note(name: &str) -> EndNote {
    EndNote {
        site: SITE.into(),
        name: name.into(),
        began: 1,
        ended: 25,
        capped: false,
    }
}

#[tokio::test]
async fn a_returning_dispatcher_adopts_newer_stand_in_progress_and_end_note() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let keys = ranked_four_keys(SITE);
    let mut peers = Vec::new();
    for key in keys {
        peers.push(Peer::open(&net, &lookup, tempfile::tempdir()?, key).await);
    }
    let refs: Vec<&Peer> = peers.iter().collect();
    share_all(&refs)?;
    let order = peers[0].service.keep.dispatchers(SITE);
    let mut planned = Vec::new();
    let mut d = None;
    for peer in peers {
        if order.contains(&peer.id()) {
            planned.push(peer);
        } else {
            d = Some(peer);
        }
    }
    planned.sort_by_key(|p| order.iter().position(|id| *id == p.id()));
    let [a, b, c]: [Peer; 3] = planned.try_into().ok().unwrap();
    let d = d.unwrap();
    let b_id = b.id();
    let c_id = c.id();
    let a_id = a.id();
    let b_key = b.service.endpoint.secret_key().clone();
    let c_key = c.service.endpoint.secret_key().clone();
    let a_key = a.service.endpoint.secret_key().clone();
    let _ = b.router.shutdown().await;
    let _ = c.router.shutdown().await;
    let b_dir = b.dir;
    let c_dir = c.dir;
    for peer in [&a, &d] {
        peer.service
            .no_answer(b_id, peer.service.renewal_number(b_id));
        peer.service
            .no_answer(c_id, peer.service.renewal_number(c_id));
    }

    let ended_name = "ended-handback";
    let mut state = a.service.new_dispatch(saved_crawl(ended_name));
    state = a.service.save_dispatch(&state).await?;
    state.checkpoint = progress_checkpoint(2);
    let a_rev2 = a.service.save_dispatch(&state).await?;
    a.service.repair_dispatch(SITE, ended_name, false).await?;
    assert_eq!(
        d.service.local_dispatch(SITE, ended_name).await?,
        Some(a_rev2.clone())
    );

    let open_name = "open-handback";
    let mut open = a.service.new_dispatch(saved_crawl(open_name));
    open = a.service.save_dispatch(&open).await?;
    open.checkpoint = progress_checkpoint(3);
    let a_open2 = a.service.save_dispatch(&open).await?;
    a.service.repair_dispatch(SITE, open_name, false).await?;
    assert_eq!(
        d.service.local_dispatch(SITE, open_name).await?,
        Some(a_open2.clone())
    );

    let _ = a.router.shutdown().await;
    let a_dir = a.dir;
    d.service.no_answer(a_id, d.service.renewal_number(a_id));

    let (mut resumed, running) = d
        .service
        .resume_dispatch(SITE, ended_name)
        .await?
        .context("stand-in did not resume ended_name")?;
    assert_eq!(resumed, a_rev2);
    resumed.checkpoint = progress_checkpoint(10);
    let all = d.service.keep.all_dispatchers(SITE);
    resumed = d.service.commit_dispatch(&resumed, &all).await?;
    resumed.end = Some(end_note(ended_name));
    let d_ended = d.service.commit_dispatch(&resumed, &all).await?;
    drop(running);

    let (mut resumed_open, running_open) = d
        .service
        .resume_dispatch(SITE, open_name)
        .await?
        .context("stand-in did not resume open_name")?;
    assert_eq!(resumed_open, a_open2);
    resumed_open.checkpoint = progress_checkpoint(20);
    let d_open = d.service.commit_dispatch(&resumed_open, &all).await?;
    drop(running_open);

    let a = Peer::open(&net, &lookup, a_dir, a_key).await;
    assert_eq!(
        a.service.local_dispatch(SITE, ended_name).await?,
        Some(a_rev2)
    );
    assert_eq!(
        a.service.local_dispatch(SITE, open_name).await?,
        Some(a_open2)
    );
    share_all(&[&a, &d])?;
    for peer in [&a, &d] {
        peer.service
            .no_answer(b_id, peer.service.renewal_number(b_id));
        peer.service
            .no_answer(c_id, peer.service.renewal_number(c_id));
    }

    a.service.repair_dispatch(SITE, ended_name, false).await?;
    assert_eq!(
        d.service.local_dispatch(SITE, ended_name).await?,
        Some(d_ended.clone())
    );
    assert_eq!(
        a.service.local_dispatch(SITE, ended_name).await?,
        Some(d_ended.clone())
    );

    let (handed, confirmed) = d.service.hand_back_dispatch(&d_open, &all).await?;
    assert!(confirmed);
    assert_eq!(
        a.service.local_dispatch(SITE, open_name).await?,
        Some(handed.clone())
    );
    let (mut adopted, running_a) = a
        .service
        .resume_dispatch(SITE, open_name)
        .await?
        .context("returning dispatcher did not adopt stand-in progress")?;
    assert_eq!(adopted, handed);
    adopted.end = Some(end_note(open_name));
    let a_finished = a.service.save_dispatch(&adopted).await?;
    drop(running_a);
    assert!(a_finished.end.is_some());

    let b = Peer::open(&net, &lookup, b_dir, b_key).await;
    let c = Peer::open(&net, &lookup, c_dir, c_key).await;
    share_all(&[&a, &b, &c, &d])?;
    for name in [ended_name, open_name] {
        a.service.repair_dispatch(SITE, name, false).await?;
        b.service.repair_dispatch(SITE, name, false).await?;
        d.service.repair_dispatch(SITE, name, false).await?;
        for peer in [&a, &b, &c] {
            let saved = peer
                .service
                .local_dispatch(SITE, name)
                .await?
                .context("missing dispatch on planned peer")?;
            assert!(saved.end.is_some());
        }
        assert!(d.service.local_dispatch(SITE, name).await?.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn a_partial_outage_falls_back_to_the_fourth_peer_across_archive_index_and_dispatch()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let keys = ranked_four_keys(SITE);
    let mut nodes = Vec::new();
    for key in keys {
        nodes.push(LivePeer::start(&net, &lookup, &server, tempfile::tempdir()?, key).await?);
    }
    let refs: Vec<&Peer> = nodes.iter().map(|n| &n.peer).collect();
    share_all(&refs)?;
    let d = nodes.pop().unwrap();
    let dispatch_order = d.peer.service.keep.dispatchers(SITE);
    nodes.sort_by_key(|n| dispatch_order.iter().position(|id| *id == n.id()));
    let [a, b, c]: [LivePeer; 3] = nodes.try_into().ok().unwrap();
    let c_id = c.id();
    let (c_dir, c_key) = c.stop().await;

    let (first_crawl, report) = run_crawl(&a.peer, &server, 2).await?;
    assert_eq!(report.captured, 2);

    until(|| {
        for n in [&a, &b, &d] {
            n.peer.service.check_copies(&n.store);
        }
        let archived = [&a, &b, &d]
            .iter()
            .all(|n| n.store.with_store(|s| s.verify().unwrap_or(0) == 2));
        let indexed = [&a, &b, &d]
            .iter()
            .all(|n| n.store.with_store(|s| s.indexed(SITE)));
        archived && indexed
    })
    .await
    .context("waiting for 4th peer archive and index on single-peer outage")?;

    timeout(WAIT, async {
        loop {
            let mut all = true;
            for n in [&a, &b, &d] {
                let saved = n.peer.service.local_dispatch(SITE, &first_crawl).await?;
                all &= saved.is_some_and(|c| c.end.is_some());
            }
            if all {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        anyhow::Ok(())
    })
    .await
    .context("waiting for 4th peer dispatch copy on single-peer outage")??;

    let b_id = b.id();
    let (b_dir, b_key) = b.stop().await;
    for n in [&a, &d] {
        n.peer
            .service
            .no_answer(b_id, n.peer.service.renewal_number(b_id));
        n.peer
            .service
            .no_answer(c_id, n.peer.service.renewal_number(c_id));
    }

    let request = crawl_request(&server, 1)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let register = a.peer.service.register(&request, tx);
    tokio::pin!(register);
    let mut second_crawl = None;
    let mut confirmed_two = false;
    let report = loop {
        tokio::select! {
            result = &mut register => break result?,
            Some(update) = rx.recv() => {
                if let owc_crawl::Update::Saved { name, copies, .. } = update {
                    second_crawl = name.split_once('/').map(|(_, n)| n.to_owned());
                    confirmed_two |= copies >= 2;
                }
            }
        }
    };
    while let Ok(update) = rx.try_recv() {
        if let owc_crawl::Update::Saved { name, copies, .. } = update {
            second_crawl = name.split_once('/').map(|(_, n)| n.to_owned());
            confirmed_two |= copies >= 2;
        }
    }
    assert_eq!(report.captured, 1);
    assert!(confirmed_two);
    let second_crawl = second_crawl.context("missing second crawl name")?;

    until(|| {
        for n in [&a, &d] {
            n.peer.service.check_copies(&n.store);
        }
        [&a, &d]
            .iter()
            .all(|n| n.store.with_store(|s| s.verify().unwrap_or(0) == 3))
            && d.store.with_store(|s| s.indexed(SITE))
    })
    .await
    .context("waiting for 4th peer copy on two-peer outage")?;

    let b = LivePeer::start(&net, &lookup, &server, b_dir, b_key).await?;
    let c = LivePeer::start(&net, &lookup, &server, c_dir, c_key).await?;
    let all_refs = [&a.peer, &b.peer, &c.peer, &d.peer];
    share_all(&all_refs)?;

    until(|| {
        for n in [&a, &b, &c, &d] {
            n.peer.service.check_copies(&n.store);
        }
        let archived = [&a, &b, &c]
            .iter()
            .all(|n| n.store.with_store(|s| s.verify().unwrap_or(0) == 3));
        let indexed = [&a, &b, &c]
            .iter()
            .all(|n| n.store.with_store(|s| s.indexed(SITE)));
        let d_clean = !d.store.with_store(|s| s.has_site(SITE)) && !d.peer.service.has_displaced();
        archived && indexed && d_clean
    })
    .await
    .context("waiting for partial outage handover back to planned holders")?;

    timeout(WAIT, async {
        loop {
            let mut planned_have = true;
            for n in [&a, &b, &c] {
                for name in [&first_crawl, &second_crawl] {
                    planned_have &= n
                        .peer
                        .service
                        .local_dispatch(SITE, name)
                        .await?
                        .is_some_and(|c| c.end.is_some());
                }
            }
            let d_empty = d
                .peer
                .service
                .local_dispatch(SITE, &first_crawl)
                .await?
                .is_none()
                && d.peer
                    .service
                    .local_dispatch(SITE, &second_crawl)
                    .await?
                    .is_none();
            if planned_have && d_empty {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        anyhow::Ok(())
    })
    .await
    .context("waiting for dispatch cleanup after partial outage")??;
    Ok(())
}

#[tokio::test]
async fn both_sides_of_a_split_report_incomplete_for_site_whole_corpus_and_crawl_status()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let side_one = MemoryLookup::new();
    let side_two = MemoryLookup::new();
    let server = TestServer::start().await;
    let keys = ranked_four_keys(SITE);

    let probe_board = Board::from(
        keys.iter()
            .map(|key| {
                let id = key.public().to_string();
                Offer {
                    id: id.clone(),
                    fleet: id,
                    storage: 1 << 40,
                    cpu_millicores: 2000,
                    memory_bytes: 4 << 30,
                    renders_pages: true,
                    reliability_step: Some(1),
                    total_step: None,
                    holds_archive: None,
                    holds_index: None,
                    displaced: false,
                    not_ready: Vec::new(),
                    no_answer: false,
                    data_centre: false,
                    connection: None,
                    slow_disk: false,
                }
            })
            .collect::<Vec<_>>(),
    );
    let idx_order: Vec<EndpointId> = job_order(&probe_board, Job::Index, SITE.as_bytes())
        .into_iter()
        .map(|o| o.id.parse().unwrap())
        .collect();
    let rank0_key = keys
        .iter()
        .find(|k| k.public() == idx_order[0])
        .unwrap()
        .clone();
    let rank1_key = keys
        .iter()
        .find(|k| k.public() == idx_order[1])
        .unwrap()
        .clone();
    let rank2_key = keys
        .iter()
        .find(|k| k.public() == idx_order[2])
        .unwrap()
        .clone();
    let stand_in_key = keys[3].clone();

    let rank0 = LivePeer::start(&net, &side_one, &server, tempfile::tempdir()?, rank0_key).await?;
    let stand_in =
        LivePeer::start(&net, &side_one, &server, tempfile::tempdir()?, stand_in_key).await?;
    let rank1 = LivePeer::start(&net, &side_two, &server, tempfile::tempdir()?, rank1_key).await?;
    let rank2 = LivePeer::start(&net, &side_two, &server, tempfile::tempdir()?, rank2_key).await?;

    share_all(&[&rank0.peer, &rank1.peer, &rank2.peer, &stand_in.peer])?;
    assert_eq!(rank1.peer.service.keep.indexers(SITE)[0], rank0.id());
    assert_eq!(rank1.peer.service.keep.indexers(SITE)[1], rank1.id());
    assert_eq!(rank1.peer.service.keep.indexers(SITE)[2], rank2.id());

    for n in [&rank0, &stand_in] {
        for other in [rank1.id(), rank2.id()] {
            n.peer
                .service
                .no_answer(other, n.peer.service.renewal_number(other));
        }
    }
    for n in [&rank1, &rank2] {
        for other in [rank0.id(), stand_in.id()] {
            n.peer
                .service
                .no_answer(other, n.peer.service.renewal_number(other));
        }
    }

    let (_, report_one) = run_crawl(&rank0.peer, &server, 2).await?;
    assert_eq!(report_one.captured, 2);
    let (crawl_two, report_two) = run_crawl(&rank1.peer, &server, 2).await?;
    assert_eq!(report_two.captured, 2);

    until(|| {
        rank0.store.with_store(|s| s.indexed(SITE))
            && rank1.store.with_store(|s| s.indexed(SITE))
            && rank2.store.with_store(|s| s.indexed(SITE))
    })
    .await?;

    share_all(&[&rank0.peer, &stand_in.peer])?;
    share_all(&[&rank1.peer, &rank2.peer])?;

    let (total_two, _, complete_two_site) = query_counts(
        &rank1.peer,
        "SELECT count(*), count(DISTINCT capture_id) FROM captures WHERE site = 'resume.test'",
    )
    .await?;
    assert_eq!(total_two, 2);
    assert!(!complete_two_site);

    let (all_two, _, complete_two_all) = query_counts(
        &rank1.peer,
        "SELECT count(*), count(DISTINCT capture_id) FROM captures",
    )
    .await?;
    assert_eq!(all_two, 2);
    assert!(!complete_two_all);

    let (all_one, _, complete_one_all) = query_counts(
        &rank0.peer,
        "SELECT count(*), count(DISTINCT capture_id) FROM captures",
    )
    .await?;
    assert_eq!(all_one, 2);
    assert!(!complete_one_all);

    let run = start(&rank1.peer, "SELECT count(*) FROM pages").await?;
    assert!(!run.status.is_complete());
    let (rows, _) = collect(run).await?;
    assert_eq!(rows, [vec![Value::Integer(2)]]);

    let run = start(&rank0.peer, "SELECT count(*) FROM pages").await?;
    assert!(!run.status.is_complete());
    let (rows, _) = collect(run).await?;
    assert_eq!(rows, [vec![Value::Integer(2)]]);

    let status_two = rank1
        .peer
        .service
        .crawl_status(&format!("{SITE}/{crawl_two}"))
        .await?;
    assert_eq!(status_two.captures, 2);
    assert_eq!(status_two.ready_captures, 2);

    let rank0_id = rank0.id();
    let _ = rank0.stop().await;
    stand_in
        .peer
        .service
        .no_answer(rank0_id, stand_in.peer.service.renewal_number(rank0_id));
    let (crawl_stand_in, report_stand_in) = run_crawl(&stand_in.peer, &server, 1).await?;
    assert_eq!(report_stand_in.captured, 1);
    until(|| stand_in.store.with_store(|s| s.indexed(SITE))).await?;

    let status_stand_in = stand_in
        .peer
        .service
        .crawl_status(&format!("{SITE}/{crawl_stand_in}"))
        .await?;
    assert_eq!(status_stand_in.captures, 1);
    assert!(status_stand_in.ready_last_known);
    Ok(())
}

#[tokio::test]
async fn stand_in_recovery_does_not_probe_silent_peers_and_stays_fast() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let keys = ranked_four_keys(SITE);
    let mut peers = Vec::new();
    for key in keys {
        peers.push(Peer::open(&net, &lookup, tempfile::tempdir()?, key).await);
    }
    let refs: Vec<&Peer> = peers.iter().collect();
    share_all(&refs)?;
    let d = peers.pop().unwrap();
    let dispatch_order = d.service.keep.dispatchers(SITE);
    peers.sort_by_key(|p| dispatch_order.iter().position(|id| *id == p.id()));
    let [a, b, c]: [Peer; 3] = peers.try_into().ok().unwrap();
    let a_id = a.id();
    let b_id = b.id();
    let c_id = c.id();
    let _ = a.router.shutdown().await;
    let _ = b.router.shutdown().await;
    let _ = c.router.shutdown().await;
    for id in [a_id, b_id, c_id] {
        d.service.no_answer(id, d.service.renewal_number(id));
    }

    let open_name = "fast-recovery-open";
    let mut open_state = d.service.new_dispatch(saved_crawl(open_name));
    open_state = d.service.save_dispatch(&open_state).await?;
    open_state.checkpoint = progress_checkpoint(4);
    let open_saved = d.service.save_dispatch(&open_state).await?;

    d.service.traffic.lock().unwrap().clear();
    timeout(Duration::from_secs(1), async {
        for _ in 0..3 {
            assert_eq!(
                d.service.dispatch_status(SITE, open_name).await?,
                Some(open_saved.clone())
            );
            assert_eq!(
                d.service
                    .first_dispatch(SITE, open_name, |_| true)
                    .await?
                    .map(|(s, _)| s),
                Some(open_saved.clone())
            );
            let (resumed, running) = d
                .service
                .resume_dispatch(SITE, open_name)
                .await?
                .context("stand-in did not resume unfinished crawl")?;
            assert_eq!(resumed, open_saved);
            drop(running);
        }
        anyhow::Ok(())
    })
    .await??;

    let traffic = d.service.traffic.lock().unwrap().clone();
    assert!(
        !traffic
            .iter()
            .any(|(id, _)| [a_id, b_id, c_id].contains(id)),
        "unexpected traffic to silent peers: {traffic:?}"
    );

    let net2 = Network::new(None).unwrap();
    let lookup2 = MemoryLookup::new();
    let keys2 = ranked_four_keys(SITE);
    let mut peers2 = Vec::new();
    for key in keys2 {
        peers2.push(Peer::open(&net2, &lookup2, tempfile::tempdir()?, key).await);
    }
    let refs2: Vec<&Peer> = peers2.iter().collect();
    share_all(&refs2)?;
    let order2 = peers2[0].service.keep.all_dispatchers(SITE);
    peers2.sort_by_key(|p| order2.iter().position(|id| *id == p.id()));
    let [a2, b2, c2, d2]: [Peer; 4] = peers2.try_into().ok().unwrap();
    let b2_id = b2.id();
    let c2_id = c2.id();
    let d2_id = d2.id();
    let _ = b2.router.shutdown().await;
    let _ = c2.router.shutdown().await;
    let _ = d2.router.shutdown().await;
    for id in [b2_id, c2_id, d2_id] {
        a2.service.no_answer(id, a2.service.renewal_number(id));
    }
    let later_name = "fast-recovery-later-open";
    let mut later_state = a2.service.new_dispatch(saved_crawl(later_name));
    later_state = a2.service.save_dispatch(&later_state).await?;
    later_state.checkpoint = progress_checkpoint(4);
    let later_saved = a2.service.save_dispatch(&later_state).await?;

    a2.service.traffic.lock().unwrap().clear();
    timeout(Duration::from_secs(1), async {
        for _ in 0..3 {
            assert_eq!(
                a2.service.dispatch_status(SITE, later_name).await?,
                Some(later_saved.clone())
            );
            assert_eq!(
                a2.service
                    .first_dispatch(SITE, later_name, |_| true)
                    .await?
                    .map(|(s, _)| s),
                Some(later_saved.clone())
            );
            let (resumed, running) = a2
                .service
                .resume_dispatch(SITE, later_name)
                .await?
                .context("rank 1 did not resume")?;
            assert_eq!(resumed, later_saved);
            drop(running);
        }
        anyhow::Ok(())
    })
    .await??;

    let traffic2 = a2.service.traffic.lock().unwrap().clone();
    assert!(
        !traffic2
            .iter()
            .any(|(id, _)| [b2_id, c2_id, d2_id].contains(id)),
        "unexpected traffic to silent later peers: {traffic2:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_storage_refusal_on_rank_two_forwards_the_third_dispatch_copy_to_rank_four() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let keys = ranked_four_keys(SITE);
    let mut peers = Vec::new();
    for key in keys {
        peers.push(Peer::open(&net, &lookup, tempfile::tempdir()?, key).await);
    }
    let refs: Vec<&Peer> = peers.iter().collect();
    share_all(&refs)?;
    let d = peers.pop().unwrap();
    let order = d.service.keep.dispatchers(SITE);
    peers.sort_by_key(|p| order.iter().position(|id| *id == p.id()));
    let [a, b, c]: [Peer; 3] = peers.try_into().ok().unwrap();

    Limits {
        disk_bytes: Some(1),
        ..Default::default()
    }
    .save(b.dir.path())?;

    let name = "disk-full-fallback";
    let saved = a
        .service
        .save_dispatch(&a.service.new_dispatch(saved_crawl(name)))
        .await?;
    a.service.repair_dispatch(SITE, name, false).await?;
    assert_eq!(b.service.local_dispatch(SITE, name).await?, None);
    assert_eq!(
        c.service.local_dispatch(SITE, name).await?,
        Some(saved.clone())
    );

    c.service.repair_dispatch(SITE, name, false).await?;
    assert_eq!(
        d.service.local_dispatch(SITE, name).await?,
        Some(saved.clone())
    );

    fs::remove_file(b.dir.path().join("contribution.json"))?;
    a.service.repair_dispatch(SITE, name, false).await?;
    assert_eq!(
        b.service.local_dispatch(SITE, name).await?,
        Some(saved.clone())
    );
    d.service.repair_dispatch(SITE, name, false).await?;
    assert_eq!(d.service.local_dispatch(SITE, name).await?, None);
    for peer in [&a, &b, &c] {
        assert_eq!(
            peer.service.local_dispatch(SITE, name).await?,
            Some(saved.clone())
        );
    }
    Ok(())
}

fn ranked_five_keys(site: &str) -> [SecretKey; 5] {
    for seed in 0u32.. {
        let keys: [SecretKey; 5] = std::array::from_fn(|i| {
            let mut bytes = [0u8; 32];
            bytes[..4].copy_from_slice(&seed.to_le_bytes());
            bytes[4] = i as u8;
            SecretKey::from_bytes(&bytes)
        });
        let board = Board::from(
            keys.iter()
                .map(|key| {
                    let id = key.public().to_string();
                    Offer {
                        id: id.clone(),
                        fleet: id,
                        storage: 1 << 40,
                        cpu_millicores: 2000,
                        memory_bytes: 4 << 30,
                        renders_pages: true,
                        reliability_step: Some(1),
                        total_step: None,
                        holds_archive: None,
                        holds_index: None,
                        displaced: false,
                        not_ready: Vec::new(),
                        no_answer: false,
                        data_centre: false,
                        connection: None,
                        slow_disk: false,
                    }
                })
                .collect::<Vec<_>>(),
        );
        let full = owc_ranking::full_order(&board, Job::Archive, site.as_bytes());
        let planned_index = job_order(&board, Job::Index, site.as_bytes());
        let fourth = keys[3].public().to_string();
        let fifth = keys[4].public().to_string();
        if full.len() == 5
            && full[3].id == fourth
            && full[4].id == fifth
            && !planned_index
                .iter()
                .any(|offer| offer.id == fourth || offer.id == fifth)
        {
            return keys;
        }
    }
    unreachable!()
}

#[tokio::test]
async fn stand_in_archivers_replicate_sealed_chunks_between_stand_ins_until_planned_holders_confirm()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let keys = ranked_five_keys(SITE);
    let mut nodes = Vec::new();
    for key in keys {
        nodes.push(LivePeer::start(&net, &lookup, &server, tempfile::tempdir()?, key).await?);
    }
    let refs: Vec<&Peer> = nodes.iter().map(|n| &n.peer).collect();
    share_all(&refs)?;
    let rank5 = nodes.pop().unwrap();
    let rank4 = nodes.pop().unwrap();
    let planned_ids = rank4.peer.service.keep.archivers(SITE);
    assert_eq!(planned_ids.len(), 3);
    assert!(!planned_ids.contains(&rank4.id()));
    assert!(!planned_ids.contains(&rank5.id()));

    let mut stopped = Vec::new();
    for node in nodes {
        let id = node.id();
        stopped.push(node.stop().await);
        for stand_in in [&rank4, &rank5] {
            stand_in
                .peer
                .service
                .no_answer(id, stand_in.peer.service.renewal_number(id));
        }
    }

    let page = prepare_capture(&rank4.store, "https://resume.test/", 1);
    rank4.store.with_store(|s| s.archive_group(&[page]))?;
    rank4.store.with_store(|s| s.seal_site(SITE))?;
    rank4.peer.service.archive_sealed(Some(SITE));

    until(|| {
        rank5
            .store
            .with_store(|s| s.has_site(SITE) && !s.transient(SITE) && s.verify().unwrap_or(0) == 1)
            && rank4.store.with_store(|s| s.verify().unwrap_or(0) == 1)
    })
    .await
    .context("waiting for stand-in rank 4 to replicate sealed chunk to stand-in rank 5")?;

    let (p2_dir, p2_key) = stopped.pop().unwrap();
    let mut returned = Vec::new();
    for (dir, key) in stopped {
        returned.push(LivePeer::start(&net, &lookup, &server, dir, key).await?);
    }
    let partial_refs: Vec<&Peer> = returned
        .iter()
        .map(|n| &n.peer)
        .chain([&rank4.peer, &rank5.peer])
        .collect();
    share_all(&partial_refs)?;

    until(|| {
        returned
            .iter()
            .all(|n| n.store.with_store(|s| s.verify().unwrap_or(0) == 1))
    })
    .await
    .context("waiting for two returning planned archivers to receive chunk")?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(rank4.store.with_store(|s| s.verify())?, 1);
    assert_eq!(rank5.store.with_store(|s| s.verify())?, 1);

    returned.push(LivePeer::start(&net, &lookup, &server, p2_dir, p2_key).await?);
    let all_refs: Vec<&Peer> = returned
        .iter()
        .map(|n| &n.peer)
        .chain([&rank4.peer, &rank5.peer])
        .collect();
    share_all(&all_refs)?;

    until(|| {
        let all_planned = returned
            .iter()
            .all(|n| n.store.with_store(|s| s.verify().unwrap_or(0) == 1));
        let rank4_clean =
            !rank4.store.with_store(|s| s.has_site(SITE)) && !rank4.peer.service.has_displaced();
        let rank5_clean =
            !rank5.store.with_store(|s| s.has_site(SITE)) && !rank5.peer.service.has_displaced();
        all_planned && rank4_clean && rank5_clean
    })
    .await
    .context("waiting for both stand-ins to retire after all three planned archivers confirm")?;
    Ok(())
}

#[tokio::test]
async fn a_stand_in_does_not_restart_an_active_crawl_on_a_full_disk_higher_dispatcher() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let keys = ranked_four_keys(SITE);
    let mut peers = Vec::new();
    for key in keys {
        peers.push(Peer::open(&net, &lookup, tempfile::tempdir()?, key).await);
    }
    let refs: Vec<&Peer> = peers.iter().collect();
    share_all(&refs)?;
    let d = peers.pop().unwrap();
    let order = d.service.keep.dispatchers(SITE);
    peers.sort_by_key(|p| order.iter().position(|id| *id == p.id()));
    let [a, b, c]: [Peer; 3] = peers.try_into().ok().unwrap();
    let b_id = b.id();
    let c_id = c.id();
    let _ = b.router.shutdown().await;
    let _ = c.router.shutdown().await;
    for peer in [&a, &d] {
        peer.service
            .no_answer(b_id, peer.service.renewal_number(b_id));
        peer.service
            .no_answer(c_id, peer.service.renewal_number(c_id));
    }

    let name = "full-disk-active-rank-one";
    let mut state = a.service.new_dispatch(saved_crawl(name));
    let rev1 = a.service.save_dispatch(&state).await?;
    a.service.repair_dispatch(SITE, name, false).await?;
    assert_eq!(
        d.service.local_dispatch(SITE, name).await?,
        Some(rev1.clone())
    );
    state = rev1.clone();
    state.checkpoint = progress_checkpoint(10);
    let rev2 = a.service.save_dispatch(&state).await?;

    let (resumed_a, running_a) = a
        .service
        .resume_dispatch(SITE, name)
        .await?
        .context("rank 1 did not resume")?;
    assert_eq!(resumed_a, rev2);

    Limits {
        disk_bytes: Some(1),
        ..Default::default()
    }
    .save(a.dir.path())?;

    assert!(d.service.resume_dispatch(SITE, name).await?.is_none());
    assert!(
        !d.service
            .keep
            .earlier_dispatchers(SITE, d.id())
            .contains(&a.id())
    );
    assert!(d.service.resume_dispatch(SITE, name).await?.is_none());
    assert_eq!(a.service.local_dispatch(SITE, name).await?, Some(rev2));
    assert_eq!(d.service.local_dispatch(SITE, name).await?, Some(rev1));
    drop(running_a);
    Ok(())
}

#[tokio::test]
async fn an_active_crawl_reaches_three_dispatch_copies_when_ranks_two_and_three_refuse_storage()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let keys = ranked_five_keys(SITE);
    let mut peers = Vec::new();
    for key in keys {
        peers.push(Peer::open(&net, &lookup, tempfile::tempdir()?, key).await);
    }
    let refs: Vec<&Peer> = peers.iter().collect();
    share_all(&refs)?;
    let order = peers[0].service.keep.all_dispatchers(SITE);
    assert_eq!(order.len(), 5);
    peers.sort_by_key(|p| order.iter().position(|id| *id == p.id()));
    let [p0, p1, p2, p3, p4]: [Peer; 5] = peers.try_into().ok().unwrap();
    assert_eq!(
        p0.service.keep.dispatchers(SITE),
        vec![p0.id(), p1.id(), p2.id()]
    );

    for peer in [&p1, &p2] {
        Limits {
            disk_bytes: Some(1),
            ..Default::default()
        }
        .save(peer.dir.path())?;
    }

    let name = "active-five-peer-disk-full";
    let saved = p0
        .service
        .save_dispatch(&p0.service.new_dispatch(saved_crawl(name)))
        .await?;
    let (resumed, running) = p0
        .service
        .resume_dispatch(SITE, name)
        .await?
        .context("rank 1 did not claim active crawl")?;
    assert_eq!(resumed, saved);

    p0.service.repair_dispatch(SITE, name, false).await?;
    assert_eq!(p1.service.local_dispatch(SITE, name).await?, None);
    assert_eq!(p2.service.local_dispatch(SITE, name).await?, None);
    assert_eq!(
        p3.service.local_dispatch(SITE, name).await?,
        Some(saved.clone())
    );
    assert_eq!(p4.service.local_dispatch(SITE, name).await?, None);

    p3.service.repair_dispatch(SITE, name, false).await?;
    assert_eq!(p1.service.local_dispatch(SITE, name).await?, None);
    assert_eq!(p2.service.local_dispatch(SITE, name).await?, None);
    assert_eq!(
        p3.service.local_dispatch(SITE, name).await?,
        Some(saved.clone())
    );
    assert_eq!(
        p4.service.local_dispatch(SITE, name).await?,
        Some(saved.clone())
    );

    drop(running);
    fs::remove_file(p1.dir.path().join("contribution.json"))?;
    fs::remove_file(p2.dir.path().join("contribution.json"))?;
    p0.service.repair_dispatch(SITE, name, false).await?;
    p1.service.repair_dispatch(SITE, name, false).await?;
    p3.service.repair_dispatch(SITE, name, false).await?;
    p4.service.repair_dispatch(SITE, name, false).await?;
    for peer in [&p0, &p1, &p2] {
        assert_eq!(
            peer.service.local_dispatch(SITE, name).await?,
            Some(saved.clone())
        );
    }
    assert_eq!(p3.service.local_dispatch(SITE, name).await?, None);
    assert_eq!(p4.service.local_dispatch(SITE, name).await?, None);
    Ok(())
}

#[tokio::test]
async fn restarting_a_caught_up_planned_archiver_does_not_copy_sealed_chunks_to_rank_four()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let keys = ranked_four_keys(SITE);
    let mut nodes = Vec::new();
    for key in keys {
        nodes.push(LivePeer::start(&net, &lookup, &server, tempfile::tempdir()?, key).await?);
    }
    let refs: Vec<&Peer> = nodes.iter().map(|n| &n.peer).collect();
    share_all(&refs)?;
    let rank4 = nodes.pop().unwrap();
    let archive_order = rank4.peer.service.keep.archivers(SITE);
    assert_eq!(archive_order.len(), 3);
    assert!(!archive_order.contains(&rank4.id()));
    nodes.sort_by_key(|n| archive_order.iter().position(|id| *id == n.id()));
    let [first, second, third]: [LivePeer; 3] = nodes.try_into().ok().unwrap();

    let page1 = prepare_capture(&first.store, "https://resume.test/", 1);
    first.store.with_store(|s| s.archive_group(&[page1]))?;
    first.store.with_store(|s| s.seal_site(SITE))?;
    first.peer.service.archive_sealed(Some(SITE));

    until(|| {
        [&first, &second, &third].iter().all(|n| {
            n.store.with_store(|s| {
                s.has_site(SITE) && s.open_chunk(SITE).is_none() && s.verify().unwrap_or(0) == 1
            })
        }) && second.peer.service.keep.confirmed_by(SITE, third.id())
    })
    .await
    .context("waiting for all three planned archivers to confirm first sealed chunk")?;
    assert!(!rank4.store.with_store(|s| s.has_site(SITE)));

    let third_id = third.id();
    let _stopped = third.stop().await;
    for node in [&first, &second, &rank4] {
        node.peer
            .service
            .no_answer(third_id, node.peer.service.renewal_number(third_id));
    }
    second
        .peer
        .service
        .keep
        .tell(
            &second.peer.service,
            SITE,
            crate::running_peer::keep::Change::Sealed,
            None,
            Some(third_id),
        )
        .await;
    second
        .peer
        .service
        .keep
        .tell(
            &second.peer.service,
            SITE,
            crate::running_peer::keep::Change::Sealed,
            None,
            None,
        )
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!rank4.store.with_store(|s| s.has_site(SITE)));

    let page2 = prepare_capture(&first.store, "https://resume.test/next", 2);
    first.store.with_store(|s| s.archive_group(&[page2]))?;
    first.store.with_store(|s| s.seal_site(SITE))?;
    first.peer.service.archive_sealed(Some(SITE));

    until(|| {
        second.store.with_store(|s| s.verify().unwrap_or(0) == 2)
            && rank4.store.with_store(|s| {
                s.has_site(SITE) && !s.transient(SITE) && s.verify().unwrap_or(0) == 2
            })
    })
    .await
    .context("waiting for rank 4 to step in for new unconfirmed sealed chunk")?;
    Ok(())
}

#[tokio::test]
async fn rank_one_fails_over_to_rank_four_when_rank_two_confirmed_and_stopped_before_rank_three()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let keys = ranked_four_keys(SITE);
    let mut nodes = Vec::new();
    for key in keys {
        nodes.push(LivePeer::start(&net, &lookup, &server, tempfile::tempdir()?, key).await?);
    }
    let refs: Vec<&Peer> = nodes.iter().map(|n| &n.peer).collect();
    share_all(&refs)?;
    let rank4 = nodes.pop().unwrap();
    let archive_order = rank4.peer.service.keep.archivers(SITE);
    assert_eq!(archive_order.len(), 3);
    assert!(!archive_order.contains(&rank4.id()));
    nodes.sort_by_key(|n| archive_order.iter().position(|id| *id == n.id()));
    let [first, second, third]: [LivePeer; 3] = nodes.try_into().ok().unwrap();

    let third_id = third.id();
    let _stopped_third = third.stop().await;
    let (rank4_dir, rank4_key) = rank4.stop().await;

    let page1 = prepare_capture(&first.store, "https://resume.test/", 1);
    first.store.with_store(|s| s.archive_group(&[page1]))?;
    first.store.with_store(|s| s.seal_site(SITE))?;
    first.peer.service.archive_sealed(Some(SITE));

    until(|| {
        second.store.with_store(|s| s.verify().unwrap_or(0) == 1)
            && first.peer.service.keep.confirmed_by(SITE, second.id())
    })
    .await
    .context("waiting for rank 2 to confirm sealed chunk to rank 1")?;

    let second_id = second.id();
    let _stopped_second = second.stop().await;
    let rank4 = LivePeer::start(&net, &lookup, &server, rank4_dir, rank4_key).await?;
    share_all(&[&first.peer, &rank4.peer])?;
    for id in [second_id, third_id] {
        for node in [&first, &rank4] {
            node.peer
                .service
                .no_answer(id, node.peer.service.renewal_number(id));
        }
    }
    assert!(first.peer.service.keep.confirmed_by(SITE, second_id));
    assert!(!first.peer.service.keep.confirmed_by(SITE, third_id));

    first
        .peer
        .service
        .keep
        .tell(
            &first.peer.service,
            SITE,
            crate::running_peer::keep::Change::Sealed,
            None,
            None,
        )
        .await;

    until(|| {
        rank4
            .store
            .with_store(|s| s.has_site(SITE) && !s.transient(SITE) && s.verify().unwrap_or(0) == 1)
    })
    .await
    .context("waiting for rank 1 to fail over sealed chunk to rank 4")?;
    Ok(())
}
