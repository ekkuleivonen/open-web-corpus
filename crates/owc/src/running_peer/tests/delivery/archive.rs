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
    let ranks = sender.service.keep.archivers(SITE);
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
        let saved = timeout(
            protocol::HANDSHAKE,
            sender.service.deliver_capture(&capture),
        )
        .await??;
        assert_eq!(saved, (ranks[first], 1));
        let file = stores[first].with_store(|s| s.open_chunk(SITE)).unwrap();
        assert_eq!(stores[next].with_store(|s| s.open_chunk(SITE)), None);
        let mut receipts = peers[first].service.keep.receipts(SITE);
        assert!(receipts.borrow().is_empty());
        drop(gate);
        drop(
            receipts
                .wait_for(|r| r.get(&ranks[next]) == Some(&file))
                .await?,
        );
        assert_eq!(stores[next].with_store(|s| s.open_chunk(SITE)), Some(file));
        if let Some(last) = last {
            assert_eq!(stores[2].with_store(|s| s.open_chunk(SITE)), None);
            drop(last);
            drop(onward.wait_for(|r| r.get(&c.id()) == Some(&file)).await?);
            assert!(!receipts.borrow().contains_key(&c.id()));
        }
        for (i, store) in stores.iter().enumerate() {
            assert_eq!(
                store.with_store(|s| s.verify())?,
                u64::from(Some(i) != refuse)
            );
        }
        Ok(())
    };
    tokio::select! { _=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(),_=c.service.run()=>unreachable!(),result=timeout(Duration::from_secs(20),work)=>result? }
}

#[tokio::test]
async fn saved_precedes_the_second_archive_receipt() -> Result<()> {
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
async fn write_refusal_falls_back_when_stored_plus_capture_exceeds_disk_bytes() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let sender = Peer::new(&net, &lookup).await;
    let mut peers = Vec::new();
    for i in 1..=2 {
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
    let board = offers(&peers.iter().map(Peer::id).collect::<Vec<_>>());
    for peer in peers.iter().chain([&sender]) {
        peer.service.keep.refresh(board.clone());
    }
    let ranks = sender.service.keep.archivers(SITE);
    peers.sort_by_key(|p| ranks.iter().position(|id| *id == p.id()));
    let [a, b] = peers.as_slice() else {
        unreachable!()
    };
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let source = sender.attach()?;
    let capture = prepare_capture(&source, TERMS, 1);
    let needed = SignedCapture::space_for(capture.encoded().len(), capture.body().len())?;
    a.service.used.store(1000, Ordering::Relaxed);
    Limits {
        disk_bytes: Some(1000 + needed - 1),
        ..Default::default()
    }
    .save(a.dir.path())?;
    let refusal = a.service.reserve(needed).err().unwrap();
    assert!(refusal.to_string().contains("not enough storage space"));
    let work = async {
        let saved = timeout(
            protocol::HANDSHAKE,
            sender.service.deliver_capture(&capture),
        )
        .await??;
        assert_eq!(saved, (b.id(), 1));
        assert_eq!(stores[0].with_store(|s| s.verify())?, 0);
        assert_eq!(stores[1].with_store(|s| s.verify())?, 1);
        Ok(())
    };
    tokio::select! { _ = a.service.run() => unreachable!(), _ = b.service.run() => unreachable!(), result = timeout(Duration::from_secs(10), work) => result? }
}

#[tokio::test]
async fn write_refusal_enforces_startup_storage_baseline_when_disk_bytes_is_omitted() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let sender = Peer::new(&net, &lookup).await;
    let mut peers = Vec::new();
    for i in 1..=2 {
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
    let board = offers(&peers.iter().map(Peer::id).collect::<Vec<_>>());
    for peer in peers.iter().chain([&sender]) {
        peer.service.keep.refresh(board.clone());
    }
    let ranks = sender.service.keep.archivers(SITE);
    peers.sort_by_key(|p| ranks.iter().position(|id| *id == p.id()));
    let [a, b] = peers.as_slice() else {
        unreachable!()
    };
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let source = sender.attach()?;
    let capture = prepare_capture(&source, TERMS, 1);
    let needed = SignedCapture::space_for(capture.encoded().len(), capture.body().len())?;
    let baseline = a
        .service
        .local_contribution(&Limits::default(), None)
        .disk_bytes
        .unwrap();
    assert!(!a.dir.path().join("contribution.json").exists());
    a.service
        .used
        .store(baseline - needed + 1, Ordering::Relaxed);
    assert!(!a.service.admits(needed));
    let refusal = a.service.reserve(needed).err().unwrap();
    assert!(refusal.to_string().contains("not enough storage space"));
    assert!(a.service.worker_limits()?.scratch < needed);
    assert!(!a.service.disk_full());
    let work = async {
        let saved = timeout(
            protocol::HANDSHAKE,
            sender.service.deliver_capture(&capture),
        )
        .await??;
        assert_eq!(saved, (b.id(), 1));
        assert_eq!(stores[0].with_store(|s| s.verify())?, 0);
        assert_eq!(stores[1].with_store(|s| s.verify())?, 1);
        Ok(())
    };
    tokio::select! { _ = a.service.run() => unreachable!(), _ = b.service.run() => unreachable!(), result = timeout(Duration::from_secs(10), work) => result? }
}

#[tokio::test]
async fn a_lone_archive_saves_locally_without_building_tables() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    peer.service.keep.refresh(offers(&[peer.id()]));
    let store = peer.attach()?;
    let capture = prepare_capture(&store, TERMS, 1);
    tokio::select! { _=peer.service.run()=>unreachable!(), result=timeout(Duration::from_secs(5),peer.service.deliver_capture(&capture))=>assert_eq!(result??,(peer.id(), 1)) }
    assert_eq!(store.with_store(|s| s.verify())?, 1);
    assert_eq!(
        store.with_store(|s| s.captures(&capture.segment().unwrap()))?[0].capture_id,
        capture.id()
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let builder = RowsBuilder::start_with(
        peer.dir.path().into(),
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
    let reopened = Store::open(peer.dir.path())?;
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
        assert_eq!(
            sender.service.deliver_capture(&signed).await?,
            (holder.id(), 1)
        );
        Ok(())
    };
    tokio::select! {_=holder.service.run()=>unreachable!(),result=timeout(Duration::from_secs(10),work)=>result?}
}

#[tokio::test]
async fn an_archiver_refuses_a_signed_capture_with_a_binary_body() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let sender = Peer::new(&net, &lookup).await;
    let holder = Peer::new(&net, &lookup).await;
    let source = sender.attach()?;
    let store = holder.attach()?;
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
    let signed = |at, browser: Option<&str>, document: Option<&[u8]>| {
        let mut record = owc_store::CaptureRecord::new(TERMS, at, "terms");
        record.http_status = Some(200);
        record.media_type = Some("text/html".into());
        if let Some(browser) = browser {
            record.fetch_method = "browser".into();
            record.fetch_browser = Some(browser.into());
        }
        source.with_store(|s| s.prepare(record, Some(png), document))
    };
    let binaries = [
        signed(1, None, None)?,
        signed(2, None, Some(png))?,
        signed(3, Some("HeadlessChrome/159.0"), Some(png))?,
    ];
    let page = prepare_capture(&source, TERMS, 4);
    let work = async {
        for archiver in [&holder, &sender] {
            let board = offers(&[archiver.id()]);
            sender.service.keep.refresh(board.clone());
            archiver.service.keep.refresh(board);
            for binary in &binaries {
                assert!(sender.service.deliver_capture(binary).await.is_err());
            }
        }
        assert_eq!(store.with_store(|s| s.verify())?, 0);
        assert_eq!(source.with_store(|s| s.verify())?, 0);
        let board = offers(&[holder.id()]);
        sender.service.keep.refresh(board.clone());
        holder.service.keep.refresh(board);
        sender.service.deliver_capture(&page).await?;
        assert_eq!(store.with_store(|s| s.verify())?, 1);
        Ok(())
    };
    tokio::select! {_=holder.service.run()=>unreachable!(),result=timeout(Duration::from_secs(10),work)=>result?}
}

#[tokio::test]
async fn a_group_that_seals_during_commit_is_copied_after_saved() -> Result<()> {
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
        assert_eq!((first, second), ((a.id(), 1), (a.id(), 1)));
        assert_eq!(source.with_store(|s| s.sealed_chunks(SITE))?.len(), 2);
        ends::wait_for(&target, |s| s.sealed_chunks(SITE).unwrap().len() == 2).await?;
        assert_eq!(target.with_store(|s| s.verify())?, 2);
        Ok(())
    };
    tokio::select! {_=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(),result=timeout(Duration::from_secs(10),work)=>result?}
}

#[tokio::test]
async fn a_crawl_finishes_on_one_holder_when_the_second_archiver_never_confirms() -> Result<()> {
    crawl(false).await
}

#[tokio::test]
async fn status_counts_the_second_archiver_when_it_returns_after_collection() -> Result<()> {
    crawl(true).await
}

async fn crawl(returns: bool) -> Result<()> {
    let [a, b, _] = chain().await?;
    let mut board = offers(&[a.id(), b.id()]);
    board[1].cpu_millicores = 0;
    for peer in [&a, &b] {
        peer.service.keep.refresh(board.clone());
    }
    let site = "big.test";
    assert_eq!(a.service.keep.archivers(site), [a.id(), b.id()]);
    let server = TestServer::start().await;
    a.service.enable_crawling(Arc::new(server.fetcher()));
    let (_store, _rows) = writer(&a.service, None)?;
    let copy = b.attach()?;
    let version = &b.service.requests.other_version;
    version.store(returns, Ordering::Relaxed);
    let blocked = b.service.live_bytes.acquire_many(LIVE_BYTES as u32).await?;
    let request = CrawlRequest {
        pattern: Pattern::parse(&server.pattern("big.test/*"))?,
        from: None,
        limit: 20,
    };
    let work = async {
        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        let report = a.service.register(&request, tx).await?;
        let mut key = None;
        while let Some(update) = rx.recv().await {
            if let owc_crawl::Update::Saved { name, .. } = update {
                key = Some(name);
                break;
            }
        }
        let key = key.expect("missing saved update");
        assert_eq!(report.captured, 20);
        assert_eq!(server.log().await.len(), 20);
        assert_eq!(copy.with_store(|s| s.verify())?, 0);
        assert!(a.service.keep.receipts(site).borrow().is_empty());
        let status = a.service.crawl_status(&key).await?;
        assert_eq!(status.captures, 20);
        if returns {
            drop(blocked);
            version.store(false, Ordering::Relaxed);
            connect(&a.service, b.id());
            a.service.changed.notify_one();
            ends::wait_for(&copy, |s| s.verify().unwrap() == 20).await?;
            assert_eq!(server.log().await.len(), 20);
        } else {
            assert!(b.service.keep.received.load(Ordering::Relaxed) > 0);
        }
        Ok(())
    };
    tokio::select! {
        _ = a.service.run() => unreachable!(),
        result = timeout(protocol::HANDSHAKE, work) => result?,
    }
}

#[tokio::test]
async fn a_returning_third_archiver_gets_the_interrupted_copy_while_the_second_is_away()
-> Result<()> {
    let [a, b, c] = chain().await?;
    b.service
        .requests
        .other_version
        .store(true, Ordering::Relaxed);
    let source = a.attach()?;
    let copy = c.attach()?;
    let first = prepare_capture(&source, TERMS, 1);
    source.with_store(|s| s.archive_group(&[first]))?;
    source.with_store(|s| s.seal())?;
    let next = large_capture(&source, 2)?;
    source.with_store(|s| s.archive_group(&[next]))?;
    let file = source.with_store(|s| s.open_chunk(SITE)).unwrap();
    let interrupted = c.service.keep.interrupt_after_chunk();
    let keep = &a.service.keep;
    let work = async {
        interrupted.await?;
        while keep.connected_feed(c.id()) {
            tokio::task::yield_now().await;
        }
        assert_eq!(copy.with_store(|s| s.verify())?, 1);
        assert_eq!(source.with_store(|s| s.verify())?, 2);
        connect(&a.service, c.id());
        a.service.changed.notify_one();
        let mut receipts = keep.receipts(SITE);
        drop(receipts.wait_for(|r| r.get(&c.id()) == Some(&file)).await?);
        assert_eq!(copy.with_store(|s| s.verify())?, 2);
        Ok(())
    };
    tokio::select! {
        _ = a.service.run() => unreachable!(),
        result = timeout(protocol::HANDSHAKE, work) => result?,
    }
}

#[tokio::test]
async fn a_displaced_archiver_passes_on_its_only_open_copy_after_several_board_changes()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let d = Peer::new(&net, &lookup).await;
    let source = a.attach()?;
    let copies = [b.attach()?, c.attach()?, d.attach()?];
    let keep = &a.service.keep;
    keep.refresh(offers(&[a.id()]));
    let work = async {
        for at in 1..=2 {
            a.service
                .deliver_capture(&prepare_capture(&source, TERMS, at))
                .await?;
            if at == 1 {
                source.with_store(|s| s.seal())?;
            }
        }
        let version = &b.service.requests.other_version;
        version.store(true, Ordering::Relaxed);
        keep.refresh(offers(&[b.id()]));
        for p in [&b, &c, &d, &a] {
            p.service.keep.refresh(offers(&[b.id(), c.id(), d.id()]));
        }
        for copy in &copies[1..] {
            ends::wait_for(copy, |s| s.verify().unwrap() == 2).await?;
        }
        assert_eq!(source.with_store(|s| s.verify())?, 2);
        assert_eq!(copies[0].with_store(|s| s.verify())?, 0);
        version.store(false, Ordering::Relaxed);
        connect(&a.service, b.id());
        a.service.changed.notify_one();
        ends::wait_for(&source, |s| !s.has_site(SITE)).await?;
        for copy in copies {
            assert_eq!(copy.with_store(|s| s.verify())?, 2);
        }
        Ok(())
    };
    tokio::select! {
        _ = a.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(15), work) => result?,
    }
}

#[tokio::test]
async fn an_unanswered_feed_passes_the_capture_to_the_next_archiver() -> Result<()> {
    let [a, b, c] = chain().await?;
    let source = a.attach()?;
    let _middle = b.attach()?;
    let last = c.attach()?;
    let _blocked = b.service.live_bytes.acquire_many(LIVE_BYTES as u32).await?;
    let work = async {
        let page = prepare_capture(&source, TERMS, 1);
        assert_eq!(a.service.deliver_capture(&page).await?, (a.id(), 1));
        while b.service.keep.received.load(Ordering::Relaxed) == 0 {
            tokio::task::yield_now().await;
        }
        assert_eq!(last.with_store(|s| s.verify())?, 0);
        tokio::time::pause();
        tokio::time::advance(protocol::HANDSHAKE * 2).await;
        tokio::time::resume();
        let mut receipts = a.service.keep.receipts(SITE);
        let file = source.with_store(|s| s.open_chunk(SITE)).unwrap();
        drop(receipts.wait_for(|r| r.get(&c.id()) == Some(&file)).await?);
        assert_eq!(last.with_store(|s| s.verify())?, 1);
        Ok(())
    };
    tokio::select! {
        _ = a.service.run() => unreachable!(),
        result = timeout(protocol::HANDSHAKE * 3, work) => result?,
    }
}
