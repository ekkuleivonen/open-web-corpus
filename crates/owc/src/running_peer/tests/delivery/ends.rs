use super::*;
use std::io::Read;

const SITE: &str = "example.com";

fn append(store: &CrawlStore, n: i64) -> Result<owc_store::ArchiveChunk> {
    let page = prepare_capture(store, &format!("https://example.com/{n}"), n);
    store.with_store(|s| s.archive_group(&[page]))?;
    Ok(store.with_store(|s| s.open_chunk(SITE)).unwrap())
}

async fn confirm(from: &Peer, to: &Peer, file: owc_store::ArchiveChunk) -> Result<()> {
    let board = offers(&[from.id(), to.id()]);
    from.service.keep.refresh(board.clone());
    to.service.keep.refresh(board);
    let mut receipts = from.service.keep.receipts(SITE);
    offer_open(from, to).await?;
    tokio::select! {
        _=from.service.keep.dial_feeds(&from.service)=>unreachable!(),
        receipt=timeout(Duration::from_secs(10),receipts.wait_for(|r|r.get(&to.id())==Some(&file)))=>drop(receipt??),
    }
    Ok(())
}

fn copy_open(from: &CrawlStore, to: &CrawlStore) -> Result<()> {
    let (file, mut input) = from.with_store(|s| s.open_bytes(SITE))?.unwrap();
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes)?;
    to.with_store(|s| s.follow(SITE, file, 0, &bytes))?;
    Ok(())
}

async fn counted(peer: &Peer, store: &CrawlStore, n: u64) -> Result<()> {
    assert_eq!(store.with_store(|s| s.verify())?, n);
    ready(&peer.service, n).await?;
    assert_eq!(
        query(
            &peer.service,
            store,
            "SELECT count(*) FROM captures WHERE site='example.com'"
        )
        .await,
        [vec![Value::Integer(n as i64)]]
    );
    Ok(())
}

#[tokio::test]
async fn two_first_holders_keep_both_ends_and_count_each_capture_once() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let (first, _a) = writer(&a.service, None)?;
    let (second, _b) = writer(&b.service, None)?;
    let shared = prepare_capture(&first, TERMS, 1);
    for (store, n) in [(&first, 2), (&second, 3)] {
        store.with_store(|s| s.archive_group(std::slice::from_ref(&shared)))?;
        append(store, n)?;
        store.with_store(|s| s.seal())?;
    }
    for p in [&a, &b] {
        p.service.keep.refresh(offers(&[a.id(), b.id()]));
    }
    a.service.follow(SITE, b.id(), false).await?;
    b.service.follow(SITE, a.id(), false).await?;
    for (p, store) in [(&a, &first), (&b, &second)] {
        assert_eq!(store.with_store(|s| s.sealed_chunks(SITE))?.len(), 2);
        counted(p, store, 3).await?;
    }
    Ok(())
}

#[tokio::test]
async fn takeover_sets_aside_what_the_writer_sealed_on_restart() -> Result<()> {
    returning_writer(true).await
}

#[tokio::test]
async fn takeover_sets_aside_what_only_the_writer_saved() -> Result<()> {
    returning_writer(false).await
}

async fn returning_writer(recovered: bool) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let board = [a.id(), b.id()];
    let source = a.attach()?;
    let copy = b.attach()?;
    for n in 1..8 {
        append(&source, n)?;
    }
    let eight = append(&source, 8)?;
    confirm(&a, &b, eight).await?;
    let nine = append(&source, 9)?;
    drop(source);
    a.router.shutdown().await?;
    b.service.keep.refresh(offers(&[b.id()]));
    copy.with_store(|s| s.seal_site(SITE))?;
    let next = append(&copy, 11)?;
    assert_ne!(next.id, eight.id);
    copy.with_store(|s| s.seal())?;
    let a = with_board(a, &board, &net, &lookup).await?;
    b.service.keep.refresh(offers(&board));
    let (source, _builder) = writer_with_policy(
        &a.service,
        None,
        owc_store::ArchivePolicy {
            max_age: if recovered {
                Duration::ZERO
            } else {
                Duration::from_secs(900)
            },
            ..Default::default()
        },
    )?;
    if recovered {
        assert_eq!(source.with_store(|s| s.sealed_chunks(SITE))?, [nine]);
    } else {
        assert_eq!(append(&source, 10)?.id, eight.id);
    }
    counted(&a, &source, if recovered { 9 } else { 10 }).await?;
    if recovered {
        a.service.follow(SITE, b.id(), false).await?;
    } else {
        offer_open(&a, &b).await?;
        tokio::select! {
            _=a.service.keep.dial_feeds(&a.service)=>unreachable!(),
            result=wait_for(&source,|s|s.sealed_chunks(SITE).unwrap().contains(&next))=>result?,
        }
    }
    let files = source.with_store(|s| s.sealed_chunks(SITE))?;
    assert_eq!(files.len(), 3);
    assert!(files.contains(&eight) && files.contains(&next));
    let rows = source.with_store(|s| s.captures(&Segment::from_key(SITE)))?;
    let mut kept: Vec<_> = rows.iter().map(|row| row.record.observed_at).collect();
    kept.sort();
    let own = if recovered { 9..=9 } else { 9..=10 };
    assert_eq!(kept, (1..=8).chain(own).chain([11]).collect::<Vec<_>>());
    counted(&a, &source, kept.len() as u64).await?;
    b.service.follow(SITE, a.id(), false).await?;
    assert_eq!(copy.with_store(|s| s.verify())?, kept.len() as u64);
    Ok(())
}

#[tokio::test]
async fn takeover_keeps_the_confirmed_suffix_separately() -> Result<()> {
    ahead(8).await
}

#[tokio::test]
async fn takeover_by_an_empty_newcomer_sets_the_whole_file_aside() -> Result<()> {
    ahead(0).await
}

async fn ahead(n: i64) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let source = a.attach()?;
    let (short, _builder) = writer_with_policy(
        &b.service,
        None,
        owc_store::ArchivePolicy {
            max_age: Duration::from_secs(300),
            now: Box::new(|| std::time::SystemTime::now() + Duration::from_secs(600)),
            ..Default::default()
        },
    )?;
    let (long, _rows) = writer(&c.service, None)?;
    let mut prefix = None;
    for i in 1..=9 {
        let file = append(&source, i)?;
        if i == n {
            copy_open(&source, &short)?;
            prefix = Some(file);
        }
    }

    let (file, mut input) = source.with_store(|s| s.open_bytes(SITE))?.unwrap();
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes)?;
    confirm(&a, &c, file).await?;
    a.router.shutdown().await?;
    for p in [&b, &c] {
        p.service.keep.refresh(offers(&[b.id(), c.id()]));
    }
    counted(&c, &long, 9).await?;
    connect(&b.service, c.id());
    connect(&c.service, b.id());
    b.service.compare_board(c.id()).await?;
    b.service.seal_followed_due().await?;
    assert_eq!(
        short.with_store(|s| s.sealed_chunks(SITE))?,
        prefix.into_iter().collect::<Vec<_>>()
    );
    let page = prepare_capture(&short, TERMS, 10);
    let check = async {
        b.service.deliver_capture(&page).await?;
        wait_for(&long, |s| s.verify().unwrap() == 10).await?;
        let files = long.with_store(|s| s.sealed_chunks(SITE))?;
        assert_eq!(files.iter().find(|f| f.id == file.id).copied(), prefix);
        let extra = files.iter().find(|f| f.id != file.id).unwrap();
        let tail = &bytes[prefix.map_or(0, |f| f.end as usize)..];
        assert_eq!(extra.hash, *blake3::hash(tail).as_bytes());
        assert_eq!(extra.end, tail.len() as u64);
        counted(&c, &long, 10).await
    };
    tokio::select! {_=b.service.keep.run(&b.service)=>unreachable!(),result=check=>result}
}

async fn offer_open(from: &Peer, to: &Peer) -> Result<()> {
    from.service
        .keep
        .tell(&from.service, SITE, keep::Change::Live, Some(to.id()), None)
        .await;
    Ok(())
}

pub(super) async fn wait_for(store: &CrawlStore, test: impl Fn(&mut Store) -> bool) -> Result<()> {
    timeout(Duration::from_secs(5), async {
        while !store.with_store(&test) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_holder_returns_to_the_same_dispatcher_before_file_age() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let left = [a.id(), c.id()];
    let right = [b.id(), c.id()];
    let a = with_board(a, &left, &net, &lookup).await?;
    let b = with_board(b, &right, &net, &lookup).await?;
    let c = with_board(c, &left, &net, &lookup).await?;
    let first = a.attach()?;
    let second = b.attach()?;
    let copy = c.attach()?;
    let keep = &c.service.keep;
    let append = |store: &CrawlStore, n| {
        let page = prepare_capture(store, TERMS, n);
        store.with_store(|s| s.archive_group(&[page]))?;
        Ok::<_, std::io::Error>(store.with_store(|s| s.open_chunk(SITE)).unwrap())
    };
    let check = async {
        let x = append(&first, 1)?;
        offer_open(&a, &c).await?;
        wait_for(&copy, |s| s.open_chunk(SITE) == Some(x)).await?;
        keep.refresh(offers(&right));
        let y = append(&second, 2)?;
        offer_open(&b, &c).await?;
        wait_for(&copy, |s| s.open_chunk(SITE) == Some(y)).await?;
        let aside = copy.with_store(|s| s.sealed_chunks(SITE))?;
        assert_eq!(aside.len(), 1);
        assert_eq!(aside[0].hash, x.hash);
        assert_ne!(aside[0].id, x.id);
        let longer = append(&first, 3)?;
        keep.refresh(offers(&left));
        offer_open(&a, &c).await?;
        wait_for(&copy, |s| s.verify().unwrap() == 3).await?;
        assert_eq!(copy.with_store(|s| s.open_chunk(SITE)), Some(longer));
        let next = append(&first, 4)?;
        offer_open(&a, &c).await?;
        wait_for(&copy, |s| s.open_chunk(SITE) == Some(next)).await?;
        assert_eq!(copy.with_store(|s| s.verify())?, 4);
        Ok(())
    };
    tokio::select! {_=a.service.keep.dial_feeds(&a.service)=>unreachable!(),_=b.service.keep.dial_feeds(&b.service)=>unreachable!(),result=check=>result}
}

#[tokio::test]
async fn a_returning_followers_sealed_prefix_is_not_a_takeover() -> Result<()> {
    let [a, b, c] = chain().await?;
    let source = a.attach()?;
    let middle = b.attach()?;
    let last = c.attach()?;
    let prefix = append(&source, 1)?;
    copy_open(&source, &last)?;
    last.with_store(|s| s.seal_followed(SITE, prefix))?;
    let full = append(&source, 2)?;
    copy_open(&source, &middle)?;
    middle.with_store(|s| s.seal_followed(SITE, full))?;
    source.with_store(|s| s.seal())?;
    c.service.follow(SITE, b.id(), false).await?;
    a.service.follow(SITE, c.id(), false).await?;
    b.service.follow(SITE, c.id(), false).await?;
    for store in [&source, &middle, &last] {
        let files = store.with_store(|s| s.sealed_chunks(SITE))?;
        assert!(files.iter().any(|f| f.hash == full.hash));
        assert_eq!(store.with_store(|s| s.verify())?, 2);
    }
    Ok(())
}

#[tokio::test]
async fn takeover_reaches_the_next_holder_after_catching_up_or_shortening() -> Result<()> {
    for (middle_pages, sealed) in [(6, false), (6, true), (9, true), (0, false)] {
        let net = Network::new(None).unwrap();
        let lookup = MemoryLookup::new();
        let a = Peer::new(&net, &lookup).await;
        let b = Peer::new(&net, &lookup).await;
        let c = Peer::new(&net, &lookup).await;
        let d = Peer::new(&net, &lookup).await;
        for peer in [&b, &c] {
            peer.service.keep.refresh(offers(&[b.id(), c.id()]));
        }
        let source = a.attach()?;
        let first = b.attach()?;
        let middle = c.attach()?;
        let last = d.attach()?;
        for n in 1..=7 {
            append(&source, n)?;
            if n == middle_pages {
                copy_open(&source, &middle)?;
            }
        }
        let eight = append(&source, 8)?;
        copy_open(&source, &first)?;
        let nine = append(&source, 9)?;
        copy_open(&source, &last)?;
        if middle_pages == 9 {
            copy_open(&source, &middle)?;
        }
        if sealed {
            last.with_store(|s| s.seal_followed(SITE, nine))?;
        }
        first.with_store(|s| s.seal_site(SITE))?;
        c.service.follow(SITE, b.id(), false).await?;
        for peer in [&c, &d] {
            peer.service.keep.refresh(offers(&[c.id(), d.id()]));
        }
        d.service.follow(SITE, c.id(), false).await?;
        let files = last.with_store(|s| s.sealed_chunks(SITE))?;
        assert!(files.contains(&eight));
        assert_eq!(files.len(), 2);
        let extra = files.iter().find(|f| f.id != eight.id).unwrap();
        let (_, mut input) = source.with_store(|s| s.open_bytes(SITE))?.unwrap();
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        assert_eq!(
            extra.hash,
            *blake3::hash(&bytes[eight.end as usize..]).as_bytes()
        );
        assert_eq!(last.with_store(|s| s.verify())?, 9);
    }
    Ok(())
}

fn hashes(files: Vec<owc_store::ArchiveChunk>) -> BTreeSet<[u8; 32]> {
    files.into_iter().map(|file| file.hash).collect()
}

fn cut_short(source: &CrawlStore, next: &CrawlStore) -> Result<[owc_store::ArchiveChunk; 2]> {
    append(source, 1)?;
    let short = append(source, 2)?;
    copy_open(source, next)?;
    next.with_store(|s| s.seal_site(SITE))?;
    let later = append(next, 4)?;
    next.with_store(|s| s.seal_site(SITE))?;
    Ok([short, later])
}

#[tokio::test]
async fn an_indexer_takes_every_later_chunk_after_its_own_was_cut_short() -> Result<()> {
    for state in ["open", "sealed", "dropped"] {
        let network = Network::new(None).unwrap();
        let (peers, board) = index::ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
        for peer in &peers {
            peer.service.keep.refresh(board.clone());
        }
        let [writer, archiver, indexer] = [&peers[0], &peers[1], &peers[3]];
        let source = writer.attach()?;
        let next = archiver.attach()?;
        let tables = indexer.attach()?;
        let [short, later] = cut_short(&source, &next)?;
        let long = append(&source, 3)?;
        tables.with_store(|s| s.select_storage(SITE, false))?;
        copy_open(&source, &tables)?;
        if state != "open" {
            tables.with_store(|s| s.seal_followed(SITE, long))?;
        }
        if state == "dropped" {
            owc_store::build_missing_rows(indexer.dir.path(), &Default::default())?;
            assert!(tables.with_store(|s| s.drop_inputs(SITE, |_| true))? > 0);
        }
        indexer.service.follow(SITE, archiver.id(), false).await?;
        let known = hashes(tables.with_store(|s| s.known_inputs(SITE))?);
        assert!(
            known.contains(&short.hash) && known.contains(&later.hash),
            "{state}"
        );
        assert_eq!(
            tables
                .with_store(|s| s.records(&Segment::from_key(SITE)))?
                .len(),
            4
        );
    }
    Ok(())
}

#[tokio::test]
async fn two_archivers_that_took_over_the_same_chunk_end_with_the_same_files() -> Result<()> {
    for (first, second) in [(8, 6), (6, 8)] {
        let network = Network::new(None).unwrap();
        let (peers, board) = index::ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
        for peer in &peers {
            peer.service.keep.refresh(board.clone());
        }
        let source = peers[2].attach()?;
        let stores = [peers[0].attach()?, peers[1].attach()?];
        for n in 1..=8 {
            append(&source, n)?;
            for (store, pages) in stores.iter().zip([first, second]) {
                if n == pages {
                    copy_open(&source, store)?;
                    store.with_store(|s| s.seal_site(SITE))?;
                    append(store, 10 + pages)?;
                    store.with_store(|s| s.seal_site(SITE))?;
                }
            }
        }
        for _ in 0..3 {
            let _ = peers[0].service.follow(SITE, peers[1].id(), false).await;
            let _ = peers[1].service.follow(SITE, peers[0].id(), false).await;
        }
        let [one, other] = [&stores[0], &stores[1]].map(|store| {
            assert_eq!(store.with_store(|s| s.verify()).unwrap(), 10);
            hashes(store.with_store(|s| s.sealed_chunks(SITE)).unwrap())
        });
        assert_eq!(one, other, "{first} and {second}");
        assert!(peers[0].service.follow(SITE, peers[1].id(), false).await?);
    }
    Ok(())
}

pub(in crate::running_peer) fn room(peer: &Peer, bytes: u64) -> Result<()> {
    let limits = Limits {
        disk_bytes: Some(bytes),
        ..Default::default()
    };
    limits.replace(peer.dir.path())?;
    Ok(())
}

#[tokio::test]
async fn an_indexer_gets_a_chunk_from_whichever_archiver_has_it() -> Result<()> {
    for has in 0..3 {
        let network = Network::new(None).unwrap();
        let (peers, board) = index::ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
        for peer in &peers {
            peer.service.keep.refresh(board.clone());
        }
        let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
        append(&stores[has], 1)?;
        stores[has].with_store(|s| s.seal_site(SITE))?;
        let indexer = &peers[3].service;
        indexer.keep.catch_up(indexer, SITE, None).await;
        let known = stores[3].with_store(|s| s.known_inputs(SITE))?;
        assert_eq!(known.len(), 1, "archiver {has}");
    }
    Ok(())
}

#[tokio::test]
async fn an_indexer_is_not_ready_while_an_archiver_has_a_chunk_it_could_not_get() -> Result<()> {
    let network = Network::new(None).unwrap();
    let (peers, board) = index::ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
    }
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let service = &peers[3].service;
    let ready = || {
        let dir = peers[3].dir.path();
        crate::running_peer::disk::save(
            &dir.join("copying.json"),
            &([false; 2], std::collections::BTreeMap::<String, ()>::new()),
        )?;
        service.keep.resume_copying(dir);
        service.check_copies(&stores[3]);
        anyhow::Ok(!service.keep.copying()[1])
    };
    append(&stores[0], 1)?;
    stores[0].with_store(|s| s.seal_site(SITE))?;
    service.keep.catch_up(service, SITE, None).await;
    owc_store::build_missing_rows(peers[3].dir.path(), &Default::default())?;
    assert!(ready()?);
    append(&stores[0], 2)?;
    stores[0].with_store(|s| s.seal_site(SITE))?;
    for full in [true, false] {
        room(&peers[3], if full { 1 } else { 1 << 30 })?;
        service.keep.catch_up(service, SITE, None).await;
        owc_store::build_missing_rows(peers[3].dir.path(), &Default::default())?;
        assert_eq!(ready()?, !full);
    }
    Ok(())
}

#[tokio::test]
async fn an_input_that_no_archiver_has_goes_to_the_archivers() -> Result<()> {
    let network = Network::new(None).unwrap();
    let (peers, mut board) = index::ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
    for peer in &peers {
        for other in &peers {
            let fleets = &peer.service.fleets;
            fleets.admit(other.id(), other.service.fleets.own)?;
        }
        peer.service.keep.refresh(board.clone());
    }
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let [short, _] = cut_short(&stores[0], &stores[1])?;
    let long = append(&stores[0], 3)?;
    stores[3].with_store(|s| s.select_storage(SITE, false))?;
    copy_open(&stores[0], &stores[3])?;
    stores[3].with_store(|s| s.seal_followed(SITE, long))?;
    let writer = peers[0].id().to_string();
    board.iter_mut().find(|p| p.id == writer).unwrap().no_answer = true;
    let service = &peers[3].service;
    service.keep.refresh(board);
    service.keep.catch_up(service, SITE, None).await;
    let archived = hashes(stores[1].with_store(|s| s.sealed_chunks(SITE))?);
    assert!(archived.contains(&short.hash) && archived.contains(&long.hash));
    assert_eq!(stores[1].with_store(|s| s.verify())?, 4);
    owc_store::build_missing_rows(peers[3].dir.path(), &Default::default())?;
    let files = stores[3].with_store(|s| s.sealed_chunks(SITE))?;
    let inputs: Vec<_> = files.iter().map(|f| Hash::from_bytes(f.hash)).collect();
    let held = service.confirmed_hashes(peers[1].id(), SITE, &inputs).await;
    assert_eq!(held.len(), inputs.len());
    Ok(())
}

#[tokio::test]
async fn an_indexer_whose_open_chunk_nobody_else_has_still_takes_the_others() -> Result<()> {
    let network = Network::new(None).unwrap();
    let (peers, board) = index::ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
    }
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    append(&stores[5], 1)?;
    stores[3].with_store(|s| s.select_storage(SITE, false))?;
    copy_open(&stores[5], &stores[3])?;
    append(&stores[0], 2)?;
    stores[0].with_store(|s| s.seal_site(SITE))?;
    let service = &peers[3].service;
    service.follow(SITE, peers[0].id(), false).await?;
    let known = stores[3].with_store(|s| s.known_inputs(SITE))?;
    assert_eq!(known.len(), 2);
    Ok(())
}

#[tokio::test]
async fn an_indexer_asks_the_later_ones_when_no_archiver_answers() -> Result<()> {
    let network = Network::new(None).unwrap();
    let (peers, mut board) = index::ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
    }
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    append(&stores[0], 1)?;
    stores[0].with_store(|s| s.seal_site(SITE))?;
    peers[4].service.follow(SITE, peers[0].id(), false).await?;
    for peer in &peers[..3] {
        peer.router.shutdown().await?;
        let id = peer.id().to_string();
        board.iter_mut().find(|p| p.id == id).unwrap().no_answer = true;
    }
    let service = &peers[3].service;
    service.keep.refresh(board);
    service.keep.catch_up(service, SITE, None).await;
    let known = stores[3].with_store(|s| s.known_inputs(SITE))?;
    assert_eq!(known.len(), 1);
    Ok(())
}

#[tokio::test]
async fn the_first_archiver_that_answers_passes_on_the_open_chunk() -> Result<()> {
    let network = Network::new(None).unwrap();
    let (peers, mut board) = index::ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
    for peer in &peers {
        for other in &peers {
            let fleets = &peer.service.fleets;
            fleets.admit(other.id(), other.service.fleets.own)?;
        }
    }
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    append(&stores[0], 1)?;
    copy_open(&stores[0], &stores[1])?;
    let writer = peers[0].id().to_string();
    board.iter_mut().find(|p| p.id == writer).unwrap().no_answer = true;
    for peer in &peers[1..] {
        peer.service.keep.refresh(board.clone());
    }
    let run = futures::future::join_all(peers[1..].iter().map(|p| p.service.run()));
    tokio::select! {
        _ = run => unreachable!(),
        arrived = wait_for(&stores[3], |s| s.open_chunk(SITE).is_some()) => arrived,
    }
}

#[tokio::test]
async fn a_writer_whose_open_chunk_was_sealed_as_it_is_seals_it_too() -> Result<()> {
    let [writer, other, _] = chain().await?;
    let source = writer.attach()?;
    let copy = other.attach()?;
    append(&source, 1)?;
    copy_open(&source, &copy)?;
    copy.with_store(|s| s.seal_site(SITE))?;
    assert!(writer.service.follow(SITE, other.id(), false).await?);
    assert_eq!(
        source.with_store(|s| s.sealed_chunks(SITE))?,
        copy.with_store(|s| s.sealed_chunks(SITE))?
    );
    Ok(())
}

#[tokio::test]
async fn an_archiver_passes_a_chunk_from_an_indexer_on_to_those_above_it() -> Result<()> {
    let network = Network::new(None).unwrap();
    let (peers, board) = index::ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
    for peer in &peers {
        for other in &peers {
            let fleets = &peer.service.fleets;
            fleets.admit(other.id(), other.service.fleets.own)?;
        }
        peer.service.keep.refresh(board.clone());
    }
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    append(&stores[8], 1)?;
    stores[3].with_store(|s| s.select_storage(SITE, false))?;
    copy_open(&stores[8], &stores[3])?;
    stores[3].with_store(|s| s.seal_open(SITE))?;
    let indexer = &peers[3].service;
    let last = peers[2].id();
    indexer.keep.offer_sealed(indexer, last, SITE).await?;
    for store in &stores[..3] {
        wait_for(store, |s| s.sealed_chunks(SITE).unwrap().len() == 1).await?;
    }
    Ok(())
}

#[tokio::test]
async fn an_open_chunk_that_only_an_indexer_still_has_reaches_the_others() -> Result<()> {
    let network = Network::new(None).unwrap();
    let (peers, mut board) = index::ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
    for peer in &peers {
        for other in &peers {
            let fleets = &peer.service.fleets;
            fleets.admit(other.id(), other.service.fleets.own)?;
        }
    }
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    append(&stores[0], 1)?;
    stores[4].with_store(|s| s.select_storage(SITE, false))?;
    copy_open(&stores[0], &stores[4])?;
    let writer = peers[0].id().to_string();
    board.iter_mut().find(|p| p.id == writer).unwrap().no_answer = true;
    for peer in &peers[1..] {
        peer.service.keep.hurry.store(true, Ordering::Relaxed);
        peer.service.keep.refresh(board.clone());
    }
    let run = futures::future::join_all(peers[1..].iter().map(|p| p.service.run()));
    let arrived = async {
        for store in [&stores[1], &stores[3]] {
            wait_for(store, |s| {
                s.records(&Segment::from_key(SITE))
                    .is_ok_and(|rows| rows.len() == 1)
            })
            .await?;
        }
        Ok(())
    };
    tokio::select! {
        _ = run => unreachable!(),
        arrived = arrived => arrived,
    }
}

#[tokio::test]
async fn an_archiver_that_keeps_its_longer_chunk_still_takes_the_later_ones() -> Result<()> {
    for written in [false, true] {
        let network = Network::new(None).unwrap();
        let (peers, board) = index::ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
        for peer in &peers {
            peer.service.keep.refresh(board.clone());
        }
        let [first, second, third] = [&peers[0], &peers[1], &peers[2]];
        let source = first.attach()?;
        let next = second.attach()?;
        let [_, later] = cut_short(&source, &next)?;
        let long = append(&source, 3)?;
        source.with_store(|s| s.record_receipt(SITE, long, third.id()))?;
        source.with_store(|s| s.seal_site(SITE))?;
        if !written {
            for name in ["written", "receipts"] {
                std::fs::remove_file(
                    first
                        .dir
                        .path()
                        .join(format!("locations/{name}-{}", long.id)),
                )?;
            }
        }
        for _ in 0..2 {
            first.service.follow(SITE, second.id(), false).await?;
            second.service.follow(SITE, first.id(), false).await?;
        }
        let mine = hashes(source.with_store(|s| s.sealed_chunks(SITE))?);
        assert!(
            mine.contains(&later.hash) && mine.contains(&long.hash),
            "{written}"
        );
        assert_eq!(
            mine,
            hashes(next.with_store(|s| s.sealed_chunks(SITE))?),
            "{written}"
        );
        assert_eq!(source.with_store(|s| s.verify())?, 4);
    }
    Ok(())
}

#[tokio::test]
async fn empty_takeover_sets_aside_the_returning_writers_file() -> Result<()> {
    for recovered in [false, true] {
        let net = Network::new(None).unwrap();
        let lookup = MemoryLookup::new();
        let a = Peer::new(&net, &lookup).await;
        let b = Peer::new(&net, &lookup).await;
        let c = Peer::new(&net, &lookup).await;
        let source = a.attach()?;
        let next = b.attach()?;
        let follower = c.attach()?;
        let old = append(&source, 1)?;
        confirm(&a, &c, old).await?;
        drop(source);
        a.router.shutdown().await?;
        let new = append(&next, 2)?;
        let board = [b.id(), a.id()];
        let a = with_board(a, &board, &net, &lookup).await?;
        let (source, _builder) = writer_with_policy(
            &a.service,
            None,
            owc_store::ArchivePolicy {
                max_age: if recovered {
                    Duration::ZERO
                } else {
                    Duration::from_secs(900)
                },
                ..Default::default()
            },
        )?;
        assert_eq!(
            source.with_store(|s| s.open_chunk(SITE)),
            (!recovered).then_some(old)
        );
        let check = async {
            for peer in [&c, &a] {
                let board = offers(&[b.id(), peer.id()]);
                b.service.keep.refresh(board.clone());
                peer.service.keep.refresh(board);
                let mut receipts = b.service.keep.receipts(SITE);
                offer_open(&b, peer).await?;
                drop(
                    timeout(
                        Duration::from_secs(10),
                        receipts.wait_for(|r| r.get(&peer.id()) == Some(&new)),
                    )
                    .await??,
                );
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::select! { _=b.service.keep.dial_feeds(&b.service)=>unreachable!(), result=check=>result? }
        assert_eq!(source.with_store(|s| s.open_chunk(SITE)), Some(new));
        assert_eq!(source.with_store(|s| s.verify())?, 2);
        for store in [&source, &follower] {
            let files = store.with_store(|s| s.sealed_chunks(SITE))?;
            assert_eq!(files.len(), 1);
            assert_ne!(files[0].id, old.id);
            assert_eq!(files[0].hash, old.hash);
        }
    }
    Ok(())
}

#[tokio::test]
async fn the_last_neighbour_takes_over_at_the_writers_confirmed_end() -> Result<()> {
    last_holder(false).await
}

#[tokio::test]
async fn the_last_holder_takes_over_after_the_writers_report_expires() -> Result<()> {
    last_holder(true).await
}

fn due_copy(peer: &Peer) -> Result<(Arc<CrawlStore>, RowsBuilder)> {
    writer_with_policy(
        &peer.service,
        None,
        owc_store::ArchivePolicy {
            max_age: Duration::ZERO,
            ..Default::default()
        },
    )
}

async fn last_holder(expired: bool) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let board = [a.id(), b.id()];
    let source = a.attach()?;
    let (copy, _builder) = due_copy(&b)?;
    for n in 1..=4 {
        append(&source, n)?;
    }
    let five = append(&source, 5)?;
    for n in 6..=7 {
        append(&source, n)?;
    }
    let eight = append(&source, 8)?;
    confirm(&a, &b, eight).await?;
    let nine = append(&source, 9)?;
    if expired {
        connect(&a.service, b.id());
        connect(&b.service, a.id());
        b.service.compare_board(a.id()).await?;
        *b.service.neighbours.lock().unwrap() = Default::default();
        b.service.keep.refresh(offers(&[b.id()]));
        assert!(b.service.network_view().last_board_match.is_some());
        assert_eq!(b.service.keep.archivers(SITE), [b.id()]);
    } else {
        assert_eq!(b.service.keep.archivers(SITE), board);
    }
    drop(source);
    a.router.shutdown().await?;
    assert!(!b.service.network_view().neighbours);
    b.service.seal_followed_due().await?;
    assert!(copy.with_store(|s| s.took_over(eight))?);
    let a = with_board(a, &board, &net, &lookup).await?;
    let source = a.attach()?;
    b.service.keep.refresh(offers(&board));
    assert_eq!(source.with_store(|s| s.open_chunk(SITE)), Some(nine));
    assert!(source.with_store(|s| s.confirmed_past(five, &[b.id()]))?);
    assert!(!source.with_store(|s| s.confirmed_past(eight, &[b.id()]))?);
    a.service.follow(SITE, b.id(), false).await?;
    let files = source.with_store(|s| s.sealed_chunks(SITE))?;
    assert_eq!(files.len(), 2);
    assert!(files.contains(&eight));
    assert_eq!(source.with_store(|s| s.verify())?, 9);
    Ok(())
}

#[tokio::test]
async fn a_displaced_follower_seals_without_taking_over() -> Result<()> {
    let net = Network::new(None).unwrap();
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    let b = Peer::new(&net, &MemoryLookup::new()).await;
    let c = Peer::new(&net, &MemoryLookup::new()).await;
    let source = a.attach()?;
    let (copy, _builder) = due_copy(&c)?;
    let file = append(&source, 1)?;
    copy_open(&source, &copy)?;
    c.service.keep.refresh(offers(&[a.id(), b.id()]));
    c.service.seal_followed_due().await?;
    assert_eq!(copy.with_store(|s| s.sealed_chunks(SITE))?, [file]);
    assert!(!copy.with_store(|s| s.took_over(file))?);
    Ok(())
}

#[tokio::test]
async fn a_returning_follower_waits_while_catching_up() -> Result<()> {
    returning_follower(Return::CatchingUp).await
}

#[tokio::test]
async fn a_partitioned_follower_cannot_shorten_a_confirmed_archive() -> Result<()> {
    returning_follower(Return::Partitioned).await
}

#[tokio::test]
async fn a_returning_follower_with_only_its_own_report_does_not_take_over() -> Result<()> {
    returning_follower(Return::Starting).await
}

enum Return {
    Starting,
    CatchingUp,
    Partitioned,
}

async fn returning_follower(state: Return) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let board = [a.id(), b.id(), c.id()];
    for p in [&a, &b, &c] {
        p.service.keep.refresh(offers(&board));
    }
    let (b, c) = if a.service.keep.archivers(SITE)[1] == b.id() {
        (b, c)
    } else {
        (c, b)
    };
    let source = a.attach()?;
    let middle = b.attach()?;
    let last = c.attach()?;
    for n in 1..5 {
        append(&source, n)?;
    }
    let prefix = append(&source, 5)?;
    copy_open(&source, &last)?;
    drop(last);
    c.router.shutdown().await?;
    for n in 6..8 {
        append(&source, n)?;
    }
    let full = append(&source, 8)?;
    source.with_store(|s| s.seal())?;
    let whole = |store: &CrawlStore| {
        assert!(store.with_store(|s| s.sealed_chunks(SITE))?.contains(&full));
        assert_eq!(store.with_store(|s| s.verify())?, 8);
        anyhow::Ok(())
    };
    let mut receipts = a.service.keep.receipts(SITE);
    b.service.follow(SITE, a.id(), false).await?;
    drop(
        timeout(
            Duration::from_secs(5),
            receipts.wait_for(|r| r.get(&b.id()) == Some(&full)),
        )
        .await??,
    );
    let isolated = MemoryLookup::new();
    let c = with_board(c, &board, &net, &isolated).await?;
    let (last, _builder) = due_copy(&c)?;
    assert_eq!(
        last.with_store(|s| s.followed_due()),
        [(SITE.to_owned(), prefix)]
    );
    if matches!(state, Return::Starting) {
        c.service.post_for_test();
        assert_eq!(c.service.keep.archivers(SITE), [c.id()]);
    }
    if matches!(state, Return::CatchingUp) {
        connect(&c.service, a.id());
        assert!(c.service.network_view().catching_up);
    }
    c.service.seal_followed_due().await?;
    if matches!(state, Return::Partitioned) {
        assert!(last.with_store(|s| s.took_over(prefix))?);
    } else {
        assert_eq!(last.with_store(|s| s.open_chunk(SITE)), Some(prefix));
        assert!(last.with_store(|s| s.sealed_chunks(SITE))?.is_empty());
    }
    c.service.keep.refresh(offers(&board));
    lookup.add_endpoint_info(c.service.endpoint.addr());
    let (a, source) = if matches!(state, Return::Partitioned) {
        assert!(!a.service.follow(SITE, c.id(), false).await?);
        whole(&source)?;
        drop(source);
        let a = with_board(a, &board, &net, &lookup).await?;
        let source = a.attach()?;
        (a, source)
    } else {
        (a, source)
    };
    for p in [&a, &b] {
        isolated.add_endpoint_info(p.service.endpoint.addr());
    }
    if matches!(state, Return::Partitioned) {
        assert!(!a.service.follow(SITE, c.id(), false).await?);
        whole(&source)?;
        c.service.follow(SITE, a.id(), false).await?;
    } else {
        connect(&a.service, c.id());
        connect(&c.service, a.id());
        a.service.compare_board(c.id()).await?;
        a.service.keep.refresh(offers(&board));
        c.service.compare_board(a.id()).await?;
        c.service.keep.refresh(offers(&board));
        c.service.seal_followed_due().await?;
        assert_eq!(last.with_store(|s| s.sealed_chunks(SITE))?, [full]);
    }
    whole(&source)?;
    c.service.follow(SITE, b.id(), false).await?;
    for store in [&source, &middle] {
        whole(store)?;
    }
    assert!(
        last.with_store(|s| s.sealed_chunks(SITE))?
            .iter()
            .any(|f| f.hash == full.hash)
    );
    Ok(())
}

#[tokio::test]
async fn rejoin_between_two_holders_keeps_the_last_readable() -> Result<()> {
    let [a, b, c] = chain().await?;
    let source = a.attach()?;
    let middle = b.attach()?;
    let (last, _rows) = writer(&c.service, None)?;
    let left = append(&source, 1)?;
    source.with_store(|s| s.seal())?;
    let right = append(&last, 2)?;
    last.with_store(|s| s.seal())?;
    let open = append(&source, 3)?;
    let hold = b
        .service
        .live_bytes
        .clone()
        .acquire_many_owned(crate::running_peer::LIVE_BYTES as u32)
        .await?;
    let mut receipts = a.service.keep.receipts(SITE);
    let check = async {
        while b
            .service
            .keep
            .offers
            .load(std::sync::atomic::Ordering::Relaxed)
            == 0
        {
            tokio::task::yield_now().await;
        }
        counted(&c, &last, 1).await?;
        drop(hold);
        drop(receipts.wait_for(|r| r.get(&b.id()) == Some(&open)).await?);
        source.with_store(|s| s.seal_site(SITE))?;
        a.service.archive_sealed(Some(SITE));
        wait_for(&middle, |s| s.open_chunk(SITE).is_none()).await?;
        c.service.keep.reconnected();
        wait_for(&middle, |s| {
            let files = s.sealed_chunks(SITE).unwrap();
            files.contains(&left) && files.contains(&right) && files.contains(&open)
        })
        .await?;
        Ok(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(),_=c.service.run()=>unreachable!(),r=timeout(Duration::from_secs(8),check)=>r?}
}

#[tokio::test]
async fn repair_compares_with_every_archiver_that_answers() -> Result<()> {
    let [a, b, c] = chain().await?;
    let source = a.attach()?;
    let middle = b.attach()?;
    let last = c.attach()?;
    let first = append(&source, 1)?;
    source.with_store(|s| s.seal())?;
    let second = append(&last, 2)?;
    last.with_store(|s| s.seal())?;
    b.service.note_other_version(&a.service);
    b.service.keep.repair(&b.service, SITE).await;
    let files = middle.with_store(|s| s.sealed_chunks(SITE))?;
    assert!(files.contains(&first) && files.contains(&second));
    a.router.shutdown().await?;
    let third = append(&last, 3)?;
    last.with_store(|s| s.seal())?;
    b.service.keep.repair(&b.service, SITE).await;
    let files = middle.with_store(|s| s.sealed_chunks(SITE))?;
    assert!(files.contains(&third));
    Ok(())
}

#[tokio::test]
async fn rejoin_with_an_open_prefix_and_a_missing_sealed_file() -> Result<()> {
    let [a, b, c] = chain().await?;
    let source = a.attach()?;
    let middle = b.attach()?;
    let last = c.attach()?;
    let right = append(&last, 1)?;
    last.with_store(|s| s.seal())?;
    append(&source, 2)?;
    copy_open(&source, &middle)?;
    let current = append(&source, 3)?;
    let check = async {
        wait_for(&middle, |s| s.verify().unwrap() == 3).await?;
        let files = middle.with_store(|s| s.sealed_chunks(SITE))?;
        assert!(files.contains(&right));
        assert!(
            files.contains(&current) || middle.with_store(|s| s.open_chunk(SITE)) == Some(current)
        );
        Ok(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(),_=c.service.run()=>unreachable!(),r=check=>r}
}

#[tokio::test]
async fn follow_sealing_matching_local_open_chunk_does_not_overwrite_or_break_store() -> Result<()>
{
    let [a, b, _c] = chain().await?;
    let source = a.attach()?;
    let middle = b.attach()?;
    let open = append(&source, 1)?;
    let (_, mut input) = source.with_store(|s| s.open_bytes(SITE))?.unwrap();
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes)?;
    let mut remote = open;
    remote.id += 1;
    middle.with_store(|s| s.receive_sealed(SITE, remote, &bytes))?;
    assert!(a.service.follow(SITE, b.id(), false).await?);
    assert!(!source.is_broken());
    assert!(source.with_store(|s| s.open_chunk(SITE)).is_none());
    assert_eq!(source.with_store(|s| s.sealed_chunks(SITE))?, [open]);
    let report = a.doctor().await?;
    assert!(report.healthy(), "{:?}", report.problems);
    append(&source, 2)?;
    assert_eq!(source.with_store(|s| s.verify())?, 2);
    Ok(())
}

#[tokio::test]
async fn the_end_of_a_chunk_is_not_sent_while_its_proof_is_asked_for() -> Result<()> {
    for (live, seals) in [(false, true), (true, true), (true, false)] {
        let net = Network::new(None).unwrap();
        let lookup = MemoryLookup::new();
        let a = Peer::new(&net, &lookup).await;
        let b = Peer::new(&net, &lookup).await;
        let (source, last) = (a.attach()?, b.attach()?);
        for peer in [&a, &b] {
            peer.service.keep.refresh(offers(&[a.id(), b.id()]));
        }
        let check = async {
            let first = append(&source, 1)?;
            if live {
                offer_open(&a, &b).await?;
                wait_for(&last, |s| s.open_chunk(SITE) == Some(first)).await?;
            } else {
                copy_open(&source, &last)?;
            }
            let whole = append(&source, 2)?;
            if seals {
                source.with_store(|s| s.seal())?;
            }
            let proving = a.service.in_use.prove(first.id).await;
            let copy = async {
                if live {
                    offer_open(&a, &b).await?;
                } else {
                    b.service.follow(SITE, a.id(), false).await?;
                }
                wait_for(&last, |s| {
                    let sealed = s.sealed_chunks(SITE).unwrap().first().copied();
                    (if seals { sealed } else { s.open_chunk(SITE) }) == Some(whole)
                })
                .await
            };
            let mut copy = std::pin::pin!(copy);
            let early = timeout(Duration::from_secs(1), &mut copy).await;
            assert!(early.is_err());
            drop(proving);
            copy.await
        };
        tokio::select! {
            _ = a.service.keep.dial_feeds(&a.service) => unreachable!(),
            result = check => result?,
        }
    }
    Ok(())
}
