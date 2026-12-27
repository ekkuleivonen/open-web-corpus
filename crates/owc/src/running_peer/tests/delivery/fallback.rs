use super::super::sealed::distributed::{collect, start};
use super::*;
use anyhow::Context;
use owc_ranking::{Board, Job, Offer, job_order};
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

    let top = LivePeer::start(&net, &lookup, &server, top_dir, top_key).await?;
    {
        let gate = top.peer.service.reply_gate.lock().await;
        let reached = top.peer.service.reached_gate.notified();
        tokio::pin!(reached);
        share_all(&[&top.peer, &survivor.peer])?;

        tokio::select! {
            result = &mut crawl => panic!("early end before handback attempt {result:?}"),
            _ = timeout(WAIT, &mut reached) => {}
        }
        let _ = top.peer.router.shutdown().await;
        drop(gate);
    }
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
    Ok(())
}

#[tokio::test]
async fn a_network_split_with_stand_ins_merges_all_captures_and_settles_to_the_plan() -> Result<()>
{
    let net = Network::new(None).unwrap();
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

    side_a.set_endpoint_info(stand_in.peer.service.endpoint.addr());
    for node in &planned {
        side_b.set_endpoint_info(node.peer.service.endpoint.addr());
    }
    share_all(&all_refs)?;

    until(|| {
        let archived = planned
            .iter()
            .all(|n| n.store.with_store(|s| s.verify().unwrap_or(0) == 4));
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
                for name in [&crawl_a, &crawl_b] {
                    let saved = n.peer.service.local_dispatch(SITE, name).await?;
                    all_dispatches &= saved.is_some_and(|c| c.end.is_some());
                }
            }
            let stand_in_clean = stand_in
                .peer
                .service
                .local_dispatch(SITE, &crawl_b)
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
        assert_eq!((total, distinct), (4, 4));
        assert!(complete);
        let (all_total, all_distinct, all_complete) = query_counts(
            asker,
            "SELECT count(*), count(DISTINCT capture_id) FROM captures",
        )
        .await?;
        assert_eq!((all_total, all_distinct), (4, 4));
        assert!(all_complete);
        assert_eq!(asker.service.segment_count_to_read(SITE).await?, 1);
    }
    for capture in planned[0]
        .store
        .with_store(|s| s.captures(&Segment::from_key(SITE)))?
    {
        ids.insert(capture.capture_id);
    }
    assert_eq!(ids.len(), 4);
    Ok(())
}
