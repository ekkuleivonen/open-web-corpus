use super::*;
use std::io::Read;

#[tokio::test]
async fn the_first_holder_seals_the_longest_reachable_copy() -> Result<()> {
    ends(false).await
}

#[tokio::test]
async fn two_first_holders_keep_both_ends_and_count_each_capture_once() -> Result<()> {
    ends(true).await
}

async fn ends(split: bool) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let source = Peer::new(&net, &lookup).await;
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let late = Peer::new(&net, &lookup).await;
    let all = [a.id(), b.id(), c.id()];
    let joined = [a.id(), b.id(), late.id()];
    late.router.shutdown().await?;
    let left = [a.id(), c.id()];
    let right = [b.id()];
    let group = if split { &left[..] } else { &all[..] };
    let a = with_board(a, group, &net, &lookup).await?;
    let b = with_board(b, if split { &right } else { group }, &net, &lookup).await?;
    let c = with_board(c, group, &net, &lookup).await?;
    let source = with_board(source, &all, &net, &lookup).await?;
    let original = source.attach()?;
    let site = "example.com";
    let mut stores = vec![];
    for p in [&c, &a, &b] {
        let n = stores.len() + 1;
        let page = prepare_capture(&original, &format!("https://example.com/{n}"), n as i64);
        original.with_store(|s| s.archive_group(&[page]))?;
        let (file, mut input) = original.with_store(|s| s.open_bytes(site))?.unwrap();
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        let pair = writer_with_policy(
            &p.service,
            None,
            owc_store::ArchivePolicy {
                max_age: Duration::ZERO,
                ..Default::default()
            },
        )?;
        pair.0.with_store(|s| s.follow(site, file, 0, &bytes))?;
        stores.push(pair);
    }
    let extra = prepare_capture(&original, "https://example.com/extra", 4);
    original.with_store(|s| s.archive_group(&[extra]))?;
    drop(original);
    source.router.shutdown().await?;
    c.service.seal_followed_due().await?;
    a.service.seal_followed_due().await?;
    b.service.seal_followed_due().await?;
    let files = |store: &Arc<CrawlStore>| store.with_store(|s| s.sealed_archives(site)).unwrap();
    let short = files(&stores[1].0)[0];
    let long = files(&stores[2].0)[0];
    assert_eq!(files(&stores[0].0), [short]);
    assert_eq!(short == long, !split);
    assert_eq!(
        stores[1].0.with_store(|s| s.verify())?,
        if split { 2 } else { 3 }
    );
    eprintln!("split={split} short={} long={}", short.end, long.end);
    let late = with_board(late, &joined, &net, &lookup).await?;
    stores.push(writer(&late.service, None)?);
    let peers = [&c, &a, &b, &late];
    for p in [&a, &b, &c] {
        p.service.keep.refresh(offers(&all));
    }
    for p in [&a, &c] {
        p.service.follow(site, b.id(), false).await?;
    }
    b.service.follow(site, a.id(), false).await?;
    for p in [&a, &b] {
        p.service.keep.refresh(offers(&joined));
    }
    late.service.follow(site, a.id(), false).await?;
    for (p, (store, _)) in peers.iter().zip(&stores) {
        assert_eq!(files(store).len(), if split { 2 } else { 1 });
        assert_eq!(store.with_store(|s| s.verify())?, 3);
        ready(&p.service, 3).await?;
        assert_eq!(
            query(
                &p.service,
                store,
                "SELECT count(*) FROM captures WHERE site='example.com'"
            )
            .await,
            [vec![Value::Integer(3)]]
        );
    }
    let source = with_board(source, &all, &net, &lookup).await?;
    let original = source.attach()?;
    original.with_store(|s| s.seal())?;
    let returned = files(&original)[0];
    for (p, (store, _)) in peers.iter().zip(&stores) {
        if p.id() == a.id() {
            source.service.keep.refresh(offers(&joined));
        }
        p.service.follow(site, source.id(), false).await?;
        let hashes: BTreeSet<_> = files(store).iter().map(|f| f.hash).collect();
        assert_eq!(hashes, [short.hash, long.hash, returned.hash].into());
        assert_eq!(store.with_store(|s| s.verify())?, 4);
        ready(&p.service, 4).await?;
        assert_eq!(
            query(
                &p.service,
                store,
                "SELECT count(*) FROM captures WHERE site='example.com'"
            )
            .await,
            [vec![Value::Integer(4)]]
        );
    }
    Ok(())
}

const SITE: &str = "example.com";

async fn offer_open(from: &Peer, to: &Peer) -> Result<()> {
    from.service
        .keep
        .tell(&from.service, SITE, true, Some(to.id()), None)
        .await;
    Ok(())
}

async fn wait_for(store: &CrawlStore, test: impl Fn(&mut Store) -> bool) -> Result<()> {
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
        Ok::<_, std::io::Error>(store.with_store(|s| s.open_archive(SITE)).unwrap())
    };
    let check = async {
        let x = append(&first, 1)?;
        offer_open(&a, &c).await?;
        wait_for(&copy, |s| s.open_archive(SITE) == Some(x)).await?;
        keep.refresh(offers(&right));
        let y = append(&second, 2)?;
        offer_open(&b, &c).await?;
        wait_for(&copy, |s| s.open_archive(SITE) == Some(y)).await?;
        assert_eq!(copy.with_store(|s| s.sealed_archives(SITE))?, [x]);
        let longer = append(&first, 3)?;
        keep.refresh(offers(&left));
        offer_open(&a, &c).await?;
        wait_for(&copy, |s| s.verify().unwrap() == 3).await?;
        assert_eq!(first.with_store(|s| s.sealed_archives(SITE))?, [longer]);
        let next = append(&first, 4)?;
        offer_open(&a, &c).await?;
        wait_for(&copy, |s| s.open_archive(SITE) == Some(next)).await?;
        assert_eq!(copy.with_store(|s| s.verify())?, 4);
        Ok(())
    };
    tokio::select! {_=a.service.keep.dial_feeds(&a.service)=>unreachable!(),_=b.service.keep.dial_feeds(&b.service)=>unreachable!(),result=check=>result}
}

#[tokio::test]
async fn a_queued_write_cannot_replace_the_new_dispatchers_file() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let board = [b.id(), a.id()];
    let a = with_board(a, &[board[1]], &net, &lookup).await?;
    let b = with_board(b, &board, &net, &lookup).await?;
    let copy = a.attach()?;
    let source = b.attach()?;
    let keep = &a.service.keep;
    let stale = prepare_capture(&copy, TERMS, 1);
    let mut write = std::pin::pin!(keep.write(&a.service, &stale));
    assert!(futures::poll!(&mut write).is_pending());
    keep.refresh(offers(&board));
    let current = prepare_capture(&source, TERMS, 2);
    source.with_store(|s| s.archive_group(&[current]))?;
    let open = source.with_store(|s| s.open_archive(SITE)).unwrap();
    offer_open(&b, &a).await?;
    tokio::select! {_=b.service.keep.dial_feeds(&b.service)=>unreachable!(),result=wait_for(&copy, |s| s.open_archive(SITE) == Some(open))=>result?}
    tokio::select! {
        _ = keep.run(&a.service) => unreachable!(),
        result = write => assert!(result.is_err()),
    }
    assert_eq!(copy.with_store(|s| s.open_archive(SITE)), Some(open));
    assert_eq!(copy.with_store(|s| s.verify())?, 1);
    Ok(())
}

#[tokio::test]
async fn a_switch_keeps_the_longer_copy_without_the_first_dispatcher() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let before = [a.id(), b.id(), c.id()];
    let after = [b.id(), c.id()];
    let a = with_board(a, &before, &net, &lookup).await?;
    let b = with_board(b, &before, &net, &lookup).await?;
    let c = with_board(c, &before, &net, &lookup).await?;
    let source = a.attach()?;
    let short = b.attach()?;
    let long = c.attach()?;
    let mut ends = Vec::new();
    let mut expected = BTreeSet::new();
    let check = async {
        for (n, holder, store) in [(1, &b, &short), (2, &c, &long)] {
            let page = prepare_capture(&source, TERMS, n);
            expected.insert(page.id());
            source.with_store(|s| s.archive_group(&[page]))?;
            let file = source.with_store(|s| s.open_archive(SITE)).unwrap();
            offer_open(&a, holder).await?;
            wait_for(store, |s| s.open_archive(SITE) == Some(file)).await?;
            ends.push(file);
        }
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=a.service.keep.dial_feeds(&a.service)=>unreachable!(),result=check=>result?}
    a.router.shutdown().await?;
    drop((a, source));
    let kb = &b.service.keep;
    let kc = &c.service.keep;
    kb.refresh(offers(&after));
    kc.refresh(offers(&after));
    let page = prepare_capture(&short, TERMS, 3);
    expected.insert(page.id());
    let check = async {
        kb.write(&b.service, &page).await?;
        assert!(
            short
                .with_store(|s| s.sealed_archives(SITE))?
                .contains(&ends[0])
        );
        wait_for(&long, |s| {
            s.sealed_archives(SITE).unwrap().contains(&ends[1])
        })
        .await?;
        for store in [&short, &long] {
            wait_for(store, |s| s.verify().unwrap() == 3).await?;
            let rows = store.with_store(|s| s.captures(&Part::whole_site(SITE)))?;
            assert_eq!(rows.len(), 3);
            assert_eq!(
                rows.into_iter()
                    .map(|row| row.capture_id)
                    .collect::<BTreeSet<_>>(),
                expected
            );
        }
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        _ = kb.run(&b.service) => unreachable!(),
        _ = kc.run(&c.service) => unreachable!(),
        result = check => result,
    }
}
