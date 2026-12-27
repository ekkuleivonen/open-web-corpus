mod displaced;

use super::super::sealed::distributed::{collect, start};
use super::*;
use owc_ranking::Offer;
use std::sync::atomic::Ordering;

const SITE: &str = "example.com";

struct Node {
    task: Task,
    _rows: RowsBuilder,
    store: Arc<CrawlStore>,
    peer: Peer,
}

struct Task(tokio::task::JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Node {
    fn new(peer: Peer, board: &[Offer<String>]) -> Result<Self> {
        let policy = peer.service.rows_policy();
        Self::with_rows(peer, board, policy)
    }

    fn with_rows(
        peer: Peer,
        board: &[Offer<String>],
        policy: owc_store::RowsPolicy,
    ) -> Result<Self> {
        let service = peer.service.clone();
        service.keep.refresh(board.to_vec());
        let store = peer.attach()?;
        let rows = RowsBuilder::start_with(
            peer.dir.path().into(),
            store.readers().clone(),
            policy,
            |e| panic!("{e}"),
        );
        store.with_store(|s| s.tell_when_changed(rows.waker()));
        let task = tokio::spawn(async move { service.run().await });
        Ok(Self {
            task: Task(task),
            _rows: rows,
            store,
            peer,
        })
    }

    fn id(&self) -> EndpointId {
        self.peer.id()
    }

    fn seal(&self) -> Result<()> {
        self.store.with_store(|s| s.seal_site(SITE))?;
        self.peer.service.archive_sealed(Some(SITE));
        Ok(())
    }

    async fn indexed(&self, count: u64) -> Result<()> {
        ready(&self.peer.service, count).await?;
        ends::wait_for(&self.store, |s| {
            s.open_chunk(SITE).is_none()
                && s.sealed_chunks(SITE).unwrap().is_empty()
                && s.known_inputs(SITE).unwrap().len() == count as usize
        })
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                "{}: {e}, open {:?}, sealed {:?}",
                self.id(),
                self.store.with_store(|s| s.open_chunk(SITE)),
                self.store.with_store(|s| s.sealed_chunks(SITE))
            )
        })
    }

    async fn doctor(&self, archive: bool, index: bool) -> Result<()> {
        let report = self.peer.doctor().await?;
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert_eq!(report.sealed.len(), usize::from(archive));
        assert_eq!(report.sql_segments, u64::from(index));
        assert_eq!(self.peer.dir.path().join("index/parsed").exists(), index);
        Ok(())
    }

    async fn query(&self, site: &str, holder: EndpointId, n: usize) -> Result<()> {
        let sql = format!(
            "SELECT d.text,t.text FROM captures c JOIN dom d USING(capture_id) JOIN documents t USING(capture_id) WHERE c.site='{site}' AND d.name='h2'"
        );
        let run = start(&self.peer, &sql).await?;
        assert!(
            run.status.to_string().contains(&holder.to_string()),
            "{}",
            run.status
        );
        let (rows, _) = collect(run).await?;
        assert_eq!(
            rows,
            vec![
                vec![
                    Value::Text("Cancellation".into()),
                    Value::Text("<h2>Cancellation</h2>".into())
                ];
                n
            ]
        );
        let run = start(&self.peer, "SELECT count(*) FROM captures").await?;
        assert_eq!(collect(run).await?.0, [vec![Value::Integer(n as i64)]]);
        Ok(())
    }
}

async fn crawl_page(archive: &Node, url: &url::Url) -> Result<String> {
    let request = CrawlRequest {
        pattern: Pattern::parse(url.as_str())?,
        from: None,
        limit: 1,
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let result = timeout(
        Duration::from_secs(15),
        archive.peer.service.register(&request, tx),
    )
    .await??;
    assert_eq!(result.captured, 1);
    while let Some(update) = rx.recv().await {
        if let owc_crawl::Update::Saved { name, .. } = update {
            return Ok(name.split_once('/').unwrap().1.to_owned());
        }
    }
    anyhow::bail!("missing saved update")
}

async fn separate(
    network: &Network,
    lookup: &MemoryLookup,
) -> Result<(Vec<Node>, Vec<Offer<String>>)> {
    let (peers, board) = ranked_peers(network, lookup, SITE).await?;
    Ok((
        peers
            .into_iter()
            .map(|p| Node::new(p, &board))
            .collect::<Result<_>>()?,
        board,
    ))
}

pub(super) async fn ranked_peers(
    network: &Network,
    lookup: &MemoryLookup,
    site: &str,
) -> Result<(Vec<Peer>, Vec<Offer<String>>)> {
    let mut peers = vec![];
    for i in 1..=9 {
        peers.push(
            Peer::open(
                network,
                lookup,
                tempfile::tempdir()?,
                SecretKey::from_bytes(&[i; 32]),
            )
            .await,
        );
    }
    let mut board = offers(&peers.iter().map(Peer::id).collect::<Vec<_>>());
    for (i, p) in board.iter_mut().enumerate() {
        match i {
            0..3 => {
                p.storage = 1 << 55;
                p.cpu_millicores = 1;
            }
            3..6 => p.storage = 1 << 35,
            _ => {
                p.storage = 1 << 20;
                p.cpu_millicores = 1 << 30;
                p.memory_bytes = 1 << 55;
            }
        }
    }
    let keep = &peers[0].service.keep;
    keep.refresh(board.clone());
    let mut order = keep.archivers(site);
    order.extend(keep.indexers(site));
    order.extend(keep.dispatchers(site));
    assert_eq!(
        order
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        9
    );
    assert!(order[6..].contains(&keep.fetch_ranking(TERMS.as_bytes())[0]));
    peers.sort_by_key(|p| order.iter().position(|&id| id == p.id()).unwrap());
    Ok((peers, board))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_archiver_newly_assigned_its_own_tables_is_not_ready_for_index() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (peers, board) = ranked_peers(&network, &lookup, SITE).await?;
    let peer = &peers[0];
    let service = &peer.service;
    let store = peer.attach()?;
    let capture = prepare_capture(&store, TERMS, 1);
    store.with_store(|s| {
        s.archive_group(&[capture])?;
        s.seal_site(SITE)
    })?;
    service.keep.refresh(board);
    assert!(!service.keep.indexers(SITE).contains(&peer.id()));
    let running = service.run();
    tokio::pin!(running);
    assert!(futures::poll!(&mut running).is_pending());
    service.keep.refresh(offers(&[peer.id()]));
    let check = async {
        while !service.keep.copying()[1] {
            tokio::task::yield_now().await;
        }
        assert_eq!(service.keep.copying(), [false, true]);
        Ok(())
    };
    tokio::select! {
        _ = running => unreachable!(),
        result = timeout(Duration::from_secs(5), check) => result?,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ranked_fetcher_archives_a_real_page_and_only_indexes_answer_sql() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let site = "formats.test";
    let (peers, board) = ranked_peers(&network, &lookup, site).await?;
    let mut nodes = Vec::new();
    for peer in peers {
        assert!(
            peer.service
                .capacity
                .set(Capacity::controlled(8000, 4 << 30))
                .is_ok()
        );
        peer.service.enable_crawling(Arc::new(server.fetcher()));
        nodes.push(Node::new(peer, &board)?);
    }
    let archive = &nodes[0];
    let dispatch = &nodes[6].peer.service;
    let mut first = None;
    for path in ["/", "/data.json", "/data.csv"] {
        let name = crawl_page(archive, &server.url(&format!("{site}{path}"))).await?;
        if first.is_none() {
            first = Some(name.clone());
        }
        assert!(
            dispatch
                .local_dispatch(site, &name)
                .await?
                .unwrap()
                .end
                .is_some()
        );
    }
    assert_eq!(server.log().await.len(), 3);
    let file = archive.store.with_store(|s| s.open_chunk(site)).unwrap();
    archive.store.with_store(|s| s.seal_site(site))?;
    archive.peer.service.archive_sealed(Some(site));
    for node in &nodes[..3] {
        ends::wait_for(&node.store, |s| s.sealed_chunks(site).unwrap() == [file]).await?;
        let pages = node
            .store
            .with_store(|s| s.captures(&Segment::from_key(site)))?;
        assert_eq!(pages.len(), 3);
        for page in pages {
            let fetcher = dispatch.keep.fetch_ranking(page.record.url.as_bytes())[0];
            assert!(nodes[6..].iter().any(|n| n.id() == fetcher));
            assert_eq!(*page.record.peer, *fetcher.as_bytes());
        }
        node.doctor(true, false).await?;
    }
    for node in &nodes[3..6] {
        ready(&node.peer.service, 3).await?;
        ends::wait_for(&node.store, |s| {
            s.open_chunk(site).is_none()
                && s.sealed_chunks(site).unwrap().is_empty()
                && s.known_inputs(site).unwrap() == [file]
        })
        .await?;
        node.doctor(false, true).await?;
        for table in ["documents", "dom", "links", "json", "csv"] {
            let sql = format!("SELECT capture_id FROM {table} LIMIT 1");
            assert_eq!(
                query(&node.peer.service, &node.store, &sql).await.len(),
                1,
                "{table}"
            );
        }
    }
    for node in &nodes[6..] {
        assert!(!node.store.with_store(|s| s.has_site(site)));
        node.doctor(false, false).await?;
    }
    let run = start(&archive.peer, "SELECT d.text FROM captures c JOIN dom d USING(capture_id) WHERE c.site='formats.test' AND d.name='h1'").await?;
    assert!(run.status.to_string().contains(&nodes[3].id().to_string()));
    assert_eq!(collect(run).await?.0, [vec![Value::Text("Formats".into())]]);
    let key = format!("{site}/{}", first.unwrap());
    assert!(dispatch.crawl_status(&key).await.is_err());
    timeout(Duration::from_secs(10), async {
        while archive
            .peer
            .service
            .crawl_status(&key)
            .await
            .unwrap()
            .ready_captures
            != 1
        {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn sealed_index_chain_starts_with_the_earlier_index_and_compares_with_every_archiver()
-> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (peers, board) = ranked_peers(&network, &lookup, SITE).await?;
    let mut stores = Vec::new();
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
        stores.push(peer.attach()?);
    }
    let [a, b, c, i, j, k, ..] = peers.as_slice() else {
        unreachable!()
    };
    let seal = |at| -> Result<()> {
        let capture = prepare_capture(&stores[0], TERMS, at);
        stores[0].with_store(|s| s.archive_group(&[capture]))?;
        stores[0].with_store(|s| s.seal_site(SITE))?;
        Ok(())
    };
    let sources = |p: &Peer| std::mem::take(&mut *p.service.keep.followed.lock().unwrap());
    seal(1)?;
    for only in [None, Some(j.id()), Some(k.id())] {
        a.service
            .keep
            .index_reconcile(&a.service, SITE, only, false)
            .await;
    }
    assert_eq!(sources(i), [a.id()]);
    assert!(sources(j).is_empty() && sources(k).is_empty());
    for p in [i, j] {
        p.service
            .keep
            .tell_index(&p.service, SITE, keep::Change::Sealed, None)
            .await;
    }
    assert_eq!(sources(j), [i.id()]);
    assert_eq!(sources(k), [j.id()]);
    for p in [i, j, k] {
        p.service
            .keep
            .index_reconcile(&p.service, SITE, None, false)
            .await;
    }
    let archivers = [a.id(), b.id(), c.id()];
    assert_eq!(sources(i), archivers);
    assert_eq!(sources(j), [&[i.id()][..], &archivers].concat());
    assert_eq!(sources(k), [&[j.id()][..], &archivers].concat());
    i.service
        .requests
        .other_version
        .store(true, Ordering::Relaxed);
    seal(2)?;
    a.service
        .keep
        .index_reconcile(&a.service, SITE, None, false)
        .await;
    assert_eq!(sources(j), [a.id()]);
    assert!(sources(k).is_empty());
    k.service
        .keep
        .index_reconcile(&k.service, SITE, None, false)
        .await;
    assert_eq!(sources(k)[0], j.id());
    assert_eq!(stores[5].with_store(|s| s.known_inputs(SITE))?.len(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn doctor_reports_an_index_promoted_before_its_archive_is_restored() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (nodes, _) = separate(&network, &lookup).await?;
    let [a, _, _, i, ..] = nodes.as_slice() else {
        unreachable!()
    };
    let capture = prepare_capture(&a.store, TERMS, 1);
    a.peer.service.deliver_capture(&capture).await?;
    a.seal()?;
    i.indexed(1).await?;
    i.doctor(false, true).await?;
    i.peer.service.keep.refresh(offers(&[i.id()]));
    i.store.with_store(|s| s.select_storage(SITE, true))?;
    let report = i.peer.doctor().await?;
    assert_eq!(report.sql_segments, 1);
    assert!(
        report
            .problems
            .iter()
            .any(|p| p.what.starts_with("captures of") && p.detail.contains("missing archive")),
        "{:?}",
        report.problems
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_indexes_build_tables_and_keep_query_inputs_after_forwarding() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (nodes, board) = separate(&network, &lookup).await?;
    let [a, _, _, i, j, k, d, _, _] = nodes.as_slice() else {
        unreachable!()
    };
    let gate = j
        .peer
        .service
        .live_bytes
        .clone()
        .acquire_many_owned(LIVE_BYTES as u32)
        .await?;
    let capture = prepare_capture(&d.store, TERMS, 11);
    assert_eq!(d.peer.service.deliver_capture(&capture).await?, (a.id(), 1));
    let file = a.store.with_store(|s| s.open_chunk(SITE)).unwrap();
    ends::wait_for(&i.store, |s| s.open_chunk(SITE) == Some(file)).await?;
    ready(&i.peer.service, 1).await?;
    assert!(!k.store.with_store(|s| s.has_site(SITE)));
    a.seal()?;
    ends::wait_for(&i.store, |s| s.sealed_chunks(SITE).unwrap() == [file]).await?;
    assert!(!j.store.with_store(|s| s.has_site(SITE)));
    drop(gate);
    for node in &nodes[3..6] {
        node.indexed(1).await?;
    }
    for node in &nodes[..3] {
        ends::wait_for(&node.store, |s| s.sealed_chunks(SITE).unwrap() == [file]).await?;
    }
    for (rank, node) in nodes.iter().enumerate() {
        node.doctor(rank < 3, (3..6).contains(&rank)).await?;
    }
    d.query(SITE, i.id(), 1).await?;
    let reader = i.store.readers().enter();
    let mut changed = board.clone();
    changed
        .iter_mut()
        .find(|o| o.id == i.id().to_string())
        .unwrap()
        .storage = 0;
    i.peer.service.keep.refresh(changed);
    assert!(!i.peer.service.keep.indexers(SITE).contains(&i.id()));
    assert!(i.store.with_store(|s| s.indexed(SITE)));
    drop(reader);
    ends::wait_for(&i.store, |s| !s.has_site(SITE) && !s.indexed(SITE)).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_archive_and_index_take_over_and_a_returning_index_catches_up() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (nodes, board) = separate(&network, &lookup).await?;
    let mut nodes = nodes;
    let i = nodes.remove(3);
    let [a, b, _, j, k, d, _, _] = nodes.as_slice() else {
        unreachable!()
    };
    for node in [a, j] {
        node.peer
            .service
            .requests
            .other_version
            .store(true, Ordering::Relaxed);
    }
    let capture = prepare_capture(&d.store, TERMS, 1);
    assert_eq!(d.peer.service.deliver_capture(&capture).await?, (b.id(), 1));
    for node in [&i, k] {
        ready(&node.peer.service, 1).await?;
    }
    b.seal()?;
    for node in [&i, k] {
        node.indexed(1).await?;
    }
    j.peer
        .service
        .requests
        .other_version
        .store(false, Ordering::Relaxed);
    b.peer.service.keep.reconnected();
    j.indexed(1).await?;
    let Node {
        task,
        _rows,
        store,
        peer,
    } = i;
    task.0.abort();
    peer.router.shutdown().await?;
    drop((task, _rows, store));
    d.query(SITE, j.id(), 1).await?;
    let next = prepare_capture(&d.store, TERMS, 2);
    assert_eq!(d.peer.service.deliver_capture(&next).await?, (b.id(), 1));
    b.seal()?;
    j.indexed(2).await?;
    let returning = Peer::open(
        &network,
        &lookup,
        peer.dir,
        peer.service.endpoint.secret_key().clone(),
    )
    .await;
    let i = Node::new(returning, &board)?;
    i.indexed(2).await?;
    d.query(SITE, i.id(), 2).await?;
    Ok(())
}

#[tokio::test]
async fn a_lone_holder_keeps_both_copies_and_answers_from_its_tables() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let board = offers(&[peer.id()]);
    let server = TestServer::start().await;
    peer.service.enable_crawling(Arc::new(server.fetcher()));
    let node = Node::new(peer, &board)?;
    let name = crawl_page(&node, &server.url("size.test/terms")).await?;
    node.store.with_store(|s| s.seal_site("size.test"))?;
    ready(&node.peer.service, 1).await?;
    node.query("size.test", node.id(), 1).await?;
    let key = format!("size.test/{name}");
    timeout(Duration::from_secs(10), async {
        while node
            .peer
            .service
            .crawl_status(&key)
            .await
            .unwrap()
            .ready_captures
            != 1
        {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    node.doctor(true, true).await
}

#[tokio::test]
async fn stored_bytes_match_the_disk_while_running_after_a_restart_and_after_letting_go()
-> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peer = Peer::new(&network, &lookup).await;
    let empty = peer.service.used();
    let board = offers(&[peer.id()]);
    let node = Node::new(peer, &board)?;
    let capture = prepare_capture(&node.store, TERMS, 1);
    node.peer.service.deliver_capture(&capture).await?;
    node.seal()?;
    ready(&node.peer.service, 1).await?;
    let Node {
        task,
        _rows: rows,
        store,
        peer,
    } = node;
    drop((task, rows, store));

    let service = &peer.service;
    let archive = service.used();
    Limits {
        disk_bytes: Some(archive + 1),
        ..Default::default()
    }
    .save(peer.dir.path())?;
    assert!(service.admits(1));
    tokio::time::pause();
    tokio::select! {
        _ = service.keep_measuring_index() => unreachable!(),
        measured = timeout(INDEX_MEASURED_EVERY * 2, async {
            while service.used() == archive {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }) => measured?,
    }
    tokio::time::resume();
    assert!(!service.admits(1));
    let running = service.used();

    let peer = peer.restart(&network, &lookup).await;
    assert_eq!(peer.service.used(), running);
    let next = Peer::new(&network, &lookup).await;
    let board = offers(&[next.id()]);
    let _next = Node::new(next, &board)?;
    let node = Node::new(peer, &board)?;
    ends::wait_for(&node.store, |s| !s.has_site(SITE)).await?;
    let service = &node.peer.service;
    service.measure_index().await?;
    timeout(Duration::from_secs(10), async {
        while service.used() != empty {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("{} bytes left, expected {empty}", service.used()))?;
    for (path, bytes) in [
        ("index/parsed/a/v1/0/one", 300),
        ("index/parsed/a/v1/0/two", 70),
        ("index/search/v1/words", 9_000),
        ("parts/b/three", 5),
    ] {
        let path = node.peer.dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(path, vec![0; bytes])?;
    }
    service.measure_index().await?;
    assert_eq!(service.used(), empty + 9_375);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retried_capture_on_overlapping_holders_is_indexed_once() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&network, &lookup).await;
    let b = Peer::new(&network, &lookup).await;
    let board = offers(&[a.id(), b.id()]);
    let a = Node::new(a, &board)?;
    let b = Node::new(b, &board)?;
    let capture = prepare_capture(&b.store, TERMS, 1);
    for _ in 0..2 {
        assert_eq!(b.peer.service.deliver_capture(&capture).await?, (a.id(), 1));
    }
    a.seal()?;
    for node in [&a, &b] {
        ends::wait_for(&node.store, |s| s.sealed_chunks(SITE).unwrap().len() == 1).await?;
        assert_eq!(node.store.with_store(|s| s.verify())?, 1);
        ready(&node.peer.service, 1).await?;
        node.doctor(true, true).await?;
    }
    b.query(SITE, a.id(), 1).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn losing_archive_rank_preserves_the_index_after_all_archives_confirm() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (nodes, board) = separate(&network, &lookup).await?;
    let i = &nodes[3];
    i.peer.service.keep.refresh(offers(&[i.id()]));
    let capture = prepare_capture(&i.store, TERMS, 1);
    i.peer.service.deliver_capture(&capture).await?;
    i.seal()?;
    ready(&i.peer.service, 1).await?;
    let files = i.store.with_store(|s| s.sealed_chunks(SITE))?;
    assert_eq!(files.len(), 1);
    let reader = i.store.readers().enter();
    i.peer.service.keep.refresh(board);
    for archive in &nodes[..3] {
        ends::wait_for(&archive.store, |s| s.sealed_chunks(SITE).unwrap() == files).await?;
    }
    assert_eq!(i.store.with_store(|s| s.sealed_chunks(SITE))?, files);
    drop(reader);
    i.indexed(1).await?;
    i.doctor(false, true).await?;
    nodes[6].query(SITE, i.id(), 1).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_archive_feeds_the_next_index_when_both_first_ranks_are_down() -> Result<()> {
    missing_overlap(0).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_middle_archive_forwards_when_the_last_archive_is_the_missing_first_index() -> Result<()>
{
    missing_overlap(2).await
}

async fn missing_overlap(rank: usize) -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (nodes, mut board) = separate(&network, &lookup).await?;
    let a = &nodes[rank];
    let offer = board
        .iter_mut()
        .find(|o| o.id == a.id().to_string())
        .unwrap();
    offer.cpu_millicores = 1 << 20;
    offer.memory_bytes = 1 << 50;
    for node in &nodes {
        node.peer.service.keep.refresh(board.clone());
    }
    let keep = &a.peer.service.keep;
    assert_eq!(keep.archivers(SITE)[rank], a.id());
    let indexes = keep.indexers(SITE);
    assert_eq!(indexes[0], a.id());
    let second = nodes.iter().find(|n| n.id() == indexes[1]).unwrap();
    assert!(!keep.archivers(SITE).contains(&second.id()));
    a.peer
        .service
        .requests
        .other_version
        .store(true, Ordering::Relaxed);
    let d = &nodes[6];
    let capture = prepare_capture(&d.store, TERMS, 1);
    let writer = &nodes[usize::from(rank == 0)];
    assert_eq!(
        d.peer.service.deliver_capture(&capture).await?,
        (writer.id(), 1)
    );
    ready(&second.peer.service, 1).await?;
    writer.seal()?;
    second.indexed(1).await?;
    d.query(SITE, second.id(), 1).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_index_promoted_mid_file_recovers_the_earlier_archives() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (nodes, mut board) = separate(&network, &lookup).await?;
    let [a, _, _, i, _, _, d, _, _] = nodes.as_slice() else {
        unreachable!()
    };
    for n in 1..=2 {
        let capture = prepare_capture(&d.store, TERMS, n);
        d.peer.service.deliver_capture(&capture).await?;
        a.seal()?;
        i.indexed(n as u64).await?;
    }
    let capture = prepare_capture(&d.store, TERMS, 3);
    d.peer.service.deliver_capture(&capture).await?;
    ready(&i.peer.service, 3).await?;
    board.retain(|p| p.id != nodes[1].id().to_string());
    board
        .iter_mut()
        .find(|p| p.id == i.id().to_string())
        .unwrap()
        .storage = 1 << 47;
    for n in &nodes {
        n.peer.service.keep.refresh(board.clone());
    }
    assert_eq!(i.peer.service.keep.archivers(SITE)[2], i.id());
    a.seal()?;
    let capture = prepare_capture(&d.store, TERMS, 4);
    d.peer.service.deliver_capture(&capture).await?;
    a.seal()?;
    let files = a.store.with_store(|s| s.sealed_chunks(SITE))?;
    ends::wait_for(&i.store, |s| s.sealed_chunks(SITE).unwrap() == files).await?;
    ready(&i.peer.service, 4).await?;
    assert_eq!(i.store.with_store(|s| s.verify())?, 4);
    Ok(())
}

#[tokio::test]
async fn an_index_offer_waits_for_the_receivers_board_to_catch_up() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (peers, board) = ranked_peers(&network, &lookup, SITE).await?;
    let mut stores = Vec::new();
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
        stores.push(peer.attach()?);
    }
    let [a, _, _, i, ..] = peers.as_slice() else {
        unreachable!()
    };
    let template = board
        .iter()
        .find(|p| p.id == i.id().to_string())
        .unwrap()
        .clone();
    for (round, initial) in [Vec::new(), board.clone()].into_iter().enumerate() {
        let newcomer = Peer::new(&network, &lookup).await;
        let mut updated = board.clone();
        updated.push(Offer {
            not_ready: Vec::new(),
            reliability_step: None,
            total_step: None,
            no_answer: false,
            data_centre: false,
            displaced: false,
            connection: None,
            slow_disk: false,
            id: newcomer.id().to_string(),
            fleet: newcomer.id().to_string(),
            ..template
        });
        let site = (0..)
            .map(|n| format!("idx{round}-{n}.test"))
            .find(|site| {
                let indexes = owc_ranking::choose(
                    &owc_ranking::ranking_for(
                        &updated.clone().into(),
                        owc_ranking::Job::Index,
                        site.as_bytes(),
                    ),
                    |taken| taken.len() >= 3,
                    |_| true,
                );
                let archives = owc_ranking::choose(
                    &owc_ranking::ranking_for(
                        &updated.clone().into(),
                        owc_ranking::Job::Archive,
                        site.as_bytes(),
                    ),
                    |taken| taken.len() >= 3,
                    |_| true,
                );
                archives[0] == a.id().to_string()
                    && indexes[0] == newcomer.id().to_string()
                    && !archives.contains(&newcomer.id().to_string())
            })
            .unwrap();
        let url = format!("https://{site}/terms");
        let capture = prepare_capture(&stores[0], &url, 1);
        stores[0].with_store(|s| s.archive_group(&[capture]))?;
        stores[0].with_store(|s| s.seal_site(&site))?;
        let store = newcomer.attach()?;
        for peer in &peers {
            peer.service
                .fleets
                .admit(newcomer.id(), newcomer.service.fleets.own)?;
            newcomer
                .service
                .fleets
                .admit(peer.id(), peer.service.fleets.own)?;
        }
        newcomer.service.keep.refresh(initial);
        a.service.keep.refresh(updated.clone());
        let sender = a.service.clone();
        let target = newcomer.id();
        let offered = site.clone();
        let offer = tokio::spawn(async move {
            sender
                .keep
                .index_reconcile(&sender, &offered, Some(target), false)
                .await;
        });
        timeout(Duration::from_secs(5), async {
            while newcomer.service.keep.offers.load(Ordering::Relaxed) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        tokio::task::yield_now().await;
        assert!(!offer.is_finished());
        assert!(store.with_store(|s| s.known_inputs(&site))?.is_empty());
        newcomer.service.keep.refresh(updated);
        offer.await?;
        assert_eq!(store.with_store(|s| s.known_inputs(&site))?.len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn publication_on_the_last_index_waits_for_two_archive_copies_before_dropping_the_input()
-> Result<()> {
    let network = Network::new(None).unwrap();
    let (peers, board) = ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
    }
    let a = &peers[0];
    let i = &peers[5];
    let archive = a.attach()?;
    let _second = peers[1].attach()?;
    let _third = peers[2].attach()?;
    let (input, _rows) = writer(&i.service, None)?;
    let capture = prepare_capture(&archive, TERMS, 1);
    archive.with_store(|s| s.archive_group(&[capture]))?;
    let path = archive.with_store(|s| s.seal())?.unwrap();
    peers[1].service.follow(SITE, a.id(), false).await?;
    i.service.follow(SITE, a.id(), false).await?;
    ready(&i.service, 1).await?;
    let backup = a.dir.path().join("stored-elsewhere");
    fs::rename(&path, &backup)?;
    i.service
        .keep
        .cleanup_index(&i.service, SITE.into())
        .await?;
    assert_eq!(input.with_store(|s| s.sealed_chunks(SITE))?.len(), 1);
    fs::rename(&backup, path)?;
    let (file, original) = damage_copy(&archive, SITE)?;
    i.service
        .keep
        .cleanup_index(&i.service, SITE.into())
        .await?;
    assert_eq!(input.with_store(|s| s.sealed_chunks(SITE))?.len(), 1);
    fs::write(&backup, original)?;
    fs::rename(backup, file)?;
    assert!(!archive.with_store(|s| s.damaged(SITE)));
    i.service
        .keep
        .cleanup_index(&i.service, SITE.into())
        .await?;
    assert!(input.with_store(|s| s.sealed_chunks(SITE))?.is_empty());
    assert_eq!(input.with_store(|s| s.known_inputs(SITE))?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_displaced_indexer_restores_a_lost_archive_before_dropping_its_input() -> Result<()> {
    let network = Network::new(None).unwrap();
    let (peers, board) = ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
    let a = &peers[0];
    let i = &peers[3];
    for peer in [a, i] {
        peer.service.keep.refresh(board.clone());
    }
    let archive = a.attach()?;
    let input = i.attach()?;
    let capture = prepare_capture(&archive, TERMS, 1);
    archive.with_store(|s| s.archive_group(&[capture]))?;
    archive.with_store(|s| s.seal())?;
    i.service.follow(SITE, a.id(), false).await?;
    assert!(input.with_store(|s| s.transient(SITE)));
    let files = input.with_store(|s| s.sealed_chunks(SITE))?;
    assert_eq!(files.len(), 1);
    assert!(archive.with_store(|s| s.let_go(SITE, &files))? > 0);
    for peer in [a, i] {
        peer.service.keep.refresh(offers(&[a.id()]));
    }
    i.service
        .keep
        .cleanup_index(&i.service, SITE.into())
        .await?;
    assert_eq!(input.with_store(|s| s.sealed_chunks(SITE))?, files);
    tokio::select! {
        _ = i.service.keep.run(&i.service) => unreachable!(),
        result = ends::wait_for(&input, |s| !s.has_site(SITE)) => result?,
    }
    assert_eq!(archive.with_store(|s| s.sealed_chunks(SITE))?, files);
    assert_eq!(archive.with_store(|s| s.verify())?, 1);
    Ok(())
}

#[tokio::test]
async fn archive_handover_preserves_an_earlier_index_confirmation() -> Result<()> {
    let network = Network::new(None).unwrap();
    let (peers, board) = ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
    let i = &peers[3];
    let (store, _rows) = writer(&i.service, None)?;
    let page = prepare_capture(&store, TERMS, 1);
    store.with_store(|s| s.archive_group(&[page]))?;
    store.with_store(|s| s.seal())?;
    ready(&i.service, 1).await?;
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
    }
    let _next = peers[4].attach()?;
    peers[4].service.follow(SITE, i.id(), false).await?;
    let _archives = peers[..3]
        .iter()
        .map(Peer::attach)
        .collect::<Result<Vec<_>>>()?;
    for peer in &peers[..3] {
        peer.service.follow(SITE, i.id(), false).await?;
    }
    ends::wait_for(&store, |s| s.transient(SITE)).await?;
    i.service
        .keep
        .cleanup_index(&i.service, SITE.into())
        .await?;
    assert!(store.with_store(|s| s.sealed_chunks(SITE))?.is_empty());
    assert_eq!(store.with_store(|s| s.known_inputs(SITE))?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_indexer_lets_go_of_every_input_soon_after_the_next_indexer_recovers() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (nodes, board) = separate(&net, &lookup).await?;
    let last = &nodes[5];
    let keep = &last.peer.service.keep;
    let sites: Vec<_> = (0..)
        .map(|i| format!("site-{i}.test"))
        .filter(|site| keep.indexers(site)[1..] == [nodes[4].id(), last.id()])
        .take(6)
        .collect();
    let without: Vec<_> = board
        .iter()
        .filter(|offer| offer.id != last.id().to_string())
        .cloned()
        .collect();
    keep.refresh(without);
    for site in &sites {
        let first = keep.archivers(site)[0];
        let archive = nodes.iter().find(|node| node.id() == first).unwrap();
        let capture = prepare_capture(&archive.store, &format!("https://{site}/"), 1);
        archive.store.with_store(|s| s.archive_group(&[capture]))?;
        archive.store.with_store(|s| s.seal_site(site))?;
        archive.peer.service.archive_sealed(Some(site));
    }
    let kept = || {
        nodes[3..5]
            .iter()
            .flat_map(|node| {
                sites.iter().filter(|site| {
                    node.store.with_store(|s| {
                        s.has_site(site) && !s.sealed_chunks(site).unwrap().is_empty()
                    })
                })
            })
            .count()
    };
    timeout(Duration::from_secs(10), async {
        while kept() < sites.len() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    tokio::time::sleep(protocol::HANDSHAKE * 3).await;
    keep.refresh(board);
    timeout(Duration::from_secs(20), async {
        while kept() > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("{} inputs left", kept()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_silent_archiver_does_not_make_a_displaced_indexer_flood_a_healthy_one() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let keep = keep::Keep::new();
    let (keys, board) = (0..10_000)
        .find_map(|_| {
            let keys = [(); 4].map(|()| SecretKey::generate());
            let [displaced, healthy, ..] = keys.each_ref().map(SecretKey::public);
            let mut board = offers(&keys.each_ref().map(SecretKey::public));
            for offer in &mut board {
                offer.storage = 1 << 40;
            }
            keep.refresh(board.clone());
            let archivers = keep.archivers(SITE);
            (!archivers.contains(&displaced)
                && archivers.contains(&healthy)
                && keep::downstream(&keep.indexers(SITE), displaced, healthy))
            .then_some((keys, board))
        })
        .unwrap();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    let [displaced, healthy, other, silent] = keys;
    lookup.add_endpoint_info(EndpointAddr::new(silent.public()).with_ip_addr(socket.local_addr()?));
    let displaced = Peer::open(&network, &lookup, tempfile::tempdir()?, displaced).await;
    let healthy = Peer::open(&network, &lookup, tempfile::tempdir()?, healthy).await;
    let other = Peer::open(&network, &lookup, tempfile::tempdir()?, other).await;
    let _other = Node::new(other, &board)?;
    let displaced = Node::new(displaced, &[])?;
    let capture = prepare_capture(&displaced.store, TERMS, 1);
    displaced
        .store
        .with_store(|s| s.archive_group(&[capture]))?;
    displaced.store.with_store(|s| s.seal())?;
    let healthy = Node::new(healthy, &board)?;
    displaced.peer.service.keep.refresh(board);
    timeout(protocol::HANDSHAKE * 4, async {
        while !healthy.store.with_store(|s| s.has_site(SITE)) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    tokio::time::sleep(protocol::HANDSHAKE * 3).await;
    let offers = healthy.peer.service.keep.offers.load(Ordering::Relaxed);
    assert!(offers < 50, "{offers} offers");
    assert_eq!(
        displaced.store.with_store(|s| s.sealed_chunks(SITE))?.len(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn index_cleanup_keeps_only_hashes_that_fewer_than_two_archivers_have() -> Result<()> {
    let network = Network::new(None).unwrap();
    let (peers, board) = ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
    }
    let i = &peers[5];
    let (input, _rows) = writer(&i.service, None)?;
    let mut archives = Vec::new();
    for (n, peer) in peers[..3].iter().enumerate() {
        let archive = peer.attach()?;
        let capture = prepare_capture(&archive, TERMS, n as i64 + 1);
        archive.with_store(|s| s.archive_group(&[capture]))?;
        archive.with_store(|s| s.seal())?;
        i.service.follow(SITE, peer.id(), false).await?;
        archives.push(archive);
    }
    ready(&i.service, 3).await?;
    let missing = archives[2].with_store(|s| s.sealed_chunks(SITE))?;
    for (from, to) in [(0, 1), (0, 2), (1, 2)] {
        for file in archives[from].with_store(|s| s.sealed_chunks(SITE))? {
            let bytes = fs::read(keep::chunk(file).path(peers[from].dir.path()))?;
            archives[to].with_store(|s| s.receive_sealed(SITE, file, &bytes))?;
        }
    }
    i.service
        .keep
        .cleanup_index(&i.service, SITE.into())
        .await?;
    assert_eq!(input.with_store(|s| s.sealed_chunks(SITE))?, missing);
    Ok(())
}

#[tokio::test]
async fn a_leaving_archiver_cannot_confirm_a_copy_even_before_its_report_changes() -> Result<()> {
    let net = Network::new(None).unwrap();
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    let (store, sites) = sealed_sites(&a, 1)?;
    let site = &sites[0];
    a.service.keep.refresh(offers(&[a.id()]));
    let files = store.with_store(|s| s.sealed_chunks(site))?;
    let _leaving = a.service.leave(a.id()).await.unwrap();
    assert!(matches!(
        a.service
            .archived(site.clone(), vec![files[0].hash.into()])
            .await?,
        Reply::Refused
    ));
    Ok(())
}

#[tokio::test]
async fn archive_confirmation_batches_include_the_hash_beyond_the_message_limit() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let (store, sites) = sealed_sites(&a, 1)?;
    let site = &sites[0];
    a.service.keep.refresh(offers(&[a.id()]));
    let file = store.with_store(|s| s.sealed_chunks(site))?[0];
    let mut hashes = vec![Hash::from([0; 32]); 9000];
    hashes.push(file.hash.into());
    assert!(
        serde_json::to_vec(&Request::Archived(site.clone(), hashes.clone()))?.len()
            > protocol::MAX_METADATA
    );
    assert_eq!(
        b.service.confirmed_hashes(a.id(), site, &hashes).await,
        [Hash::from(file.hash)].into()
    );
    Ok(())
}

enum Input {
    Deleted,
    Temporary,
}

struct ChangeOfHolders {
    site: String,
    peers: Vec<Peer>,
    displaced: usize,
    indexer: usize,
    before: Vec<Offer<String>>,
    after: Vec<Offer<String>>,
}

async fn four_copies_to_three(net: &Network, lookup: &MemoryLookup) -> Result<ChangeOfHolders> {
    let mut peers = Vec::new();
    for n in 1..=6 {
        let key = SecretKey::from_bytes(&[n; 32]);
        peers.push(Peer::open(net, lookup, tempfile::tempdir()?, key).await);
    }
    let board = |third| {
        let mut board = offers(&peers.iter().map(Peer::id).collect::<Vec<_>>());
        for (n, offer) in board.iter_mut().enumerate() {
            offer.fleet = if n < 3 { "x" } else { "y" }.into();
            offer.storage = (n as u64 + 1) * (100 << 30);
            offer.cpu_millicores = 4000;
            offer.memory_bytes = 8 << 30;
            offer.reliability_step = Some(if n == 2 { third } else { 2 });
            offer.total_step = Some(200);
        }
        board
    };
    Ok(ChangeOfHolders {
        site: "site-11746.test".into(),
        before: board(2),
        after: board(3),
        displaced: 0,
        indexer: 3,
        peers,
    })
}

async fn three_copies(net: &Network, lookup: &MemoryLookup) -> Result<ChangeOfHolders> {
    let (peers, before) = ranked_peers(net, lookup, SITE).await?;
    Ok(ChangeOfHolders {
        site: SITE.into(),
        before,
        after: offers(&[1, 2, 5].map(|n: usize| peers[n].id())),
        displaced: 0,
        indexer: 5,
        peers,
    })
}

#[tokio::test]
async fn an_indexer_with_an_old_board_never_confirms_an_original_it_does_not_keep() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let four = four_copies_to_three(&net, &lookup).await?;
    let mut cases = vec![(four, Input::Deleted)];
    for input in [Input::Deleted, Input::Temporary] {
        cases.push((three_copies(&net, &MemoryLookup::new()).await?, input));
    }
    for (change, input) in cases {
        let ChangeOfHolders { site, peers, .. } = &change;
        let (displaced, indexer) = (&peers[change.displaced], &peers[change.indexer]);
        for peer in peers {
            peer.service.keep.refresh(change.before.clone());
        }
        let archive = displaced.attach()?;
        let page = prepare_capture(&archive, &format!("https://{site}/"), 1);
        archive.with_store(|s| s.archive_group(&[page]))?;
        archive.with_store(|s| s.seal())?;
        let (tables, _rows) = writer(&indexer.service, None)?;
        indexer.service.follow(site, displaced.id(), false).await?;
        ready(&indexer.service, 1).await?;
        let keep = &indexer.service.keep;
        let mut stores = std::collections::BTreeMap::new();
        match input {
            Input::Deleted => {
                let archivers = keep.archivers(site);
                let mut others = peers.iter().filter(|p| archivers.contains(&p.id()));
                let other = others.rfind(|p| p.id() != displaced.id()).unwrap();
                stores.insert(other.id(), other.attach()?);
                other.service.follow(site, displaced.id(), false).await?;
                keep.cleanup_index(&indexer.service, site.clone()).await?;
                assert!(tables.with_store(|s| s.sealed_chunks(site))?.is_empty());
            }
            Input::Temporary => {
                assert_eq!(tables.with_store(|s| s.sealed_chunks(site))?.len(), 1);
            }
        }
        assert!(tables.with_store(|s| s.transient(site)));
        let files = archive.with_store(|s| s.sealed_chunks(site))?;

        displaced.service.keep.refresh(change.after.clone());
        let current = displaced.service.keep.archivers(site);
        assert_eq!(current.len(), 3);
        assert!(current.contains(&indexer.id()) && !current.contains(&displaced.id()));
        indexer.service.follow(site, displaced.id(), false).await?;
        for peer in peers {
            if peer.id() != indexer.id() && current.contains(&peer.id()) {
                if let std::collections::btree_map::Entry::Vacant(place) = stores.entry(peer.id()) {
                    place.insert(peer.attach()?);
                }
                peer.service.keep.refresh(change.after.clone());
                peer.service.follow(site, displaced.id(), false).await?;
                let keep = &displaced.service.keep;
                ends::wait_for(&archive, |s| {
                    !s.has_site(site) || keep.confirmed_by(site, peer.id())
                })
                .await?;
            }
        }
        assert_eq!(archive.with_store(|s| s.sealed_chunks(site))?, files);
        assert!(!displaced.service.keep.confirmed_by(site, indexer.id()));
        assert!(displaced.service.keep.receipts(site).borrow().is_empty());

        keep.refresh(change.after.clone());
        indexer.service.follow(site, displaced.id(), false).await?;
        assert_eq!(tables.with_store(|s| s.sealed_chunks(site))?, files);
        assert!(!tables.with_store(|s| s.transient(site)));
        ends::wait_for(&archive, |s| !s.has_site(site)).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_feed_counts_a_copy_only_when_the_receiver_keeps_it() -> Result<()> {
    let net = Network::new(None).unwrap();
    let (peers, before) = ranked_peers(&net, &MemoryLookup::new(), SITE).await?;
    let (a, i) = (&peers[0], &peers[5]);
    i.service.keep.refresh(before);
    let after = offers(&[a.id(), i.id()]);
    a.service.keep.refresh(after.clone());
    let archive = a.attach()?;
    let (tables, _rows) = writer(&i.service, None)?;
    let receipts = a.service.keep.receipts(SITE);
    let add = |n: i64| {
        let page = prepare_capture(&archive, TERMS, n);
        archive.with_store(|s| s.archive_group(&[page]))?;
        a.service.keep.changed(SITE);
        Ok::<_, anyhow::Error>(())
    };
    add(0)?;
    archive.with_store(|s| s.seal())?;
    i.service.follow(SITE, a.id(), false).await?;
    assert_eq!(
        archive.with_store(|s| s.sealed_chunks(SITE))?,
        tables.with_store(|s| s.sealed_chunks(SITE))?
    );
    assert!(receipts.borrow().is_empty());
    let passed = async {
        for n in 1..=3 {
            add(n)?;
            let open = archive.with_store(|s| s.open_chunk(SITE));
            timeout(Duration::from_secs(30), async {
                while tables.with_store(|s| s.open_chunk(SITE)) != open {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await?;
        }
        assert!(tables.with_store(|s| s.transient(SITE)));
        assert!(receipts.borrow().is_empty());
        i.service.keep.refresh(after);
        add(4)?;
        let mut receipts = receipts.clone();
        timeout(
            Duration::from_secs(30),
            receipts.wait_for(|receipts| receipts.contains_key(&i.id())),
        )
        .await??;
        assert!(!tables.with_store(|s| s.transient(SITE)));
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        _ = futures::future::join(a.service.run(), i.service.run()) => unreachable!(),
        result = passed => result?,
    }
    Ok(())
}
