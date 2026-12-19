const TERMS: &str = "https://example.com/terms";
use super::*;

mod ends;
mod pace;
use crate::discovery::Discovery;
use crate::{parse_program, test_server};
use owc_crawl::{CrawlRequest, Pattern};
use owc_logs::Logs;
use owc_query::{QueryLimits, Value, ask};
use owc_store::{CaptureRecord, Part, Readers, RowsBuilder, SignedCapture, Store};
use test_server::TestServer;

fn set_contribution(peer: &Replication, id: EndpointId, bytes: u64) {
    peer.neighbours.lock().unwrap().set_contribution(
        id,
        Contribution {
            disk_bytes: Some(bytes),
            ..Default::default()
        },
    );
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
    let program = parse_program::parse_program(Default::default());
    let readers = Readers::new();
    let builder = RowsBuilder::start(peer.dir.clone(), program.clone(), readers.clone(), |e| {
        panic!("{e}")
    });
    store.tell_when_changed(builder.waker());
    let mut store = CrawlStore::new(store, program, readers);
    if let Some(network) = network {
        store = store.with_network(network);
    }
    let store = Arc::new(store);
    peer.writer.set(Arc::downgrade(&store)).unwrap();
    Ok((store, builder))
}

async fn ready(peer: &Replication, count: u64) -> Result<()> {
    timeout(Duration::from_secs(10), async {
        loop {
            if owc_store::snapshot(&peer.dir).is_ok_and(|parts| {
                parts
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

async fn query(peer: &Replication, writer: &CrawlStore, sql: &str) -> Vec<Vec<Value>> {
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
        async move { keep.write(peer, &capture).await }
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
                assert_eq!(source.with_store(|s|s.open_archive("example.com")),copy.with_store(|s|s.open_archive("example.com")));
                let path = source.with_store(|s|s.seal())?.unwrap();
                keep.changed("example.com");
                timeout(Duration::from_secs(5),async {
                    while copy.with_store(|s|s.open_archive("example.com")).is_some(){ tokio::task::yield_now().await; }
                }).await?;
                assert_eq!(fs::read(&path)?,fs::read(b.dir.path().join(path.strip_prefix(a.dir.path())?))?);
                Ok::<(),anyhow::Error>(())
            } => result
        }
    };
    tokio::select! { _ = a.service.run() => unreachable!(), result=check => result }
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
    let files = store.with_store(|s| s.sealed_archives(site))?;
    let (_conn, mut rx) = a
        .service
        .frontier_request(
            c.id().into(),
            protocol::FrontierRequest::Offer(site.into(), Some(files[0].id)),
        )
        .await?;
    assert_eq!(rx.read_to_end(1).await?, [0]);
    keep.confirm(&a.service, site, b.id(), files.clone())
        .await?;
    assert_eq!(store.with_store(|s| s.sealed_archives(site))?, files);
    keep.confirm(&a.service, site, c.id(), files[..1].to_vec())
        .await?;
    assert_eq!(store.with_store(|s| s.verify())?, 2);
    let newcomer = SecretKey::generate().public();
    keep.refresh(offers(&[newcomer, b.id(), c.id()]));
    keep.confirm(&a.service, site, c.id(), files.clone())
        .await?;
    keep.confirm(&a.service, site, newcomer, files.clone())
        .await?;
    assert_eq!(store.with_store(|s| s.verify())?, 2);
    keep.confirm(&a.service, site, b.id(), files).await?;
    assert_eq!(store.with_store(|s| s.verify())?, 0);
    assert!(store.with_store(|s| s.sealed_archives(site))?.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_first_holder_alone_may_write_even_when_it_sorts_last() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let (a, b) = if a.id() > b.id() { (a, b) } else { (b, a) };
    let holders = [a.id(), b.id()];
    let b = with_board(b, &holders, &net, &lookup).await?;
    let store = b.attach()?;
    let keep = &b.service.keep;
    assert_eq!(keep.dispatcher("example.com")?, a.id());
    let capture = prepare_capture(&store, TERMS, 1);
    assert!(keep.write(&b.service, &capture).await.is_err());
    assert_eq!(store.with_store(|s| s.verify())?, 0);
    Ok(())
}

#[tokio::test]
async fn two_dispatchers_start_together_and_share_both_sealed_files() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let holders = [a.id(), b.id(), c.id()];
    let a = with_board(a, &holders, &net, &lookup).await?;
    let b = with_board(b, &[holders[1], holders[0], holders[2]], &net, &lookup).await?;
    let c = with_board(c, &holders, &net, &lookup).await?;
    let first = a.attach()?;
    let second = b.attach()?;
    let third = c.attach()?;
    let site = "example.com";
    let check = async {
        let ka = &a.service.keep;
        let kb = &b.service.keep;
        let one = prepare_capture(&first, "https://example.com/one", 1);
        let two = prepare_capture(&second, "https://example.com/two", 2);
        let (left, right) = tokio::join!(ka.write(&a.service, &one), kb.write(&b.service, &two));
        assert!(left? && right?);
        for (store, keep) in [(&first, ka), (&second, kb)] {
            assert_eq!(store.with_store(|s| s.verify())?, 1);
            store.with_store(|s| s.seal())?;
            keep.changed("example.com");
        }
        timeout(Duration::from_secs(10), async {
            loop {
                if [&first, &second, &third]
                    .iter()
                    .all(|store| store.with_store(|s| s.sealed_archives(site)).unwrap().len() == 2)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        let expected = first.with_store(|s| s.sealed_archives(site))?;
        for store in [&first, &second, &third] {
            assert_eq!(store.with_store(|s| s.sealed_archives(site))?, expected);
            assert_eq!(store.with_store(|s| s.verify())?, 2);
            let ids: std::collections::BTreeSet<_> = store
                .with_store(|s| s.captures(&Part::whole_site(site)))?
                .into_iter()
                .map(|r| r.capture_id)
                .collect();
            assert_eq!(ids, [one.id(), two.id()].into());
        }
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! { _=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(), result=check=>result }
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
    let expected = source.with_store(|s| s.sealed_archives(site))?;
    assert_eq!(expected.len(), 1);
    let caught_up = |store: Arc<CrawlStore>| {
        let files = expected.clone();
        async move {
            timeout(Duration::from_secs(10), async {
                while store.with_store(|s| s.sealed_archives(site)).unwrap() != files {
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
                protocol::FrontierRequest::Offer(site.into(), None),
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
    assert!(late.with_store(|s| s.sealed_archives(site))?.is_empty());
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
    let open = source.with_store(|s| s.open_archive(site)).unwrap();
    let (_conn, mut rx) = a
        .service
        .frontier_request(
            b.id().into(),
            protocol::FrontierRequest::Offer(site.into(), Some(open.id)),
        )
        .await?;
    assert_eq!(rx.read_to_end(1).await?, [1]);
    timeout(Duration::from_secs(5), async {
        while copy.with_store(|s| s.open_archive(site)) != Some(open) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(copy.with_store(|s| s.verify())?, 3);
    Ok(())
}

async fn frontier_start(pattern: &str, from: bool) -> Result<Vec<(String, u16)>> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let peer = Peer::new(&net, &lookup).await;
    let id = peer.id();
    let peer = with_board(peer, &[id], &net, &lookup).await?;
    let (store, _rows) = writer(&peer.service, None)?;
    peer.service
        .enable_crawling(Arc::new(server.fetcher()), Default::default());
    let root = format!("http://news.small.co.uk:{}/", server.main);
    let request = CrawlRequest {
        name: None,
        pattern: Pattern::parse(&format!("{root}{pattern}"))?,
        from: from.then(|| root.parse()).transpose()?,
        limit: 3,
    };
    let (tx, _rx) = tokio::sync::mpsc::channel(4);
    tokio::select! {
        _ = peer.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(10), peer.service.register(&request, tx)) => assert_eq!(result??.captured, 3),
    }
    let pages = store.with_store(|s| s.captures(&Part::whole_site("small.co.uk")))?;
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
    peer.service
        .enable_crawling(Arc::new(server.fetcher()), Default::default());
    let root = format!("http://size.test:{}/", server.main);
    let mut service = std::pin::pin!(peer.service.run());
    for kind in ["count", "bytes"] {
        let list = format!("{root}links/{kind}").parse::<url::Url>()?;
        let request = CrawlRequest {
            name: None,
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
        let saved = store.with_store(|s| s.captures(&Part::whole_site("size.test")))?;
        assert!(
            saved
                .iter()
                .any(|page| page.capture_id == first.id.unwrap())
        );
    }
    Ok(())
}

#[tokio::test]
async fn frontier_shares_a_site_between_wants_and_spaces_ten_fetchers() -> Result<()> {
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
        peer.service
            .enable_crawling(Arc::new(server.fetcher()), Default::default());
        if let Some(first) = peers.first() {
            set_contribution(&first.service, peer.id(), 1 << 30);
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
        }),
        1,
    );
    let (_conn, mut rx) = peers[1]
        .service
        .frontier_request(peers[2].id().into(), refused)
        .await?;
    assert_eq!(rx.read_to_end(4).await?, [0; 4]);
    assert!(server.log().await.is_empty());
    let request = CrawlRequest {
        name: None,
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
            .with_store(|s| s.captures(&Part::whole_site("big.test")))?;
        assert_eq!(originals.len(), 4);
        assert!(
            originals
                .iter()
                .any(|r| *r.record.peer != *peers[0].id().as_bytes())
        );
        for (store, _) in &stores[1..] {
            assert_eq!(store.with_store(|s| s.verify())?, 0);
        }
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=dispatcher.run()=>unreachable!(),result=timeout(Duration::from_secs(20),work)=>result?}
}

#[tokio::test]
async fn frontier_hands_a_redirect_to_the_other_dispatcher_and_reports_an_unreachable_dispatcher()
-> Result<()> {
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
    board[0].weight = 1;
    for peer in [a, b] {
        peer.service.keep.refresh(board.clone());
    }
    let (sa, _ra) = writer(&a.service, None)?;
    let (sb, _rb) = writer(&b.service, None)?;
    for peer in [&a, &b] {
        peer.service
            .enable_crawling(Arc::new(server.fetcher()), Default::default());
    }
    let mut request = CrawlRequest {
        name: None,
        pattern: Pattern::parse("http://*.test/*")?,
        from: Some(format!("http://status.test:{}/redirect/other-site", server.main).parse()?),
        limit: 1,
    };
    let work = async {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        assert_eq!(a.service.register(&request, tx.clone()).await?.captured, 1);
        assert!(!sb.with_store(|s| s.has_site("other.test")));
        request.limit = 2;
        assert_eq!(a.service.register(&request, tx.clone()).await?.captured, 2);
        assert_eq!(
            sa.with_store(|s| s.captures(&Part::whole_site("status.test")))?
                .len(),
            2
        );
        let landing = sb.with_store(|s| s.captures(&Part::whole_site("other.test")))?;
        assert_eq!(landing.len(), 1);
        assert_eq!(next_page(&mut rx).status, Some(302));
        let parent = next_page(&mut rx).id.unwrap();
        assert_eq!(landing[0].record.follows.as_deref(), Some(&parent));
        assert_eq!(next_page(&mut rx).address.path(), "/landing");
        b.router.shutdown().await?;
        let error = a
            .service
            .register(&request, tx)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("partial want") && error.contains("other.test"),
            "{error}"
        );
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
    let offer = || protocol::FrontierRequest::Offer(site.into(), None);
    let service = &displaced.service;
    set_contribution(service, neighbour.id(), 1 << 30);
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
    set_contribution(&neighbour.service, newcomer.id(), 1 << 30);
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
async fn the_slow_round_skips_a_displaced_peer() -> Result<()> {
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
        holders.push(sender.id());
    }
    let holder = with_board(holder, &holders, &net, &lookup).await?;
    let sender = with_board(sender, &holders, &net, &lookup).await?;
    let source = sender.attach()?;
    let target = holder.attach()?;
    let capture = prepare_capture(&source, TERMS, 1);
    source.with_store(|s| s.archive_group(&[capture]))?;
    source.with_store(|s| s.seal())?;
    let service = &sender.service;
    set_contribution(service, neighbour.id(), 1 << 30);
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
        if held {
            timeout(Duration::from_secs(5), async {
                while !target.with_store(|s| s.has_site("example.com")) {
                    tokio::task::yield_now().await;
                }
            })
            .await?;
            assert_eq!(source.with_store(|s| s.verify())?, 1);
            assert_eq!(target.with_store(|s| s.verify())?, 1);
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(source.with_store(|s| s.verify())?, 1);
        assert_eq!(target.with_store(|s| s.verify())?, 0);
        set_contribution(service, holder.id(), 1 << 30);
        service.changed.notify_one();
        timeout(Duration::from_secs(10), async {
            while source.with_store(|s| s.has_site("example.com")) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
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
    let run = a.service.run();
    tokio::pin!(run);
    assert!(futures::poll!(&mut run).is_pending());
    for i in 0..12 {
        let capture = prepare_capture(&source, &format!("https://site{i:02}.com/"), i);
        source.with_store(|s| s.archive_group(&[capture]))?;
    }
    let check = async {
        for (count, seconds) in [(1, 3600), (2, 10)] {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(seconds)).await;
            tokio::time::resume();
            timeout(Duration::from_secs(5), async {
                while copy.with_store(|s| s.parts().len()) < count {
                    tokio::task::yield_now().await;
                }
            })
            .await?;
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(copy.with_store(|s| s.parts().len()), count);
            let site = format!("site{:02}.com", count - 1);
            assert!(copy.with_store(|s| s.following(&site)));
            assert_eq!(
                copy.with_store(|s| s.open_archive(&site)),
                source.with_store(|s| s.open_archive(&site))
            );
        }
        Ok(())
    };
    tokio::select! { _ = run => unreachable!(), result = check => result }
}

#[tokio::test]
async fn frontier_wants_share_one_session_while_another_dispatcher_is_silent() -> Result<()> {
    use futures::{StreamExt, stream::FuturesUnordered};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let b = Peer::new(&net, &lookup).await;
    let holders = [b.id()];
    let b = with_board(b, &holders, &net, &lookup).await?;
    let a = with_board(Peer::new(&net, &lookup).await, &holders, &net, &lookup).await?;
    let (_store, _rows) = writer(&b.service, None)?;
    b.service
        .enable_crawling(Arc::new(server.fetcher()), Default::default());
    let silent = SecretKey::generate().public();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    lookup.add_endpoint_info(EndpointAddr::new(silent).with_ip_addr(socket.local_addr()?));
    let mut board = offers(&[b.id(), silent]);
    board[0].weight = 1;
    let keep = &a.service.keep;
    keep.refresh(board);
    let (tx, mut rx) = tokio::sync::mpsc::channel(128);
    let submit = |id, count| {
        let names = (0..)
            .map(|i| format!("site-{i}.test"))
            .filter(move |name| keep.dispatcher(name).unwrap() == id)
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
                                name: None,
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
        assert!(result.is_err());
        assert!((5..=7).contains(&start.elapsed().as_secs()));
        rx.close();
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=b.service.run()=>unreachable!(),result=work=>result}
}

#[tokio::test]
async fn a_warm_connection_does_not_hide_an_unanswered_want_or_offer() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let b = Peer::new(&net, &lookup).await;
    let holders = [b.id()];
    let a = with_board(Peer::new(&net, &lookup).await, &holders, &net, &lookup).await?;
    let b = with_board(b, &holders, &net, &lookup).await?;
    let logs = Logs::open(a.dir.path());
    a.service
        .enable_crawling(Arc::new(server.fetcher()), logs.clone());
    let store = a.attach()?;
    let capture = prepare_capture(&store, TERMS, 1);
    store.with_store(|s| s.archive_group(&[capture]))?;
    store.with_store(|s| s.seal())?;
    let conn = a.service.requests.pool.get_or_connect(b.id()).await?;
    let slots = &b.service.requests.streams;
    let _held = slots.acquire_many(slots.available_permits() as u32).await?;
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let request = CrawlRequest {
        name: None,
        pattern: Pattern::parse("http://other.test/")?,
        from: None,
        limit: 1,
    };
    let check = async {
        let started = tokio::time::Instant::now();
        let error = a.service.register(&request, tx).await.unwrap_err();
        assert!(error.is::<tokio::time::error::Elapsed>(), "{error}");
        assert!(started.elapsed() >= protocol::HANDSHAKE);
        assert!(conn.close_reason().is_none());
        loop {
            if owc_logs::recent(a.dir.path(), 10)?.iter().any(|entry| {
                entry.line.contains("keeping site until holder confirms")
                    && entry.line.contains(&b.id().to_string())
            }) {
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
            protocol::FrontierRequest::Offer("example.com".into(), None),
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
async fn losing_the_reply_does_not_stop_or_repeat_a_saved_want() -> Result<()> {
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
    let (source, _rows) = writer(&a.service, None)?;
    let copy = b.attach()?;
    a.service
        .enable_crawling(Arc::new(server.fetcher()), Default::default());
    let request = CrawlRequest {
        name: Some("news".into()),
        pattern: Pattern::parse(&server.pattern("big.test/*"))?,
        from: None,
        limit: 2,
    };
    let work = async {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let key = "big.test/news";
        assert!(starter.service.want_status(key).await?.contains("unknown"));
        assert!(server.log().await.is_empty());
        {
            let run = starter.service.register(&request, tx);
            tokio::pin!(run);
            for n in [1, 2] {
                loop {
                    tokio::select! {
                        result=&mut run=>panic!("finished before receipt: {result:?}"),
                        update=rx.recv()=>if let owc_crawl::Update::Saved{name,copies,holders,local}=update.unwrap(){
                            assert_eq!(name,key);
                            assert_eq!((copies,holders,local),(n,2,false));
                            let store=if n==1 {&source} else {&copy};
                            assert_eq!(store.with_store(|s|s.wants("big.test"))?[0].0.name,"news");
                            break;
                        }
                    }
                }
            }
        }
        starter.service.unreachable.lock().unwrap().insert(a.id());
        starter.service.note_other_version(&b.service);
        let answer = starter.service.want_status(key).await?;
        assert!(answer.contains("2 of 2"), "{answer}");
        starter.router.shutdown().await?;
        ready(&a.service, 2).await?;
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        assert_eq!(
            b.service.register(&request, tx).await?.ending,
            owc_crawl::Ending::Existing
        );
        assert!(b.service.want_status(key).await?.contains("2 pages"));
        assert!(matches!(
            rx.try_recv()?,
            owc_crawl::Update::Saved {
                copies: 2,
                holders: 2,
                ..
            }
        ));
        assert_eq!(server.log().await.len(), 2);
        assert_eq!(copy.with_store(|s| s.wants("big.test"))?.len(), 1);
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(),result=timeout(Duration::from_secs(15),work)=>result?}
}

#[tokio::test]
async fn status_uses_the_later_end_and_counts_each_capture_once() -> Result<()> {
    use owc_store::{EndNote, SavedWant, WantRecord};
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
    let want = SavedWant {
        name: "news".into(),
        pattern: "https://example.com/*".into(),
        from: TERMS.into(),
        limit: 2,
        began: 10,
    };
    for store in [&left, &right] {
        store.with_store(|s| s.save_want(&WantRecord::Start(want.clone())))?;
    }
    assert!(
        a.service
            .want_status(key)
            .await?
            .contains("still collecting")
    );
    let empty = SavedWant {
        name: "empty".into(),
        pattern: "https://example.com/missing".into(),
        ..want.clone()
    };
    left.with_store(|s| s.save_want(&WantRecord::Start(empty.clone())))?;
    left.with_store(|s| {
        s.save_want(&WantRecord::End(EndNote {
            site: "example.com".into(),
            name: empty.name,
            began: empty.began,
            ended: 12,
            capped: false,
        }))
    })?;
    assert!(
        a.service
            .want_status("example.com/empty")
            .await?
            .contains("finished, 0 pages")
    );
    let common = prepare_capture(&left, TERMS, 11);
    for (store, ended, capped) in [(&left, 15, false), (&right, 20, true)] {
        let captures = [
            prepare_capture(store, TERMS, 9),
            common.clone(),
            prepare_capture(store, TERMS, ended - 1),
            prepare_capture(store, TERMS, 21),
        ];
        store.with_store(|s| s.archive_group(&captures))?;
        store.with_store(|s| {
            s.save_want(&WantRecord::End(EndNote {
                site: "example.com".into(),
                name: want.name.clone(),
                began: want.began,
                ended,
                capped,
            }))
        })?;
    }
    a.service.note_other_version(&b.service);
    let answer = a.service.want_status(key).await?;
    assert_eq!(
        answer,
        "want example.com/news: limit reached, 3 pages, 1 over limit, 3 awaiting indexing; captures on 1 of 2 holders; 2 of 2 holders answered about the want; 2 of 2 holders answered about captures"
    );
    b.router.shutdown().await?;
    let answer = a.service.want_status(key).await?;
    assert!(
        answer.contains("answering holders: finished, at least 2 pages"),
        "{answer}"
    );
    assert!(answer.contains("1 of 2 holders answered"), "{answer}");
    let empty = a.service.want_status("example.com/empty").await?;
    assert!(empty.contains("at least 0 pages"), "{empty}");
    a.service.keep.refresh(offers(&[b.id()]));
    assert_eq!(
        a.service.want_status(key).await?,
        "want example.com/news: progress unknown; 0 of 1 holders answered about the want"
    );
    Ok(())
}

#[tokio::test]
async fn status_keeps_whole_rows_up_to_the_bound() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&network, &lookup).await;
    let board = [a.id()];
    let a = with_board(a, &board, &network, &lookup).await?;
    let store = a.attach()?;
    let captures = [
        prepare_capture(&store, TERMS, 11),
        prepare_capture(&store, TERMS, 12),
    ];
    store.with_store(|s| s.archive_group(&captures))?;
    let want = owc_store::SavedWant {
        name: "limited".into(),
        pattern: TERMS.into(),
        from: TERMS.into(),
        limit: 2,
        began: 10,
    };
    let bytes = a.service.progress(want, None, 34).await?;
    assert_eq!((bytes.len(), bytes[0]), (34, 2));
    Ok(())
}

#[tokio::test]
async fn a_clock_step_backwards_keeps_both_captures_inside_the_want() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&network, &lookup).await;
    let board = [a.id()];
    let first = server.url("status.test/first");
    let second = server.url("status.test/second");
    let want = owc_store::SavedWant {
        name: "future".into(),
        pattern: server.pattern("status.test/*"),
        from: first.to_string(),
        limit: 2,
        began: i64::MAX - 2_000_000_000,
    };
    let observed = want.began + 1_000_000_000;
    {
        let store = a.attach()?;
        store.with_store(|s| s.save_want(&owc_store::WantRecord::Start(want.clone())))?;
        let capture = prepare_capture(&store, first.as_str(), observed);
        store.with_store(|s| s.archive_group(&[capture]))?;
    }
    let a = with_board(a, &board, &network, &lookup).await?;
    let (store, _rows) = writer(&a.service, None)?;
    a.service
        .enable_crawling(Arc::new(server.fetcher()), Default::default());
    let job = owc_crawl::work::Job {
        address: second.clone(),
        linked: second,
        crawl: String::new(),
        follows: None,
        attempt: 1,
    };
    let (_, capture, _) = a.service.visit(job).await?;
    store.with_store(|s| s.archive_group(&[capture]))?;
    a.service
        .end_want(
            &want,
            &owc_crawl::Report {
                captured: 2,
                ending: owc_crawl::Ending::Finished,
            },
        )
        .await?;
    let answer = a.service.want_status("status.test/future").await?;
    assert!(answer.contains("finished, 2 pages"), "{answer}");
    let pages = store.with_store(|s| s.captures(&Part::whole_site("status.test")))?;
    assert_eq!(pages[1].record.observed_at, observed);
    assert_eq!(
        store.with_store(|s| s.wants("status.test"))?[0]
            .1
            .as_ref()
            .unwrap()
            .ended,
        observed
    );
    Ok(())
}

#[tokio::test]
async fn status_counts_only_the_starting_site_even_when_a_holder_keeps_both() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&network, &lookup).await;
    let board = [a.id()];
    let a = with_board(a, &board, &network, &lookup).await?;
    let store = a.attach()?;
    let want = owc_store::SavedWant {
        name: "wide".into(),
        pattern: "https://*.test/*".into(),
        from: "https://one.test/".into(),
        limit: 2,
        began: 10,
    };
    store.with_store(|s| s.save_want(&owc_store::WantRecord::Start(want)))?;
    for url in ["https://one.test/", "https://two.test/"] {
        let capture = prepare_capture(&store, url, 11);
        store.with_store(|s| s.archive_group(&[capture]))?;
    }
    let answer = a.service.want_status("one.test/wide").await?;
    assert!(answer.contains("1 pages"), "{answer}");
    assert!(answer.contains("other sites not counted"), "{answer}");
    Ok(())
}

#[tokio::test]
async fn a_following_holder_resumes_at_the_only_link_after_both_other_peers_stop() -> Result<()> {
    use crate::test_server::{OnlyThis, TestLookup, fast_pace};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = server.local_addr()?;
    let root = format!("http://one.test:{}/", address.port());
    let (requests, mut log) = tokio::sync::mpsc::unbounded_channel();
    let serve = async {
        loop {
            let (mut socket, _) = server.accept().await.unwrap();
            let mut bytes = [0; 4096];
            let n = socket.read(&mut bytes).await.unwrap();
            let path = std::str::from_utf8(&bytes[..n])
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap();
            requests.send(path.to_owned()).unwrap();
            let body = if path == "/" {
                "<a href='/next'>Next</a>"
            } else {
                "End"
            };
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
    };
    let mut net = Network::new(None).unwrap();
    net.protection.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let board = [a.id(), b.id()];
    let a = with_board(a, &board, &net, &lookup).await?;
    let b = with_board(b, &board, &net, &lookup).await?;
    let starter = with_board(Peer::new(&net, &lookup).await, &board, &net, &lookup).await?;
    let (_source, _rows) = writer(&a.service, None)?;
    let (copy, _tables) = writer(&b.service, None)?;
    for peer in [&a, &b] {
        let fetcher = owc_fetcher::Fetcher::with(
            TestLookup::new(),
            OnlyThis(address),
            Default::default(),
            fast_pace(),
        );
        peer.service
            .enable_crawling(Arc::new(fetcher), Default::default());
    }
    let request = CrawlRequest {
        name: Some("two".into()),
        pattern: Pattern::parse(&format!("{root}*"))?,
        from: None,
        limit: 3,
    };
    let work = async {
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        tokio::select! {
            _=a.service.run()=>unreachable!(),
            result=starter.service.register(&request,tx)=>panic!("stopped too late: {result:?}"),
            result=ready(&b.service,1)=>result?,
        }
        assert_eq!(log.try_recv()?, "/");
        starter.router.shutdown().await?;
        a.router.shutdown().await?;
        assert_eq!(log.recv().await.as_deref(), Some("/next"));
        ready(&b.service, 2).await?;
        loop {
            if copy.with_store(|s| s.wants("one.test"))?[0].1.is_some() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(log.try_recv().is_err());
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=serve=>unreachable!(),_=b.service.run()=>unreachable!(),result=timeout(Duration::from_secs(15),work)=>result?}
}

#[tokio::test]
async fn alone_after_a_restart_only_unfinished_wants_resume() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.protection.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&net, &lookup).await;
    let board = [a.id()];
    let a = with_board(a, &board, &net, &lookup).await?;
    {
        let (_source, _rows) = writer(&a.service, None)?;
        a.service
            .enable_crawling(Arc::new(server.fetcher()), Default::default());
        let request = CrawlRequest {
            name: Some("alone".into()),
            pattern: Pattern::parse(&server.pattern("big.test/*"))?,
            from: None,
            limit: 3,
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        tokio::select! {
            _=a.service.run()=>unreachable!(),
            result=a.service.register(&request,tx)=>panic!("stopped too late: {result:?}"),
            result=ready(&a.service,1)=>result?,
        }
    }
    let a = with_board(a, &board, &net, &lookup).await?;
    let (store, _rows) = writer(&a.service, None)?;
    a.service
        .enable_crawling(Arc::new(server.fetcher()), Default::default());
    let work = async {
        ready(&a.service, 3).await?;
        loop {
            if store.with_store(|s| s.wants("big.test"))?[0].1.is_some() {
                break;
            }
            tokio::task::yield_now().await;
        }
        let log = server.log().await;
        assert_eq!(log.len(), 3);
        assert_eq!(log.iter().filter(|row| row["target"] == "/").count(), 1);
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),result=timeout(Duration::from_secs(15),work)=>result?}
}

#[tokio::test]
async fn two_separate_dispatchers_resume_the_same_want_and_count_the_excess() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&network, &lookup).await;
    let b = Peer::new(&network, &lookup).await;
    let board = [a.id(), b.id()];
    let a = with_board(a, &board[..1], &network, &lookup).await?;
    let b = with_board(b, &board[1..], &network, &lookup).await?;
    let (left, _rows) = writer(&a.service, None)?;
    let (right, _tables) = writer(&b.service, None)?;
    let pattern = Pattern::parse(&server.pattern("big.test/*"))?;
    let want = owc_store::WantRecord::Start(owc_store::SavedWant {
        name: "split".into(),
        pattern: pattern.to_string(),
        from: pattern.start().to_string(),
        limit: 2,
        began: 1,
    });
    for (peer, store) in [(&a, &left), (&b, &right)] {
        peer.service
            .enable_crawling(Arc::new(server.fetcher()), Default::default());
        store.with_store(|s| s.save_want(&want))?;
    }
    let work = async {
        for store in [&left, &right] {
            loop {
                if store.with_store(|s| s.wants("big.test"))?[0].1.is_some() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            assert_eq!(store.with_store(|s| s.verify())?, 2);
        }
        assert_eq!(server.log().await.len(), 4);
        a.service.keep.refresh(offers(&board));
        b.service.keep.refresh(offers(&board));
        let answer = a.service.want_status("big.test/split").await?;
        assert!(
            answer.contains("limit reached, 4 pages, 2 over limit"),
            "{answer}"
        );
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(),result=timeout(Duration::from_secs(15),work)=>result?}
}

#[tokio::test]
async fn takeover_waits_for_indexing_and_finds_a_link_only_in_an_older_capture() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let peer = Peer::new(&network, &lookup).await;
    let board = [peer.id()];
    let peer = with_board(peer, &board, &network, &lookup).await?;
    let program = parse_program::parse_program(Default::default());
    let store = Arc::new(CrawlStore::new(
        Store::open(&peer.service.dir)?,
        program.clone(),
        Readers::new(),
    ));
    peer.service.writer.set(Arc::downgrade(&store)).unwrap();
    peer.service
        .enable_crawling(Arc::new(server.fetcher()), Default::default());
    let start = server.pattern("big.test/");
    let saved = owc_store::SavedWant {
        name: "older".into(),
        from: start.clone(),
        pattern: server.pattern("*.test/*"),
        limit: 3,
        began: 1,
    };
    store.with_store(|s| s.save_want(&owc_store::WantRecord::Start(saved)))?;
    let other = server.pattern("other.test/kept");
    let kept = prepare_capture(&store, &other, 2);
    store.with_store(|s| s.archive_group(&[kept]))?;
    let html = format!("<a href='{other}'>Kept</a><a href='/older'>Earlier</a>");
    for (when, html) in [(2, html.as_str()), (3, "<p>No links now</p>")] {
        let mut record = CaptureRecord::new(&start, when, "test");
        record.http_status = Some(200);
        record.format = Some("html".into());
        let page = store
            .with_store(|s| s.prepare(record, Some(html.as_bytes()), Some(html.as_bytes())))?;
        store.with_store(|s| s.archive_group(&[page]))?;
    }
    let work = async {
        while store.readers().last_entered() == 0 {
            tokio::task::yield_now().await;
        }
        let status = peer.service.want_status("big.test/older").await?;
        assert!(status.contains("2 awaiting indexing"), "{status}");
        assert!(server.log().await.is_empty());
        let rows = RowsBuilder::start(
            peer.service.dir.clone(),
            program,
            store.readers().clone(),
            |e| panic!("{e}"),
        );
        store.with_store(|s| s.tell_when_changed(rows.waker()));
        ready(&peer.service, 4).await?;
        while store.with_store(|s| s.wants("big.test"))?[0].1.is_none() {
            tokio::task::yield_now().await;
        }
        let log = server.log().await;
        assert_eq!(log.len(), 1);
        assert_eq!(log[0]["target"], "/older");
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=peer.service.run()=>unreachable!(),result=timeout(Duration::from_secs(15),work)=>result?}
}

#[tokio::test]
async fn recovery_retries_after_the_indexer_recovers() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&network, &lookup).await;
    let board = [a.id()];
    let a = with_board(a, &board, &network, &lookup).await?;
    let store = a.attach()?;
    a.service
        .enable_crawling(Arc::new(server.fetcher()), Default::default());
    let start = server.pattern("big.test/");
    let want = owc_store::SavedWant {
        name: "retry".into(),
        pattern: start.clone(),
        from: start,
        limit: 1,
        began: 1,
    };
    store.with_store(|s| s.save_want(&owc_store::WantRecord::Start(want)))?;
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("parts"), b"not a directory")?;
    let program = parse_program::parse_program(Default::default());
    let mut changes = store.readers().changes();
    let broken = RowsBuilder::start(
        dir.path().into(),
        program.clone(),
        store.readers().clone(),
        |_| {},
    );
    changes.changed().await?;
    drop(broken);
    assert!(store.readers().check_rows().is_err());
    let before = store.readers().last_entered();
    let work = async {
        while store.readers().last_entered() == before {
            tokio::task::yield_now().await;
        }
        let rows = RowsBuilder::start(
            a.service.dir.clone(),
            program,
            store.readers().clone(),
            |e| panic!("{e}"),
        );
        store.with_store(|s| s.tell_when_changed(rows.waker()));
        ready(&a.service, 1).await?;
        assert_eq!(server.log().await.len(), 1);
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),result=timeout(Duration::from_secs(15),work)=>result?}
}

#[tokio::test]
async fn a_dropped_answer_is_asked_again_before_taking_over() -> Result<()> {
    dispatch_change(true).await
}

#[tokio::test]
async fn a_live_peer_that_stops_dispatching_releases_the_next_holder() -> Result<()> {
    dispatch_change(false).await
}

async fn dispatch_change(interrupt: bool) -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let a = Peer::new(&network, &lookup).await;
    let b = Peer::new(&network, &lookup).await;
    let board = [a.id(), b.id()];
    let a = with_board(a, &board, &network, &lookup).await?;
    let b = with_board(b, &board, &network, &lookup).await?;
    let _left = a.attach()?;
    let (store, _rows) = writer(&b.service, None)?;
    for p in [&a, &b] {
        p.service
            .enable_crawling(Arc::new(server.fetcher()), Default::default());
    }
    let pattern = Pattern::parse(&server.pattern("big.test/*"))?;
    let want = owc_store::SavedWant {
        name: "watch".into(),
        pattern: pattern.to_string(),
        from: pattern.start().to_string(),
        limit: 1,
        began: 1,
    };
    let active = a
        .service
        .keep
        .recovery
        .enter("big.test", &want.name)
        .unwrap();
    store.with_store(|s| s.save_want(&owc_store::WantRecord::Start(want)))?;
    let mut answer = b.service.keep.recovery.watching.subscribe();
    let work = async {
        answer.changed().await?;
        if interrupt {
            answer
                .borrow_and_update()
                .as_ref()
                .unwrap()
                .close(0u8.into(), b"interrupted");
            tokio::select! {result=answer.changed()=>result?,_=ready(&b.service,1)=>anyhow::bail!("took over from a live dispatcher")}
            assert!(server.log().await.is_empty());
        }
        drop(active);
        ready(&b.service, 1).await?;
        assert_eq!(server.log().await.len(), 1);
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=b.service.run()=>unreachable!(),result=timeout(Duration::from_secs(15),work)=>result?}
}
