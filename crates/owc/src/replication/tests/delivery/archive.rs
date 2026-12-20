use super::*;

const SITE: &str = "example.com";

async fn deliver(refuse: Option<usize>) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let sender = Peer::new(&net, &lookup).await;
    let mut peers = Vec::new();
    for i in 1..=3 {
        peers.push(
            Peer::open(
                &net,
                &lookup,
                tempfile::tempdir()?,
                SecretKey::from_bytes(&[i; 32]),
            )
            .await,
        );
    }
    let mut board = offers(&peers.iter().map(Peer::id).collect::<Vec<_>>());
    board[0].storage = 1 << 35;
    board[1].storage = 1 << 25;
    board[1].cpu_millicores = 0;
    for peer in peers.iter().chain([&sender]) {
        peer.service.keep.refresh(board.clone());
    }
    let ranks = sender.service.keep.archive_holders(SITE);
    assert_ne!(ranks[0], sender.service.keep.holders(SITE)[0]);
    peers.sort_by_key(|p| ranks.iter().position(|id| *id == p.id()));
    let [a, b, c] = peers.as_slice() else {
        unreachable!()
    };
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    if let Some(i) = refuse {
        Limits {
            disk_bytes: Some(1),
            ..Default::default()
        }
        .save(peers[i].dir.path())?;
    }
    let first = usize::from(refuse == Some(0));
    let next = if refuse.is_some() { 2 } else { 1 };
    let block = |p: &Peer| {
        p.service
            .live_bytes
            .clone()
            .acquire_many_owned(LIVE_BYTES as u32)
    };
    let gate = block(&peers[next]).await?;
    let last = if next == 1 {
        Some(block(c).await?)
    } else {
        None
    };
    let source = sender.attach()?;
    let capture = prepare_capture(&source, TERMS, 1);
    let mut onward = b.service.keep.receipts(SITE);
    let work = async {
        let delivery = sender.service.deliver_capture(&capture);
        tokio::pin!(delivery);
        let waiting = async {
            while peers[next].service.keep.received.load(Ordering::Relaxed) == 0 {
                tokio::task::yield_now().await;
            }
        };
        tokio::select! { biased; result=&mut delivery=>panic!("early confirmation: {result:?}"), _=waiting=>() }
        let file = stores[first].with_store(|s| s.open_archive(SITE)).unwrap();
        assert_eq!(stores[next].with_store(|s| s.open_archive(SITE)), None);
        drop(gate);
        assert_eq!(delivery.await?, ranks[first]);
        assert_eq!(
            stores[next].with_store(|s| s.open_archive(SITE)),
            Some(file)
        );
        if let Some(last) = last {
            assert_eq!(stores[2].with_store(|s| s.open_archive(SITE)), None);
            drop(last);
            drop(onward.wait_for(|r| r.get(&c.id()) == Some(&file)).await?);
            assert!(!a.service.keep.receipts(SITE).borrow().contains_key(&c.id()));
            let gate = block(b).await?;
            let before = b.service.keep.received.load(Ordering::Relaxed);
            let second = prepare_capture(&source, TERMS, 2);
            let delivery = sender.service.deliver_capture(&second);
            tokio::pin!(delivery);
            tokio::select! {
                biased;
                result=&mut delivery=>panic!("old receipt accepted: {result:?}"),
                _=async {while b.service.keep.received.load(Ordering::Relaxed)==before {tokio::task::yield_now().await;}}=>()
            }
            let later = stores[0].with_store(|s| s.open_archive(SITE)).unwrap();
            assert_eq!(later.id, file.id);
            assert!(later.end > file.end);
            drop(gate);
            assert_eq!(delivery.await?, a.id());
            drop(onward.wait_for(|r| r.get(&c.id()) == Some(&later)).await?);
        }
        for (i, store) in stores.iter().enumerate() {
            assert_eq!(
                store.with_store(|s| s.verify())?,
                u64::from(Some(i) != refuse) + u64::from(refuse.is_none())
            );
            assert!(store.with_store(|s| s.wants(SITE))?.is_empty());
        }
        Ok(())
    };
    tokio::select! { _=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(),_=c.service.run()=>unreachable!(),result=timeout(Duration::from_secs(20),work)=>result? }
}

#[tokio::test]
async fn saved_waits_for_the_second_archive_but_not_the_third() -> Result<()> {
    deliver(None).await
}
#[tokio::test]
async fn the_sender_skips_a_full_first_archive() -> Result<()> {
    deliver(Some(0)).await
}
#[tokio::test]
async fn the_writer_skips_a_full_second_archive() -> Result<()> {
    deliver(Some(1)).await
}

#[tokio::test]
async fn a_lone_archive_saves_locally_without_building_tables() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    peer.service.keep.refresh(offers(&[peer.id()]));
    let store = peer.attach()?;
    let capture = prepare_capture(&store, TERMS, 1);
    tokio::select! { _=peer.service.run()=>unreachable!(), result=timeout(Duration::from_secs(5),peer.service.deliver_capture(&capture))=>assert_eq!(result??,peer.id()) }
    assert_eq!(store.with_store(|s| s.verify())?, 1);
    assert_eq!(
        store.with_store(|s| s.captures(&capture.part().unwrap()))?[0].capture_id,
        capture.id()
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let builder = RowsBuilder::start_with(
        peer.dir.path().into(),
        parse_program::parse_program(Default::default()),
        Readers::new(),
        owc_store::RowsPolicy {
            index_site: Box::new(move |site| {
                tx.send(site.to_owned()).unwrap();
                site != SITE
            }),
            ..Default::default()
        },
        |e| panic!("{e}"),
    );
    assert_eq!(rx.recv_timeout(Duration::from_secs(5))?, SITE);
    timeout(Duration::from_secs(5), async {
        while !builder.is_waiting() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(!peer.dir.path().join("index/parsed").exists());
    drop(builder);
    drop(store);
    let mut reopened = Store::open(peer.dir.path())?;
    assert!(reopened.archive_sites().contains(SITE));
    assert!(
        reopened
            .save_want(&owc_store::WantRecord::Start(unfinished_want()))
            .is_err()
    );
    assert_eq!(reopened.verify()?, 1);
    Ok(())
}

#[tokio::test]
async fn an_unranked_holder_another_version_or_a_different_signer_cannot_confirm() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let sender = Peer::new(&net, &lookup).await;
    let holder = Peer::new(&net, &lookup).await;
    let source = sender.attach()?;
    let store = holder.attach()?;
    let signed = prepare_capture(&source, TERMS, 1);
    let wrong = prepare_capture(&store, TERMS, 2);
    let board = offers(&[holder.id()]);
    sender.service.keep.refresh(board.clone());
    let work = async {
        assert!(sender.service.deliver_capture(&signed).await.is_err());
        holder.service.keep.refresh(board);
        holder
            .service
            .requests
            .other_version
            .store(true, Ordering::Relaxed);
        assert!(sender.service.deliver_capture(&signed).await.is_err());
        holder
            .service
            .requests
            .other_version
            .store(false, Ordering::Relaxed);
        assert!(sender.service.deliver_capture(&wrong).await.is_err());
        assert_eq!(store.with_store(|s| s.verify())?, 0);
        assert_eq!(sender.service.deliver_capture(&signed).await?, holder.id());
        Ok(())
    };
    tokio::select! {_=holder.service.run()=>unreachable!(),result=timeout(Duration::from_secs(10),work)=>result?}
}

#[tokio::test]
async fn a_group_that_seals_during_commit_still_needs_a_receipt() -> Result<()> {
    let [a, b, _] = chain().await?;
    let board = offers(&[a.id(), b.id()]);
    for peer in [&a, &b] {
        peer.service.keep.refresh(board.clone());
    }
    let policy = owc_store::ArchivePolicy {
        max_age: Duration::ZERO,
        ..Default::default()
    };
    let source = Arc::new(CrawlStore::new(
        Store::open_with(a.dir.path(), policy)?,
        owc_parse::ParseProgram::new("unused", Default::default()),
        Readers::new(),
    ));
    a.service.writer.set(Arc::downgrade(&source)).unwrap();
    let target = b.attach()?;
    let one = prepare_capture(&source, TERMS, 1);
    let two = prepare_capture(&source, TERMS, 2);
    let work = async {
        let (first, second) = tokio::try_join!(
            a.service.deliver_capture(&one),
            a.service.deliver_capture(&two)
        )?;
        assert_eq!((first, second), (a.id(), a.id()));
        assert_eq!(source.with_store(|s| s.sealed_archives(SITE))?.len(), 2);
        assert_eq!(target.with_store(|s| s.verify())?, 2);
        Ok(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(),result=timeout(Duration::from_secs(10),work)=>result?}
}
