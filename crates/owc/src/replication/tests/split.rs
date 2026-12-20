use super::*;
use owc_ranking::{piece_key, piece_of_address};
use owc_store::{Part, RowsBuilder, Store};

const SITE: &str = "example.com";

async fn network(net: &Network, lookup: &MemoryLookup) -> Result<Vec<Peer>> {
    let mut peers = Vec::new();
    for i in 1..=6 {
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
        if i < 3 {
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
    let ranks = peers[0].service.keep.archive_holders(SITE);
    let indexes = peers[0].service.keep.index_holders(SITE);
    peers.sort_by_key(|p| ranks.iter().chain(&indexes).position(|id| *id == p.id()));
    Ok(peers)
}

fn add(store: &CrawlStore, pieces: u32, versions: i64) -> Result<()> {
    for p in 0..pieces {
        let url = (0..)
            .map(|i| format!("https://example.com/{i}"))
            .find(|url| piece_of_address(url, 4) == p)
            .unwrap();
        for version in 0..versions {
            let signed = delivery::prepare_capture(store, &url, version);
            store.with_store(|s| s.archive(&Part::whole_site(SITE), &signed))?;
        }
    }
    store.with_store(|s| s.seal_site(SITE))?;
    Ok(())
}

fn correct(store: &mut Store, key: &str, p: u32, count: u32, n: usize) -> bool {
    store.has_site(key)
        && store.records(&Part::whole_site(key)).is_ok_and(|rows| {
            rows.len() == n
                && rows
                    .iter()
                    .all(|row| piece_of_address(&row.record.url, count) == p)
                && rows
                    .iter()
                    .map(|row| row.capture_id)
                    .collect::<BTreeSet<_>>()
                    .len()
                    == n
        })
}

fn rebuild(peer: &Peer) -> Result<()> {
    owc_store::build_missing_rows(
        peer.dir.path(),
        &crate::parse_program::parse_program(Default::default()),
        &AtomicBool::new(false),
    )?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sealed_bytes_split_both_chains_even_after_indexes_retire_the_input() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.protection.piece_archive_bytes = 16384.try_into()?;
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
    let _builders: Vec<_> = peers[3..]
        .iter()
        .zip(&stores[3..])
        .map(|(peer, store)| {
            let builder = RowsBuilder::start_with(
                peer.dir.path().into(),
                crate::parse_program::parse_program(Default::default()),
                store.readers().clone(),
                peer.service.rows_policy(),
                |e| panic!("{e}"),
            );
            store.with_store(|s| s.tell_when_changed(builder.waker()));
            builder
        })
        .collect();
    let wait = async {
        loop {
            if (0..4).all(|p| {
                let key = piece_key(SITE, p);
                stores.iter().enumerate().all(|(i, store)| {
                    store.with_store(|s| {
                        correct(s, &key, p, 4, 10)
                            && if i < 3 {
                                s.sealed_archive_bytes(&key).unwrap() > 0
                            } else {
                                s.transient(&key)
                                    && s.indexed(&key)
                                    && s.sealed_archives(&key).unwrap().is_empty()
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
                .receive_pieces(peer.id(), SITE, crate::replication::pieces::Action::Read)
                .await?
                .count,
            4
        );
    }
    for peer in &peers[3..] {
        for p in 0..4 {
            let (view, _) =
                owc_store::snapshot_part(peer.dir.path(), Part::whole_site(&piece_key(SITE, p)))?;
            assert_eq!(view.ready, 10);
        }
    }
    Ok(())
}

#[tokio::test]
async fn one_oversized_address_does_not_double() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.protection.piece_archive_bytes = 1.try_into()?;
    let peers = network(&net, &MemoryLookup::new()).await?;
    let first = &peers[0];
    let store = first.attach()?;
    add(&store, 1, 2)?;
    first.service.split_piece(SITE).await?;
    assert_eq!(first.service.piece_count(SITE).await?, 1);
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
    first.service.raise_piece_count(SITE, 2).await?;
    let key = piece_key(SITE, 1);
    let dir = tempfile::tempdir()?;
    let split = stores[0].with_store(|s| s.prepare_split(SITE, 2, dir.path()))?;
    let (file, path) = &split.moving[&key][0];
    let delivery = keep::Delivery {
        source: SITE.into(),
        target: key.clone(),
        count: 2,
        file: *file,
    };
    let target = first.service.keep.archive_holders(&key)[0];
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
    assert!(second.service.split_piece(SITE).await.is_err());
    assert!(stores[1].with_store(|s| correct(s, SITE, 0, 1, 2)));
    assert!(stores[1].with_store(|s| correct(s, &key, 1, 2, 1)));
    fs::remove_file(third.dir.path().join("contribution.json"))?;
    second.service.split_piece(SITE).await?;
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
