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
async fn an_unacknowledged_request_keeps_the_connection_while_another_reply_arrives() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    let b = Peer::new(&net, &MemoryLookup::new()).await;
    post_to(&a, &b)?;
    post_to(&b, &a)?;
    let before = a.service.own_peer_report().unwrap();
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    let addr = EndpointAddr::new(b.id()).with_ip_addr(socket.local_addr()?);
    let blocked = AtomicBool::new(false);
    let forward = async {
        let client = a.service.endpoint.bound_sockets()[0];
        let server = b.service.endpoint.bound_sockets()[0];
        let mut packet = vec![0; 65535];
        loop {
            let (len, from) = socket.recv_from(&mut packet).await.unwrap();
            if from == server {
                socket.send_to(&packet[..len], client).await.unwrap();
            } else if !blocked.load(Ordering::Relaxed) {
                socket.send_to(&packet[..len], server).await.unwrap();
            }
        }
    };
    let work = async {
        let gate = b.service.reply_gate.lock().await;
        let mut first = std::pin::pin!(a.service.ask(addr, Request::Recommend));
        tokio::select! {
            _ = &mut first => panic!("recommendation did not wait"),
            _ = b.service.reached_gate.notified() => {}
        }
        let conn = a.service.requests.pool.get_or_connect(b.id()).await?;
        blocked.store(true, Ordering::Relaxed);
        let (mut tx, mut rx) = conn.open_bi().await?;
        a.service
            .requests
            .send_request(&mut tx, &Request::CanAnswer(vec![]))
            .await?;
        let mut second = std::pin::pin!(a.service.wait_for_answer(
            &conn,
            &tx,
            protocol::HANDSHAKE,
            rx.read_to_end(256)
        ));
        assert!(futures::poll!(&mut second).is_pending());
        drop(gate);
        assert!(matches!(first.await?, Reply::Recommendations(_)));
        assert!(second.await.is_err());
        assert!(conn.close_reason().is_none());
        assert!(futures::poll!(std::pin::pin!(tx.stopped())).is_pending());
        assert!(a.service.own_peer_report().unwrap() == before);
        Ok(())
    };
    tokio::select! {
        _ = forward => unreachable!(),
        result = timeout(protocol::HANDSHAKE * 2, work) => result?,
    }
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
    assert!(
        a.service
            .ask(addr.clone(), Request::CanAnswer(vec![]))
            .await
            .is_err()
    );
    drop(full);
    let slots = b.service.requests.streams.available_permits();
    let gate = b.service.reply_gate.lock().await;
    let lookup = || Box::pin(a.service.ask(addr.clone(), Request::Recommend));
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
    protocol::send(&mut tx, &Session::Requests).await?;
    assert!(
        timeout(Duration::from_secs(2), rx.read_to_end(256))
            .await?
            .is_err()
    );
    let mut remaining = 1;
    assert!(
        a.service
            .ask_bounded(addr.clone(), Request::CanAnswer(vec![]), &mut remaining)
            .await
            .is_err()
    );
    assert_eq!(remaining, 0);
    wait_for_slots(&b, slots - 1).await?;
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
    let mut coverage = std::pin::pin!(a.service.ask(b.id().into(), Request::Recommend));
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
    let (mut stalled, response) = conn.open_bi().await?;
    stalled.write_all(b"{").await?;
    drop(stalled);
    drop(response);
    wait_for_slots(&b, slots - 1).await?;
    drop(gate);
    assert!(matches!(coverage.await?, Reply::Recommendations(_)));
    assert!(conn.close_reason().is_none());
    tokio::time::pause();
    timeout(Duration::from_secs(8), conn.closed()).await?;
    tokio::time::resume();
    let _held = b.service.reply_gate.lock().await;
    let mut pending = std::pin::pin!(a.service.ask(b.id().into(), Request::Recommend));
    tokio::select! {
        _ = &mut pending => panic!("recommendation did not wait"),
        ready = timeout(Duration::from_secs(2), b.service.reached_gate.notified()) => ready?,
    }
    let conn = a.service.requests.pool.get_or_connect(b.id()).await?;
    b.service.fleets.remove(a.id())?;
    assert!(timeout(Duration::from_secs(2), pending).await?.is_err());
    timeout(Duration::from_secs(2), conn.closed()).await?;
    assert!(
        a.service
            .ask(b.id().into(), Request::CanAnswer(vec![]))
            .await
            .is_err()
    );
    assert!(
        b.service
            .ask(a.id().into(), Request::CanAnswer(vec![]))
            .await
            .is_err()
    );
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
    let mut first = std::pin::pin!(a.service.ask(b.id().into(), Request::CanAnswer(vec![])));
    tokio::select! {
        _ = &mut first => panic!("did not wait for the address"),
        started = timeout(Duration::from_secs(2), pending.started.acquire()) => started??.forget(),
    }
    let mut addressed = std::pin::pin!(
        a.service
            .ask(b.service.endpoint.addr(), Request::CanAnswer(vec![]))
    );
    assert!(futures::poll!(&mut addressed).is_pending());
    pending.release.close();
    let (first, second) = tokio::try_join!(first, addressed)?;
    assert!(matches!(first, Reply::Busy) && matches!(second, Reply::Busy));
    assert!(matches!(
        a.service
            .ask(b.id().into(), Request::CanAnswer(vec![]))
            .await?,
        Reply::Busy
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
    let warm = || a.service.ask(b.id().into(), Request::CanAnswer(vec![]));
    assert!(matches!(warm().await?, Reply::Busy));
    let pending = PendingLookups::hold(&a)?;
    let mut dead = std::pin::pin!(futures::future::join_all((0..routes::CONTACTS).map(|_| {
        a.service.ask(
            SecretKey::generate().public().into(),
            Request::CanAnswer(vec![]),
        )
    })));
    tokio::select! {
        _ = &mut dead => panic!("lookups did not wait"),
        started = timeout(Duration::from_secs(2), pending.started.acquire_many(routes::CONTACTS as u32)) => started??.forget(),
    }
    let mut cold = std::pin::pin!(a.service.ask(c.id().into(), Request::CanAnswer(vec![])));
    tokio::select! {
        biased;
        _ = &mut cold => panic!("did not wait for dial capacity"),
        reply = timeout(Duration::from_secs(2), warm()) => assert!(matches!(reply??, Reply::Busy)),
    }
    pending.release.close();
    assert!(matches!(
        timeout(Duration::from_secs(2), cold).await??,
        Reply::Busy
    ));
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
    let mut first = std::pin::pin!(a.service.ask(stale, Request::CanAnswer(vec![])));
    tokio::select! {
        _ = &mut first => panic!("did not start the first dial"),
        started = timeout(Duration::from_secs(2), pending.started.acquire()) => started??.forget(),
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(3)).await;
    let mut fresh = std::pin::pin!(
        a.service
            .ask(b.service.endpoint.addr(), Request::CanAnswer(vec![]))
    );
    assert!(futures::poll!(&mut fresh).is_pending());
    tokio::time::advance(Duration::from_millis(2100)).await;
    tokio::time::resume();
    assert!(first.await.is_err());
    assert!(matches!(fresh.await?, Reply::Busy));
    assert!(matches!(
        a.service
            .ask(b.id().into(), Request::CanAnswer(vec![]))
            .await?,
        Reply::Busy
    ));
    Ok(())
}

#[tokio::test]
async fn an_approval_only_admits_the_confirmed_gossip_handshake_once() -> Result<()> {
    use crate::discovery::Discovery;
    use fleet::{Fleets, GOSSIP_ALPN};
    use iroh::endpoint::{Connection, ConnectionError};

    let dir = tempfile::tempdir()?;
    let server = Discovery::with_builder(
        dir.path(),
        Network::new(None).unwrap(),
        Endpoint::builder(presets::Minimal),
    )
    .await
    .unwrap();
    let network = Network::join(&server.invite()).unwrap().network;
    let addr = server.running_peer.endpoint.addr();
    let client_dir = tempfile::tempdir()?;
    let key = SecretKey::generate();
    let fleets = Fleets::fixture(client_dir.path(), &network, &key);
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .bind()
        .await?;
    let client = RunningPeer::open(client_dir.path(), &network, endpoint.clone(), fleets)?;
    let dial = || endpoint.connect(addr.clone(), GOSSIP_ALPN);
    let rejected = async |conn: Connection| -> Result<()> {
        let reason = timeout(Duration::from_secs(2), conn.closed()).await?;
        assert!(
            matches!(&reason, ConnectionError::ApplicationClosed(close) if close.reason == b"invalid gossip approval"[..]),
            "{reason:?}"
        );
        Ok(())
    };
    let approve = async || {
        let Reply::GossipApproval(code) = client
            .ask(addr.clone(), Request::AdmitGossip)
            .await
            .unwrap()
        else {
            panic!("approval refused");
        };
        code
    };
    assert!(matches!(
        client.ask(addr.clone(), Request::CanAnswer(vec![])).await?,
        Reply::Busy
    ));
    rejected(dial().await?).await?;
    let other_dir = tempfile::tempdir()?;
    let other = Fleets::fixture(other_dir.path(), &network, endpoint.secret_key());
    let conflicting = RunningPeer::open(other_dir.path(), &network, endpoint.clone(), other)?;
    assert!(
        conflicting
            .ask(addr.clone(), Request::AdmitGossip)
            .await
            .is_err()
    );
    rejected(dial().await?).await?;
    let expired = approve().await;
    tokio::time::pause();
    tokio::time::advance(protocol::HANDSHAKE + Duration::from_millis(1)).await;
    tokio::time::resume();
    rejected(dial().await?).await?;
    let code = approve().await;
    let unrelated = dial().await?;
    let intended = dial().await?;
    let mut binding = [0; 32];
    intended
        .export_keying_material(&mut binding, GOSSIP_ALPN, &network.network_id())
        .unwrap();
    let confirm = |approval| client.ask(addr.clone(), Request::ConfirmGossip(approval, binding));
    assert!(confirm(expired).await.is_err());
    assert!(matches!(confirm(code).await?, Reply::Ready));
    rejected(unrelated).await?;
    assert!(confirm(code).await.is_err());
    rejected(dial().await?).await?;
    let fresh = approve().await;
    let other = dial().await?;
    tokio::select! {
        result = confirm(fresh) => panic!("a second handshake used the first connection binding: {}", result.is_ok()),
        result = rejected(other) => result?,
    }
    assert!(intended.close_reason().is_none());
    assert_eq!(intended.stats().frame_rx.stream, 0);
    assert!(server.status(0).neighbours.is_empty());
    Ok(())
}

#[tokio::test]
async fn frontier_queues_before_the_deadline_and_bounds_simultaneous_lookups() -> Result<()> {
    use owc_crawl::{CrawlRequest, Pattern};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let ids: Vec<_> = (1..=8)
        .map(|i| SecretKey::from_bytes(&[i; 32]).public())
        .collect();
    let a = with_board(Peer::new(&net, &lookup).await, &ids, &net, &lookup).await?;
    let mut board = offers(&ids);
    board[0].storage = 1;
    a.service.keep.refresh(board);
    let pending = PendingLookups::hold(&a)?;
    let gate = a
        .service
        .requests
        .openings
        .acquire_many(routes::FANOUT as u32)
        .await?;
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let crawls = futures::future::join_all((0..48).map(|i| {
        let service = &a.service;
        let tx = tx.clone();
        async move {
            let request = CrawlRequest {
                pattern: Pattern::parse(&format!("http://site-{i}.test/")).unwrap(),
                from: None,
                limit: 1,
            };
            service.register(&request, tx).await
        }
    }));
    tokio::pin!(crawls);
    assert!(futures::poll!(&mut crawls).is_pending());
    tokio::time::pause();
    tokio::time::advance(protocol::HANDSHAKE * 2).await;
    tokio::time::resume();
    assert!(futures::poll!(&mut crawls).is_pending());
    assert_eq!(pending.started.available_permits(), 0);
    drop(gate);
    tokio::select! {
        _=&mut crawls=>panic!("unresolved crawls finished"),
        _=tokio::time::sleep(Duration::from_millis(200))=>(),
    }
    assert_eq!(pending.started.available_permits(), routes::FANOUT);
    pending.release.close();
    let results = timeout(Duration::from_secs(4), crawls).await?;
    assert_eq!(results.len(), 48);
    for result in results {
        let error = result.unwrap_err();
        assert!(!error.is::<tokio::time::error::Elapsed>(), "{error}");
    }
    Ok(())
}

#[tokio::test]
async fn an_idle_request_session_is_evicted_when_all_session_slots_are_full() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let held = b
        .service
        .requests
        .sessions
        .try_acquire_many((routes::MAX_ROOTS - 1) as u32)?;
    assert!(matches!(
        a.service
            .ask(b.id().into(), Request::CanAnswer(vec![]))
            .await?,
        Reply::Busy
    ));
    let conn = a.service.requests.pool.get_or_connect(b.id()).await?;
    timeout(Duration::from_secs(2), async {
        while b.service.requests.idle_session_count() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert_eq!(b.service.requests.sessions.available_permits(), 0);
    assert!(matches!(
        c.service
            .ask(b.id().into(), Request::CanAnswer(vec![]))
            .await?,
        Reply::Busy
    ));
    timeout(Duration::from_secs(2), conn.closed()).await?;
    drop(conn);
    assert_eq!(b.service.requests.sessions.available_permits(), 0);
    drop(held);
    assert!(matches!(
        a.service
            .ask(b.id().into(), Request::CanAnswer(vec![]))
            .await?,
        Reply::Busy
    ));
    Ok(())
}

#[tokio::test]
async fn queuing_to_open_a_checkpoint_transfer_is_not_a_silent_dispatcher() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    a.service.post_for_test();
    post_to(&b, &a)?;
    let before = a.service.own_peer_report();
    let gate = a
        .service
        .requests
        .openings
        .acquire_many(routes::FANOUT as u32)
        .await?;
    let mut pass = std::pin::pin!(a.service.pass_dispatch("example.com", a.dir.path(), b.id()));
    assert!(futures::poll!(&mut pass).is_pending());
    tokio::time::pause();
    tokio::time::advance(protocol::HANDSHAKE * 2).await;
    let queued = futures::poll!(&mut pass);
    tokio::time::resume();
    assert_eq!(a.service.own_peer_report(), before);
    assert!(queued.is_pending());
    drop(gate);
    Ok(())
}

#[tokio::test]
async fn two_checkpoint_streams_share_the_wait_for_a_silent_dispatcher() -> Result<()> {
    let a = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    let silent = SecretKey::generate().public();
    a.service.keep.refresh(offers(&[silent]));
    a.service
        .requests
        .hint(EndpointAddr::new(silent).with_ip_addr(socket.local_addr()?));
    let read = || a.service.first_dispatch("example.com", "terms", |_| true);
    let both = async {
        let (first, second) = tokio::join!(read(), read());
        assert!(first.is_err() && second.is_err());
    };
    timeout(protocol::HANDSHAKE + Duration::from_secs(2), both).await?;
    Ok(())
}

#[tokio::test]
async fn a_progress_check_expires_in_the_local_queue_without_reporting_silence() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    a.service.post_for_test();
    post_to(&b, &a)?;
    let before = a.service.own_peer_report();
    let _held = a
        .service
        .requests
        .openings
        .acquire_many(routes::FANOUT as u32)
        .await?;
    let check = a.service.index_progress(b.id(), "example.com", &[[1; 32]]);
    tokio::pin!(check);
    assert!(futures::poll!(&mut check).is_pending());
    tokio::time::pause();
    let result = timeout(protocol::HANDSHAKE * 2, check).await;
    tokio::time::resume();
    assert!(result?.is_err());
    assert_eq!(a.service.own_peer_report(), before);
    Ok(())
}
