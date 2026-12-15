use crate::{parse_program, test_server};
use iroh::endpoint::{AfterHandshakeOutcome, BeforeConnectOutcome, Connection, EndpointHooks};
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
        let endpoint = Endpoint::bind(presets::Minimal).await.unwrap();
        let middle = endpoint.id();
        let neighbour = || {
            Endpoint::builder(presets::Minimal)
                .address_lookup(MemoryLookup::from_endpoint_info([endpoint.addr()]))
                .hooks(Only(middle))
                .bind()
        };
        let leaf = neighbour().await.unwrap();
        let observer = neighbour().await.unwrap();
        let observer_id = observer.id();
        let gossip = Gossip::builder().spawn(observer.clone());
        let _router = Router::builder(observer)
            .accept(iroh_gossip::ALPN, gossip.clone())
            .spawn();
        let network = Network::new(None).unwrap();
        let topic = TopicId::from_bytes(network.topic);
        let hub = Discovery::with_endpoint(dir.path(), network, endpoint).unwrap();
        let invite = Network::join(&hub.invite()).unwrap();
        let edge = Discovery::with_endpoint(leaf_dir.path(), invite, leaf).unwrap();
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
                    assert_eq!(status.neighbours[&observer_id.to_string()], None);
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

#[derive(Debug)]
struct Dials(Arc<Mutex<Vec<EndpointId>>>);

impl EndpointHooks for Dials {
    async fn before_connect(&self, addr: &EndpointAddr, _: &[u8]) -> BeforeConnectOutcome {
        self.0.lock().unwrap().push(addr.id);
        BeforeConnectOutcome::Reject
    }
}

#[tokio::test(start_paused = true)]
async fn a_restart_after_a_hundred_contacts_dials_only_recent_peers_and_the_inviter() {
    use iroh_tickets::endpoint::EndpointTicket;
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let dials = Arc::default();
    let endpoint = Endpoint::builder(presets::Minimal)
        .hooks(Dials(Arc::clone(&dials)))
        .bind()
        .await
        .unwrap();
    let mut network = Network::new(None).unwrap();
    let peers: Vec<_> = (0..100)
        .map(|_| {
            EndpointAddr::new(SecretKey::generate().public())
                .with_ip_addr("127.0.0.1:9000".parse().unwrap())
        })
        .collect();
    network.bootstrap = Some(EndpointTicket::new(peers[0].clone()));
    let mut contacts = Contacts::load(dir, &network, endpoint.id());
    for peer in &peers {
        contacts.remember(dir, vec![peer.clone()]).unwrap();
    }
    let file = dir.join("iroh-contacts.json");
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(saved["recent"].as_array().unwrap().len(), 4);
    let peer = Discovery::with_endpoint(dir, network, endpoint).unwrap();
    assert!(
        timeout(Duration::from_secs(130), peer.exchange(dir))
            .await
            .is_err()
    );
    assert!(peer.status(0).neighbours.is_empty());
    let attempts = dials.lock().unwrap();
    let mut counts = BTreeMap::new();
    for id in attempts.iter() {
        *counts.entry(*id).or_insert(0) += 1;
    }
    println!(
        "{} gossip dials in 130 seconds to {} distinct peers",
        attempts.len(),
        counts.len()
    );
    assert_eq!(counts.len(), 5);
    for i in [0, 96, 97, 98, 99] {
        assert!((2..=8).contains(&counts[&peers[i].id]));
    }
}

#[tokio::test]
async fn a_hundred_offers_need_no_dial_for_local_or_cached_space_and_one_lookup_otherwise() {
    use owc_crawl::archival::Archival;

    let dir = tempfile::tempdir().unwrap();
    let dials = Arc::default();
    let endpoint = Endpoint::builder(presets::Minimal)
        .hooks(Dials(Arc::clone(&dials)))
        .bind()
        .await
        .unwrap();
    fs::write(
        dir.path().join("peer.key"),
        endpoint.secret_key().to_bytes(),
    )
    .unwrap();
    let a = Arc::new(
        Discovery::with_endpoint(dir.path(), Network::new(None).unwrap(), endpoint).unwrap(),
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
    let hub = Discovery::with_endpoint(
        hub_dir.path(),
        Network::new(None).unwrap(),
        Endpoint::bind(presets::Minimal).await?,
    )
    .unwrap();
    let invite = hub.invite();
    let join = || Network::join(&invite).unwrap();
    let b = Arc::new(
        Discovery::with_endpoint(
            b_dir.path(),
            join(),
            Endpoint::bind(presets::Minimal).await?,
        )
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
        })
        .bind()
        .await?;
    let key = a.secret_key().clone();
    fs::write(a_dir.path().join("peer.key"), key.to_bytes())?;
    let a = Arc::new(Discovery::with_endpoint(a_dir.path(), join(), a).unwrap());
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
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .bind()
        .await?;
    let restarted = Arc::new(Discovery::with_endpoint(a_dir.path(), join(), endpoint).unwrap());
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

#[test]
fn contact_hints_are_private_to_one_network_and_do_not_keep_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let network = Network::new(None).unwrap();
    let own = SecretKey::generate().public();
    let old = EndpointAddr::new(SecretKey::generate().public())
        .with_ip_addr("127.0.0.1:3000".parse().unwrap());
    let current = EndpointAddr::new(old.id)
        .with_ip_addr("127.0.0.1:4000".parse().unwrap())
        .with_relay_url("https://relay.example".parse().unwrap());
    let mut contacts = Contacts::load(dir, &network, own);
    let lookup = MemoryLookup::new();
    let mut ids = Vec::new();
    contacts.seed(&network, &lookup, &mut ids);
    assert!(ids.is_empty());
    contacts.remember(dir, vec![old]).unwrap();
    contacts.seed(&network, &lookup, &mut ids);
    assert_eq!(ids, [current.id]);
    contacts
        .remember(
            dir,
            vec![
                current
                    .clone()
                    .with_relay_url("https://user:secret@relay.example".parse().unwrap()),
            ],
        )
        .unwrap();
    let path = dir.join("iroh-contacts.json");
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        saved,
        serde_json::json!({"network":network.id(), "recent":[current]})
    );
    let mut read = |net: &Network, peer| {
        Contacts::load(dir, net, peer).seed(net, &lookup, &mut ids);
        ids.clone()
    };
    assert_eq!(read(&network, own), [current.id]);
    assert_eq!(
        lookup
            .get_endpoint_info(current.id)
            .unwrap()
            .to_endpoint_addr(),
        current
    );
    assert!(read(&network, current.id).is_empty());
    assert!(lookup.get_endpoint_info(current.id).is_none());
    assert!(read(&Network::new(None).unwrap(), own).is_empty());
    fs::write(path, b"{").unwrap();
    assert!(read(&network, own).is_empty());
}

#[tokio::test]
async fn a_cached_route_does_not_override_admission_and_an_isolated_peer_retries() {
    #[derive(Debug)]
    struct Gate(tokio::sync::mpsc::UnboundedSender<EndpointId>, EndpointId);

    impl EndpointHooks for Gate {
        async fn after_handshake(&self, conn: &Connection) -> AfterHandshakeOutcome {
            let id = conn.remote_id();
            if id == self.1 {
                let _ = self.0.send(id);
                return AfterHandshakeOutcome::Reject {
                    error_code: 1u8.into(),
                    reason: Vec::new(),
                };
            }
            AfterHandshakeOutcome::Accept
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let refused = tempfile::tempdir().unwrap();
    let returning = tempfile::tempdir().unwrap();
    let unrelated = tempfile::tempdir().unwrap();
    let other = Discovery::with_endpoint(
        unrelated.path(),
        Network::new(None).unwrap(),
        Endpoint::bind(presets::Minimal).await.unwrap(),
    )
    .unwrap();
    let network = Network::new(None).unwrap();
    let blocked = Endpoint::bind(presets::Minimal).await.unwrap();
    let allowed = Endpoint::bind(presets::Minimal).await.unwrap();
    let id = allowed.id();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let endpoint = Endpoint::builder(presets::Minimal)
        .hooks(Gate(tx, blocked.id()))
        .bind()
        .await
        .unwrap();
    let mut saved = Contacts::load(dir.path(), &network, endpoint.id());
    saved
        .remember(
            dir.path(),
            vec![
                other.router.endpoint().addr(),
                blocked.addr(),
                allowed.addr(),
            ],
        )
        .unwrap();
    let peer = Discovery::with_endpoint(dir.path(), network, endpoint).unwrap();
    let same_network = || {
        let mut joined = Network::join(&peer.invite()).unwrap();
        joined.bootstrap = None;
        joined
    };
    let denied = Discovery::with_endpoint(refused.path(), same_network(), blocked).unwrap();
    let check = async {
        for _ in 0..2 {
            assert_eq!(rx.recv().await, Some(denied.router.endpoint().id()));
            assert!(peer.status(0).neighbours.is_empty());
        }
        let back = Discovery::with_endpoint(returning.path(), same_network(), allowed).unwrap();
        tokio::select! {
            result = back.exchange(returning.path()) => panic!("returning peer exited: {result:?}"),
            _ = async {
                while peer.neighbours().offers().is_empty() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                assert_eq!(peer.neighbours().offers().keys().copied().collect::<Vec<_>>(), [id]);
            } => {}
        }
    };
    tokio::select! {
        result = peer.exchange(dir.path()) => panic!("peer exited: {result:?}"),
        result = denied.exchange(refused.path()) => panic!("refused peer exited: {result:?}"),
        result = other.exchange(unrelated.path()) => panic!("other network exited: {result:?}"),
        result = timeout(Duration::from_secs(45), check) => result.unwrap()
    }
}
