use std::sync::Mutex;

use iroh::endpoint::{AfterHandshakeOutcome, BeforeConnectOutcome, Connection, EndpointHooks};
use tokio::time::timeout;

use super::*;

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
async fn status_lists_only_neighbours_even_when_the_board_has_all_three_reports() {
    timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir().unwrap();
        let leaf_dir = tempfile::tempdir().unwrap();
        let network = Network::new(None).unwrap();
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
            Network::join(&hub.invite()).unwrap().network,
            neighbour(),
        )
        .await
        .unwrap();
        let invite = Network::join(&hub.invite()).unwrap().network;
        assert_eq!(
            serde_json::to_value(&invite).unwrap(),
            serde_json::json!({
                "topic": hub.network.topic,
                "name": hub.network.name,
                "bootstrap": invite.bootstrap,
            })
        );
        let edge = Discovery::with_builder(leaf_dir.path(), invite, neighbour())
            .await
            .unwrap();
        let check = async {
            loop {
                let board = observer.running_peer.network_view();
                if board.reports.len() == 3 {
                    let status = observer.status(0);
                    let id = middle.to_string();
                    let report = board.reports.iter().find(|r| r.peer_id == id).unwrap();
                    assert_eq!(status.neighbours, BTreeMap::from([(id, Some(report.contribution.clone()))]));
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            result = hub.exchange(dir.path()) => panic!("hub exited: {result:?}"),
            result = edge.exchange(leaf_dir.path()) => panic!("leaf exited: {result:?}"),
            result = observer.exchange(observer_dir.path()) => panic!("observer exited: {result:?}"),
            _ = hub.reporting() => unreachable!(),
            _ = edge.reporting() => unreachable!(),
            _ = observer.reporting() => unreachable!(),
            _ = check => {}
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn neighbours_are_direct_or_relayed_by_the_addresses_that_work() {
    use iroh::{RelayMode, tls::CaTlsConfig};
    use owc_control::reports::Connection;

    let (relays, _, _relay) = iroh::test_utils::run_relay_server().await.unwrap();
    let builder = || {
        Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Custom(relays.clone()))
            .ca_tls_config(CaTlsConfig::insecure_skip_verify())
    };
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let start = async |dir: &tempfile::TempDir, network, builder| {
        let peer = Discovery::with_builder(dir.path(), network, builder)
            .await
            .unwrap();
        peer.router.endpoint().online().await;
        peer
    };
    let hub = start(&dirs[0], Network::new(None).unwrap(), builder()).await;
    let join = || Network::join(&hub.invite()).unwrap().network;
    let open = start(&dirs[1], join(), builder()).await;
    let hidden = start(&dirs[2], join(), builder().clear_ip_transports()).await;
    let id = |peer: &Discovery| peer.router.endpoint().id().to_string();
    let expected = BTreeMap::from([
        (id(&open), Connection::Direct),
        (id(&hidden), Connection::Relayed),
    ]);
    assert!(hub.connections().await.is_empty());
    let check = timeout(Duration::from_secs(30), async {
        while hub.connections().await != expected {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    tokio::select! {
        result = hub.exchange(dirs[0].path()) => panic!("hub exited: {result:?}"),
        result = open.exchange(dirs[1].path()) => panic!("open peer exited: {result:?}"),
        result = hidden.exchange(dirs[2].path()) => panic!("hidden peer exited: {result:?}"),
        result = check => result.unwrap(),
    }
}

#[derive(Debug)]
struct Dials(Arc<Mutex<Vec<(Instant, EndpointId)>>>);

impl EndpointHooks for Dials {
    async fn before_connect(&self, addr: &EndpointAddr, _: &[u8]) -> BeforeConnectOutcome {
        self.0.lock().unwrap().push((Instant::now(), addr.id));
        BeforeConnectOutcome::Reject
    }
}

#[tokio::test(start_paused = true)]
async fn a_restart_after_a_hundred_contacts_dials_only_recent_peers_and_the_inviter() {
    use iroh_tickets::endpoint::EndpointTicket;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let dials = Arc::default();
    let builder = Endpoint::builder(presets::Minimal).hooks(Dials(Arc::clone(&dials)));
    let mut network = Network::new(None).unwrap();
    let peers: Vec<_> = (0..100)
        .map(|_| {
            EndpointAddr::new(SecretKey::generate().public())
                .with_ip_addr("127.0.0.1:9000".parse().unwrap())
        })
        .collect();
    network.bootstrap = Some(EndpointTicket::new(peers[0].clone()));
    let key = SecretKey::generate();
    let fleets = Fleets::fixture(dir, &network, &key);
    let mut contacts = Contacts::load(dir, &network, key.public());
    for peer in &peers {
        contacts.remember(dir, vec![peer.clone()], &fleets).unwrap();
    }
    let file = dir.join("iroh-contacts.json");
    #[cfg(unix)]
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(saved["recent"].as_array().unwrap().len(), 4);
    let peer = Discovery::with_builder(dir, network, builder)
        .await
        .unwrap();
    assert!(
        timeout(Duration::from_secs(130), peer.exchange(dir))
            .await
            .is_err()
    );
    assert!(peer.status(0).neighbours.is_empty());
    let attempts = dials.lock().unwrap();
    let mut counts = BTreeMap::new();
    for (_, id) in attempts.iter() {
        *counts.entry(*id).or_insert(0) += 1;
    }
    println!(
        "{} gossip dials in 130 seconds to {} distinct peers",
        attempts.len(),
        counts.len()
    );
    assert_eq!(counts.len(), 5);
    for i in [0, 96, 97, 98, 99] {
        assert!((2..=12).contains(&counts[&peers[i].id]));
    }
}

#[tokio::test(start_paused = true)]
async fn a_peer_alone_tries_all_its_contacts_every_minute_or_so() {
    use crate::network::Membership;

    for (invitations, least) in [(1, 2), (3, 1)] {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let network = Network::new(None).unwrap();
        let topic = network.topic;
        network.initialise(dir).unwrap();
        let mut saved = Membership::load(dir).unwrap().0;
        for _ in 0..invitations {
            let inviter = Endpoint::bind(presets::Minimal).await.unwrap();
            let mut network = Network::new(None).unwrap();
            network.topic = topic;
            let ranked = [(); 3].map(|()| SecretKey::generate().public());
            let invitation = network.invite(None, &inviter, ranked.to_vec());
            let newer = Network::join(&invitation).unwrap().network;
            assert!(saved.add_contacts(&newer));
            inviter.close().await;
        }
        let ids: BTreeSet<_> = saved.network.contacts().map(|addr| addr.id).collect();
        assert_eq!(ids.len(), 4 * invitations);
        let dials = Arc::default();
        let builder = Endpoint::builder(presets::Minimal).hooks(Dials(Arc::clone(&dials)));
        let peer = Discovery::with_builder(dir, saved.network, builder)
            .await
            .unwrap();
        let started = Instant::now();
        let running = timeout(Duration::from_secs(350), peer.exchange(dir)).await;
        assert!(running.is_err());
        let attempts = dials.lock().unwrap();
        for id in ids {
            let mut stretches = [0; 5];
            for (at, _) in attempts.iter().filter(|(_, dialled)| *dialled == id) {
                let stretch = (*at - started).as_secs() / 70;
                stretches[stretch.min(4) as usize] += 1;
            }
            let [first, later @ ..] = stretches;
            assert!((least..=10).contains(&first), "{stretches:?}");
            assert!(
                later.iter().all(|n| (least..=6).contains(n)),
                "{stretches:?}"
            );
        }
    }
}

#[test]
fn contact_hints_are_private_to_one_network_and_do_not_keep_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let network = Network::new(None).unwrap();
    let key = SecretKey::generate();
    let fleets = Fleets::fixture(dir, &network, &key);
    let own = key.public();
    let old = EndpointAddr::new(SecretKey::generate().public())
        .with_ip_addr("127.0.0.1:3000".parse().unwrap());
    let current = EndpointAddr::new(old.id)
        .with_ip_addr("127.0.0.1:4000".parse().unwrap())
        .with_relay_url("https://relay.example".parse().unwrap());
    let mut contacts = Contacts::load(dir, &network, own);
    let lookup = MemoryLookup::new();
    let mut ids = Vec::new();
    contacts.seed(&network, &lookup, &mut ids, &fleets);
    assert!(ids.is_empty());
    contacts.remember(dir, vec![old], &fleets).unwrap();
    contacts.seed(&network, &lookup, &mut ids, &fleets);
    assert_eq!(ids, [current.id]);
    contacts
        .remember(
            dir,
            vec![
                current
                    .clone()
                    .with_relay_url("https://user:secret@relay.example".parse().unwrap()),
            ],
            &fleets,
        )
        .unwrap();
    let path = dir.join("iroh-contacts.json");
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        saved,
        serde_json::json!({"network":network.id(), "recent":[current]})
    );
    let mut read = |net: &Network, peer| {
        Contacts::load(dir, net, peer).seed(net, &lookup, &mut ids, &fleets);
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
    struct Attempts(tokio::sync::mpsc::UnboundedSender<EndpointId>);

    impl EndpointHooks for Attempts {
        async fn before_connect(&self, addr: &EndpointAddr, alpn: &[u8]) -> BeforeConnectOutcome {
            if alpn == GOSSIP_ALPN {
                let _ = self.0.send(addr.id);
            }
            BeforeConnectOutcome::Accept
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let returning = tempfile::tempdir().unwrap();
    let unrelated = tempfile::tempdir().unwrap();
    let start = async |dir: &Path| {
        Discovery::with_builder(
            dir,
            Network::new(None).unwrap(),
            Endpoint::builder(presets::Minimal),
        )
        .await
        .unwrap()
    };
    let other = start(unrelated.path()).await;
    let back = start(returning.path()).await;
    let id = back.router.endpoint().id();
    let mut network = Network::join(&back.invite()).unwrap().network;
    network.bootstrap = None;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let peer = Discovery::with_builder(
        dir.path(),
        network,
        Endpoint::builder(presets::Minimal).hooks(Attempts(tx)),
    )
    .await
    .unwrap();
    peer.save_contacts(
        dir.path(),
        vec![
            other.router.endpoint().addr(),
            back.router.endpoint().addr(),
        ],
    )
    .await;
    let check = async {
        for _ in 0..2 {
            while rx.recv().await.unwrap() != other.router.endpoint().id() {}
            assert!(peer.status(0).neighbours.is_empty());
        }
        tokio::select! {
            result = back.exchange(returning.path()) => panic!("returning peer exited: {result:?}"),
            _ = async {
                while peer.status(0).neighbours.is_empty() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                assert_eq!(peer.status(0).neighbours, BTreeMap::from([(id.to_string(), None)]));
            } => {}
        }
    };
    tokio::select! {
        result = peer.exchange(dir.path()) => panic!("peer exited: {result:?}"),
        result = other.exchange(unrelated.path()) => panic!("other network exited: {result:?}"),
        result = timeout(Duration::from_secs(45), check) => result.unwrap()
    }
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
        Discovery::start(dir, saved.network, key, saved.solo)
            .await
            .unwrap()
    };
    let first = start(laptop.path()).await;
    Network::join(&first.invite())
        .unwrap()
        .network
        .initialise_fleet(vps.path(), owc_keys::FleetSecret::load(laptop.path())?)?;
    let second = start(vps.path()).await;
    let endpoint = second.router.endpoint();
    let id = endpoint.id();
    let addr = first.router.endpoint().addr();
    let gossip = endpoint.connect(addr.clone(), GOSSIP_ALPN).await?;
    assert_eq!(gossip.stats().frame_tx.stream, 0);
    assert_eq!(gossip.stats().frame_rx.stream, 0);
    let archive = endpoint.connect(addr, running_peer::ALPN).await?;
    let rejected = async |conn: Connection| {
        let reason = timeout(Duration::from_secs(3), conn.closed())
            .await
            .unwrap();
        assert!(
            matches!(&reason, ConnectionError::ApplicationClosed(close) if close.reason.starts_with(b"removed peer ID:")),
            "{reason:?}"
        );
    };
    timeout(Duration::from_secs(3), async {
        while first.running_peer.fleets.fleet_id(id).is_none() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    first
        .save_contacts(laptop.path(), vec![endpoint.addr()])
        .await;
    let path = laptop.path().join("iroh-contacts.json");
    assert!(fs::read_to_string(&path)?.contains(&id.to_string()));
    let removal_cannot_be_saved = rusqlite::Connection::open(vps.path().join("fleets.sqlite"))?;
    removal_cannot_be_saved.execute_batch("BEGIN IMMEDIATE")?;
    first.running_peer.fleets.remove(id)?;
    let mut bootstrap = Vec::new();
    first.contacts.lock().await.seed(
        &Network::join(&second.invite()).unwrap().network,
        &MemoryLookup::new(),
        &mut bootstrap,
        &first.running_peer.fleets,
    );
    assert!(bootstrap.is_empty());
    assert!(matches!(
        first
            .router
            .endpoint()
            .connect_with_opts(endpoint.addr(), GOSSIP_ALPN, Default::default())
            .await,
        Err(iroh::endpoint::ConnectWithOptsError::LocallyRejected { .. })
    ));
    rejected(gossip).await;
    rejected(archive).await;
    drop(removal_cannot_be_saved);
    first.shutdown().await;
    assert!(!fs::read_to_string(&path)?.contains(&id.to_string()));
    second.shutdown().await;
    let restarted = start(laptop.path()).await;
    let removed = Endpoint::builder(presets::Minimal)
        .secret_key(owc_keys::load(vps.path())?)
        .bind()
        .await?;
    for alpn in [GOSSIP_ALPN, running_peer::ALPN] {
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
    let peer = Discovery::start(
        dir.path(),
        saved.network,
        owc_keys::load(dir.path())?,
        saved.solo,
    )
    .await
    .unwrap();
    let unbound = Endpoint::bind(presets::Minimal).await?;
    let conn = unbound
        .connect(peer.router.endpoint().addr(), running_peer::ALPN)
        .await?;
    let (mut out, mut input) = conn.open_bi().await?;
    let mut session = [0; 32];
    conn.export_keying_material(&mut session, running_peer::ALPN, b"network membership")
        .unwrap();
    let mut mac = blake3::Hasher::new_keyed(&key);
    out.write_all(mac.update(&session).update(&[1]).finalize().as_bytes())
        .await?;
    timeout(Duration::from_secs(3), input.read_exact(&mut [0; 32])).await??;
    let stolen = serde_json::to_vec(&peer.running_peer.fleets.own)?;
    out.write_all(&(stolen.len() as u16).to_be_bytes()).await?;
    out.write_all(&stolen).await?;
    out.finish()?;
    timeout(Duration::from_secs(3), conn.closed()).await?;
    let conn = unbound
        .connect(peer.router.endpoint().addr(), GOSSIP_ALPN)
        .await?;
    let reason = timeout(Duration::from_secs(3), conn.closed()).await?;
    assert!(
        matches!(&reason, ConnectionError::ApplicationClosed(close) if close.reason == b"invalid gossip approval"[..]),
        "{reason:?}"
    );
    assert_eq!(peer.status(0).fleet_ids.len(), 1);
    assert!(peer.status(0).neighbours.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_new_neighbour_passes_on_the_address_of_a_peer_gossip_never_mentions()
-> anyhow::Result<()> {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let start = async |n: usize, network| {
        Discovery::with_builder(dirs[n].path(), network, Endpoint::builder(presets::Minimal))
            .await
            .unwrap()
    };
    let middle = start(0, Network::new(None).unwrap()).await;
    let joined = || Network::join(&middle.invite()).unwrap().network;
    let silent = start(1, joined()).await;
    let newcomer = start(2, joined()).await;
    let addr = silent.router.endpoint().addr();
    let id = addr.id;
    let _open = middle
        .router
        .endpoint()
        .connect(addr, running_peer::ALPN)
        .await?;
    middle.neighbours().connected(id);
    let dial = || newcomer.router.endpoint().connect(id, running_peer::ALPN);
    assert!(dial().await.is_err());
    let reached = timeout(Duration::from_secs(10), async {
        while dial().await.is_err() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    tokio::select! {
        result = middle.exchange(dirs[0].path()) => result,
        result = newcomer.exchange(dirs[2].path()) => result,
        result = reached => Ok(result?),
    }
}

#[derive(Clone, Debug, Default)]
struct Cut(Arc<Mutex<Option<BTreeMap<EndpointId, usize>>>>);

#[derive(Debug)]
struct Side(EndpointId, Cut);

impl EndpointHooks for Side {
    async fn before_connect(&self, addr: &EndpointAddr, _: &[u8]) -> BeforeConnectOutcome {
        let cut = self.1.0.lock().unwrap();
        let side = |id| cut.as_ref().and_then(|sides| sides.get(id));
        match (side(&self.0), side(&addr.id)) {
            (Some(own), Some(other)) if own != other => BeforeConnectOutcome::Reject,
            _ => BeforeConnectOutcome::Accept,
        }
    }
}

#[tokio::test]
async fn two_pairs_meet_again_after_the_only_peer_between_them_stops() {
    let network = Network::new(None).unwrap();
    let dirs = [(); 5].map(|()| tempfile::tempdir().unwrap());
    let keys: Vec<_> = dirs
        .iter()
        .map(|dir| {
            let secret = owc_keys::FleetSecret::generate(network.network_id());
            owc_keys::create(dir.path(), &secret).unwrap().public()
        })
        .collect();
    let cut = Cut::default();
    *cut.0.lock().unwrap() = Some((1..5).map(|n| (keys[n], (n - 1) / 2)).collect());
    let start = async |n: usize, mut network: Network| {
        network.test_settings.report_stay_up_seconds = 4.try_into().unwrap();
        let builder = Endpoint::builder(presets::Minimal).hooks(Side(keys[n], cut.clone()));
        Arc::new(
            Discovery::with_builder(dirs[n].path(), network, builder)
                .await
                .unwrap(),
        )
    };
    let run = |peer: &Arc<Discovery>| {
        peer.running_peer.clock.lock().unwrap().checked(0);
        let peer = peer.clone();
        tokio::spawn(async move {
            tokio::join!(peer.exchange(peer.running_peer.dir()), peer.reporting()).0
        })
    };
    let middle = start(0, network).await;
    let mut tasks = vec![run(&middle)];
    let mut peers = Vec::new();
    for n in 1..5 {
        let joined = Network::join(&middle.invite()).unwrap().network;
        let peer = start(n, joined).await;
        tasks.push(run(&peer));
        peers.push(peer);
    }
    let boards = async |count: usize| {
        timeout(Duration::from_secs(20), async {
            while peers
                .iter()
                .any(|peer| peer.running_peer.network_view().reports.len() != count)
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "expected {count} reports on every board, found {:?}",
                peers
                    .iter()
                    .map(|peer| peer.running_peer.network_view().reports.len())
                    .collect::<Vec<_>>()
            )
        })
    };
    boards(5).await;
    middle.router.endpoint().close().await;
    boards(2).await;
    *cut.0.lock().unwrap() = None;
    boards(4).await;
    for task in tasks {
        task.abort();
    }
}

#[tokio::test]
async fn startup_names_unusable_shared_files_and_says_how_to_protect_the_data() {
    for name in [
        "retiring",
        "dropping-input",
        "takeover",
        "compacting",
        "parts",
        "archive",
        "archive/writer-123",
        "pieces",
        "dispatch",
        "index",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let saved = Network::new(None).unwrap().initialise(root).unwrap();
        let file = name
            .split('/')
            .fold(root.to_path_buf(), |path, part| path.join(part));
        if name.contains('/') {
            fs::create_dir_all(root.join("archive")).unwrap();
            fs::write(root.join("archive/open-123.warc.gz"), []).unwrap();
        }
        fs::write(&file, b"broken").unwrap();
        let reason = if matches!(name, "pieces" | "dispatch" | "index") {
            Discovery::start(
                root,
                saved.network,
                owc_keys::load(root).unwrap(),
                saved.solo,
            )
            .await
            .err()
            .unwrap()
        } else {
            crate::network::Membership::open_store(root).err().unwrap()
        };
        assert!(
            reason.contains(file.to_str().unwrap())
                && reason.contains("Keep the data folder")
                && reason.contains("backup"),
            "{reason}"
        );
        let old = "Start 0.1.31 with this folder once so that it can finish, then update. Keep";
        assert_eq!(reason.contains(old), name == "compacting", "{reason}");
    }
}

#[tokio::test]
async fn routine_quic_initial_noise_is_quiet_while_admission_failures_still_warn()
-> anyhow::Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use tracing::field::{Field, Visit};
    use tracing::{Event, Metadata, Subscriber, span};

    struct CaptureAuthFailed(Arc<AtomicBool>);
    struct Matcher<'a>(&'a AtomicBool);

    impl Visit for Matcher<'_> {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                let text = format!("{value:?}");
                if text.starts_with("Ignoring connection: accepting failed:")
                    && text.contains("authentication failed")
                {
                    self.0.store(true, Ordering::Relaxed);
                }
            }
        }
    }

    impl Subscriber for CaptureAuthFailed {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
            span::Id::from_u64(1)
        }
        fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
        fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
        fn event(&self, event: &Event<'_>) {
            if event.metadata().target() == "iroh::protocol" {
                event.record(&mut Matcher(&self.0));
            }
        }
        fn enter(&self, _: &span::Id) {}
        fn exit(&self, _: &span::Id) {}
    }

    async fn send_corrupt_initials(target: std::net::SocketAddr) -> anyhow::Result<()> {
        let socket = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        for i in 0u8..64 {
            let mut packet = vec![0u8; 1200];
            packet[0] = 0xC0;
            packet[1..5].copy_from_slice(&1u32.to_be_bytes());
            packet[5] = 8;
            packet[6..14].copy_from_slice(&[0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, i]);
            packet[14] = 8;
            packet[15..23].copy_from_slice(&[0x11; 8]);
            packet[23] = 0;
            let len = (1200u16 - 26) | 0x4000;
            packet[24..26].copy_from_slice(&len.to_be_bytes());
            socket.send_to(&packet, target).await?;
        }
        Ok(())
    }

    let probe_dir = tempfile::tempdir()?;
    let probe_net = Network::new(None).unwrap().initialise(probe_dir.path())?;
    let saw_auth_failed = Arc::new(AtomicBool::new(false));
    {
        let _guard = tracing::subscriber::set_default(CaptureAuthFailed(saw_auth_failed.clone()));
        let probe = Discovery::start(
            probe_dir.path(),
            probe_net.network,
            owc_keys::load(probe_dir.path())?,
            probe_net.solo,
        )
        .await
        .unwrap();
        let udp = probe
            .endpoint()
            .bound_sockets()
            .into_iter()
            .find(|a| a.is_ipv4())
            .unwrap();
        let target = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, udp.port()));
        send_corrupt_initials(target).await?;
        timeout(Duration::from_secs(3), async {
            while !saw_auth_failed.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("corrupt QUIC Initial packets did not trigger authentication failed");
        probe.shutdown().await;
    }
    assert!(saw_auth_failed.load(Ordering::Relaxed));

    let dir = tempfile::tempdir()?;
    let saved = Network::new(None).unwrap().initialise(dir.path())?;
    let _logs = tracing::subscriber::set_default(owc_logs::subscriber(dir.path())?);
    let peer = Discovery::start(
        dir.path(),
        saved.network,
        owc_keys::load(dir.path())?,
        saved.solo,
    )
    .await
    .unwrap();
    let udp = peer
        .endpoint()
        .bound_sockets()
        .into_iter()
        .find(|a| a.is_ipv4())
        .unwrap();
    let target = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, udp.port()));
    send_corrupt_initials(target).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let warnings = owc_logs::recent(dir.path(), 50, tracing::Level::WARN)?;
    assert!(
        warnings.is_empty(),
        "expected no warnings from routine QUIC initial noise, got: {:?}",
        warnings.iter().map(|e| &e.line).collect::<Vec<_>>()
    );

    let intruder = Endpoint::bind(presets::Minimal).await?;
    let intruder_id = intruder.id().to_string();
    let gossip = intruder
        .connect(peer.endpoint().addr(), GOSSIP_ALPN)
        .await?;
    let _ = timeout(Duration::from_secs(3), gossip.closed())
        .await
        .expect("gossip close");
    let archive = intruder
        .connect(peer.endpoint().addr(), running_peer::ALPN)
        .await?;
    let (mut tx, mut rx) = archive.open_bi().await?;
    tx.write_all(&[0u8; 32]).await?;
    let _ = timeout(Duration::from_secs(3), rx.read_to_end(64)).await;
    let _ = timeout(Duration::from_secs(3), archive.closed()).await;

    timeout(Duration::from_secs(3), async {
        loop {
            let entries = owc_logs::recent(dir.path(), 50, tracing::Level::WARN).unwrap();
            let saw_gossip = entries.iter().any(|e| {
                e.line.contains(&intruder_id)
                    && e.line.contains("admission rejected")
                    && e.line.contains("unknown peer ID")
            });
            let saw_network = entries.iter().any(|e| {
                e.line.contains(&intruder_id)
                    && e.line.contains("admission rejected")
                    && e.line.contains("not a member of this network")
            });
            if saw_gossip && saw_network {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "missing admission warnings, got: {:?}",
            owc_logs::recent(dir.path(), 50, tracing::Level::WARN)
                .unwrap()
                .iter()
                .map(|e| &e.line)
                .collect::<Vec<_>>()
        )
    });
    peer.shutdown().await;
    Ok(())
}

#[test]
fn system_proxy_url_reads_http_https_credentials_and_respects_no_proxy() {
    let direct = Matcher::builder().build();
    assert_eq!(system_proxy_url_from(&direct), None);

    let with_auth = Matcher::builder()
        .https("http://priya:a%2541b%3Asec@proxy.corp:8080")
        .build();
    let parsed = system_proxy_url_from(&with_auth).unwrap();
    assert_eq!(parsed.scheme(), "http");
    assert_eq!(parsed.host_str(), Some("proxy.corp"));
    assert_eq!(parsed.port(), Some(8080));
    assert_eq!(parsed.username(), "priya");
    assert_eq!(parsed.password(), Some("a%2541b%3Asec"));

    let bypassed = Matcher::builder()
        .https("http://proxy.corp:8080")
        .no("relay.n0.iroh.link")
        .build();
    assert_eq!(system_proxy_url_from(&bypassed), None);

    let bypassed_root = Matcher::builder()
        .https("http://proxy.corp:8080")
        .no("iroh.link")
        .build();
    assert_eq!(system_proxy_url_from(&bypassed_root), None);

    let socks = Matcher::builder().https("socks5://proxy.corp:1080").build();
    assert_eq!(system_proxy_url_from(&socks), None);
}

#[tokio::test]
async fn relayed_peer_connects_through_http_connect_proxy() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use iroh::RelayMode;
    use owc_control::reports::Connection;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    let (relays, _, _relay) = iroh::test_utils::run_relay_server().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = listener.local_addr().unwrap();
    let connects = Arc::new(AtomicUsize::new(0));
    let proxy_connects = Arc::clone(&connects);
    let proxy_task = tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let connects = Arc::clone(&proxy_connects);
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(1024);
                let mut chunk = [0u8; 1024];
                let head_end = loop {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos;
                    }
                    let Ok(n) = client.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                };
                let remainder = buf.split_off(head_end + 4);
                let Ok(head) = std::str::from_utf8(&buf) else {
                    return;
                };
                let Some(line) = head.split("\r\n").next() else {
                    return;
                };
                let mut parts = line.split_whitespace();
                if parts.next() != Some("CONNECT") {
                    return;
                }
                let Some(target) = parts.next() else {
                    return;
                };
                let Ok(mut upstream) = TcpStream::connect(target).await else {
                    return;
                };
                connects.fetch_add(1, Ordering::Relaxed);
                if client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .is_err()
                {
                    return;
                }
                if !remainder.is_empty() && upstream.write_all(&remainder).await.is_err() {
                    return;
                }
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });

    let proxy_url: url::Url = format!("http://{proxy_addr}").parse().unwrap();
    let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let hub_builder = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Custom(relays.clone()))
        .ca_tls_config(CaTlsConfig::insecure_skip_verify());
    let hub = Discovery::with_builder(dirs[0].path(), Network::new(None).unwrap(), hub_builder)
        .await
        .unwrap();
    hub.router.endpoint().online().await;

    let proxied_builder = Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .relay_mode(RelayMode::Custom(relays))
        .ca_tls_config(CaTlsConfig::insecure_skip_verify())
        .proxy_url(proxy_url);
    let proxied = Discovery::with_builder(
        dirs[1].path(),
        Network::join(&hub.invite()).unwrap().network,
        proxied_builder,
    )
    .await
    .unwrap();
    proxied.router.endpoint().online().await;

    let expected = BTreeMap::from([(
        proxied.router.endpoint().id().to_string(),
        Connection::Relayed,
    )]);
    let check = timeout(Duration::from_secs(30), async {
        while hub.connections().await != expected {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    tokio::select! {
        result = hub.exchange(dirs[0].path()) => panic!("hub exited: {result:?}"),
        result = proxied.exchange(dirs[1].path()) => panic!("proxied peer exited: {result:?}"),
        result = check => result.unwrap(),
    }
    assert!(connects.load(Ordering::Relaxed) >= 1);
    hub.shutdown().await;
    proxied.shutdown().await;
    proxy_task.abort();
}
