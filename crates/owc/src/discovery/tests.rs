use crate::{parse_program, test_server};
use iroh::endpoint::{AfterHandshakeOutcome, Connection, EndpointHooks};
use owc_crawl::{CrawlRequest, CrawlStore, Pattern, crawl_shared};
use owc_store::{Readers, Store};
use tokio::time::timeout;

use super::*;

#[test]
fn only_valid_neighbour_sends_renew_a_single_offer_for_180_seconds() {
    let now = Instant::now();
    let at = |secs| now + Duration::from_secs(secs);
    let peer = SecretKey::generate().public();
    let id = peer.to_string();
    let offer = Offer {
        cpu_millicores: Some(1000),
        ..Default::default()
    };
    let bytes = offer::encode(&offer);
    let mut peers = Neighbours::default();
    peers.receive(peer, DeliveryScope::Neighbors, &bytes, now);
    assert!(peers.current(now).is_empty());
    peers.direct.insert(peer, None);
    for t in [0, 60, 180] {
        if t == 180 {
            assert!(peers.current(at(t))[&id].is_some());
        }
        peers.receive(peer, DeliveryScope::Neighbors, &bytes, at(t));
        assert_eq!(peers.current(at(t)).len(), 1);
        assert_eq!(peers.current(at(t))[&id], Some(offer.clone()));
    }
    peers.receive(peer, DeliveryScope::Swarm(1), &bytes, at(230));
    peers.receive(peer, DeliveryScope::Swarm(0), &bytes, at(250));
    peers.receive(peer, DeliveryScope::Neighbors, b"bad", at(300));
    assert!(peers.current(at(359))[&id].is_some());
    assert!(peers.current(at(360))[&id].is_none());
    peers.receive(peer, DeliveryScope::Neighbors, &bytes, at(361));
    assert_eq!(peers.current(at(361))[&id], Some(offer));
}

#[tokio::test]
async fn a_busy_udp_port_does_not_block_startup_or_replace_the_saved_port() {
    let dir = tempfile::tempdir().unwrap();
    let busy = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    let port = busy.local_addr().unwrap().port();
    let path = dir.path().join("iroh-ports.json");
    fs::write(&path, format!("[{port},0]")).unwrap();
    let start = || bind(dir.path(), || Endpoint::builder(presets::Minimal));
    let fallback = start().await.unwrap();
    assert!(
        fallback
            .bound_sockets()
            .iter()
            .any(|s| s.is_ipv4() && s.port() != port)
    );
    fallback.close().await;
    drop(busy);
    let restored = start().await.unwrap();
    assert!(
        restored
            .bound_sockets()
            .iter()
            .any(|s| s.is_ipv4() && s.port() == port)
    );
}

#[derive(Debug)]
struct Only(EndpointId);

impl EndpointHooks for Only {
    async fn after_handshake(&self, connection: &Connection) -> AfterHandshakeOutcome {
        if connection.remote_id() == self.0 {
            AfterHandshakeOutcome::Accept
        } else {
            AfterHandshakeOutcome::Reject {
                error_code: 1u8.into(),
                reason: Vec::new(),
            }
        }
    }
}

#[tokio::test]
async fn a_third_endpoint_sees_the_middle_peer_but_not_the_offer_beyond_it() {
    timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir().unwrap();
        let leaf_dir = tempfile::tempdir().unwrap();
        let network = Network::new(None).unwrap();
        let topic = TopicId::from_bytes(network.topic);
        let hub = Discovery::with_builder(dir.path(), network, Endpoint::builder(presets::Minimal))
            .await
            .unwrap();
        let endpoint = hub.router.endpoint();
        let middle = endpoint.id();
        let neighbour = || {
            Endpoint::builder(presets::Minimal)
                .address_lookup(MemoryLookup::from_endpoint_info([endpoint.addr()]))
                .hooks(Only(middle))
        };
        let observer_dir = tempfile::tempdir().unwrap();
        let observer = Discovery::with_builder(
            observer_dir.path(),
            Network::join(&hub.invite()).unwrap(),
            neighbour(),
        )
        .await
        .unwrap();
        let observer_id = observer.router.endpoint().id();
        let gossip = &observer.gossip;
        let invite = Network::join(&hub.invite()).unwrap();
        assert_eq!(
            serde_json::to_value(&invite).unwrap(),
            serde_json::json!({
                "topic": hub.network.topic,
                "protection": hub.network.protection,
                "name": hub.network.name,
                "bootstrap": invite.bootstrap,
            })
        );
        let edge = Discovery::with_builder(leaf_dir.path(), invite, neighbour())
            .await
            .unwrap();
        let edge_id = edge.status(0).peer_id;
        let check = async {
            let mut seen = gossip
                .subscribe_and_join(topic, vec![middle])
                .await
                .unwrap();
            let unrelated = TopicId::from_bytes(*blake3::hash(&hub.network.topic).as_bytes());
            let mut other = hub.gossip.subscribe(unrelated, vec![]).await.unwrap();
            let mut outside = gossip
                .subscribe_and_join(unrelated, vec![middle])
                .await
                .unwrap();
            let fake = Offer {
                cpu_millicores: Some(13),
                ..Default::default()
            };
            outside
                .broadcast_neighbors(offer::encode(&fake).into())
                .await
                .unwrap();
            while !matches!(other.next().await.unwrap().unwrap(), Event::Received(_)) {}
            std::fs::write(
                leaf_dir.path().join("offer.json"),
                r#"{"cpu_millicores":7}"#,
            )
            .unwrap();
            loop {
                let status = hub.status(0);
                if status
                    .neighbours
                    .get(&edge_id)
                    .and_then(Option::as_ref)
                    .is_some_and(|offer| offer.cpu_millicores == Some(7))
                {
                    assert_eq!(status.neighbours.get(&observer_id.to_string()), Some(&None));
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            std::fs::write(dir.path().join("offer.json"), r#"{"cpu_millicores":11}"#).unwrap();
            loop {
                match seen.next().await.unwrap().unwrap() {
                    Event::NeighborUp(id) => assert_eq!(id, middle),
                    Event::Received(message) => {
                        assert_eq!(message.scope, DeliveryScope::Neighbors);
                        assert_eq!(message.delivered_from, middle);
                        let offer = offer::decode(&message.content).unwrap();
                        assert!(!matches!(offer.cpu_millicores, Some(7 | 13)));
                        if offer.cpu_millicores == Some(11) {
                            break;
                        }
                    }
                    _ => panic!("lost the middle peer"),
                }
            }
        };
        tokio::select! {
            result = hub.exchange(dir.path()) => panic!("hub exited: {result:?}"),
            result = edge.exchange(leaf_dir.path()) => panic!("leaf exited: {result:?}"),
            _ = check => {}
        }
    })
    .await
    .unwrap();
}

fn attach(peer: &Arc<Discovery>, store: Store) -> Arc<CrawlStore> {
    let store = Arc::new(
        CrawlStore::new(
            store,
            parse_program::parse_program(Default::default()),
            Readers::new(),
        )
        .with_network(peer.clone()),
    );
    peer.replication.writer.set(Arc::downgrade(&store)).unwrap();
    store
}

#[tokio::test]
async fn a_hundred_offers_need_no_dial_for_local_or_cached_space_and_one_lookup_otherwise() {
    use iroh::{EndpointAddr, endpoint::BeforeConnectOutcome};
    use owc_crawl::archival::Archival;

    #[derive(Debug)]
    struct Dials(Arc<Mutex<Vec<EndpointId>>>);

    impl EndpointHooks for Dials {
        async fn before_connect(&self, addr: &EndpointAddr, _: &[u8]) -> BeforeConnectOutcome {
            self.0.lock().unwrap().push(addr.id);
            BeforeConnectOutcome::Reject
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let dials = Arc::default();
    let endpoint = Endpoint::builder(presets::Minimal).hooks(Dials(Arc::clone(&dials)));
    let a = Arc::new(
        Discovery::with_builder(dir.path(), Network::new(None).unwrap(), endpoint)
            .await
            .unwrap(),
    );
    let store = attach(&a, Store::open(dir.path()).unwrap());
    let offer = |space| {
        Some((
            Instant::now(),
            Offer {
                offered_roles: vec!["storage:archive".into()],
                disk_bytes: Some(space),
                ..Default::default()
            },
        ))
    };
    let ids: Vec<_> = (0..100).map(|_| SecretKey::generate().public()).collect();
    for &id in &ids {
        a.neighbours().direct.insert(id, offer(1));
    }
    let (_cancel, active) = tokio::sync::watch::channel(owc_crawl::Signal::Running);
    let crawl = async || {
        crawl_shared(
            &owc_fetcher::Fetcher::new(),
            &store,
            dir.path(),
            &CrawlRequest {
                pattern: Pattern::parse("http://127.0.0.1/").unwrap(),
                from: None,
                limit: 1,
            },
            active.clone(),
            &owc_logs::Logs::default(),
            |_| {},
        )
        .await
    };
    let busy = a
        .replication
        .admit(replication::ARCHIVE, 8192)
        .await
        .unwrap();
    let mut local = std::pin::pin!(crawl());
    assert!(futures::poll!(&mut local).is_pending());
    assert!(dials.lock().unwrap().is_empty());
    assert!(store.with_store(|s| s.parts()).is_empty());
    drop(busy);
    local.await.unwrap();
    assert_eq!(store.with_store(|s| s.verify()).unwrap(), 1);
    assert!(dials.lock().unwrap().is_empty());
    fs::write(dir.path().join("offer.json"), r#"{"disk_bytes":0}"#).unwrap();
    a.neighbours().direct.insert(ids[75], offer(1 << 20));
    assert_eq!(a.destination(8192).await, Some(ids[75].into()));
    assert!(dials.lock().unwrap().is_empty());
    a.neighbours().direct.insert(ids[75], offer(1));
    assert!(
        crawl()
            .await
            .unwrap_err()
            .to_string()
            .contains("no peer offers")
    );
    assert_eq!(dials.lock().unwrap().len(), 1);
    assert_eq!(store.with_store(|s| s.verify()).unwrap(), 1);
}

#[tokio::test]
async fn a_suggested_receiver_can_confirm_a_lost_reply_after_the_fetcher_restarts()
-> anyhow::Result<()> {
    use owc_crawl::{CrawlOutcome, file::CrawlFile};
    use owc_store::ArchivePolicy;

    #[derive(Debug)]
    struct Transfer {
        source: std::path::PathBuf,
        receiver: EndpointId,
        connection: Arc<Mutex<Option<Connection>>>,
    }

    impl EndpointHooks for Transfer {
        async fn after_handshake(&self, conn: &Connection) -> AfterHandshakeOutcome {
            if conn.remote_id() == self.receiver {
                let file = CrawlFile::all(&self.source).unwrap().pop().unwrap();
                let db = rusqlite::Connection::open(
                    self.source
                        .join("crawls")
                        .join(format!("{}.sqlite", file.id)),
                )
                .unwrap();
                let staged: Vec<u8> = db
                    .query_row(
                        "SELECT checking FROM pages WHERE checking IS NOT NULL",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                let page = owc_crawl::work::ResultPage::decode(&staged).unwrap();
                assert!(
                    matches!(page.visit.archive, owc_crawl::work::Archive::Unconfirmed(peer) if peer.id==self.receiver)
                );
                *self.connection.lock().unwrap() = Some(conn.clone());
            }
            AfterHandshakeOutcome::Accept
        }
    }

    let hub_dir = tempfile::tempdir()?;
    let a_dir = tempfile::tempdir()?;
    let b_dir = tempfile::tempdir()?;
    for dir in [&hub_dir, &a_dir] {
        fs::write(dir.path().join("offer.json"), r#"{"disk_bytes":0}"#)?;
    }
    let hub = Discovery::with_builder(
        hub_dir.path(),
        Network::new(None).unwrap(),
        Endpoint::builder(presets::Minimal),
    )
    .await
    .unwrap();
    let invite = hub.invite();
    let join = || Network::join(&invite).unwrap();
    let b = Arc::new(
        Discovery::with_builder(b_dir.path(), join(), Endpoint::builder(presets::Minimal))
            .await
            .unwrap(),
    );
    let receiver = b.router.endpoint().id();
    let connection = Arc::default();
    let middle = hub.router.endpoint().addr();
    let a = Endpoint::builder(presets::Minimal)
        .address_lookup(MemoryLookup::from_endpoint_info([middle]))
        .hooks(Transfer {
            source: a_dir.path().to_owned(),
            receiver,
            connection: Arc::clone(&connection),
        });
    let a = Arc::new(
        Discovery::with_builder(a_dir.path(), join(), a)
            .await
            .unwrap(),
    );
    a.own.lock().unwrap().ip_country = Some("FI".into());
    let fetcher = attach(&a, Store::open(a_dir.path())?);
    let mut store = Store::open_with(
        b_dir.path(),
        ArchivePolicy {
            max_age: Duration::ZERO,
            ..Default::default()
        },
    )?;
    store.on_deadline(move |deadline| {
        if deadline.is_none()
            && let Some(conn) = connection.lock().unwrap().take()
        {
            conn.close(1u8.into(), b"lost receipt");
        }
    });
    let archive = attach(&b, store);
    let _contact = hub
        .router
        .endpoint()
        .connect(b.router.endpoint().addr(), replication::ALPN)
        .await?;
    a.neighbours()
        .direct
        .insert(hub.router.endpoint().id(), None);
    hub.neighbours()
        .direct
        .insert(receiver, Some((Instant::now(), b.status(0).offer)));
    let (_cancel, active) = tokio::sync::watch::channel(owc_crawl::Signal::Running);
    let server = test_server::TestServer::start().await;
    let request = CrawlRequest {
        pattern: Pattern::parse(&format!("http://*.test:{}/terms", server.main))?,
        from: Some(url::Url::parse(&format!(
            "http://size.test:{}/terms",
            server.main
        ))?),
        limit: 1,
    };
    let crawl = async |store: &CrawlStore| {
        crawl_shared(
            &server.fetcher(),
            store,
            a_dir.path(),
            &request,
            active.clone(),
            &owc_logs::Logs::default(),
            |_| {},
        )
        .await
    };
    let error = crawl(&fetcher).await.unwrap_err();
    assert!(error.to_string().contains("archive unconfirmed"), "{error}");
    let saved = archive
        .with_store(|s| s.captures(&s.parts()[0]))?
        .pop()
        .unwrap();
    assert_eq!(
        saved.document.as_deref(),
        Some(b"<h2>Cancellation</h2>".as_slice())
    );
    assert_eq!(
        saved.record.fetch_country,
        Some(("FI".into(), "dbip-country-lite".into()))
    );
    drop(fetcher);
    a.shutdown().await;
    hub.shutdown().await;
    let restarted = Arc::new(
        Discovery::with_builder(a_dir.path(), join(), Endpoint::builder(presets::Minimal))
            .await
            .unwrap(),
    );
    let fetcher = attach(&restarted, Store::open(a_dir.path())?);
    let CrawlOutcome::Finished(report) = crawl(&fetcher).await? else {
        panic!("cancelled")
    };
    assert_eq!(report.crawl, saved.record.crawl);
    assert_eq!(report.captured, 1);
    assert_eq!(server.log().await.len(), 1);
    assert_eq!(archive.with_store(|s| s.verify())?, 1);
    Ok(())
}

#[tokio::test]
async fn removing_a_peer_closes_live_connections_and_rejects_new_ones_after_restart()
-> anyhow::Result<()> {
    use crate::network::Membership;
    use iroh::endpoint::ConnectionError;

    let laptop = tempfile::tempdir()?;
    let vps = tempfile::tempdir()?;
    Network::new(None).unwrap().initialise(laptop.path())?;
    let start = async |dir: &Path| {
        let (saved, key) = Membership::load(dir).unwrap();
        Discovery::start(dir, saved.network, key).await.unwrap()
    };
    let first = start(laptop.path()).await;
    Network::join(&first.invite())
        .unwrap()
        .initialise_fleet(vps.path(), owc_keys::FleetSecret::load(laptop.path())?)?;
    let second = start(vps.path()).await;
    let endpoint = second.router.endpoint();
    let id = endpoint.id();
    let addr = first.router.endpoint().addr();
    let gossip = endpoint.connect(addr.clone(), GOSSIP_ALPN).await?;
    let archive = endpoint.connect(addr, replication::ALPN).await?;
    let rejected = async |conn: Connection| {
        let reason = timeout(Duration::from_secs(3), conn.closed())
            .await
            .unwrap();
        assert!(
            matches!(&reason, ConnectionError::ApplicationClosed(close) if close.reason == b"removed peer ID"[..]),
            "{reason:?}"
        );
    };
    timeout(Duration::from_secs(3), async {
        while first.replication.fleets.fleet_id(id).is_none() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    first.replication.fleets.remove(id)?;
    rejected(gossip).await;
    rejected(archive).await;
    first.shutdown().await;
    second.shutdown().await;
    let restarted = start(laptop.path()).await;
    let removed = Endpoint::builder(presets::Minimal)
        .secret_key(owc_keys::load(vps.path())?)
        .bind()
        .await?;
    for alpn in [GOSSIP_ALPN, replication::ALPN] {
        let conn = removed
            .connect(restarted.router.endpoint().addr(), alpn)
            .await?;
        rejected(conn).await;
    }
    Ok(())
}

#[tokio::test]
async fn the_network_secret_alone_does_not_admit_a_gossip_connection() -> anyhow::Result<()> {
    use iroh::endpoint::ConnectionError;

    let dir = tempfile::tempdir()?;
    let saved = Network::new(None).unwrap().initialise(dir.path())?;
    let key = saved.network.membership_key();
    let peer = Discovery::start(dir.path(), saved.network, owc_keys::load(dir.path())?)
        .await
        .unwrap();
    let unbound = Endpoint::bind(presets::Minimal).await?;
    let conn = unbound
        .connect(peer.router.endpoint().addr(), GOSSIP_ALPN)
        .await?;
    let (mut out, mut input) = conn.open_bi().await?;
    let mut session = [0; 32];
    conn.export_keying_material(&mut session, GOSSIP_ALPN, b"network membership")
        .unwrap();
    let mut mac = blake3::Hasher::new_keyed(&key);
    out.write_all(mac.update(&session).update(&[1]).finalize().as_bytes())
        .await?;
    timeout(Duration::from_secs(3), input.read_exact(&mut [0; 32])).await??;
    let stolen = serde_json::to_vec(&peer.replication.fleets.own)?;
    out.write_all(&(stolen.len() as u16).to_be_bytes()).await?;
    out.write_all(&stolen).await?;
    let reason = timeout(Duration::from_secs(3), conn.closed()).await?;
    assert!(
        matches!(&reason, ConnectionError::ApplicationClosed(close) if close.reason == b"invalid network or fleet binding"[..]),
        "{reason:?}"
    );
    assert_eq!(peer.status(0).fleet_ids.len(), 1);
    Ok(())
}
