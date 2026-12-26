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
    net.test_settings.segment_archive_bytes = 16384.try_into()?;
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
    net.test_settings.segment_archive_bytes = 1.try_into()?;
    let peers = network(&net, &MemoryLookup::new()).await?;
    let first = &peers[0];
    let store = first.attach()?;
    add(&store, 1, 2)?;
    first.service.split_segment(SITE).await?;
    assert_eq!(first.service.segment_count(SITE).await?, 1);
    Ok(())
}

#[tokio::test]
async fn split_takeover_requires_a_second_save_and_rejects_a_sender_without_segments_for_others()
-> Result<()> {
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
    let receiver = &peers[rank(&peers, target)].service.keep;
    let whole = receiver.board().board.to_vec();
    let mut without = whole.clone();
    let sender = peers[3].id().to_string();
    let offer = without.iter_mut().find(|p| p.id == sender).unwrap();
    (offer.cpu_millicores, offer.storage) = (0, 1);
    receiver.refresh(without);
    assert!(!receiver.indexers(SITE).contains(&peers[3].id()));
    assert!(receiver.archivers(&key).contains(&target));
    assert!(
        peers[3]
            .service
            .send_split(target, &delivery, &fs::read(path)?)
            .await
            .is_err()
    );
    receiver.refresh(whole);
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
        peer.service.enable_crawling(Arc::new(server.fetcher()));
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
    net.test_settings.segment_archive_bytes = 1.try_into()?;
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
async fn progress_and_empty_segment_reject_out_of_range_and_invalid_segments() -> Result<()> {
    let net = Network::new(None).unwrap();
    let peers = network(&net, &MemoryLookup::new()).await?;
    let _stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    peers[0].service.raise_segment_count(SITE, 2).await?;
    let holder_100 = peers[0].service.keep.archivers(&segment_key(SITE, 100))[0];
    let peer_100 = &peers[rank(&peers, holder_100)].service;
    assert!(
        peer_100
            .index_progress(holder_100, &segment_key(SITE, 100), &[[1; 32]])
            .await
            .is_err()
    );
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
    let chain = |n| (0..4).map(move |i| format!("{site}/redirect/chain/{i}?n={n}"));
    let urls: Vec<_> = (0..)
        .map(|n| chain(n).map(|url| server.url(&url)).collect::<Vec<_>>())
        .find(|urls| {
            urls.iter()
                .map(|url| segment_of_address(url.as_str(), 4))
                .collect::<BTreeSet<_>>()
                .len()
                == 4
        })
        .unwrap();
    let mut net = Network::new(None).unwrap();
    net.test_settings.segment_archive_bytes = 1.try_into()?;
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
        peer.service.enable_crawling(Arc::new(server.fetcher()));
    }
    let keep = &peers[0].service.keep;
    let roots = keep.archivers(site);
    let root = rank(&peers, roots[0]);
    let reader = &peers[root];
    let service = &reader.service;
    let work = async {
        let request = owc_crawl::CrawlRequest {
            pattern: owc_crawl::Pattern::parse(&server.pattern("status.test/redirect/chain/*"))?,
            from: Some(urls[3].clone()),
            limit: 1,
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
            urls.iter().map(ToString::to_string).collect()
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
        while service.crawl_status(&key).await?.ready_captures != 4 {
            tokio::task::yield_now().await;
        }
        let status = service.crawl_status(&key).await?;
        assert!(!status.ready_last_known);
        assert_eq!(status.captures, 4);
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

#[tokio::test]
async fn a_split_requires_a_receipt_from_a_recorded_holder() -> Result<()> {
    let net = Network::new(None).unwrap();
    let peers = network(&net, &MemoryLookup::new()).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    add(&stores[0], 2, 1)?;
    let first = &peers[0].service;
    first.raise_segment_count(SITE, 2).await?;
    let dir = tempfile::tempdir()?;
    let split = stores[0].with_store(|s| s.prepare_split(SITE, 2, dir.path()))?;
    let mut current = offers(&first.keep.archivers(SITE));
    for holder in &mut current {
        holder.cpu_millicores = 0;
        holder.storage = 1 << 50;
    }
    first.keep.refresh(offers(&[peers[3].id()]));
    let mut moving = std::pin::pin!(first.deliver_moving(SITE, 2, &split));
    assert!(futures::poll!(&mut moving).is_pending());
    first.keep.refresh(current);
    let result = moving.await;
    first.keep.refresh(offers(&[peers[3].id()]));
    assert!(result.is_err(), "{result:?}");
    assert!(stores[0].with_store(|s| correct(s, SITE, 0, 1, 2)));
    Ok(())
}

fn holding(stores: &[Arc<CrawlStore>], id: [u8; 32]) -> Vec<usize> {
    let holds = |s: &mut Store| {
        let keys = [SITE.to_owned(), segment_key(SITE, 1)];
        let files = keys.iter().flat_map(|key| s.sealed_files(key).unwrap());
        files.into_iter().any(|path| {
            let mut found = false;
            owc_store::read_warc(&path, |row, _| {
                found |= row.capture_id == id;
                Ok(())
            })
            .unwrap();
            found
        })
    };
    let all = 0..stores.len();
    all.filter(|&n| stores[n].with_store(holds)).collect()
}

fn keep_page(store: &CrawlStore, p: u32, at: i64) -> Result<[u8; 32]> {
    let page = delivery::prepare_capture(store, &address(SITE, p), at);
    store.with_store(|s| s.archive(&Segment::from_key(SITE), &page))?;
    store.with_store(|s| s.seal_site(SITE))?;
    Ok(page.id())
}

fn receive_input(from: &CrawlStore, to: &CrawlStore) -> Result<()> {
    let files = from.with_store(|s| s.sealed_chunks(SITE))?;
    to.with_store(|s| s.select_storage(SITE, false))?;
    for path in from.with_store(|s| s.sealed_files(SITE))? {
        let bytes = fs::read(path)?;
        let hash = *blake3::hash(&bytes).as_bytes();
        let file = files.iter().find(|file| file.hash == hash).unwrap();
        to.with_store(|s| s.receive_sealed(SITE, *file, &bytes))?;
    }
    Ok(())
}

async fn split_now(peer: &Peer, store: &CrawlStore) -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let split = store.with_store(|s| s.prepare_split(SITE, 2, scratch.path()))?;
    peer.service.deliver_moving(SITE, 2, &split).await?;
    store.with_store(|s| s.compact_split(&split))?;
    Ok(())
}

async fn all_archivers_get(
    peers: &[Peer],
    stores: &[Arc<CrawlStore>],
    archivers: &[usize],
    pages: &[[u8; 32]],
    waits_for: Option<usize>,
) -> Result<()> {
    let let_go = |n: usize| stores[n].with_store(|s| !s.has_site(SITE) || s.transient(SITE));
    let settled = |archivers: &[usize]| {
        pages.iter().all(|&id| {
            let holders = holding(stores, id);
            assert!(!holders.is_empty(), "the last copy is gone");
            archivers.iter().all(|n| holders.contains(n))
        })
    };
    let finish = async {
        if let Some(full) = waits_for {
            let others: Vec<_> = (0..3).filter(|&n| n != full).collect();
            while !settled(&others) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            assert!(!let_go(6), "let go before every archiver had the pages");
            fs::remove_file(peers[full].dir.path().join("contribution.json"))?;
        }
        while !settled(archivers) || !(archivers.len()..peers.len()).all(let_go) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    };
    let run = futures::future::join_all(peers.iter().map(|p| p.service.run()));
    tokio::select! {
        _ = run => unreachable!(),
        result = timeout(Duration::from_secs(60), finish) => result?,
    }
}

async fn returning_after_a_split(full: Option<usize>) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let mut peers = network(&net, &lookup).await?;
    for n in 7..=8 {
        let key = SecretKey::from_bytes(&[n; 32]);
        peers.push(Peer::open(&net, &lookup, tempfile::tempdir()?, key).await);
    }
    let mut board = offers(&peers.iter().map(Peer::id).collect::<Vec<_>>());
    for (n, offer) in board.iter_mut().enumerate() {
        offer.storage = [1 << 50, 1 << 20, 1 << 10][n / 3];
        offer.cpu_millicores = [0, 1000, 0][n / 3];
        offer.displaced = n >= 6;
    }
    for peer in &peers {
        for other in &peers {
            let fleets = &peer.service.fleets;
            fleets.admit(other.id(), other.service.fleets.own)?;
        }
        peer.service.keep.refresh(board.clone());
    }
    let keep = &peers[0].service.keep;
    for key in [SITE, &segment_key(SITE, 1)] {
        assert!(keep.archivers(key).iter().all(|&id| rank(&peers, id) < 3));
        assert!(
            keep.indexers(key)
                .iter()
                .all(|&id| (3..6).contains(&rank(&peers, id)))
        );
    }
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let mut pages = vec![keep_page(&stores[0], 1, 1)?];
    receive_input(&stores[0], &stores[7])?;
    let dropped = stores[7].with_store(|s| s.sealed_chunks(SITE))?;
    for (at, n) in [(2, 0), (3, 3), (4, 6)] {
        for p in 0..2 {
            pages.push(keep_page(&stores[n], p, at)?);
        }
    }
    for (at, n) in [(5, 4), (6, 7)] {
        let author = Peer::new(&net, &MemoryLookup::new()).await;
        let store = author.attach()?;
        for p in 0..2 {
            pages.push(keep_page(&store, p, at)?);
        }
        receive_input(&store, &stores[n])?;
    }
    rebuild(&peers[7])?;
    assert!(stores[7].with_store(|s| s.drop_inputs(SITE, |file| dropped.contains(file)))? > 0);
    for n in 1..3 {
        let service = &peers[n].service;
        service.follow(SITE, peers[n - 1].id(), false).await?;
    }
    peers[0].service.raise_segment_count(SITE, 2).await?;
    split_now(&peers[0], &stores[0]).await?;
    if let Some(n) = full {
        Limits {
            disk_bytes: Some(1),
            ..Default::default()
        }
        .save(peers[n].dir.path())?;
    }
    let _builders = builders(&peers[3..6], &stores[3..6]);
    all_archivers_get(&peers, &stores, &[0, 1, 2], &pages, full).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peers_back_after_a_split_deliver_what_only_they_have_before_letting_go() -> Result<()> {
    returning_after_a_split(None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_archiver_delays_letting_go_after_a_split_but_not_the_other_copies() -> Result<()> {
    returning_after_a_split(Some(1)).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_split_during_a_fall_from_six_copies_to_three_loses_no_page() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let mut peers = Vec::new();
    for n in 1..=7 {
        let key = SecretKey::from_bytes(&[n; 32]);
        peers.push(Peer::open(&net, &lookup, tempfile::tempdir()?, key).await);
    }
    let ids: Vec<_> = peers.iter().map(Peer::id).collect();
    let board = |step: u8| {
        let mut board = offers(&ids);
        for (n, offer) in board.iter_mut().enumerate() {
            let archive = n < 3;
            offer.storage = if n == 6 { 1 << 10 } else { 1 << 40 };
            offer.reliability_step = Some(if archive { step } else { 1 });
            offer.total_step = Some(200);
            offer.displaced = !archive && step == 3;
        }
        board
    };
    let refresh = |step| {
        for peer in &peers {
            peer.service.keep.refresh(board(step));
        }
        peers[0].service.keep.archivers(SITE)
    };
    for peer in &peers {
        for other in &peers {
            let fleets = &peer.service.fleets;
            fleets.admit(other.id(), other.service.fleets.own)?;
        }
    }
    assert_eq!(refresh(1).len(), 6);
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let mut pages = Vec::new();
    for store in &stores {
        for p in 0..2 {
            pages.push(keep_page(store, p, 1)?);
        }
    }
    let current = refresh(3);
    assert_eq!(current.len(), 3);
    assert!(current.iter().all(|id| ids[..3].contains(id)));
    let first = rank(&peers, current[0]);
    peers[first].service.raise_segment_count(SITE, 2).await?;
    split_now(&peers[first], &stores[first]).await?;
    let _builders = builders(&peers, &stores);
    all_archivers_get(&peers, &stores, &[0, 1, 2], &pages, None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leaving_peer_hands_an_older_copy_of_a_split_site_to_the_only_archiver_left() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let mut peers = network(&net, &MemoryLookup::new()).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    add(&stores[0], 2, 1)?;
    peers[0].service.raise_segment_count(SITE, 2).await?;
    split_now(&peers[0], &stores[0]).await?;
    let pages = [keep_page(&stores[3], 0, 5)?, keep_page(&stores[3], 1, 5)?];
    let mut board = offers(&[peers[0].id(), peers[3].id()]);
    board[1].storage = 0;
    peers.swap(1, 3);
    peers.truncate(2);
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
    }
    let stores = [stores[0].clone(), stores[3].clone()];
    all_archivers_get(&peers, &stores, &[0], &pages, None).await
}

async fn with_a_displaced_peer(
    net: &Network,
    lookup: &MemoryLookup,
) -> Result<(Vec<Peer>, Vec<Arc<CrawlStore>>, String, SignedCapture)> {
    let (mut peers, site) = separate_archives(net, lookup).await?;
    let key = SecretKey::from_bytes(&[9; 32]);
    peers.push(Peer::open(net, lookup, tempfile::tempdir()?, key).await);
    let mut board = offers(&peers.iter().map(Peer::id).collect::<Vec<_>>());
    for (n, offer) in board.iter_mut().enumerate() {
        offer.storage = if n == 6 { 1 } else { 1 << 40 };
        offer.displaced = n == 6;
    }
    for peer in &peers {
        for other in &peers {
            let fleets = &peer.service.fleets;
            fleets.admit(other.id(), other.service.fleets.own)?;
        }
        peer.service.keep.refresh(board.clone());
    }
    let archivers = |key: &str| {
        let ids = peers[6].service.keep.archivers(key);
        let mut at: Vec<_> = ids.iter().map(|&id| rank(&peers, id)).collect();
        at.sort_unstable();
        at
    };
    assert_eq!(archivers(&site), [0, 1, 2]);
    assert_eq!(archivers(&segment_key(&site, 1)), [3, 4, 5]);
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    peers[0].service.raise_segment_count(&site, 2).await?;
    let page = capture(&stores[6], &site, 1)?;
    Ok((peers, stores, site, page))
}

#[tokio::test]
async fn a_displaced_peer_rewrites_its_files_only_when_two_archivers_have_the_part() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (peers, stores, site, _) = with_a_displaced_peer(&net, &lookup).await?;
    let first = rank(
        &peers,
        peers[6].service.keep.archivers(&segment_key(&site, 1))[0],
    );
    let off: Vec<_> = (3..6).filter(|&n| n != first).collect();
    for &n in &off {
        peers[n].router.shutdown().await?;
        lookup.remove_endpoint_info(peers[n].id());
    }
    let key = segment_key(&site, 1);
    for _ in 0..2 {
        assert!(peers[6].service.split_segment(&site).await.is_err());
        assert!(stores[first].with_store(|s| correct(s, &key, 1, 2, 1)));
        assert_eq!(stores[6].with_store(|s| s.compacted_count(&site))?, 1);
    }
    let scratch = peers[6].dir.path().join("split-inputs.tmp");
    fs::remove_dir_all(&scratch)?;
    let mut board = peers[6].service.keep.board().board.to_vec();
    for offer in &mut board {
        offer.no_answer = off.contains(&rank(&peers, offer.id.parse()?));
    }
    peers[6].service.keep.refresh(board);
    let error = peers[6].service.split_segment(&site).await.unwrap_err();
    assert!(error.to_string().contains("too few archivers"), "{error}");
    assert!(
        !scratch.exists(),
        "split the files although too few can take them"
    );
    Ok(())
}

#[tokio::test]
async fn a_displaced_peer_over_its_storage_limit_still_hands_over_after_a_split() -> Result<()> {
    let net = Network::new(None).unwrap();
    let (peers, stores, site, _) = with_a_displaced_peer(&net, &MemoryLookup::new()).await?;
    Limits {
        disk_bytes: Some(1),
        ..Default::default()
    }
    .save(peers[6].dir.path())?;
    peers[6].service.split_segment(&site).await?;
    let key = segment_key(&site, 1);
    let kept = |store: &Arc<CrawlStore>| store.with_store(|s| correct(s, &key, 1, 2, 1));
    assert!(stores[3..6].iter().filter(|store| kept(store)).count() >= 2);
    Ok(())
}

#[tokio::test]
async fn a_peer_with_segments_for_others_delivers_any_part_that_is_intact() -> Result<()> {
    let net = Network::new(None).unwrap();
    let (peers, stores, site, page) = with_a_displaced_peer(&net, &MemoryLookup::new()).await?;
    let scratch = tempfile::tempdir()?;
    let split = stores[6].with_store(|s| s.prepare_split(&site, 2, scratch.path()))?;
    let key = segment_key(&site, 1);
    let first = peers[6].service.keep.archivers(&key)[0];
    let store = &stores[rank(&peers, first)];
    let (file, path) = &split.moving[&key][0];
    let good = fs::read(path)?;
    let mut altered = good.clone();
    let middle = altered.len() / 2;
    altered[middle] ^= 1;
    let send = async |bytes: &[u8]| {
        let delivery = keep::Delivery {
            source: site.clone(),
            target: key.clone(),
            count: 2,
            file: owc_store::ArchiveChunk {
                hash: *blake3::hash(bytes).as_bytes(),
                ..*file
            },
        };
        peers[6].service.send_split(first, &delivery, bytes).await
    };
    assert!(send(&altered).await.is_err());
    assert!(!store.with_store(|s| s.has_site(&key)));
    send(&good).await?;
    let kept = store.with_store(|s| s.records(&Segment::from_key(&key)))?;
    assert_eq!(kept[0].capture_id, page.id());
    Ok(())
}
