use super::*;
use owc_ranking::{segment_key, segment_of_address};
use owc_store::{RowsBuilder, Segment, SignedCapture, Store};

const SITE: &str = "example.com";

pub(super) async fn network(net: &Network, lookup: &MemoryLookup) -> Result<Vec<Peer>> {
    with_archives(net, lookup, 3).await
}

async fn with_archives(net: &Network, lookup: &MemoryLookup, archives: u8) -> Result<Vec<Peer>> {
    let mut peers = Vec::new();
    for i in 1..=archives + 3 {
        peers.push(
            Peer::open(
                net,
                lookup,
                tempfile::tempdir()?,
                SecretKey::from_bytes(&[i; 32]),
            )
            .await,
        );
    }
    let mut board = offers(&peers.iter().map(Peer::id).collect::<Vec<_>>());
    for (i, offer) in board.iter_mut().enumerate() {
        if i < usize::from(archives) {
            offer.cpu_millicores = 0;
            offer.storage = 1 << 50;
        } else {
            offer.storage = 1 << 20;
        }
    }
    for peer in &peers {
        for other in &peers {
            peer.service
                .fleets
                .admit(other.id(), other.service.fleets.own)?;
        }
        peer.service.keep.refresh(board.clone());
    }
    let ranks = peers[0].service.keep.archivers(SITE);
    let indexes = peers[0].service.keep.indexers(SITE);
    peers.sort_by_key(|p| ranks.iter().chain(&indexes).position(|id| *id == p.id()));
    Ok(peers)
}

fn add(store: &CrawlStore, segments: u32, versions: i64) -> Result<()> {
    for p in 0..segments {
        let url = address(SITE, p);
        for version in 0..versions {
            let signed = delivery::prepare_capture(store, &url, version);
            store.with_store(|s| s.archive(&Segment::from_key(SITE), &signed))?;
        }
    }
    store.with_store(|s| s.seal_site(SITE))?;
    Ok(())
}

fn correct(store: &mut Store, key: &str, p: u32, count: u32, n: usize) -> bool {
    store.has_site(key)
        && store.records(&Segment::from_key(key)).is_ok_and(|rows| {
            rows.len() == n
                && rows
                    .iter()
                    .all(|row| segment_of_address(&row.record.url, count) == p)
                && rows
                    .iter()
                    .map(|row| row.capture_id)
                    .collect::<BTreeSet<_>>()
                    .len()
                    == n
        })
}

fn rebuild(peer: &Peer) -> Result<()> {
    owc_store::build_missing_rows(peer.dir.path(), &AtomicBool::new(false))?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sealed_bytes_split_both_chains_even_after_indexes_retire_the_input() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.protection.segment_archive_bytes = 16384.try_into()?;
    let peers = network(&net, &MemoryLookup::new()).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    add(&stores[0], 4, 10)?;
    for i in 1..6 {
        let from = if i == 3 { 0 } else { i - 1 };
        peers[i]
            .service
            .follow(SITE, peers[from].id(), false)
            .await?;
    }
    for i in 3..6 {
        rebuild(&peers[i])?;
        assert!(stores[i].with_store(|s| s.drop_inputs(SITE, |_| true))? > 0);
    }
    let _builders = builders(&peers[3..], &stores[3..]);
    let wait = async {
        loop {
            if (0..4).all(|p| {
                let key = segment_key(SITE, p);
                stores.iter().enumerate().all(|(i, store)| {
                    store.with_store(|s| {
                        correct(s, &key, p, 4, 10)
                            && if i < 3 {
                                s.sealed_chunk_bytes(&key).unwrap() > 0
                            } else {
                                s.transient(&key)
                                    && s.indexed(&key)
                                    && s.sealed_chunks(&key).unwrap().is_empty()
                            }
                    })
                })
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let run = futures::future::join_all(peers.iter().map(|p| p.service.run()));
    tokio::select! {
        _ = run => unreachable!(),
        result = timeout(Duration::from_secs(90),wait) => result?,
    }
    for peer in &peers[..3] {
        assert_eq!(
            peer.service
                .receive_segments(peer.id(), SITE, crate::replication::segments::Action::Read)
                .await?
                .count,
            4
        );
    }
    for peer in &peers[3..] {
        for p in 0..4 {
            let (view, _) = owc_store::snapshot_segment(
                peer.dir.path(),
                Segment::from_key(&segment_key(SITE, p)),
            )?;
            assert_eq!(view.ready, 10);
        }
    }
    Ok(())
}

#[tokio::test]
async fn one_oversized_address_does_not_double() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.protection.segment_archive_bytes = 1.try_into()?;
    let peers = network(&net, &MemoryLookup::new()).await?;
    let first = &peers[0];
    let store = first.attach()?;
    add(&store, 1, 2)?;
    first.service.split_segment(SITE).await?;
    assert_eq!(first.service.segment_count(SITE).await?, 1);
    Ok(())
}

#[tokio::test]
async fn split_takeover_requires_a_second_save_and_rejects_an_index_sender() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let mut peers = network(&net, &lookup).await?;
    let mut stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    add(&stores[0], 2, 1)?;
    for i in 1..6 {
        let from = if i == 3 { 0 } else { i - 1 };
        peers[i]
            .service
            .follow(SITE, peers[from].id(), false)
            .await?;
    }
    let first = &peers[0];
    first.service.raise_segment_count(SITE, 2).await?;
    let key = segment_key(SITE, 1);
    let dir = tempfile::tempdir()?;
    let split = stores[0].with_store(|s| s.prepare_split(SITE, 2, dir.path()))?;
    let (file, path) = &split.moving[&key][0];
    let delivery = keep::Delivery {
        source: SITE.into(),
        target: key.clone(),
        count: 2,
        file: *file,
    };
    let target = first.service.keep.archivers(&key)[0];
    assert!(
        peers[3]
            .service
            .send_split(target, &delivery, &fs::read(path)?)
            .await
            .is_err()
    );
    assert!(stores.iter().all(|s| !s.with_store(|s| s.has_site(&key))));
    first.router.shutdown().await?;
    lookup.remove_endpoint_info(first.id());
    let board = peers.iter().map(Peer::id).collect::<Vec<_>>();
    let second = &peers[1];
    let third = &peers[2];
    Limits {
        disk_bytes: Some(1),
        ..Default::default()
    }
    .save(third.dir.path())?;
    assert!(second.service.split_segment(SITE).await.is_err());
    assert!(stores[1].with_store(|s| correct(s, SITE, 0, 1, 2)));
    assert!(stores[1].with_store(|s| correct(s, &key, 1, 2, 1)));
    fs::remove_file(third.dir.path().join("contribution.json"))?;
    second.service.split_segment(SITE).await?;
    third.service.follow(SITE, second.id(), false).await?;
    for i in 3..6 {
        let from = if i == 3 { 1 } else { i - 1 };
        for name in [SITE, &key] {
            peers[i]
                .service
                .follow(name, peers[from].id(), false)
                .await?;
        }
    }
    drop(stores.remove(0));
    let first = peers.remove(0).restart(&net, &lookup).await;
    let mut offers = offers(&board);
    for offer in &mut offers {
        if board[..3].iter().any(|id| id.to_string() == offer.id) {
            offer.cpu_millicores = 0;
            offer.storage = 1 << 50;
        } else {
            offer.storage = 1 << 20;
        }
    }
    first.service.keep.refresh(offers);
    stores.push(first.attach()?);
    for name in [SITE, &key] {
        first.service.follow(name, peers[0].id(), false).await?;
    }
    for store in &stores {
        assert!(store.with_store(|s| correct(s, SITE, 0, 2, 1)));
        assert!(store.with_store(|s| correct(s, &key, 1, 2, 1)));
    }
    Ok(())
}

async fn separate_archives(net: &Network, lookup: &MemoryLookup) -> Result<(Vec<Peer>, String)> {
    let mut peers = network(net, lookup).await?;
    let mut board = offers(&peers.iter().map(Peer::id).collect::<Vec<_>>());
    for offer in &mut board {
        offer.storage = 1 << 40;
    }
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
    }
    let keep = &peers[0].service.keep;
    let (site, order) = (0..1000)
        .find_map(|i| {
            let site = format!("split{i}.test");
            let mut order = keep.archivers(&site);
            let target = keep.archivers(&segment_key(&site, 1));
            if target.iter().any(|id| order.contains(id)) {
                return None;
            }
            order.extend(target);
            Some((site, order))
        })
        .unwrap();
    peers.sort_by_key(|p| order.iter().position(|id| *id == p.id()));
    Ok((peers, site))
}

fn capture(store: &CrawlStore, site: &str, p: u32) -> Result<SignedCapture> {
    let url = (0..)
        .map(|i| format!("https://{site}/{i}"))
        .find(|url| segment_of_address(url, 2) == p)
        .unwrap();
    let signed = delivery::prepare_capture(store, &url, 1);
    store.with_store(|s| s.archive(&Segment::from_key(site), &signed))?;
    store.with_store(|s| s.seal_site(site))?;
    Ok(signed)
}

#[tokio::test]
async fn returning_holder_keeps_unique_moving_capture_until_destination_confirms() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (peers, site) = separate_archives(&net, &lookup).await?;
    for peer in &peers[3..] {
        lookup.remove_endpoint_info(peer.id());
    }
    let targets = peers[3..]
        .iter()
        .map(Peer::attach)
        .collect::<Result<Vec<_>>>()?;
    let upstream = peers[0].attach()?;
    let local = peers[1].attach()?;
    let staying = capture(&upstream, &site, 0)?;
    let moving = capture(&local, &site, 1)?;
    let first = &peers[0].service;
    first.raise_segment_count(&site, 2).await?;
    let scratch = tempfile::tempdir()?;
    upstream.with_store(|s| {
        let split = s.prepare_split(&site, 2, scratch.path())?;
        s.compact_split(&split)
    })?;
    let follow = || peers[1].service.follow(&site, peers[0].id(), false);
    let ids = |store: &CrawlStore, key: &str| {
        store.with_store(|s| {
            s.records(&Segment::from_key(key))
                .unwrap()
                .into_iter()
                .map(|r| r.capture_id)
                .collect::<Vec<_>>()
        })
    };
    assert!(
        follow()
            .await
            .unwrap_err()
            .to_string()
            .contains("no durable receipt")
    );
    assert_eq!(ids(&local, &site), [moving.id()]);
    assert_eq!(local.with_store(|s| s.compacted_count(&site))?, 1);
    for peer in &peers[3..] {
        lookup.add_endpoint_info(peer.service.endpoint.addr());
    }
    follow().await?;
    assert_eq!(ids(&local, &site), [staying.id()]);
    for store in targets {
        assert_eq!(ids(&store, &segment_key(&site, 1)), [moving.id()]);
    }
    Ok(())
}

#[tokio::test]
async fn split_receipt_covers_every_reachable_archive_rank() -> Result<()> {
    let net = Network::new(None).unwrap();
    for offline in [None, Some(4usize), Some(5)] {
        let lookup = MemoryLookup::new();
        let (peers, site) = separate_archives(&net, &lookup).await?;
        let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
        if let Some(i) = offline {
            peers[i].router.shutdown().await?;
            lookup.remove_endpoint_info(peers[i].id());
        }
        let first = &peers[0].service;
        first.raise_segment_count(&site, 2).await?;
        capture(&stores[0], &site, 1)?;
        first.split_segment(&site).await?;
        for (i, store) in stores.iter().enumerate().skip(3) {
            assert_eq!(
                store.with_store(|s| correct(s, &segment_key(&site, 1), 1, 2, 1)),
                Some(i) != offline,
                "rank {} offline {offline:?}",
                i - 2
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn live_compaction_keeps_inputs_until_the_next_index_pulls() -> Result<()> {
    let net = Network::new(None).unwrap();
    let peers = network(&net, &MemoryLookup::new()).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let staying = capture(&stores[0], SITE, 0)?;
    let incoming = stores[0].with_store(|s| -> Result<_> {
        Ok([(s.sealed_chunks(SITE)?[0], s.sealed_files(SITE)?.remove(0))])
    })?;
    capture(&stores[0], SITE, 1)?;
    for i in 3..6 {
        let peer = &peers[i].service;
        let from = if i == 3 { 0 } else { i - 1 };
        peer.follow(SITE, peers[from].id(), false).await?;
        peer.keep.followed.lock().unwrap().clear();
        rebuild(&peers[i])?;
    }
    peers[0].service.raise_segment_count(SITE, 2).await?;
    stores[0]
        .with_store(|s| s.replace_segment(SITE, 2, &s.sealed_chunks(SITE)?, &incoming, false))?;
    for i in 3..6 {
        let peer = &peers[i].service;
        let from = if i == 3 { 0 } else { i - 1 };
        if i == 3 {
            let first = &peers[0].service;
            first.keep.index_reconcile(first, SITE, None, false).await;
            assert!(
                peers[4..]
                    .iter()
                    .all(|p| p.service.keep.followed.lock().unwrap().is_empty())
            );
        } else {
            peer.keep.index_reconcile(peer, SITE, None, false).await;
        }
        assert_eq!(*peer.keep.followed.lock().unwrap(), [peers[from].id()]);
        rebuild(&peers[i])?;
        peer.keep.cleanup_index(peer, SITE.into()).await?;
        assert_eq!(
            stores[i].with_store(|s| s.sealed_chunks(SITE))?.is_empty(),
            i == 5
        );
        assert!(stores[i].with_store(|s| correct(s, SITE, 0, 2, 1) && s.indexed(SITE)));
        assert_eq!(
            stores[i].with_store(|s| s.records(&Segment::from_key(SITE)))?[0].capture_id,
            staying.id()
        );
        assert_eq!(
            owc_store::snapshot_segment(peers[i].dir.path(), Segment::from_key(SITE))?
                .0
                .ready,
            1
        );
    }
    for i in 3..5 {
        let peer = &peers[i].service;
        timeout(Duration::from_secs(5), async {
            loop {
                peer.keep.cleanup_index(peer, SITE.into()).await?;
                if stores[i].with_store(|s| s.sealed_chunks(SITE))?.is_empty() {
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await??;
    }
    Ok(())
}

fn builders(peers: &[Peer], stores: &[Arc<CrawlStore>]) -> Vec<RowsBuilder> {
    peers
        .iter()
        .zip(stores)
        .map(|(peer, store)| {
            let builder = RowsBuilder::start_with(
                peer.dir.path().into(),
                store.readers().clone(),
                peer.service.rows_policy(),
                |e| panic!("{e}"),
            );
            store.with_store(|s| s.tell_when_changed(builder.waker()));
            builder
        })
        .collect()
}

fn address(site: &str, segment: u32) -> String {
    (0..)
        .map(|i| format!("https://{site}/{i}"))
        .find(|url| segment_of_address(url, 4) == segment)
        .unwrap()
}

fn rank(peers: &[Peer], id: EndpointId) -> usize {
    peers.iter().position(|peer| peer.id() == id).unwrap()
}

async fn check_chains(
    peers: &[Peer],
    stores: &[Arc<CrawlStore>],
    site: &str,
    segment: u32,
    n: usize,
    offline: Option<EndpointId>,
) -> Result<()> {
    let key = segment_key(site, segment);
    let keep = &peers[0].service.keep;
    let archives = keep.archivers(&key);
    let indexes = keep.indexers(&key);
    let first = rank(
        peers,
        *archives.iter().find(|&&id| Some(id) != offline).unwrap(),
    );
    stores[first].with_store(|s| s.seal_site(&key))?;
    peers[first].service.archive_sealed(Some(&key));
    for (peer, store) in peers.iter().zip(stores) {
        if Some(peer.id()) == offline {
            continue;
        }
        let index = indexes.contains(&peer.id());
        if !index && !archives.contains(&peer.id()) {
            assert!(!store.with_store(|s| s.has_site(&key)));
            continue;
        }
        timeout(Duration::from_secs(15), async {
            while !store.with_store(|s| {
                correct(s, &key, segment, 4, n)
                    && if index {
                        s.indexed(&key)
                    } else {
                        s.sealed_chunk_bytes(&key).unwrap() > 0
                    }
            }) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .map_err(|e| anyhow::anyhow!("{key} on {} index {index}: {e}", peer.id()))?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_delivery_uses_each_segment_chain_and_falls_back_to_its_second_archive() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peers = with_archives(&net, &lookup, 6).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let _builders = builders(&peers, &stores);
    let keep = &peers[0].service.keep;
    let root = rank(&peers, keep.archivers(SITE)[0]);
    peers[root].service.raise_segment_count(SITE, 4).await?;
    let i = rank(&peers, keep.indexers(SITE)[0]);
    let fetcher = &peers[i].service;
    let work = async {
        for p in 0..4 {
            let capture = delivery::prepare_capture(&stores[i], &address(SITE, p), 1);
            let first = keep.archivers(&segment_key(SITE, p))[0];
            assert_eq!(fetcher.deliver_capture(&capture).await?, (first, 4, 1));
            if p == 1 {
                assert_eq!(fetcher.deliver_capture(&capture).await?, (first, 4, 1));
            }
            check_chains(&peers, &stores, SITE, p, 1, None).await?;
        }
        let ranks = keep.archivers(&segment_key(SITE, 3));
        peers[rank(&peers, ranks[0])].router.shutdown().await?;
        lookup.remove_endpoint_info(ranks[0]);
        let capture = delivery::prepare_capture(&stores[i], &address(SITE, 3), 2);
        assert_eq!(fetcher.deliver_capture(&capture).await?, (ranks[1], 4, 1));
        check_chains(&peers, &stores, SITE, 3, 2, Some(ranks[0])).await
    };
    let run = futures::future::join_all(peers.iter().map(|p| p.service.run()));
    tokio::select! { _ = run => unreachable!(), result = timeout(Duration::from_secs(60),work) => result? }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stale_local_and_remote_deliveries_redirect_before_writing() -> Result<()> {
    let net = Network::new(None).unwrap();
    let peers = network(&net, &MemoryLookup::new()).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let _builders = builders(&peers[3..], &stores[3..]);
    for i in [0, 3] {
        assert_eq!(peers[i].service.delivery_count(SITE).await?, 1);
    }
    peers[0].service.raise_segment_count(SITE, 4).await?;
    let work = async {
        for i in [0, 3] {
            let fetcher = &peers[i].service;
            let capture = delivery::prepare_capture(&stores[i], &address(SITE, 3), 1);
            assert_eq!(
                fetcher.deliver_capture(&capture).await?,
                (fetcher.keep.archivers(&segment_key(SITE, 3))[0], 4, 1)
            );
            assert_eq!(fetcher.delivery_count(SITE).await?, 4);
        }
        assert!(
            stores
                .iter()
                .all(|store| !store.with_store(|s| s.has_site(SITE)))
        );
        check_chains(&peers, &stores, SITE, 3, 2, None).await
    };
    let run = futures::future::join_all(peers.iter().map(|p| p.service.run()));
    tokio::select! { _ = run => unreachable!(), result = timeout(Duration::from_secs(40),work) => result? }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn root_dispatch_accepts_remote_fetches_saved_on_other_segment_holders() -> Result<()> {
    let net = Network::new(None).unwrap();
    let server = crate::test_server::TestServer::start().await;
    let peers = with_archives(&net, &MemoryLookup::new(), 6).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let _builders = builders(&peers, &stores);
    for peer in &peers {
        assert!(
            peer.service
                .capacity
                .set(Capacity::controlled(8000, 4 << 30))
                .is_ok()
        );
        peer.service
            .enable_crawling(Arc::new(server.fetcher()), Default::default());
    }
    let keep = &peers[0].service.keep;
    let site = "other.test";
    let roots = keep.archivers(site);
    let dispatcher = keep.dispatchers(site)[0];
    let dispatch = &peers[rank(&peers, dispatcher)].service;
    peers[rank(&peers, roots[0])]
        .service
        .raise_segment_count(site, 4)
        .await?;
    assert!((1..4).any(|p| !roots.contains(&keep.archivers(&segment_key(site, p))[0])));
    let work = async {
        for p in 0..4 {
            let url = (0..)
                .map(|i| server.url(&format!("{site}/?item={i}")))
                .find(|url| {
                    segment_of_address(url.as_str(), 4) == p
                        && keep.fetch_ranking(url.as_str().as_bytes())[0] != dispatcher
                })
                .unwrap();
            let request = owc_crawl::CrawlRequest {
                pattern: owc_crawl::Pattern::parse(url.as_str())?,
                from: None,
                limit: 1,
            };
            let (tx, mut rx) = tokio::sync::mpsc::channel(8);
            assert_eq!(peers[0].service.register(&request, tx).await?.captured, 1);
            let name = loop {
                if let owc_crawl::Update::Saved { name, .. } = rx.try_recv()? {
                    break name.strip_prefix(&format!("{site}/")).unwrap().to_owned();
                }
            };
            assert!(
                dispatch
                    .local_dispatch(site, &name)
                    .await?
                    .unwrap()
                    .end
                    .is_some()
            );
            check_chains(&peers, &stores, site, p, 1, None).await?;
            let key = segment_key(site, p);
            let store = &stores[rank(&peers, keep.archivers(&key)[0])];
            let pages = store.with_store(|s| s.records(&Segment::from_key(&key)))?;
            assert_eq!(pages[0].record.url, url.as_str());
            assert_eq!(pages[0].record.http_status, Some(200));
            assert_eq!(
                *pages[0].record.peer,
                *keep.fetch_ranking(url.as_str().as_bytes())[0].as_bytes()
            );
        }
        assert_eq!(server.log().await.len(), 4);
        Ok(())
    };
    let run = futures::future::join_all(peers.iter().map(|p| p.service.run()));
    tokio::select! { _ = run => unreachable!(), result = timeout(Duration::from_secs(60),work) => result? }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sealed_higher_segment_redirects_without_a_local_root_record() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.protection.segment_archive_bytes = 1.try_into()?;
    let (peers, site) = separate_archives(&net, &MemoryLookup::new()).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let fetcher = &peers[0].service;
    fetcher.raise_segment_count(&site, 2).await?;
    let source = segment_key(&site, 1);
    let target = segment_key(&site, 3);
    let work = async {
        for p in [1, 3] {
            let capture = delivery::prepare_capture(&stores[0], &address(&site, p), 1);
            assert_eq!(
                fetcher.deliver_capture(&capture).await?,
                (peers[3].id(), 2, 1)
            );
        }
        stores[3].with_store(|s| s.seal_site(&source))?;
        peers[3].service.archive_sealed(Some(&source));
        while stores[3].with_store(|s| s.compacted_count(&source))? != 4 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(fetcher.delivery_count(&site).await?, 2);
        let capture = delivery::prepare_capture(&stores[0], &address(&site, 3), 2);
        let ranks = fetcher.keep.archivers(&target);
        assert_eq!(fetcher.deliver_capture(&capture).await?, (ranks[0], 4, 1));
        assert_eq!(fetcher.delivery_count(&site).await?, 4);
        assert!(stores[3].with_store(|s| correct(s, &source, 1, 4, 1)));
        for id in ranks {
            while !stores[rank(&peers, id)].with_store(|s| correct(s, &target, 3, 4, 2)) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        Ok(())
    };
    let run = futures::future::join_all(peers.iter().map(|p| p.service.run()));
    tokio::select! { _ = run => unreachable!(), result = timeout(Duration::from_secs(40),work) => result? }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dispatcher_accepts_a_saved_receipt_when_a_split_advances_before_validation() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let peers = with_archives(&net, &MemoryLookup::new(), 6).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let keep = &peers[0].service.keep;
    let site = (0..)
        .map(|i| format!("race{i}.test"))
        .find(|site| {
            let p1 = keep.archivers(&segment_key(site, 1));
            let p3 = keep.archivers(&segment_key(site, 3));
            p1.iter().any(|id| !p3.contains(id))
                && peers
                    .iter()
                    .any(|p| !p1.contains(&p.id()) && !p3.contains(&p.id()))
        })
        .unwrap();
    let root_first = keep.archivers(&site)[0];
    let fetcher = &peers[rank(&peers, root_first)].service;
    let dispatcher = &peers[(rank(&peers, root_first) + 1) % peers.len()].service;
    fetcher.raise_segment_count(&site, 2).await?;
    let url = address(&site, 3);
    assert_eq!(segment_of_address(&url, 2), 1);
    assert_eq!(segment_of_address(&url, 4), 3);
    let segment_one = fetcher.keep.archivers(&segment_key(&site, 1));
    let segment_three = fetcher.keep.archivers(&segment_key(&site, 3));
    let saved_holder = segment_one
        .iter()
        .copied()
        .find(|id| !segment_three.contains(id))
        .unwrap();
    let non_holder = peers
        .iter()
        .map(Peer::id)
        .find(|id| !segment_one.contains(id) && !segment_three.contains(id))
        .unwrap();
    let work = async {
        let capture = delivery::prepare_capture(&stores[rank(&peers, root_first)], &url, 1);
        let (holder, saved_count, _) = fetcher.deliver_capture(&capture).await?;
        assert_eq!(saved_count, 2);
        assert!(segment_one.contains(&holder));
        fetcher.raise_segment_count(&site, 4).await?;
        assert_eq!(dispatcher.delivery_count(&site).await?, 4);
        assert!(
            dispatcher
                .confirms_capture(&site, &url, saved_holder, saved_count)
                .await?
        );
        assert!(
            !dispatcher
                .confirms_capture(&site, &url, saved_holder, 4)
                .await?
        );
        assert!(
            !dispatcher
                .confirms_capture(&site, &url, saved_holder, 8)
                .await?
        );
        assert!(
            !dispatcher
                .confirms_capture(&site, &url, saved_holder, 3)
                .await?
        );
        assert!(
            !dispatcher
                .confirms_capture(&site, &url, non_holder, saved_count)
                .await?
        );
        Ok(())
    };
    let run = futures::future::join_all(peers.iter().map(|p| p.service.run()));
    tokio::select! { _ = run => unreachable!(), result = timeout(Duration::from_secs(40), work) => result? }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn progress_and_empty_segment_reject_out_of_range_and_invalid_segments() -> Result<()> {
    let net = Network::new(None).unwrap();
    let peers = network(&net, &MemoryLookup::new()).await?;
    let _stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    peers[0].service.raise_segment_count(SITE, 2).await?;
    let crawl = owc_store::SavedCrawl {
        name: "bounds".into(),
        pattern: format!("https://{SITE}/*"),
        from: format!("https://{SITE}/"),
        limit: 10,
        began: 0,
    };
    let holder_100 = peers[0].service.keep.archivers(&segment_key(SITE, 100))[0];
    let peer_100 = &peers[rank(&peers, holder_100)].service;
    assert!(peer_100.progress(crawl, None, 100, 1024).await.is_err());
    for bad in [
        segment_key(SITE, 100),
        format!("{SITE}/0"),
        format!("{SITE}/abc"),
    ] {
        assert!(matches!(
            peer_100.empty_segment(&bad).await,
            crate::replication::Reply::Refused
        ));
    }
    let holder_1 = peers[0].service.keep.archivers(&segment_key(SITE, 1))[0];
    let peer_1 = &peers[rank(&peers, holder_1)].service;
    assert!(matches!(
        peer_1.empty_segment(&segment_key(SITE, 1)).await,
        crate::replication::Reply::Missing
    ));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_split_crawl_keeps_every_copy_and_falls_back_per_segment() -> Result<()> {
    live_split_crawl(4).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_split_crawl_on_one_peer_keeps_the_site_readable() -> Result<()> {
    live_split_crawl(1).await
}

async fn live_split_crawl(segments: u32) -> Result<()> {
    use super::sealed::distributed::{collect, start};
    use owc_control::QueryStatus;
    use owc_query::Value;

    let site = "status.test";
    let server = crate::test_server::TestServer::start().await;
    let url = |i| server.url(&format!("{site}/redirect/chain/{i}"));
    let first = (4..)
        .find(|&i| {
            (i - 3..=i)
                .map(|j| segment_of_address(url(j).as_str(), 4))
                .collect::<BTreeSet<_>>()
                .len()
                == 4
        })
        .unwrap();
    let mut net = Network::new(None).unwrap();
    net.protection.segment_archive_bytes = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let peers = if segments == 1 {
        let peer = Peer::new(&net, &lookup).await;
        peer.service.keep.refresh(offers(&[peer.id()]));
        vec![peer]
    } else {
        network(&net, &lookup).await?
    };
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let _builders = builders(&peers, &stores);
    for peer in &peers {
        assert!(
            peer.service
                .capacity
                .set(Capacity::controlled(8000, 4 << 30))
                .is_ok()
        );
        peer.service
            .enable_crawling(Arc::new(server.fetcher()), Default::default());
    }
    let keep = &peers[0].service.keep;
    let roots = keep.archivers(site);
    let root = rank(&peers, roots[0]);
    let reader = &peers[root];
    let service = &reader.service;
    let work = async {
        let request = owc_crawl::CrawlRequest {
            pattern: owc_crawl::Pattern::parse(&server.pattern("status.test/redirect/chain/*"))?,
            from: Some(url(first)),
            limit: 4,
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        assert_eq!(service.register(&request, tx).await?.captured, 4);
        let key = loop {
            if let owc_crawl::Update::Saved { name, .. } = rx.try_recv()? {
                break name;
            }
        };
        assert_eq!(server.log().await.len(), 4);
        assert_eq!(service.segment_count(site).await?, 1);
        let original = stores[root].with_store(|s| {
            s.seal_site(site)?;
            s.records(&Segment::from_key(site))
        })?;
        assert_eq!(original.len(), 4);
        assert_eq!(
            original
                .iter()
                .map(|r| r.record.url.clone())
                .collect::<BTreeSet<_>>(),
            (first - 3..=first).map(|i| url(i).to_string()).collect()
        );
        if segments == 1 {
            service.split_segment(site).await?;
        } else {
            service.archive_sealed(Some(site));
        }
        for p in 0..segments {
            let key = segment_key(site, p);
            let expected = original
                .iter()
                .filter(|row| segment_of_address(&row.record.url, segments) == p)
                .map(|row| row.capture_id)
                .collect::<BTreeSet<_>>();
            let indexes = keep.indexers(&key);
            for id in keep.archivers(&key).iter().chain(&indexes) {
                let i = rank(&peers, *id);
                let store = &stores[i];
                while !store.with_store(|s| {
                    correct(s, &key, p, segments, expected.len())
                        && (!indexes.contains(id)
                            || owc_store::snapshot_segment(
                                peers[i].dir.path(),
                                Segment::from_key(&key),
                            )
                            .is_ok_and(|(view, _)| view.ready == expected.len() as u64))
                }) {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                let rows = store.with_store(|s| s.records(&Segment::from_key(&key)))?;
                assert_eq!(
                    rows.iter().map(|r| r.capture_id).collect::<BTreeSet<_>>(),
                    expected
                );
            }
        }
        for id in roots {
            assert_eq!(
                peers[rank(&peers, id)]
                    .service
                    .receive_segments(id, site, crate::replication::segments::Action::Read)
                    .await?
                    .count,
                segments
            );
        }
        let status = service.crawl_status(&key).await?;
        assert!(!status.partial, "{}", status.text);
        assert_eq!((status.captures, status.ready_captures), (4, 4));
        if segments == 4 {
            assert!(status.text.contains("4 segments"), "{}", status.text);
        }
        for peer in &peers {
            let report = peer.doctor().await?;
            assert!(report.problems.is_empty(), "{:?}", report.problems);
        }
        let wide = "SELECT site, count(*), count(DISTINCT capture_id) FROM captures GROUP BY site";
        assert_eq!(
            collect(start(reader, wide).await?).await?.0,
            [vec![
                Value::Text(site.into()),
                Value::Integer(4),
                Value::Integer(4)
            ]]
        );
        let sql = "SELECT count(*), count(DISTINCT capture_id), count(DISTINCT url) FROM captures WHERE site = 'status.test'";
        let key = segment_key(site, segments - 1);
        let indexes = keep.indexers(&key);
        for (i, id) in indexes.iter().take(2).enumerate() {
            if i == 1 {
                peers[rank(&peers, indexes[0])].router.shutdown().await?;
            }
            let run = start(reader, sql).await?;
            let QueryStatus::Holders {
                holders, missing, ..
            } = &run.status
            else {
                panic!()
            };
            assert!(missing.is_empty());
            assert_eq!(holders[&key], id.to_string());
            assert_eq!(collect(run).await?.0, [vec![Value::Integer(4); 3]]);
        }
        Ok(())
    };
    let run = futures::future::join_all(peers.iter().map(|p| p.service.run()));
    tokio::select! { _ = run => unreachable!(), result = timeout(Duration::from_secs(90), work) => result? }
}

#[tokio::test]
async fn a_displaced_archiver_can_fill_a_missing_segment_after_a_split() -> Result<()> {
    displaced_archiver(false).await
}

#[tokio::test]
async fn a_displaced_archiver_fills_partial_segments_without_losing_local_captures() -> Result<()> {
    displaced_archiver(true).await
}

async fn displaced_archiver(partial: bool) -> Result<()> {
    let net = Network::new(None).unwrap();
    let peers = network(&net, &MemoryLookup::new()).await?;
    let [a, b, c, d, e, ..] = peers.as_slice() else {
        unreachable!()
    };
    let source = a.attach()?;
    let copies = [b.attach()?, c.attach()?, d.attach()?];
    for peer in [a, e] {
        peer.service.keep.refresh(offers(&[a.id(), e.id()]));
    }
    a.service.raise_segment_count(SITE, 2).await?;
    let url = address(SITE, 0);
    let common = delivery::prepare_capture(&source, &url, 1);
    let missing = delivery::prepare_capture(&source, &url, 2);
    source.with_store(|s| s.archive_group(&[common.clone(), missing.clone()]))?;
    let mut expected = Vec::new();
    for store in &copies {
        let mut ids = BTreeSet::from([common.id(), missing.id()]);
        if partial {
            let local = delivery::prepare_capture(store, &url, 3);
            ids.insert(local.id());
            store.with_store(|s| s.archive_group(&[common.clone(), local]))?;
        }
        expected.push(ids);
    }
    let scratch = tempfile::tempdir()?;
    source.with_store(|s| {
        let split = s.prepare_split(SITE, 2, scratch.path())?;
        s.compact_split(&split)
    })?;
    for peer in [b, c, d, a] {
        peer.service.keep.refresh(offers(&[b.id(), c.id(), d.id()]));
    }
    let transferred = async {
        while source.with_store(|s| s.has_site(SITE)) {
            tokio::task::yield_now().await;
        }
        for (store, ids) in copies.iter().zip(expected) {
            let rows = store.with_store(|s| s.captures(&Segment::from_key(SITE)))?;
            assert_eq!(rows.len(), ids.len());
            assert_eq!(
                rows.iter().map(|r| r.capture_id).collect::<BTreeSet<_>>(),
                ids
            );
            assert_eq!(store.with_store(|s| s.compacted_count(SITE))?, 2);
            assert_eq!(store.with_store(|s| s.verify())?, rows.len() as u64);
        }
        Ok(())
    };
    tokio::select! {
        _ = a.service.run() => unreachable!(),
        result = timeout(protocol::HANDSHAKE * 2, transferred) => result?,
    }
}

#[tokio::test]
async fn a_promoted_indexer_can_complete_a_partial_archive_from_a_displaced_archiver() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let peers = network(&net, &MemoryLookup::new()).await?;
    let [a, b, c, i, ..] = peers.as_slice() else {
        unreachable!()
    };
    let source = a.attach()?;
    let store = i.attach()?;
    let url = address(SITE, 0);
    for at in [1, 2] {
        let page = delivery::prepare_capture(&source, &url, at);
        source.with_store(|s| s.archive_group(&[page]))?;
        source.with_store(|s| s.seal_site(SITE))?;
    }
    i.service.follow(SITE, a.id(), false).await?;
    rebuild(i)?;
    let first = store.with_store(|s| s.sealed_chunks(SITE))?[0];
    assert!(store.with_store(|s| s.drop_inputs(SITE, |file| *file == first))? > 0);
    assert_eq!(store.with_store(|s| s.sealed_chunks(SITE))?.len(), 1);
    assert!(store.with_store(|s| correct(s, SITE, 0, 1, 2)));

    a.service.raise_segment_count(SITE, 2).await?;
    let scratch = tempfile::tempdir()?;
    source.with_store(|s| {
        let split = s.prepare_split(SITE, 2, scratch.path())?;
        s.compact_split(&split)
    })?;
    for peer in [a, b, c, i] {
        peer.service.keep.refresh(offers(&[b.id(), c.id(), i.id()]));
    }
    a.service.reconcile_segments(None).await;
    store.with_store(|s| s.select_storage(SITE, true))?;
    i.service.follow(SITE, a.id(), false).await?;
    assert_eq!(store.with_store(|s| s.compacted_count(SITE))?, 2);
    assert!(store.with_store(|s| correct(s, SITE, 0, 2, 2)));
    assert_eq!(store.with_store(|s| s.verify())?, 2);
    Ok(())
}
