use super::*;

async fn wait_for_slots(peer: &Peer, expected: usize) -> Result<()> {
    timeout(Duration::from_secs(2), async {
        while peer.service.requests.streams.available_permits() != expected {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_cancelled_lookup_and_bad_streams_leave_the_other_requests_running() -> Result<()> {
    let net = Network::new(None).unwrap();
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    let b = Peer::new(&net, &MemoryLookup::new()).await;
    let addr = b.service.endpoint.addr();
    let full = b
        .service
        .requests
        .sessions
        .try_acquire_many(routes::MAX_ROOTS as u32)?;
    assert!(a.service.ask(addr.clone(), Request::Routes).await.is_err());
    drop(full);
    let slots = b.service.requests.streams.available_permits();
    let gate = b.service.reply_gate.lock().await;
    let lookup = || {
        Box::pin(
            a.service
                .ask(addr.clone(), Request::RecommendV1(INDEX.into())),
        )
    };
    let mut first = lookup();
    let mut second = lookup();
    for call in [&mut first, &mut second] {
        tokio::select! {
            _ = call => panic!("recommendation did not wait"),
            ready = timeout(Duration::from_secs(2), b.service.reached_gate.notified()) => ready?,
        }
    }
    assert_eq!(
        b.service.requests.sessions.available_permits(),
        routes::MAX_ROOTS - 1
    );
    wait_for_slots(&b, slots - 2).await?;
    drop(first);
    wait_for_slots(&b, slots - 1).await?;
    let conn = a.service.requests.pool.get_or_connect(b.id()).await?;
    let (mut tx, mut rx) = conn.open_bi().await?;
    protocol::send(&mut tx, &Session::CrawlV1("books.test".into())).await?;
    assert!(
        timeout(Duration::from_secs(2), rx.read_to_end(256))
            .await?
            .is_err()
    );
    let mut remaining = 1;
    assert!(
        a.service
            .ask_bounded(addr.clone(), Request::Routes, &mut remaining)
            .await
            .is_err()
    );
    assert_eq!(remaining, 0);
    wait_for_slots(&b, slots - 1).await?;
    let busy = b
        .service
        .requests
        .streams
        .try_acquire_many((slots - 1) as u32)?;
    assert!(a.service.ask(addr.clone(), Request::Routes).await.is_err());
    drop(busy);
    assert!(
        matches!(a.service.ask(addr.clone(), Request::Routes).await?, Reply::Routes(roots) if roots.contains_key(&b.id()))
    );
    fs::write(b.dir.path().join("contribution.json"), r#"{"roles":[]}"#)?;
    assert!(
        matches!(a.service.ask(addr.clone(), Request::Routes).await?, Reply::Routes(roots) if roots.is_empty())
    );
    drop(gate);
    assert!(matches!(second.await?, Reply::Recommendations(_)));
    wait_for_slots(&b, slots).await?;
    assert!(conn.close_reason().is_none());
    Ok(())
}

#[tokio::test]
async fn only_idle_request_sessions_expire_and_removal_ends_active_requests() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = a.in_fleet(&net, &lookup).await?;
    let slots = b.service.requests.streams.available_permits();
    let gate = b.service.reply_gate.lock().await;
    let mut coverage = std::pin::pin!(
        a.service
            .ask(b.id().into(), Request::CheckCrawls(None, vec![], None))
    );
    tokio::select! {
        _ = &mut coverage => panic!("coverage did not wait"),
        ready = timeout(Duration::from_secs(2), b.service.reached_gate.notified()) => ready?,
    }
    let conn = a
        .service
        .requests
        .pool
        .get_or_connect(b.id())
        .await?
        .clone();
    let (mut stalled, mut response) = conn.open_bi().await?;
    stalled.write_all(b"{").await?;
    wait_for_slots(&b, slots - 2).await?;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(6)).await;
    tokio::time::resume();
    assert!(
        timeout(Duration::from_secs(2), response.read_to_end(256))
            .await?
            .is_err()
    );
    wait_for_slots(&b, slots - 1).await?;
    drop(gate);
    assert!(matches!(coverage.await?, Reply::CrawlCoverage(_, Some(0))));
    assert!(conn.close_reason().is_none());
    tokio::time::pause();
    timeout(Duration::from_secs(8), conn.closed()).await?;
    tokio::time::resume();
    let _held = b.service.reply_gate.lock().await;
    let mut pending = std::pin::pin!(
        a.service
            .ask(b.id().into(), Request::RecommendV1(INDEX.into()))
    );
    tokio::select! {
        _ = &mut pending => panic!("recommendation did not wait"),
        ready = timeout(Duration::from_secs(2), b.service.reached_gate.notified()) => ready?,
    }
    let conn = a.service.requests.pool.get_or_connect(b.id()).await?;
    b.service.fleets.remove(a.id())?;
    assert!(timeout(Duration::from_secs(2), pending).await?.is_err());
    timeout(Duration::from_secs(2), conn.closed()).await?;
    assert!(a.service.ask(b.id().into(), Request::Routes).await.is_err());
    assert!(b.service.ask(a.id().into(), Request::Routes).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_disconnected_confirmation_still_counts_until_the_store_is_free() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let store = b.attach()?;
    let (locked, ready) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    let held = tokio::task::spawn_blocking(move || {
        store.with_store(|_| {
            let _ = locked.send(());
            let _ = wait.blocking_recv();
        });
    });
    ready.await?;
    let slots = b.service.requests.streams.available_permits();
    let mut confirmation = std::pin::pin!(a.service.ask(
        b.id().into(),
        Request::Confirm("books.test".into(), [0; 32]),
    ));
    tokio::select! {
        _ = &mut confirmation => panic!("confirmation did not wait for the store"),
        result = timeout(Duration::from_secs(2), async {
            while b.service.write.try_lock().is_ok() {
                tokio::task::yield_now().await;
            }
        }) => result?,
    }
    let conn = a.service.requests.pool.get_or_connect(b.id()).await?;
    conn.close(1u8.into(), b"disconnect");
    assert!(confirmation.await.is_err());
    timeout(Duration::from_secs(2), async {
        while b.service.requests.sessions.available_permits() != routes::MAX_ROOTS {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(b.service.write.try_lock().is_err());
    assert_eq!(b.service.requests.streams.available_permits(), slots - 1);
    let _ = release.send(());
    held.await?;
    wait_for_slots(&b, slots).await?;
    assert!(b.service.write.try_lock().is_ok());
    Ok(())
}
