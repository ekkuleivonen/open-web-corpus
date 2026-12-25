const TERMS: &str = "https://example.com/terms";
use super::*;

mod archive;
mod dispatch;
mod ends;
mod index;
mod pace;
mod resume;
mod versions;
use crate::discovery::Discovery;
use crate::test_server;
use owc_crawl::{CrawlRequest, Pattern};
use owc_query::{QueryLimits, Value, ask};
use owc_store::{CaptureRecord, Readers, RowsBuilder, Segment, SignedCapture, Store};
use test_server::TestServer;

fn connect(peer: &Replication, id: EndpointId) {
    peer.neighbours.lock().unwrap().connected(id);
}

fn writer(
    peer: &Replication,
    network: Option<Arc<Discovery>>,
) -> Result<(Arc<CrawlStore>, RowsBuilder)> {
    writer_with_policy(peer, network, Default::default())
}

fn writer_with_policy(
    peer: &Replication,
    network: Option<Arc<Discovery>>,
    policy: owc_store::ArchivePolicy,
) -> Result<(Arc<CrawlStore>, RowsBuilder)> {
    let mut store = Store::open_with(&peer.dir, policy)?;
    let readers = Readers::new();
    let builder = RowsBuilder::start(peer.dir.clone(), readers.clone(), |e| panic!("{e}"));
    store.tell_when_changed(builder.waker());
    let mut store = CrawlStore::new(store, readers);
    if let Some(network) = network {
        store = store.with_network(network);
    }
    let store = Arc::new(store);
    peer.writer.set(Arc::downgrade(&store)).unwrap();
    Ok((store, builder))
}

pub(super) async fn ready(peer: &Replication, count: u64) -> Result<()> {
    timeout(Duration::from_secs(10), async {
        loop {
            if owc_store::snapshot(&peer.dir).is_ok_and(|segments| {
                segments
                    .iter()
                    .flat_map(|p| &p.archives)
                    .map(|a| a.count())
                    .sum::<u64>()
                    == count
            }) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok(())
}

pub(super) fn prepare_capture(store: &CrawlStore, url: &str, at: i64) -> SignedCapture {
    let mut record = CaptureRecord::new(url, at, "terms");
    record.http_status = Some(200);
    record.format = Some("html".into());
    let body = b"<h2>Cancellation</h2>";
    store
        .with_store(|s| s.prepare(record, Some(body), Some(body)))
        .unwrap()
}

async fn headings(peer: &Replication, writer: &CrawlStore, crawl: &str) -> Vec<Vec<Value>> {
    let sql = format!(
        "SELECT c.capture_id, c.peer, d.text FROM captures c JOIN dom d USING (capture_id) WHERE c.crawl = '{crawl}' AND d.name = 'h2' ORDER BY c.observed_at"
    );
    query(peer, writer, &sql).await
}

pub(super) async fn query(peer: &Replication, writer: &CrawlStore, sql: &str) -> Vec<Vec<Value>> {
    let mut answer = ask(
        &peer.dir,
        sql,
        QueryLimits::of_this_machine().unwrap(),
        writer.readers(),
    )
    .await
    .unwrap();
    let mut rows = Vec::new();
    while let Some(batch) = answer.next_rows().await {
        rows.extend(batch.unwrap());
    }
    rows
}

#[tokio::test]
async fn a_named_holder_catches_up_then_answers_before_the_next_seal() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&network, &lookup).await;
    let b = Peer::new(&network, &lookup).await;
    let board = [a.id(), b.id()];
    let a = with_board(a, &board, &network, &lookup).await?;
    let b = with_board(b, &board, &network, &lookup).await?;
    let (source, _a_rows) = writer(&a.service, None)?;
    let (copy, _b_rows) = writer(&b.service, None)?;
    let keep = &a.service.keep;
    let write = |at| {
        let capture = prepare_capture(&source, "https://example.com/terms", at);
        let peer = &a.service;
        async move { peer.deliver_capture(&capture).await }
    };
    let check = async {
        write(1).await?;
        source.with_store(|s| s.seal())?;
        write(2).await?;
        tokio::select! {
            _ = b.service.run() => unreachable!(),
            result = async {
                ready(&b.service, 2).await?;
                write(3).await?;
                ready(&b.service, 3).await?;
                ready(&a.service, 3).await?;
                assert_eq!(headings(&a.service,&source,"terms").await, headings(&b.service,&copy,"terms").await);
                assert_eq!(source.with_store(|s|s.open_chunk("example.com")),copy.with_store(|s|s.open_chunk("example.com")));
                let path = source.with_store(|s|s.seal())?.unwrap();
                keep.changed("example.com");
                timeout(Duration::from_secs(5),async {
                    while copy.with_store(|s|s.open_chunk("example.com")).is_some(){ tokio::task::yield_now().await; }
                }).await?;
                assert_eq!(fs::read(&path)?,fs::read(b.dir.path().join(path.strip_prefix(a.dir.path())?))?);
                Ok::<(),anyhow::Error>(())
            } => result
        }
    };
    tokio::select! { _ = a.service.run() => unreachable!(), result=check => result }
}

#[tokio::test]
async fn deletion_keeps_the_original_and_counts_only_current_copies_of_every_chunk() -> Result<()> {
    let net = Network::new(None).unwrap();
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    let (store, sites) = sealed_sites(&a, 1)?;
    let site = &sites[0];
    let extra = prepare_capture(&store, &format!("http://{site}/more"), 2);
    store.with_store(|s| s.archive_group(&[extra]))?;
    let [b, c, d] = std::array::from_fn(|_| SecretKey::generate().public());
    let keep = &a.service.keep;
    keep.refresh(offers(&[b, c]));
    let mut leaving = a.service.leave(a.id()).await.unwrap();
    let first = store.with_store(|s| s.sealed_chunks(site))?;
    keep.confirm(&a.service, site, b, 1, first).await?;
    let waiting = async |guard: &mut management::Leaving| {
        let owc_control::fleet::Reply::Details(details) = guard.progress().await else {
            panic!()
        };
        details.handover.unwrap().without_copy
    };
    assert_eq!(waiting(&mut leaving).await, 1);
    store.with_store(|s| s.seal())?;
    assert_eq!(waiting(&mut leaving).await, 1);
    let files = store.with_store(|s| s.sealed_chunks(site))?;
    keep.confirm(&a.service, site, b, 1, files.clone()).await?;
    assert_eq!(waiting(&mut leaving).await, 0);
    let copied = keep.handover(&a.service)?;
    assert_eq!(copied.one_copy, 1);
    assert_eq!(copied.one_copy_sites, sites);
    assert_eq!(a.service.sites_held(), Some(1));
    let mut noted = offers(&[b, c]);
    noted[0].no_answer = true;
    keep.refresh(noted);
    assert_eq!(waiting(&mut leaving).await, 1);
    assert_eq!(keep.handover(&a.service)?.without_copy_sites, sites);
    keep.refresh(offers(&[b, d]));
    assert_eq!(waiting(&mut leaving).await, 1);
    for id in [b, d] {
        keep.confirm(&a.service, site, id, 1, files.clone()).await?;
    }
    assert_eq!(waiting(&mut leaving).await, 0);
    assert_eq!(a.service.sites_held(), Some(0));
    assert_eq!(keep.handover(&a.service)?.one_copy, 0);
    drop(leaving);
    assert_eq!(store.with_store(|s| s.verify())?, 2);
    Ok(())
}

#[tokio::test]
async fn handover_counts_all_sites_but_names_only_twenty_in_each_group() -> Result<()> {
    let net = Network::new(None).unwrap();
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    let (store, sites) = sealed_sites(&a, 43)?;
    let b = SecretKey::generate().public();
    let keep = &a.service.keep;
    keep.refresh(offers(&[b]));
    let _leaving = a.service.leave(a.id()).await.unwrap();
    for site in &sites[..21] {
        store.with_store(|s| s.seal_site(site))?;
        let files = store.with_store(|s| s.sealed_chunks(site))?;
        keep.confirm(&a.service, site, b, 1, files).await?;
    }
    let progress = keep.handover(&a.service)?;
    assert_eq!(progress.one_copy, 21);
    assert_eq!(progress.without_copy, 22);
    assert_eq!(progress.one_copy_sites.len(), 20);
    assert_eq!(progress.without_copy_sites.len(), 20);
    assert!(
        progress
            .one_copy_sites
            .iter()
            .all(|site| sites[..21].contains(site))
    );
    assert!(
        progress
            .without_copy_sites
            .iter()
            .all(|site| sites[21..].contains(site))
    );
    let url = (0..)
        .map(|n| format!("http://{}/{n}", sites[0]))
        .find(|url| owc_ranking::segment_of_address(url, 2) == 1)
        .unwrap();
    let extra = prepare_capture(&store, &url, 2);
    let segment = format!("{}/1", sites[0]);
    store.with_store(|s| s.archive_group_in(&segment, &[extra]))?;
    let split = keep.handover(&a.service)?;
    assert_eq!(split.one_copy, 20);
    assert_eq!(split.without_copy, 23);
    assert!(split.without_copy_sites.contains(&sites[0]));
    Ok(())
}

#[tokio::test]
async fn a_named_holder_must_confirm_every_file_before_the_writer_lets_go() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let a = with_board(a, &[b.id(), c.id()], &net, &lookup).await?;
    let c = with_board(c, &[b.id()], &net, &lookup).await?;
    let store = a.attach()?;
    let _other = c.attach()?;
    let site = "example.com";
    let keep = &a.service.keep;
    for n in 1..=2 {
        let capture = prepare_capture(&store, "https://example.com/terms", n);
        store.with_store(|s| s.archive_group(&[capture]))?;
        store.with_store(|s| s.seal())?;
    }
    let files = store.with_store(|s| s.sealed_chunks(site))?;
    let (_conn, mut rx) = a
        .service
        .frontier_request(
            c.id().into(),
            protocol::FrontierRequest::ArchiveOffer(site.into()),
        )
        .await?;
    assert_eq!(rx.read_to_end(1).await?, [0]);
    keep.confirm(&a.service, site, b.id(), 1, files.clone())
        .await?;
    assert_eq!(store.with_store(|s| s.sealed_chunks(site))?, files);
    keep.confirm(&a.service, site, c.id(), 1, files[..1].to_vec())
        .await?;
    assert_eq!(store.with_store(|s| s.verify())?, 2);
    let newcomer = SecretKey::generate().public();
    keep.refresh(offers(&[newcomer, b.id(), c.id()]));
    keep.confirm(&a.service, site, c.id(), 1, files.clone())
        .await?;
    keep.confirm(&a.service, site, newcomer, 1, files.clone())
        .await?;
    assert_eq!(store.with_store(|s| s.verify())?, 2);
    keep.confirm(&a.service, site, b.id(), 1, files).await?;
    assert_eq!(store.with_store(|s| s.verify())?, 0);
    assert!(store.with_store(|s| s.sealed_chunks(site))?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_named_holder_recovers_from_a_fellow_holder_after_the_writer_is_gone() -> Result<()> {
    recover_from_holder(false).await
}

#[tokio::test]
async fn a_running_holder_tells_the_others_about_a_newly_received_sealed_file() -> Result<()> {
    recover_from_holder(true).await
}

async fn recover_from_holder(running: bool) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let holders = [b.id(), c.id()];
    let a = with_board(a, &holders, &net, &lookup).await?;
    let b = with_board(b, &holders, &net, &lookup).await?;
    let c = with_board(c, &holders, &net, &lookup).await?;
    let source = a.attach()?;
    let first = b.attach()?;
    let late = c.attach()?;
    let site = "example.com";
    let capture = prepare_capture(&source, "https://example.com/terms", 1);
    source.with_store(|s| s.archive_group(&[capture]))?;
    source.with_store(|s| s.seal())?;
    let expected = source.with_store(|s| s.sealed_chunks(site))?;
    assert_eq!(expected.len(), 1);
    let caught_up = |store: Arc<CrawlStore>| {
        let files = expected.clone();
        async move {
            timeout(Duration::from_secs(10), async {
                while store.with_store(|s| s.sealed_chunks(site)).unwrap() != files {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await?;
            assert_eq!(store.with_store(|s| s.verify())?, 1);
            Ok::<_, anyhow::Error>(())
        }
    };
    let offer = async {
        let (conn, mut rx) = a
            .service
            .frontier_request(
                b.id().into(),
                protocol::FrontierRequest::ArchiveOffer(site.into()),
            )
            .await?;
        assert_eq!(rx.read_to_end(1).await?, [1]);
        caught_up(first.clone()).await?;
        Ok::<_, anyhow::Error>(conn)
    };
    if running {
        let check = async {
            let _conn = offer.await?;
            caught_up(late.clone()).await
        };
        tokio::select! {
            biased;
            _ = b.service.keep.run(&b.service) => unreachable!(),
            result = check => return result,
        }
    }
    let conn = offer.await?;
    drop(conn);
    a.router.shutdown().await?;
    drop((a, source));
    assert!(late.with_store(|s| s.sealed_chunks(site))?.is_empty());
    tokio::select! { _=b.service.run()=>unreachable!(), _=c.service.run()=>unreachable!(), result=caught_up(late.clone())=>result }
}

#[tokio::test]
async fn a_named_holder_returns_after_the_writer_has_started_the_next_file() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let holders = [a.id(), b.id()];
    let a = with_board(a, &holders, &net, &lookup).await?;
    let b = with_board(b, &holders, &net, &lookup).await?;
    let source = a.attach()?;
    let copy = b.attach()?;
    let site = "example.com";
    let write = |n| {
        let capture = prepare_capture(&source, "https://example.com/terms", n);
        source.with_store(|s| s.archive_group(&[capture]))
    };
    write(1)?;
    let (file, mut input) = source.with_store(|s| s.open_bytes(site))?.unwrap();
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut input, &mut bytes)?;
    copy.with_store(|s| s.follow(site, file, 0, &bytes))?;
    drop(copy);
    write(2)?;
    source.with_store(|s| s.seal())?;
    write(3)?;
    let b = with_board(b, &holders, &net, &lookup).await?;
    let copy = b.attach()?;
    let open = source.with_store(|s| s.open_chunk(site)).unwrap();
    let check = async {
        timeout(Duration::from_secs(5), async {
            while copy.with_store(|s| s.open_chunk(site)) != Some(open) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        assert_eq!(copy.with_store(|s| s.verify())?, 3);
        Ok(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),result=check=>result}
}

async fn frontier_start(pattern: &str, from: bool) -> Result<Vec<(String, u16)>> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let peer = Peer::new(&net, &lookup).await;
    let id = peer.id();
    let peer = with_board(peer, &[id], &net, &lookup).await?;
    let (store, _rows) = writer(&peer.service, None)?;
    peer.service.enable_crawling(Arc::new(server.fetcher()));
    let root = format!("http://news.small.co.uk:{}/", server.main);
    let request = CrawlRequest {
        pattern: Pattern::parse(&format!("{root}{pattern}"))?,
        from: from.then(|| root.parse()).transpose()?,
        limit: 3,
    };
    let (tx, _rx) = tokio::sync::mpsc::channel(4);
    tokio::select! {
        _ = peer.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(10), peer.service.register(&request, tx)) => assert_eq!(result??.captured, 3),
    }
    let pages = store.with_store(|s| s.captures(&Segment::from_key("small.co.uk")))?;
    let mut saved: Vec<_> = pages
        .iter()
        .map(|p| {
            (
                p.record.url.strip_prefix(&root).unwrap().to_owned(),
                p.record.http_status.unwrap(),
            )
        })
        .collect();
    saved.sort();
    Ok(saved)
}

#[tokio::test]
async fn frontier_start_keeps_the_404_and_finds_stories_on_the_front_page() -> Result<()> {
    assert_eq!(
        frontier_start("story/*", false).await?,
        [
            ("story/".into(), 404),
            ("story/2/".into(), 200),
            ("story/52/".into(), 200)
        ]
    );
    Ok(())
}

#[tokio::test]
async fn frontier_start_reads_the_front_page_without_keeping_it_or_spending_a_place() -> Result<()>
{
    let saved = frontier_start("item*", true).await?;
    assert_eq!(saved.len(), 3);
    assert!(
        saved
            .iter()
            .all(|(url, status)| url.starts_with("item?") && *status == 200),
        "{saved:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_large_list_of_links_caps_discovery_without_losing_the_capture() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let peer = Peer::new(&net, &lookup).await;
    let id = peer.id();
    let peer = with_board(peer, &[id], &net, &lookup).await?;
    let (store, _rows) = writer(&peer.service, None)?;
    peer.service.enable_crawling(Arc::new(server.fetcher()));
    let root = format!("http://size.test:{}/", server.main);
    let mut service = std::pin::pin!(peer.service.run());
    for kind in ["count", "bytes"] {
        let list = format!("{root}links/{kind}").parse::<url::Url>()?;
        let request = CrawlRequest {
            pattern: Pattern::parse(&format!("{root}*"))?,
            from: Some(list.clone()),
            limit: 5,
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel(6);
        let report = tokio::select! {
            _ = &mut service => unreachable!(),
            result = timeout(Duration::from_secs(30), peer.service.register(&request, tx)) => result??,
        };
        assert_eq!(
            (report.captured, report.ending),
            (5, owc_crawl::Ending::Capped)
        );
        let first = next_page(&mut rx);
        assert_eq!(first.address, list);
        assert!(first.truncated, "{kind}");
        let saved = store.with_store(|s| s.captures(&Segment::from_key("size.test")))?;
        assert!(
            saved
                .iter()
                .any(|page| page.capture_id == first.id.unwrap())
        );
    }
    Ok(())
}

#[tokio::test]
async fn frontier_shares_a_site_between_crawls_and_ignores_unranked_neighbours() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.protection.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let mut peers = Vec::new();
    let mut stores = Vec::new();
    for _ in 0..10 {
        let peer = Peer::new(&net, &lookup).await;
        let dispatcher = peers.first().map(Peer::id).unwrap_or(peer.id());
        let peer = with_board(peer, &[dispatcher], &net, &lookup).await?;
        let (store, rows) = writer(&peer.service, None)?;
        stores.push((store, rows));
        assert!(
            peer.service
                .capacity
                .set(Capacity::controlled(8000, 4 << 30))
                .is_ok()
        );
        peer.service.enable_crawling(Arc::new(server.fetcher()));
        if let Some(first) = peers.first() {
            connect(&first.service, peer.id());
        }
        peers.push(peer);
    }
    let dispatcher = &peers[0].service;
    let url = format!("http://big.test:{}/", server.main);
    let refused = protocol::FrontierRequest::Borrow(
        Box::new(owc_crawl::work::Job {
            address: url.parse()?,
            linked: url.parse()?,
            crawl: String::new(),
            follows: None,
            attempt: 1,
            render_hint: None,
        }),
        1,
        true,
    );
    let (_conn, mut rx) = peers[1]
        .service
        .frontier_request(peers[2].id().into(), refused)
        .await?;
    assert_eq!(rx.read_to_end(4).await?, u32::MAX.to_le_bytes());
    assert!(server.log().await.is_empty());
    let request = CrawlRequest {
        pattern: Pattern::parse(&format!("{url}*"))?,
        from: None,
        limit: 4,
    };
    let short = CrawlRequest {
        limit: 2,
        ..request.clone()
    };
    let (one, _first) = tokio::sync::mpsc::channel(8);
    let (two, _second) = tokio::sync::mpsc::channel(8);
    let work = async {
        let (a, b) = tokio::try_join!(
            peers[1].service.register(&request, one),
            peers[2].service.register(&short, two)
        )?;
        assert_eq!((a.captured, b.captured), (4, 2));
        let log = server.log().await;
        assert_eq!(log.len(), 4);
        for pair in log.windows(2) {
            let time = |i: usize| {
                chrono::DateTime::parse_from_rfc3339(pair[i]["time"].as_str().unwrap()).unwrap()
            };
            let gap = (time(1) - time(0)).num_milliseconds();
            assert!(
                gap >= 1000 && gap as f64 >= pair[0]["duration_ms"].as_f64().unwrap(),
                "site gap {gap} ms"
            );
        }
        let originals = stores[0]
            .0
            .with_store(|s| s.captures(&Segment::from_key("big.test")))?;
        assert_eq!(originals.len(), 4);
        assert!(
            originals
                .iter()
                .all(|r| *r.record.peer == *peers[0].id().as_bytes())
        );
        for (store, _) in &stores[1..] {
            assert_eq!(store.with_store(|s| s.verify())?, 0);
        }
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=dispatcher.run()=>unreachable!(),result=timeout(Duration::from_secs(20),work)=>result?}
}

#[tokio::test]
async fn frontier_hands_a_redirect_to_the_other_dispatcher_then_falls_back_locally() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let mut peers = Vec::new();
    for i in [1, 2] {
        let dir = tempfile::tempdir()?;
        peers.push(Peer::open(&net, &lookup, dir, SecretKey::from_bytes(&[i; 32])).await);
    }
    let [a, b] = peers.as_slice() else {
        unreachable!()
    };
    let mut board = offers(&[a.id(), b.id()]);
    board[0].storage = 1;
    for peer in [a, b] {
        peer.service.keep.refresh(board.clone());
    }
    let (sa, _ra) = writer(&a.service, None)?;
    let (sb, _rb) = writer(&b.service, None)?;
    for peer in [&a, &b] {
        peer.service.enable_crawling(Arc::new(server.fetcher()));
    }
    let request = CrawlRequest {
        pattern: Pattern::parse("http://*.test/*")?,
        from: Some(format!("http://status.test:{}/redirect/other-site", server.main).parse()?),
        limit: 1,
    };
    let work = async {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        assert_eq!(a.service.register(&request, tx.clone()).await?.captured, 2);
        assert_eq!(
            sa.with_store(|s| s.captures(&Segment::from_key("status.test")))?
                .len(),
            1
        );
        let landing = timeout(Duration::from_secs(5), async {
            loop {
                if sb.with_store(|s| s.has_site("other.test")) {
                    return sb.with_store(|s| s.captures(&Segment::from_key("other.test")));
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        assert_eq!(landing.len(), 1);
        let parent = next_page(&mut rx);
        assert_eq!(parent.status, Some(302));
        let parent = parent.id.unwrap();
        assert_eq!(landing[0].record.follows.as_deref(), Some(&parent));
        assert_eq!(next_page(&mut rx).address.path(), "/landing");
        b.router.shutdown().await?;
        a.service.keep.refresh(offers(&[a.id()]));
        assert_eq!(a.service.register(&request, tx).await?.captured, 2);
        assert_eq!(server.log().await.len(), 4);
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(),result=timeout(Duration::from_secs(20),work)=>result?}
}

#[tokio::test]
async fn a_recommendation_reaches_only_the_ranked_holder_missing_from_address_lookup() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let neighbour = Peer::new(&net, &lookup).await;
    let newcomer = Peer::new(&net, &lookup).await;
    let displaced = Peer::new(&net, &lookup).await;
    let holders = [newcomer.id()];
    let neighbour = with_board(neighbour, &holders, &net, &lookup).await?;
    let newcomer = with_board(newcomer, &holders, &net, &lookup).await?;
    let displaced = with_board(displaced, &holders, &net, &lookup).await?;
    let source = displaced.attach()?;
    let target = newcomer.attach()?;
    let site = "example.com";
    let capture = prepare_capture(&source, TERMS, 1);
    source.with_store(|s| s.archive_group(&[capture]))?;
    source.with_store(|s| s.seal())?;
    let offer = || protocol::FrontierRequest::ArchiveOffer(site.into());
    let service = &displaced.service;
    connect(service, neighbour.id());
    lookup.remove_endpoint_info(newcomer.id());
    assert!(
        service
            .frontier_request(newcomer.id().into(), offer())
            .await
            .is_err()
    );
    assert_eq!(source.with_store(|s| s.verify())?, 1);
    service.lookups.lock().unwrap().clear();
    neighbour
        .service
        .ask(newcomer.service.endpoint.addr(), Request::CanAnswer(vec![]))
        .await?;
    connect(&neighbour.service, newcomer.id());
    let (conn, mut rx) = service
        .frontier_request(newcomer.id().into(), offer())
        .await?;
    assert_eq!(conn.remote_id(), newcomer.id());
    assert_eq!(rx.read_to_end(1).await?, [1]);
    let lookups = service.lookups.lock().unwrap().clone();
    assert_eq!(lookups.len(), 1);
    println!(
        "one missing holder address: {} application bytes",
        lookups[0].1
    );
    timeout(Duration::from_secs(5), async {
        while source.with_store(|s| s.has_site(site)) {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert_eq!(target.with_store(|s| s.verify())?, 1);
    Ok(())
}

#[tokio::test]
async fn the_slow_round_repairs_a_missed_seal_without_a_neighbour_change() -> Result<()> {
    missed_seal(true).await
}

#[tokio::test]
async fn a_displaced_peer_repeats_a_missed_offer_without_a_neighbour_change() -> Result<()> {
    missed_seal(false).await
}

async fn missed_seal(held: bool) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let neighbour = Peer::new(&net, &lookup).await;
    let holder = Peer::new(&net, &lookup).await;
    let sender = Peer::new(&net, &lookup).await;
    let mut holders = vec![holder.id()];
    if held {
        holders.insert(0, sender.id());
    }
    let holder = with_board(holder, &holders, &net, &lookup).await?;
    let sender = with_board(sender, &holders, &net, &lookup).await?;
    let source = sender.attach()?;
    let target = holder.attach()?;
    let capture = prepare_capture(&source, TERMS, 1);
    source.with_store(|s| s.archive_group(&[capture]))?;
    source.with_store(|s| s.seal())?;
    let service = &sender.service;
    connect(service, neighbour.id());
    lookup.remove_endpoint_info(holder.id());
    let check = async {
        timeout(Duration::from_secs(10), async {
            while service.lookups.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        lookup.add_endpoint_info(holder.service.endpoint.addr());
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(10)).await;
        tokio::time::resume();
        timeout(Duration::from_secs(5), async {
            while !target.with_store(|s| s.has_site("example.com"))
                || source.with_store(|s| s.has_site("example.com")) != held
            {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert_eq!(source.with_store(|s| s.verify())?, u64::from(held));
        assert_eq!(target.with_store(|s| s.verify())?, 1);
        Ok(())
    };
    tokio::select! { _ = service.run() => unreachable!(), result = check => result }
}

#[tokio::test]
async fn the_slow_round_spaces_open_files_even_after_a_long_pause() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let holders = [a.id(), b.id()];
    let a = with_board(a, &holders, &net, &lookup).await?;
    let b = with_board(b, &holders, &net, &lookup).await?;
    let source = a.attach()?;
    let copy = b.attach()?;
    let (wake, started) = std::sync::mpsc::channel();
    source.with_store(|s| s.tell_when_changed(wake));
    let check = async {
        protocol::blocking(move || started.recv_timeout(Duration::from_secs(5))).await??;
        for i in 0..12 {
            let capture = prepare_capture(&source, &format!("https://site{i:02}.com/"), i);
            source.with_store(|s| s.archive_group(&[capture]))?;
        }
        for (count, seconds) in [(1, 3600), (2, 10)] {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(seconds)).await;
            tokio::time::resume();
            timeout(Duration::from_secs(5), async {
                while copy.with_store(|s| s.segments().len()) < count {
                    tokio::task::yield_now().await;
                }
            })
            .await?;
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(copy.with_store(|s| s.segments().len()), count);
            let site = format!("site{:02}.com", count - 1);
            assert!(copy.with_store(|s| s.following(&site)));
            assert_eq!(
                copy.with_store(|s| s.open_chunk(&site)),
                source.with_store(|s| s.open_chunk(&site))
            );
        }
        Ok(())
    };
    tokio::select! { _ = a.service.run() => unreachable!(), result = check => result }
}

#[tokio::test]
async fn frontier_crawls_share_one_session_while_another_dispatcher_is_silent() -> Result<()> {
    use futures::{StreamExt, stream::FuturesUnordered};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let b = Peer::new(&net, &lookup).await;
    let holders = [b.id()];
    let b = with_board(b, &holders, &net, &lookup).await?;
    let a = with_board(Peer::new(&net, &lookup).await, &holders, &net, &lookup).await?;
    let (_store, _rows) = writer(&b.service, None)?;
    b.service.enable_crawling(Arc::new(server.fetcher()));
    let silent = SecretKey::generate().public();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    lookup.add_endpoint_info(EndpointAddr::new(silent).with_ip_addr(socket.local_addr()?));
    let mut board = offers(&[b.id(), silent]);
    board[0].storage = 1;
    let keep = &a.service.keep;
    keep.refresh(board);
    let (tx, mut rx) = tokio::sync::mpsc::channel(128);
    let submit = |id, count| {
        let names = (0..)
            .map(|i| format!("site-{i}.test"))
            .filter(move |name| keep.dispatchers(name)[0] == id)
            .take(count);
        names
            .map(|site| {
                let service = &a.service;
                let tx = tx.clone();
                let pattern = Pattern::parse(&format!("http://{site}:{}/", server.main)).unwrap();
                async move {
                    service
                        .register(
                            &CrawlRequest {
                                pattern,
                                from: None,
                                limit: 1,
                            },
                            tx,
                        )
                        .await
                }
            })
            .collect::<FuturesUnordered<_>>()
    };
    let work = async {
        let start = tokio::time::Instant::now();
        let mut silent = submit(silent, 16);
        let reports = tokio::select! {
            biased;
            _ = silent.next() => panic!("silent dispatcher finished first"),
            reports = timeout(protocol::HANDSHAKE, submit(b.id(), 24).collect::<Vec<_>>()) => reports?,
        };
        for report in reports {
            assert_eq!(report?.captured, 1);
        }
        assert_eq!(
            (0..rx.len())
                .filter(|_| matches!(rx.try_recv(), Ok(owc_crawl::Update::Page(_))))
                .count(),
            24
        );
        assert_eq!(server.log().await.len(), 24);
        assert_eq!(
            b.service.requests.sessions.available_permits(),
            routes::MAX_ROOTS - 1
        );
        assert_eq!(
            a.service.requests.openings.available_permits(),
            routes::FANOUT - 1
        );
        let result = timeout(Duration::from_secs(7), silent.next())
            .await?
            .unwrap();
        assert_eq!(result?.captured, 1);
        assert!((5..=7).contains(&start.elapsed().as_secs()));
        rx.close();
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=b.service.run()=>unreachable!(),result=work=>result}
}

#[tokio::test]
async fn a_warm_connection_does_not_hide_an_unanswered_crawl_or_offer() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let b = Peer::new(&net, &lookup).await;
    let holders = [b.id()];
    let a = with_board(Peer::new(&net, &lookup).await, &holders, &net, &lookup).await?;
    let b = with_board(b, &holders, &net, &lookup).await?;
    let _logs = tracing::subscriber::set_default(owc_logs::subscriber(a.dir.path())?);
    a.service.enable_crawling(Arc::new(server.fetcher()));
    let store = a.attach()?;
    let capture = prepare_capture(&store, TERMS, 1);
    store.with_store(|s| s.archive_group(&[capture]))?;
    store.with_store(|s| s.seal())?;
    let conn = a.service.requests.pool.get_or_connect(b.id()).await?;
    let slots = &b.service.requests.streams;
    let _held = slots.acquire_many(slots.available_permits() as u32).await?;
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let request = CrawlRequest {
        pattern: Pattern::parse("http://other.test/")?,
        from: None,
        limit: 1,
    };
    let check = async {
        let started = tokio::time::Instant::now();
        let error = a.service.register(&request, tx).await.unwrap_err();
        assert!(error.is::<tokio::time::error::Elapsed>(), "{error}");
        assert_eq!(
            error.to_string(),
            "the dispatcher for other.test did not answer (deadline has elapsed)"
        );
        assert!(started.elapsed() >= protocol::HANDSHAKE);
        assert!(conn.close_reason().is_none());
        loop {
            if owc_logs::recent(a.dir.path(), 10, tracing::Level::TRACE)?
                .iter()
                .any(|entry| {
                    entry.line.contains("keeping site until holder confirms")
                        && entry.line.contains(&b.id().to_string())
                })
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(store.with_store(|s| s.verify())?, 1);
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),result=timeout(Duration::from_secs(9),check)=>result?}
}

#[tokio::test]
async fn a_sealed_offer_can_arrive_before_the_replacement_holders_board() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let a = with_board(a, &[b.id()], &net, &lookup).await?;
    let b = with_board(b, &[a.id()], &net, &lookup).await?;
    let source = a.attach()?;
    let replacement = b.attach()?;
    let capture = prepare_capture(&source, TERMS, 1);
    source.with_store(|s| s.archive_group(&[capture]))?;
    source.with_store(|s| s.seal())?;
    let (_conn, mut rx) = a
        .service
        .frontier_request(
            b.id().into(),
            protocol::FrontierRequest::ArchiveOffer("example.com".into()),
        )
        .await?;
    let reply = rx.read_to_end(1);
    tokio::pin!(reply);
    assert!(
        timeout(Duration::from_millis(150), &mut reply)
            .await
            .is_err()
    );
    assert_eq!(replacement.with_store(|s| s.verify())?, 0);
    b.service.keep.refresh(offers(&[b.id()]));
    assert_eq!(timeout(protocol::HANDSHAKE, reply).await??, [1]);
    timeout(protocol::HANDSHAKE, async {
        while source.with_store(|s| s.has_site("example.com")) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(replacement.with_store(|s| s.verify())?, 1);
    Ok(())
}

#[tokio::test]
async fn a_displaced_peer_offers_again_after_the_new_holder_refused() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let a = with_board(a, &[b.id()], &net, &lookup).await?;
    let elsewhere = SecretKey::generate().public();
    let b = with_board(b, &[elsewhere], &net, &lookup).await?;
    let source = a.attach()?;
    let replacement = b.attach()?;
    let capture = prepare_capture(&source, TERMS, 1);
    source.with_store(|s| s.archive_group(&[capture]))?;
    source.with_store(|s| s.seal())?;
    let work = async {
        while b.service.keep.offers.load(Ordering::Relaxed) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        b.service.keep.refresh(offers(&[b.id()]));
        while source.with_store(|s| s.has_site("example.com")) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(replacement.with_store(|s| s.verify())?, 1);
        Ok(())
    };
    tokio::select! {
        _ = a.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(20), work) => result?,
    }
}

#[tokio::test]
async fn an_unreachable_holder_delays_handing_over_many_sites_only_once() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let b = Peer::new(&net, &lookup).await;
    let a = Peer::new(&net, &lookup).await;
    a.service.post_with_storage(Some(0));
    post_to(&b, &a)?;
    b.router.shutdown().await?;
    many_unanswered_offers(&a).await
}

#[test]
fn a_connected_but_silent_holder_delays_handing_over_many_sites_only_once() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
    };
    let remote = runtime()?;
    let b = remote.block_on(Peer::new(&net, &lookup));
    let local = runtime()?;
    let a = local.block_on(Peer::new(&net, &lookup));
    a.service.post_with_storage(Some(0));
    post_to(&b, &a)?;
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let conn = std::thread::scope(|scope| {
        scope.spawn(|| remote.block_on(stopped));
        let conn = local.block_on(a.service.requests.pool.get_or_connect(b.id()));
        drop(stop);
        conn
    })?;
    local.block_on(async {
        let before = a.service.own_peer_report().unwrap();
        many_unanswered_offers(&a).await?;
        assert!(conn.close_reason().is_some());
        assert!(a.service.own_peer_report().unwrap() != before);
        Ok(())
    })
}

fn sealed_sites(a: &Peer, count: usize) -> Result<(Arc<CrawlStore>, Vec<String>)> {
    let store = a.attach()?;
    let sites: Vec<_> = (0..count).map(|i| format!("site-{i}.test")).collect();
    for site in &sites {
        let capture = prepare_capture(&store, &format!("http://{site}/"), 1);
        store.with_store(|s| s.archive_group(&[capture]))?;
    }
    store.with_store(|s| s.seal())?;
    Ok((store, sites))
}

#[tokio::test]
async fn direct_offers_leave_a_place_for_the_handover_that_has_its_turn() {
    let net = Network::new(None).unwrap();
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    let id = SecretKey::generate().public();
    a.service.keep.refresh(offers(&[id]));
    let requests = &a.service.requests;
    let _turn = requests.place(id, protocol::Place::Handover).await;
    let mut direct = std::pin::pin!(futures::future::join_all(
        (0..routes::FANOUT).map(|_| a.service.keep.offer_sealed(&a.service, id, "example.com"))
    ));
    assert!(futures::poll!(&mut direct).is_pending());
    assert!(futures::poll!(std::pin::pin!(requests.place(id, protocol::Place::Offer))).is_ready());
}

#[tokio::test]
async fn a_holder_confirms_again_if_the_board_changes_before_its_offer_finishes() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let (source, sites) = sealed_sites(&a, 1)?;
    let site = &sites[0];
    let _replacement = b.attach()?;
    let keep = &a.service.keep;
    keep.refresh(offers(&[b.id(), SecretKey::generate().public()]));
    keep.tell(&a.service, site, false, Some(b.id()), None).await;
    let mut repeat = std::pin::pin!(keep.repeat_offers(&a.service));
    tokio::select! {
        _ = &mut repeat => unreachable!(),
        result = timeout(protocol::HANDSHAKE, async {
            while b.service.keep.offers.load(Ordering::Relaxed) == 0 {
                tokio::task::yield_now().await;
            }
        }) => result?,
    }
    b.service.keep.refresh(offers(&[b.id()]));
    timeout(protocol::HANDSHAKE, async {
        while !keep.confirmed_by(site, b.id()) {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    keep.refresh(offers(&[b.id()]));
    assert!(!keep.confirmed_by(site, b.id()));
    assert!(source.with_store(|s| s.has_site(site)));
    keep.tell(&a.service, site, false, None, None).await;
    tokio::select! {
        _ = repeat => unreachable!(),
        result = timeout(protocol::HANDSHAKE, async {
            while source.with_store(|s| s.has_site(site)) {
                tokio::task::yield_now().await;
            }
        }) => result?,
    }
    assert_eq!(b.service.keep.offers.load(Ordering::Relaxed), 2);
    Ok(())
}

#[tokio::test]
async fn a_busy_first_holder_does_not_delay_handing_over_many_sites_to_the_second() -> Result<()> {
    hand_over_sites(true, routes::MAX_ROOTS + 1).await
}

#[tokio::test]
async fn a_restarted_source_hands_forty_sites_to_both_holders() -> Result<()> {
    hand_over_sites(false, 40).await
}

async fn hand_over_sites(blocked: bool, count: usize) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let busy = Peer::new(&net, &lookup).await;
    let healthy = Peer::new(&net, &lookup).await;
    let (busy, healthy) = if busy.id() < healthy.id() {
        (busy, healthy)
    } else {
        (healthy, busy)
    };
    let (source, sites) = sealed_sites(&a, count)?;
    drop(source);
    let a = a.restart(&net, &lookup).await;
    let source = a.attach()?;
    let first_store = busy.attach()?;
    let board = offers(&[busy.id(), healthy.id()]);
    for p in [&a, &busy, &healthy] {
        p.service.keep.refresh(board.clone());
    }
    let replacement = healthy.attach()?;
    for site in &sites {
        assert_eq!(a.service.keep.archivers(site), [busy.id(), healthy.id()]);
    }
    let _conn = a.service.requests.pool.get_or_connect(busy.id()).await?;
    let slots = &busy.service.requests.streams;
    let _held = if blocked {
        Some(slots.acquire_many(slots.available_permits() as u32).await?)
    } else {
        None
    };
    let started = std::time::Instant::now();
    let work = async {
        while if blocked {
            !sites
                .iter()
                .all(|site| a.service.keep.confirmed_by(site, healthy.id()))
        } else {
            !source.with_store(|s| s.segments()).is_empty()
        } {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        _ = a.service.run() => unreachable!(),
        result = timeout(protocol::HANDSHAKE * 6, work) => result?,
    }
    println!(
        "{count} sites, busy first holder {blocked}, {:?}",
        started.elapsed()
    );
    let count = count as u64;
    assert_eq!(
        source.with_store(|s| s.verify())?,
        if blocked { count } else { 0 }
    );
    assert_eq!(
        first_store.with_store(|s| s.verify())?,
        if blocked { 0 } else { count }
    );
    assert_eq!(replacement.with_store(|s| s.verify())?, count);
    Ok(())
}

async fn many_unanswered_offers(a: &Peer) -> Result<()> {
    let _logs = tracing::subscriber::set_default(owc_logs::subscriber(a.dir.path())?);
    let (store, sites) = sealed_sites(a, 40)?;
    let work = async {
        loop {
            let entries = owc_logs::recent(a.dir.path(), 250, tracing::Level::TRACE)?;
            if sites.iter().all(|site| {
                entries.iter().any(|entry| {
                    entry.line.contains("keeping site until holder confirms")
                        && entry.line.contains(&format!("\"{site}\""))
                })
            }) {
                return anyhow::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        _ = a.service.run() => unreachable!(),
        result = timeout(protocol::HANDSHAKE * 6, work) => result??,
    }
    assert_eq!(store.with_store(|s| s.verify())?, sites.len() as u64);
    Ok(())
}

fn next_page(
    rx: &mut tokio::sync::mpsc::Receiver<owc_crawl::Update>,
) -> Box<owc_crawl::work::CaptureReport> {
    loop {
        if let owc_crawl::Update::Page(page) = rx.try_recv().unwrap() {
            return page;
        }
    }
}

#[tokio::test]
async fn losing_the_reply_does_not_stop_a_saved_crawl_and_repeating_starts_a_new_one() -> Result<()>
{
    let mut net = Network::new(None).unwrap();
    net.protection.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let board = [a.id(), b.id()];
    let a = with_board(a, &board, &net, &lookup).await?;
    let b = with_board(b, &board, &net, &lookup).await?;
    let starter = with_board(Peer::new(&net, &lookup).await, &board, &net, &lookup).await?;
    let mut ranks = offers(&board);
    ranks[1].cpu_millicores = 0;
    for p in [&a, &b, &starter] {
        p.service.keep.refresh(ranks.clone());
    }
    let (_source, _rows) = writer(&a.service, None)?;
    let _copy = b.attach()?;
    a.service.enable_crawling(Arc::new(server.fetcher()));
    let request = CrawlRequest {
        pattern: Pattern::parse(&server.pattern("big.test/*"))?,
        from: None,
        limit: 2,
    };
    let work = async {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        assert!(
            starter
                .service
                .crawl_status("big.test/missing")
                .await?
                .text
                .contains("unknown")
        );
        assert!(server.log().await.is_empty());
        let key = {
            let run = starter.service.register(&request, tx);
            tokio::pin!(run);
            let key = tokio::select! {
                result=&mut run=>panic!("finished before receipt: {result:?}"),
                update=rx.recv()=>{
                    let Some(owc_crawl::Update::Saved{name,copies:1,holders:2,local:false}) = update else {
                        panic!("unexpected update: {update:?}");
                    };
                    let id = name.strip_prefix("big.test/").unwrap();
                    assert_eq!(id.len(), 32);
                    assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
                    assert!(a.service.local_dispatch("big.test", id).await?.is_some());
                    name
                }
            };
            let connection = starter.service.requests.pool.get_or_connect(a.id()).await?;
            connection.close(1u8.into(), b"lost reply");
            let error = run.await.unwrap_err().to_string();
            assert!(error.contains("dispatcher stopped"), "{error}");
            key
        };
        starter.service.note_other_version(&b.service);
        let answer = starter.service.crawl_status(&key).await?.text;
        assert!(answer.contains("2 of 2"), "{answer}");
        starter.router.shutdown().await?;
        ready(&a.service, 2).await?;
        assert!(
            b.service
                .crawl_status(&key)
                .await?
                .text
                .contains("2 captures")
        );
        assert_eq!(server.log().await.len(), 2);
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let second = b.service.register(&request, tx).await?;
        assert_eq!(second.captured, 2);
        assert_eq!(second.ending, owc_crawl::Ending::Capped);
        let second_key = match rx.try_recv()? {
            owc_crawl::Update::Saved {
                name,
                copies: 1,
                holders: 2,
                local: false,
            } => name,
            other => panic!("unexpected update: {other:?}"),
        };
        assert_ne!(second_key, key);
        let original = starter.service.list_crawls()?.remove(0);
        let repeated = b.service.list_crawls()?.remove(0);
        assert_ne!(repeated.name, original.name);
        assert_eq!(repeated.starter, Some(b.id().to_string()));
        assert_eq!(server.log().await.len(), 4);
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(),result=timeout(Duration::from_secs(15),work)=>result?}
}

#[tokio::test]
async fn status_uses_dispatch_end_and_counts_each_capture_once() -> Result<()> {
    use owc_store::{EndNote, SavedCrawl};
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&network, &lookup).await;
    let b = Peer::new(&network, &lookup).await;
    let board = [a.id(), b.id()];
    let a = with_board(a, &board, &network, &lookup).await?;
    let b = with_board(b, &board, &network, &lookup).await?;
    let left = a.attach()?;
    let right = b.attach()?;
    let key = "example.com/news";
    let crawl = SavedCrawl {
        name: "news".into(),
        pattern: "https://example.com/*".into(),
        from: TERMS.into(),
        limit: 2,
        began: 10,
    };
    let primary = if a.service.keep.dispatchers("example.com")[0] == a.id() {
        &a.service
    } else {
        &b.service
    };
    let mut state = primary
        .save_dispatch(&primary.new_dispatch(crawl.clone()))
        .await?;
    assert!(
        a.service
            .crawl_status(key)
            .await?
            .text
            .contains("still collecting")
    );
    let empty = SavedCrawl {
        name: "empty".into(),
        pattern: "https://example.com/missing".into(),
        ..crawl.clone()
    };
    let mut other = primary
        .save_dispatch(&primary.new_dispatch(empty.clone()))
        .await?;
    other.end = Some(EndNote {
        site: "example.com".into(),
        name: empty.name,
        began: empty.began,
        ended: 12,
        capped: false,
    });
    primary.save_dispatch(&other).await?;
    primary
        .repair_dispatch("example.com", "empty", false)
        .await?;
    let status = a.service.crawl_status("example.com/empty").await?;
    assert_eq!((status.crawl_copies, status.end_note_copies), (2, 2));
    assert!(
        status
            .text
            .contains("finished, no page captured; 0 captures")
    );
    let common = prepare_capture(&left, TERMS, 11);
    let only = prepare_capture(&left, "https://example.com/only", 14);
    let other_crawl = prepare_capture(&left, TERMS, 12);
    left.with_store(|s| s.archive_group(&[common.clone(), only.clone(), other_crawl]))?;
    right.with_store(|s| s.archive_group(std::slice::from_ref(&common)))?;
    state.checkpoint.visited = [
        (TERMS.to_owned(), Some(common.id().into())),
        (
            "https://example.com/only".to_owned(),
            Some(only.id().into()),
        ),
        (
            "https://example.com/lost".to_owned(),
            Some(super::Hash::from([9; 32])),
        ),
        ("https://example.com/links".to_owned(), None),
    ]
    .into();
    state.checkpoint.matched = 2;
    state.checkpoint.redirects = 1;
    state.end = Some(EndNote {
        site: "example.com".into(),
        name: crawl.name,
        began: crawl.began,
        ended: 20,
        capped: true,
    });
    primary.save_dispatch(&state).await?;
    primary
        .repair_dispatch("example.com", "news", false)
        .await?;
    a.service.note_other_version(&b.service);
    let status = a.service.crawl_status(key).await?;
    assert_eq!(
        (status.began, status.ended, status.updated),
        (Some(10), Some(20), Some(20))
    );
    assert_eq!(
        (status.captures, status.redirects, status.awaiting_indexing),
        (3, 1, 3)
    );
    assert_eq!(
        (
            status.crawl_copies,
            status.end_note_copies,
            status.archive_copies
        ),
        (2, 2, 0)
    );
    assert!(!status.partial);
    let answer = status.text;
    assert!(
        answer.contains("limit reached, 2 pages captured after 1 redirect; 3 captures, 3 awaiting indexing in these files, 1 not confirmed by an archiver;"),
        "{answer}"
    );
    assert!(
        answer.contains(
            "crawl on 2 of 2 dispatchers, latest end note on 2 of 2; captures on 0 of 2 archivers"
        ),
        "{answer}"
    );
    b.router.shutdown().await?;
    let status = a.service.crawl_status(key).await?;
    assert!(status.partial);
    assert_eq!(status.captures, 3);
    assert_eq!(
        (
            status.dispatch_answered,
            status.archive_answered,
            status.index_answered
        ),
        (1, 1, 1)
    );
    let answer = status.text;
    assert!(
        answer.contains("partial: limit reached, 2 pages captured after 1 redirect; 3 captures"),
        "{answer}"
    );
    assert!(answer.contains("1 of 2 dispatchers answered"), "{answer}");
    let empty = a.service.crawl_status("example.com/empty").await?.text;
    assert!(empty.contains("no page captured; 0 captures"), "{empty}");
    a.service.keep.refresh(offers(&[b.id()]));
    assert_eq!(
        a.service.crawl_status(key).await?.text,
        "crawl example.com/news: progress unknown; 0 of 1 dispatchers answered about the crawl"
    );
    Ok(())
}

#[tokio::test]
async fn a_holder_answers_for_exactly_the_captures_it_is_asked_about() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&network, &lookup).await;
    let board = [a.id()];
    let a = with_board(a, &board, &network, &lookup).await?;
    let store = a.attach()?;
    let captures = [11, 12, 13].map(|at| prepare_capture(&store, TERMS, at));
    store.with_store(|s| s.archive_group(&captures))?;
    let ids = [captures[2].id(), [9; 32], captures[0].id()];
    let own = a.id();
    let bytes = a.service.holder_progress(own, "example.com", &ids).await?;
    assert_eq!(bytes[1..], [2, 0, 2]);
    for reply in [vec![0, 0], vec![0; 5], vec![2, 0, 0, 0], vec![0, 0, 255, 0]] {
        assert!(status::checked(reply.clone(), 3).is_err(), "{reply:?}");
    }
    assert!(status::checked(vec![1, 0, 3, 2], 3).is_ok());
    Ok(())
}

#[tokio::test]
async fn a_holder_takes_a_long_list_in_batches_and_none_while_it_is_busy() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&network, &lookup).await;
    let b = Peer::new(&network, &lookup).await;
    for peer in [&a, &b] {
        peer.service.keep.refresh(offers(&[a.id(), b.id()]));
    }
    let store = b.attach()?;
    let capture = prepare_capture(&store, TERMS, 11);
    store.with_store(|s| s.archive_group(std::slice::from_ref(&capture)))?;
    let mut ids = vec![[9; 32]; status::BATCH + 1];
    ids.push(capture.id());
    let ask = || a.service.holder_progress(b.id(), "example.com", &ids);
    let reply = ask().await?;
    assert_eq!(reply.len(), ids.len() + 1);
    assert_eq!(reply.last(), Some(&2));
    assert!(reply[1..=status::BATCH + 1].iter().all(|&flags| flags == 0));
    let busy = b.service.inspections.acquire_many(4).await?;
    assert!(timeout(Duration::from_secs(10), ask()).await?.is_err());
    drop(busy);
    assert!(ask().await.is_ok());
    Ok(())
}

#[tokio::test]
async fn a_holder_that_accepts_a_question_and_never_answers_counts_as_unreachable() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&network, &lookup).await;
    let b = Peer::new(&network, &lookup).await;
    for peer in [&a, &b] {
        peer.service.keep.refresh(offers(&[a.id(), b.id()]));
    }
    let _store = b.attach()?;
    let ask = || a.service.holder_progress(b.id(), "example.com", &[[9; 32]]);
    ask().await?;
    let all = (routes::CONTACTS * routes::FANOUT) as u32;
    let held = b.service.requests.streams.acquire_many(all).await?;
    let error = timeout(Duration::from_secs(10), ask()).await?.unwrap_err();
    assert!(error.is::<status::Unreachable>(), "{error:#}");
    drop(held);
    let busy = b.service.inspections.acquire_many(4).await?;
    let error = ask().await.unwrap_err();
    assert!(!error.is::<status::Unreachable>(), "{error:#}");
    drop(busy);
    Ok(())
}

#[tokio::test]
async fn sql_counts_captures_whose_tables_are_not_built_yet() -> Result<()> {
    let network = Network::new(None).unwrap();
    let peer = Peer::new(&network, &MemoryLookup::new()).await;
    peer.service.keep.refresh(offers(&[peer.id()]));
    let store = peer.attach()?;
    let limits = QueryLimits::of_this_machine().unwrap();
    let status = || async {
        let sql = "SELECT count(*) FROM captures";
        let run = peer.service.sql(sql, store.readers(), limits).await;
        let run = run.map_err(anyhow::Error::msg)?;
        let owc_control::QueryStatus::Holders { captures, .. } = &run.status else {
            anyhow::bail!("not a question to holders");
        };
        Ok((captures.ready, captures.archived))
    };
    let first = prepare_capture(&store, TERMS, 1);
    store.with_store(|s| s.archive_group(&[first]))?;
    let dir = peer.dir.path().to_owned();
    let rows = RowsBuilder::start(dir, store.readers().clone(), |e| panic!("{e}"));
    ready(&peer.service, 1).await?;
    drop(rows);
    assert_eq!(status().await?, (1, 1));
    let second = prepare_capture(&store, "https://example.org/terms", 2);
    store.with_store(|s| s.archive_group(&[second]))?;
    assert_eq!(status().await?, (1, 2));
    Ok(())
}

#[tokio::test]
async fn a_clock_step_backwards_reuses_the_newest_date() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&network, &lookup).await;
    let board = [a.id()];
    let first = server.url("status.test/first");
    let second = server.url("status.test/second");
    let crawl = owc_store::SavedCrawl {
        name: "future".into(),
        pattern: server.pattern("status.test/*"),
        from: first.to_string(),
        limit: 2,
        began: i64::MAX - 2_000_000_000,
    };
    let observed = crawl.began + 1_000_000_000;
    {
        let store = a.attach()?;
        let capture = prepare_capture(&store, first.as_str(), observed);
        store.with_store(|s| s.archive_group(&[capture]))?;
    }
    let a = with_board(a, &board, &network, &lookup).await?;
    let (store, _rows) = writer(&a.service, None)?;
    a.service.enable_crawling(Arc::new(server.fetcher()));
    let job = owc_crawl::work::Job {
        address: second.clone(),
        linked: second,
        crawl: String::new(),
        follows: None,
        attempt: 1,
        render_hint: None,
    };
    a.service
        .keep
        .clock("status.test")
        .store(observed, std::sync::atomic::Ordering::Relaxed);
    let lending = Default::default();
    tokio::select! {_=a.service.keep.run(&a.service)=>unreachable!(),r=a.service.visit(job,true,&lending)=>{r?;}}
    let pages = store.with_store(|s| s.captures(&Segment::from_key("status.test")))?;
    assert_eq!(pages[1].record.observed_at, observed);
    Ok(())
}

#[tokio::test]
async fn status_counts_captures_on_every_site_the_crawl_reached() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&network, &lookup).await;
    let board = [a.id()];
    let a = with_board(a, &board, &network, &lookup).await?;
    let store = a.attach()?;
    let crawl = owc_store::SavedCrawl {
        name: "wide".into(),
        pattern: "https://one.test/".into(),
        from: "https://one.test/".into(),
        limit: 1,
        began: 10,
    };
    let mut state = a
        .service
        .save_dispatch(&a.service.new_dispatch(crawl))
        .await?;
    for url in ["https://one.test/", "https://two.test/"] {
        let capture = prepare_capture(&store, url, 11);
        let id = Some(capture.id().into());
        store.with_store(|s| s.archive_group(&[capture]))?;
        state.checkpoint.visited.insert(url.into(), id);
    }
    state.checkpoint.redirects = 1;
    a.service.save_dispatch(&state).await?;
    let status = a.service.crawl_status("one.test/wide").await?;
    assert_eq!((status.captures, status.archive_copies), (2, 1));
    assert!(!status.partial);
    assert!(
        status
            .text
            .contains("still collecting, 1 page captured after 1 redirect; 2 captures"),
        "{}",
        status.text
    );
    Ok(())
}

async fn save_listed(peer: &Replication, captures: &[SignedCapture]) -> Result<()> {
    let crawl = unfinished_crawl();
    let mut state = match peer.local_dispatch(&crawl.site()?, &crawl.name).await? {
        Some(state) => state,
        None => peer.save_dispatch(&peer.new_dispatch(crawl)).await?,
    };
    for capture in captures {
        let count = state.checkpoint.visited.len();
        state
            .checkpoint
            .visited
            .insert(format!("{TERMS}?{count}"), Some(capture.id().into()));
    }
    peer.save_dispatch(&state).await?;
    Ok(())
}

fn unfinished_crawl() -> owc_store::SavedCrawl {
    owc_store::SavedCrawl {
        name: "news".into(),
        pattern: "https://example.com/*".into(),
        from: TERMS.into(),
        limit: 2,
        began: 10,
    }
}

#[tokio::test]
async fn two_sites_and_the_next_file_share_one_feed() -> Result<()> {
    use std::sync::atomic::Ordering;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let board = [a.id(), b.id()];
    let a = with_board(a, &board, &net, &lookup).await?;
    let b = with_board(b, &board, &net, &lookup).await?;
    let source = a.attach()?;
    let copy = b.attach()?;
    let keep = &a.service.keep;
    let site = "example.com";
    let check = async {
        a.service
            .deliver_capture(&prepare_capture(&source, TERMS, 10))
            .await?;
        let file = source.with_store(|s| s.open_chunk(site)).unwrap();
        let mut receipts = keep.receipts(site);

        drop(receipts.wait_for(|r| r.get(&b.id()) == Some(&file)).await?);
        source.with_store(|s| s.seal())?;
        keep.changed(site);
        while copy.with_store(|s| s.open_chunk(site)).is_some() {
            tokio::task::yield_now().await;
        }
        for (name, url) in [(site, TERMS), ("other.test", "https://other.test/a")] {
            let mut receipts = keep.receipts(name);
            a.service
                .deliver_capture(&prepare_capture(&source, url, 12))
                .await?;
            let next = source.with_store(|s| s.open_chunk(name)).unwrap();
            drop(receipts.wait_for(|r| r.get(&b.id()) == Some(&next)).await?);
            assert_eq!(copy.with_store(|s| s.open_chunk(name)), Some(next));
        }
        assert_eq!(
            keep.feeds.load(Ordering::Relaxed) + b.service.keep.feeds.load(Ordering::Relaxed),
            1
        );
        assert_eq!(keep.offers.load(Ordering::Relaxed), 0);
        assert_eq!(b.service.keep.offers.load(Ordering::Relaxed), 3);
        Ok(())
    };
    tokio::select! { _ = a.service.run() => unreachable!(), _ = b.service.run()=>unreachable!(), result=timeout(Duration::from_secs(10),check)=>result? }
}

#[tokio::test]
async fn simultaneous_dispatchers_share_a_feed_in_both_directions() -> Result<()> {
    share_feed(false).await
}

#[tokio::test]
async fn yielding_dial_keeps_its_site_until_the_other_dial_arrives() -> Result<()> {
    share_feed(true).await
}

async fn share_feed(delay_winning_dial: bool) -> Result<()> {
    use std::sync::atomic::Ordering;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let mut board = offers(&[a.id(), b.id()]);
    board[0].storage = 1;
    let a = a.restart(&net, &lookup).await;
    let b = b.restart(&net, &lookup).await;
    a.service.keep.refresh(board.clone());
    b.service.keep.refresh(board);
    let left = a.attach()?;
    let right = b.attach()?;
    let write = |peer: &Peer, store: &CrawlStore| -> Result<_> {
        let site = (0..)
            .map(|n| format!("site-{n}.test"))
            .find(|site| peer.service.keep.archivers(site)[0] == peer.id())
            .unwrap();
        let mut record = CaptureRecord::new(&format!("https://{site}/"), 12, "terms");
        record.http_status = Some(200);
        let mut body = vec![0; 700_000];
        blake3::Hasher::new().finalize_xof().fill(&mut body);
        let page = store.with_store(|s| s.prepare(record, Some(&body), Some(&body)))?;
        store.with_store(|s| s.archive_group(&[page]))?;
        let file = store.with_store(|s| s.open_chunk(&site)).unwrap();
        assert!(file.end > 512 << 10);
        Ok((site, file))
    };
    let (one, x) = write(&a, &left)?;
    let (two, y) = write(&b, &right)?;
    let mut first = a.service.keep.receipts(&one);
    let mut second = b.service.keep.receipts(&two);
    let check = async {
        drop(first.wait_for(|r| r.get(&b.id()) == Some(&x)).await?);
        drop(second.wait_for(|r| r.get(&a.id()) == Some(&y)).await?);
        assert_eq!(right.with_store(|s| s.open_chunk(&one)), Some(x));
        assert_eq!(left.with_store(|s| s.open_chunk(&two)), Some(y));
        assert_eq!(
            a.service.keep.feeds.load(Ordering::Relaxed)
                + b.service.keep.feeds.load(Ordering::Relaxed),
            1
        );
        Ok(())
    };
    let run = async {
        if delay_winning_dial {
            a.service
                .keep
                .tell(&a.service, &one, true, None, None)
                .await;
            b.service
                .keep
                .tell(&b.service, &two, true, None, None)
                .await;
            let (low, high) = if a.id() < b.id() { (&a, &b) } else { (&b, &a) };
            tokio::join!(high.service.keep.dial_feeds(&high.service), async {
                high.service.keep.feed_yielded.notified().await;
                low.service.keep.dial_feeds(&low.service).await;
            });
        } else {
            tokio::join!(a.service.run(), b.service.run());
        }
    };
    tokio::select! { _=run=>unreachable!(), result=timeout(Duration::from_secs(10),check)=>result? }
}

async fn chain() -> Result<[Peer; 3]> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let board = [a.id(), b.id(), c.id()];
    let a = with_board(a, &board, &net, &lookup).await?;
    let b = with_board(b, &board, &net, &lookup).await?;
    let c = with_board(c, &board, &net, &lookup).await?;
    let ranks = a.service.keep.archivers("example.com");
    Ok(if ranks[1] == b.id() {
        [a, b, c]
    } else {
        [a, c, b]
    })
}

#[tokio::test]
async fn each_holder_confirms_before_the_next_saves() -> Result<()> {
    let [a, b, c] = chain().await?;
    let site = "example.com";
    let source = a.attach()?;
    let middle = b.attach()?;
    let last = c.attach()?;
    let hold = c
        .service
        .live_bytes
        .acquire_many(crate::replication::LIVE_BYTES as u32)
        .await?;
    let keep = &a.service.keep;
    let mut first = keep.receipts(site);
    let mut second = b.service.keep.receipts(site);
    let check = async {
        a.service
            .deliver_capture(&prepare_capture(&source, TERMS, 10))
            .await?;
        let file = source.with_store(|s| s.open_chunk(site)).unwrap();
        drop(first.wait_for(|r| r.get(&b.id()) == Some(&file)).await?);
        assert_eq!(middle.with_store(|s| s.open_chunk(site)), Some(file));
        assert!(last.with_store(|s| s.open_chunk(site)).is_none());
        assert!(second.borrow().is_empty());
        drop(hold);
        tokio::select! {
            _ = first.wait_for(|r| r.contains_key(&c.id())) => panic!("A sent directly to C"),
            result = second.wait_for(|r| r.get(&c.id()) == Some(&file)) => drop(result?),
        }
        source.with_store(|s| s.seal())?;
        keep.changed(site);
        while last.with_store(|s| s.open_chunk(site)).is_some() {
            tokio::task::yield_now().await;
        }
        assert_eq!(last.with_store(|s| s.sealed_chunks(site))?, [file]);
        a.service
            .deliver_capture(&prepare_capture(&source, TERMS, 12))
            .await?;
        let page = source.with_store(|s| s.open_chunk(site)).unwrap();
        drop(second.wait_for(|r| r.get(&c.id()) == Some(&page)).await?);
        drop(first.wait_for(|r| r.get(&b.id()) == Some(&page)).await?);
        assert_eq!(first.borrow().len(), 1);
        assert_eq!(
            c.service
                .keep
                .feeds
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        assert_eq!(last.with_store(|s| s.verify())?, 2);
        Ok(())
    };
    tokio::select! { _=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(), result=timeout(Duration::from_secs(10),check)=>result? }
}

fn large_capture(store: &CrawlStore, at: i64) -> Result<SignedCapture> {
    let mut record = CaptureRecord::new(TERMS, at, "terms");
    record.http_status = Some(200);
    let mut body = vec![0; 700_000];
    blake3::Hasher::new().finalize_xof().fill(&mut body);
    Ok(store.with_store(|s| s.prepare(record, Some(&body), Some(&body)))?)
}

#[tokio::test]
async fn a_broken_feed_discards_the_staged_chunk_before_the_seal() -> Result<()> {
    interrupted_forwarding(false).await
}

#[tokio::test]
async fn a_holder_stops_after_confirming_but_before_finishing_the_next_copy() -> Result<()> {
    interrupted_forwarding(true).await
}

async fn interrupted_forwarding(stop: bool) -> Result<()> {
    use std::sync::atomic::Ordering::Relaxed;
    let [a, b, c] = chain().await?;
    let site = "example.com";
    let source = a.attach()?;
    let _middle = b.attach()?;
    let last = c.attach()?;
    let keep = &a.service.keep;
    let mut first = keep.receipts(site);
    let mut second = b.service.keep.receipts(site);
    let check = async {
        a.service
            .deliver_capture(&prepare_capture(&source, TERMS, 12))
            .await?;
        let prefix = source.with_store(|s| s.open_chunk(site)).unwrap();
        drop(second.wait_for(|r| r.get(&c.id()) == Some(&prefix)).await?);
        let used = c.service.used.load(Relaxed);
        let files = fs::read_dir(c.dir.path())?.count();
        let interrupted = c.service.keep.interrupt_after_chunk();
        a.service
            .deliver_capture(&large_capture(&source, 13)?)
            .await?;
        let file = source.with_store(|s| s.open_chunk(site)).unwrap();
        interrupted.await?;
        assert_eq!(last.with_store(|s| s.open_chunk(site)), Some(prefix));
        assert_eq!(c.service.used.load(Relaxed), used);
        assert_eq!(
            c.service.live_bytes.available_permits(),
            crate::replication::LIVE_BYTES
        );
        assert_eq!(fs::read_dir(c.dir.path())?.count(), files);
        assert_eq!(
            c.service.keep.received.swap(0, Relaxed),
            prefix.end + (256 << 10)
        );
        if stop {
            drop(first.wait_for(|r| r.get(&b.id()) == Some(&file)).await?);
            b.router.shutdown().await?;
            drop(first.wait_for(|r| r.get(&c.id()) == Some(&file)).await?);
            assert_eq!(last.with_store(|s| s.open_chunk(site)), Some(file));
        } else {
            source.with_store(|s| s.seal())?;
            keep.changed(site);
            drop(second.wait_for(|r| r.get(&c.id()) == Some(&file)).await?);
            assert_eq!(last.with_store(|s| s.sealed_chunks(site))?, [file]);
        }
        assert_eq!(c.service.keep.received.load(Relaxed), file.end - prefix.end);
        assert_eq!(last.with_store(|s| s.verify())?, 2);
        Ok(())
    };
    tokio::select! { _=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(), result=timeout(Duration::from_secs(8),check)=>result? }
}

#[tokio::test]
async fn a_different_prefix_gets_no_suffix_open_or_sealed() -> Result<()> {
    use owc_store::ArchiveChunk;
    use std::sync::atomic::Ordering::Relaxed;
    let [a, b, c] = chain().await?;
    let site = "example.com";
    let source = a.attach()?;
    let middle = b.attach()?;
    let other = c.attach()?;
    let keep = &a.service.keep;
    let mut first = keep.receipts(site);
    let page = prepare_capture(&source, TERMS, 1);
    source.with_store(|s| s.archive_group(&[page]))?;
    let file = source.with_store(|s| s.open_chunk(site)).unwrap();
    let different = prepare_capture(&other, TERMS, 2);
    other.with_store(|s| s.archive_group(&[different]))?;
    let bytes = fs::read(other.with_store(|s| s.seal())?.unwrap())?;
    other.with_store(|s| s.let_go(site, &s.sealed_chunks(site)?))?;
    let wrong = ArchiveChunk {
        id: file.id,
        end: bytes.len() as u64,
        hash: *blake3::hash(&bytes).as_bytes(),
    };
    middle.with_store(|s| s.follow(site, wrong, 0, &bytes))?;
    let check = async {
        a.service
            .deliver_capture(&prepare_capture(&source, TERMS, 12))
            .await?;
        let next = source.with_store(|s| s.open_chunk(site)).unwrap();
        drop(first.wait_for(|r| r.get(&c.id()) == Some(&next)).await?);
        assert_eq!(b.service.keep.received.load(Relaxed), 0);
        source.with_store(|s| s.seal())?;
        assert!(b.service.follow(site, a.id(), true).await.is_err());
        assert_eq!(b.service.keep.received.load(Relaxed), 0);
        assert_eq!(middle.with_store(|s| s.open_chunk(site)), Some(wrong));
        Ok(())
    };
    tokio::select! { _=a.service.run()=>unreachable!(), result=timeout(Duration::from_secs(8),check)=>result? }
}

#[tokio::test]
async fn a_broken_feed_resumes_at_each_holders_saved_end() -> Result<()> {
    use std::sync::atomic::Ordering::Relaxed;
    let [a, b, c] = chain().await?;
    let site = "example.com";
    let source = a.attach()?;
    let middle = b.attach()?;
    let last = c.attach()?;
    let keep = &a.service.keep;
    let mut first = keep.receipts(site);
    let mut second = b.service.keep.receipts(site);
    let check = async {
        a.service
            .deliver_capture(&prepare_capture(&source, TERMS, 12))
            .await?;
        let prefix = source.with_store(|s| s.open_chunk(site)).unwrap();
        drop(second.wait_for(|r| r.get(&c.id()) == Some(&prefix)).await?);
        let used = b.service.used.load(Relaxed);
        let interrupted = b.service.keep.interrupt_after_chunk();
        let page = large_capture(&source, 13)?;
        a.service.deliver_capture(&page).await?;
        let file = source.with_store(|s| s.open_chunk(site)).unwrap();
        interrupted.await?;
        drop(first.wait_for(|r| r.get(&c.id()) == Some(&file)).await?);
        assert_eq!(middle.with_store(|s| s.open_chunk(site)), Some(prefix));
        assert_eq!(b.service.used.load(Relaxed), used);
        assert_eq!(
            b.service.live_bytes.available_permits(),
            crate::replication::LIVE_BYTES
        );
        assert_eq!(
            b.service.keep.received.swap(0, Relaxed),
            prefix.end + (256 << 10)
        );
        assert_eq!(last.with_store(|s| s.open_chunk(site)), Some(file));
        assert_eq!(c.service.keep.received.load(Relaxed), file.end);
        assert_eq!(last.with_store(|s| s.verify())?, 2);
        a.service
            .deliver_capture(&prepare_capture(&source, TERMS, 14))
            .await?;
        let next = source.with_store(|s| s.open_chunk(site)).unwrap();
        drop(first.wait_for(|r| r.get(&b.id()) == Some(&next)).await?);
        assert_eq!(b.service.keep.received.load(Relaxed), next.end - prefix.end);
        drop(second.wait_for(|r| r.get(&c.id()) == Some(&next)).await?);
        assert_eq!(c.service.keep.received.load(Relaxed), next.end);
        assert_eq!(last.with_store(|s| s.verify())?, 3);
        Ok(())
    };
    tokio::select! { _=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(), result=timeout(Duration::from_secs(8),check)=>result? }
}

#[tokio::test]
async fn a_refusal_passes_the_write_to_the_next_holder() -> Result<()> {
    fallback(false).await
}

#[tokio::test]
async fn a_failed_dial_passes_the_write_to_the_next_holder() -> Result<()> {
    fallback(true).await
}

async fn fallback(offline: bool) -> Result<()> {
    let [a, b, c] = chain().await?;
    if offline {
        b.router.shutdown().await?;
    } else {
        a.service.note_other_version(&b.service);
    }
    let source = a.attach()?;
    let last = c.attach()?;
    let site = "example.com";
    let keep = &a.service.keep;
    let mut receipts = keep.receipts(site);
    let check = async {
        a.service
            .deliver_capture(&prepare_capture(&source, TERMS, 12))
            .await?;
        let file = source.with_store(|s| s.open_chunk(site)).unwrap();
        drop(receipts.wait_for(|r| r.get(&c.id()) == Some(&file)).await?);
        assert_eq!(last.with_store(|s| s.open_chunk(site)), Some(file));
        if !offline {
            assert!(
                b.service
                    .keep
                    .offers
                    .load(std::sync::atomic::Ordering::Relaxed)
                    > 0
            );
        }
        assert_eq!(receipts.borrow().len(), 1);
        Ok(())
    };
    tokio::select! { _=a.service.run()=>unreachable!(), result=timeout(Duration::from_secs(10),check)=>result? }
}

#[tokio::test]
async fn accepting_an_offer_without_saving_the_seal_is_a_failure() -> Result<()> {
    let [a, b, c] = chain().await?;
    let source = a.attach()?;
    let last = c.attach()?;
    let site = "example.com";
    let page = prepare_capture(&source, TERMS, 12);
    source.with_store(|s| s.archive_group(&[page]))?;
    source.with_store(|s| s.seal())?;
    let file = source.with_store(|s| s.sealed_chunks(site))?[0];
    let mut receipts = a.service.keep.receipts(site);
    let check = async {
        drop(receipts.wait_for(|r| r.get(&c.id()) == Some(&file)).await?);
        assert_eq!(last.with_store(|s| s.sealed_chunks(site))?, [file]);
        assert!(
            b.service
                .keep
                .offers
                .load(std::sync::atomic::Ordering::Relaxed)
                > 0
        );
        assert_eq!(receipts.borrow().len(), 1);
        Ok(())
    };
    tokio::select! { _=a.service.run()=>unreachable!(), result=timeout(Duration::from_secs(5),check)=>result? }
}

#[tokio::test]
async fn status_reads_the_second_holder_before_the_lagging_local_copy() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let board = [a.id(), b.id(), c.id()];
    for p in [&a, &b, &c] {
        p.service.keep.refresh(offers(&board));
    }
    let (b, c) = if a.service.keep.archivers("example.com")[1] == b.id() {
        (b, c)
    } else {
        (c, b)
    };
    let (middle, _rows) = writer(&b.service, None)?;
    let last = c.attach()?;
    let first = prepare_capture(&middle, TERMS, 11);
    for store in [&middle, &last] {
        store.with_store(|s| s.archive_group(std::slice::from_ref(&first)))?;
    }
    let primary = [&a, &b, &c]
        .into_iter()
        .find(|p| p.id() == a.service.keep.dispatchers("example.com")[0])
        .unwrap();
    let next = prepare_capture(&middle, TERMS, 12);
    save_listed(&primary.service, &[first, next.clone()]).await?;
    primary
        .service
        .repair_dispatch("example.com", "news", false)
        .await?;
    middle.with_store(|s| s.archive_group(&[next]))?;
    ready(&b.service, 2).await?;
    a.router.shutdown().await?;
    let answer = c.service.crawl_status("example.com/news").await?.text;
    assert!(
        answer.contains(&format!(
            "{}: 2 of 2 archived captures ready; {}: 0 of 1 archived capture ready",
            b.id(),
            c.id()
        )),
        "{answer}"
    );
    assert!(
        answer.contains("partial: still collecting, 2 pages captured; 2 captures"),
        "{answer}"
    );
    assert!(
        answer.contains("2 of 3 archivers answered about captures"),
        "{answer}"
    );
    Ok(())
}

#[tokio::test]
async fn only_the_starters_fleet_lists_a_crawl_saved_on_another_fleets_dispatcher() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &lookup).await;
    let b = a.in_fleet(&net, &lookup).await?;
    let c = Peer::new(&net, &lookup).await;
    let board = [c.id()];
    let c = with_board(c, &board, &net, &lookup).await?;
    for peer in [&a, &b] {
        peer.service.keep.refresh(offers(&board));
    }
    a.service.fleets.admit(b.id(), b.service.fleets.own)?;
    a.service.fleets.admit(c.id(), c.service.fleets.own)?;
    let (_store, _builder) = writer(&c.service, None)?;
    c.service.enable_crawling(Arc::new(server.fetcher()));
    let request = CrawlRequest {
        pattern: Pattern::parse(&server.pattern("big.test/*"))?,
        from: None,
        limit: 1,
    };
    let work = async {
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        assert_eq!(a.service.register(&request, tx).await?.captured, 1);
        let list = a.service.list_crawls()?;
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].starter, Some(a.id().to_string()));
        assert_eq!(
            list[0].fleet_id,
            a.service.fleets.own.binding.fleet_id.to_string()
        );
        while b.service.list_crawls()?.is_empty() {
            tokio::task::yield_now().await;
        }
        assert_eq!(b.service.list_crawls()?, list);
        let key = format!("big.test/{}", list[0].name);
        let status = loop {
            let status = a.service.crawl_status(&key).await?;
            if status.ready_captures == 1 {
                break status;
            }
            tokio::task::yield_now().await;
        };
        assert_eq!(status.began, list[0].began);
        assert_eq!(status, b.service.crawl_status(&key).await?);
        assert!(c.service.list_crawls()?.is_empty());
        assert!(a.service.sync_crawls(c.id()).await.is_err());
        Ok(())
    };
    tokio::select! {
        _=c.service.run()=>unreachable!(),
        _=a.service.share_crawls()=>unreachable!(),
        result=timeout(Duration::from_secs(15),work)=>result?,
    }
}

#[tokio::test]
async fn dispatch_state_survives_an_unavailable_archive() -> Result<()> {
    use owc_control::CrawlState;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peer = Peer::new(&net, &lookup).await;
    let service = &peer.service;
    service.keep.refresh(offers(&[peer.id()]));
    for (name, capped, expected) in [
        ("active", None, CrawlState::StillCollecting),
        ("capped", Some(true), CrawlState::LimitReached),
        ("done", Some(false), CrawlState::Finished),
    ] {
        let crawl = owc_store::SavedCrawl {
            name: name.into(),
            ..unfinished_crawl()
        };
        let mut state = service.save_dispatch(&service.new_dispatch(crawl)).await?;
        let listed = [(TERMS.to_owned(), Some(Hash::from([1; 32])))];
        state.checkpoint.visited = listed.into();
        state.checkpoint.matched = 1;
        state = service.save_dispatch(&state).await?;
        if let Some(capped) = capped {
            state.end = Some(owc_store::EndNote {
                site: "example.com".into(),
                name: name.into(),
                began: state.crawl.began,
                ended: 20,
                capped,
            });
            service.save_dispatch(&state).await?;
        }
        if name == "done" {
            fs::create_dir_all(peer.dir.path().join("pieces"))?;
            fs::write(peer.dir.path().join("pieces/-example.com"), b"{")?;
        }
        let status = service.crawl_status(&format!("example.com/{name}")).await?;
        assert_eq!((status.dispatch_answered, status.crawl_copies), (1, 1));
        assert_eq!((status.archive_answered, status.archivers), (0, 1));
        assert_eq!(status.end_note_copies, u64::from(capped.is_some()));
        assert_eq!(status.ended, capped.map(|_| 20));
        assert!(status.partial && status.text.contains("progress unknown"));
        assert_eq!(status.state, expected);
        assert_eq!((status.captures, status.places), (1, 1));
        assert_eq!((status.ready_captures, status.awaiting_indexing), (0, 1));
    }
    Ok(())
}

#[tokio::test]
async fn deletion_asks_again_after_a_holder_loses_a_file_or_starts_leaving() -> Result<()> {
    use owc_control::fleet::{HandoverRequest::Delete, Reply as Decision};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let (source, sites) = sealed_sites(&a, 1)?;
    let site = &sites[0];
    let copy = b.attach()?;
    let mut leaving = a.service.leave(a.id()).await.unwrap();
    for p in [&a, &b] {
        p.service.keep.refresh(offers(&[b.id()]));
    }
    b.service.follow(site, a.id(), false).await?;
    let path = copy.with_store(|s| s.sealed_files(site))?.remove(0);
    let files = source.with_store(|s| s.sealed_chunks(site))?;
    a.service
        .keep
        .confirm(&a.service, site, b.id(), 1, files)
        .await?;
    assert_eq!(a.service.keep.handover(&a.service)?.without_copy, 0);
    let backup = b.dir.path().join("saved");
    fs::rename(&path, &backup)?;
    let marker = a.dir.path().join(crate::network::DELETING);
    let refused = async |leaving: &mut management::Leaving| {
        assert!(
            matches!(leaving.request(Delete).await, Decision::Unconfirmed(h) if h.without_copy == 1)
        );
        assert!(!marker.exists());
        assert_eq!(source.with_store(|s| s.verify()).unwrap(), 1);
        assert!(!a.service.fleets.removed(a.id()));
        drop(leaving.progress().await);
    };
    refused(&mut leaving).await;
    fs::rename(backup, path)?;
    let mut also_leaving = b.service.leave(b.id()).await.unwrap();
    b.service.keep.refresh(offers(&[a.id()]));
    let ((), other) = tokio::join!(refused(&mut leaving), also_leaving.request(Delete));
    assert!(matches!(other, Decision::Unconfirmed(h) if h.without_copy == 1));
    assert!(!b.dir.path().join(crate::network::DELETING).exists());
    drop(also_leaving);
    b.service.keep.refresh(offers(&[b.id()]));
    fs::create_dir(&marker)?;
    assert!(matches!(leaving.request(Delete).await, Decision::Failed(_)));
    assert!(!a.service.fleets.removed(a.id()));
    fs::remove_dir(&marker)?;
    assert!(matches!(leaving.request(Delete).await, Decision::Deleting(h, _) if h.one_copy == 1));
    assert!(crate::network::deleting(a.dir.path(), &a.id().to_string()).unwrap());
    Ok(())
}

#[tokio::test]
async fn a_disconnect_during_the_final_check_prevents_the_marker() -> Result<()> {
    use owc_control::fleet::HandoverRequest::Discard;
    let net = Network::new(None).unwrap();
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    let (_source, _) = sealed_sites(&a, 1)?;
    let mut leaving = a.service.leave(a.id()).await.unwrap();
    a.service.keep.refresh(offers(&[]));
    let mut connected = true;
    let closed = std::future::poll_fn(|_| {
        if std::mem::take(&mut connected) {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    });
    let reply = leaving.request_on(Discard, closed).await;
    assert!(
        matches!(reply, owc_control::fleet::Reply::Failed(reason) if reason.contains("connection was lost"))
    );
    assert!(!a.dir.path().join(crate::network::DELETING).exists());
    Ok(())
}

#[tokio::test]
async fn a_holder_that_leaves_after_its_last_confirmation_cannot_count() -> Result<()> {
    use owc_control::fleet::{HandoverRequest::Delete, Reply as Decision};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let (_source, sites) = sealed_sites(&a, 1)?;
    let _copy = b.attach()?;
    let mut leaving = a.service.leave(a.id()).await.unwrap();
    for p in [&a, &b] {
        p.service.keep.refresh(offers(&[b.id()]));
    }
    b.service.follow(&sites[0], a.id(), false).await?;
    let gate = b.service.reply_gate.lock().await;
    let mut deleting = std::pin::pin!(leaving.request(Delete));
    tokio::select! {
        _ = &mut deleting => panic!("the copy was never checked"),
        _ = b.service.reached_gate.notified() => (),
    }
    let _also_leaving = b.service.leave(b.id()).await.unwrap();
    drop(gate);
    assert!(matches!(deleting.await, Decision::Unconfirmed(h) if h.without_copy == 1));
    assert!(!a.dir.path().join(crate::network::DELETING).exists());
    Ok(())
}
