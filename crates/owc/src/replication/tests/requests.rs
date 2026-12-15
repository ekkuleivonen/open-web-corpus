use super::*;
use futures::stream::{self, BoxStream, StreamExt};
use iroh::address_lookup::{AddressLookup, Error, Item};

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
    assert!(matches!(
        a.service.ask(addr.clone(), Request::Routes).await?,
        Reply::Busy
    ));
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

#[derive(Debug)]
struct PendingLookups {
    started: Semaphore,
    release: Arc<Semaphore>,
}

impl AddressLookup for PendingLookups {
    fn resolve(&self, _: EndpointId) -> Option<BoxStream<'static, Result<Item, Error>>> {
        self.started.add_permits(1);
        Some(
            stream::pending()
                .take_until(self.release.clone().acquire_owned())
                .boxed(),
        )
    }
}

impl PendingLookups {
    fn hold(peer: &Peer) -> Result<Arc<Self>> {
        let pending = Arc::new(Self {
            started: Semaphore::new(0),
            release: Arc::new(Semaphore::new(0)),
        });
        peer.service.endpoint.address_lookup()?.add(pending.clone());
        Ok(pending)
    }
}

#[tokio::test]
async fn a_fresh_address_reaches_a_peer_already_being_looked_up_by_id() -> Result<()> {
    let net = Network::new(None).unwrap();
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    let b = Peer::new(&net, &MemoryLookup::new()).await;
    let pending = PendingLookups::hold(&a)?;
    let mut first = std::pin::pin!(a.service.ask(b.id().into(), Request::Routes));
    tokio::select! {
        _ = &mut first => panic!("did not wait for the address"),
        started = timeout(Duration::from_secs(2), pending.started.acquire()) => started??.forget(),
    }
    let mut addressed = std::pin::pin!(a.service.ask(b.service.endpoint.addr(), Request::Routes));
    assert!(futures::poll!(&mut addressed).is_pending());
    pending.release.close();
    let (first, second) = tokio::try_join!(first, addressed)?;
    assert!(matches!(first, Reply::Routes(_)) && matches!(second, Reply::Routes(_)));
    assert!(matches!(
        a.service.ask(b.id().into(), Request::Routes).await?,
        Reply::Routes(_)
    ));
    assert_eq!(
        b.service.requests.sessions.available_permits(),
        routes::MAX_ROOTS - 1
    );
    Ok(())
}

#[tokio::test]
async fn a_full_set_of_pending_dials_delays_only_new_connections() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let warm = || a.service.ask(b.id().into(), Request::Routes);
    assert!(matches!(warm().await?, Reply::Routes(_)));
    let pending = PendingLookups::hold(&a)?;
    let mut dead = std::pin::pin!(futures::future::join_all((0..routes::CONTACTS).map(|_| {
        a.service
            .ask(SecretKey::generate().public().into(), Request::Routes)
    })));
    tokio::select! {
        _ = &mut dead => panic!("lookups did not wait"),
        started = timeout(Duration::from_secs(2), pending.started.acquire_many(routes::CONTACTS as u32)) => started??.forget(),
    }
    let mut cold = std::pin::pin!(a.service.ask(c.id().into(), Request::Routes));
    tokio::select! {
        biased;
        _ = &mut cold => panic!("did not wait for dial capacity"),
        reply = timeout(Duration::from_secs(2), warm()) => assert!(matches!(reply??, Reply::Routes(_))),
    }
    pending.release.close();
    assert!(matches!(
        timeout(Duration::from_secs(2), cold).await??,
        Reply::Routes(_)
    ));
    assert!(!a.service.unreachable.lock().unwrap().contains(&c.id()));
    Ok(())
}

#[tokio::test]
async fn a_busy_session_refuses_excess_work_without_queueing_it() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let slots = b.service.requests.streams.available_permits();
    let gate = b.service.reply_gate.lock().await;
    let mut checks = std::pin::pin!(futures::future::try_join_all((0..routes::CONTACTS).map(
        |_| {
            a.service
                .ask(b.id().into(), Request::CheckCrawls(None, vec![], None))
        }
    )));
    tokio::select! {
        _ = &mut checks => panic!("coverage checks did not wait"),
        ready = wait_for_slots(&b, slots - routes::CONTACTS) => ready?,
    }
    let routes = || a.service.ask(b.id().into(), Request::Routes);
    assert!(matches!(
        timeout(Duration::from_secs(2), routes()).await??,
        Reply::Busy
    ));
    drop(gate);
    assert!(
        checks
            .await?
            .iter()
            .all(|r| matches!(r, Reply::CrawlCoverage(_, Some(0))))
    );
    wait_for_slots(&b, slots).await?;
    assert!(matches!(routes().await?, Reply::Routes(_)));
    Ok(())
}

#[tokio::test]
async fn a_changed_address_can_use_the_time_left_after_an_older_dial_expires() -> Result<()> {
    let net = Network::new(None).unwrap();
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    let b = Peer::new(&net, &MemoryLookup::new()).await;
    let pending = PendingLookups::hold(&a)?;
    pending.release.close();
    let old = std::net::UdpSocket::bind("127.0.0.1:0")?;
    let stale = EndpointAddr::new(b.id()).with_ip_addr(old.local_addr()?);
    let mut first = std::pin::pin!(a.service.ask(stale, Request::Routes));
    tokio::select! {
        _ = &mut first => panic!("did not start the first dial"),
        started = timeout(Duration::from_secs(2), pending.started.acquire()) => started??.forget(),
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(3)).await;
    let mut fresh = std::pin::pin!(a.service.ask(b.service.endpoint.addr(), Request::Routes));
    assert!(futures::poll!(&mut fresh).is_pending());
    tokio::time::advance(Duration::from_millis(2100)).await;
    tokio::time::resume();
    assert!(first.await.is_err());
    assert!(matches!(fresh.await?, Reply::Routes(_)));
    assert!(matches!(
        a.service.ask(b.id().into(), Request::Routes).await?,
        Reply::Routes(_)
    ));
    Ok(())
}
