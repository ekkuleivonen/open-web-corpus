use std::{sync::atomic::Ordering, time::Duration};

use iroh::{
    Endpoint, EndpointAddr,
    endpoint::{
        AfterHandshakeOutcome, BeforeConnectOutcome, EndpointHooks, QuicTransportConfig, presets,
    },
};
use tokio::{sync::Barrier, task::JoinSet, time::timeout};

use super::*;
use crate::{discovery::Discovery, network::Network, running_peer::ALPN};

async fn wait(mut ready: impl FnMut() -> bool) {
    while !ready() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn run(tasks: &mut JoinSet<Result<()>>, peer: &Arc<Discovery>) {
    let peer = peer.clone();
    tasks.spawn(async move { peer.exchange(peer.running_peer.dir()).await });
}

fn connected(a: &Discovery, b: &Discovery) -> bool {
    [(a, b), (b, a)].into_iter().all(|(from, to)| {
        from.running_peer
            .neighbours
            .lock()
            .unwrap()
            .contains(&to.running_peer.endpoint.id())
    })
}

fn connections(peer: &Discovery, alpn: &[u8]) -> Vec<Connection> {
    peer.running_peer
        .fleets
        .state
        .lock()
        .unwrap()
        .connections
        .iter()
        .filter_map(WeakConnectionHandle::upgrade)
        .filter(|c| c.alpn() == alpn && c.close_reason().is_none())
        .collect()
}

#[tokio::test]
async fn simultaneous_dials_share_signed_reports_after_idle_request_sessions_expire() -> Result<()>
{
    #[derive(Debug)]
    struct Together(Arc<Barrier>);
    impl EndpointHooks for Together {
        async fn before_connect(&self, _: &EndpointAddr, alpn: &[u8]) -> BeforeConnectOutcome {
            if alpn == GOSSIP_ALPN {
                self.0.wait().await;
            }
            BeforeConnectOutcome::Accept
        }

        async fn after_handshake(&self, conn: &Connection) -> AfterHandshakeOutcome {
            if conn.alpn() == ALPN {
                conn.set_max_concurrent_bi_streams(32u8.into());
            }
            AfterHandshakeOutcome::Accept
        }
    }
    let barrier = Arc::new(Barrier::new(2));
    let builder = || {
        Endpoint::builder(presets::Minimal)
            .transport_config(
                QuicTransportConfig::builder()
                    .max_concurrent_bidi_streams(0u8.into())
                    .build(),
            )
            .hooks(Together(barrier.clone()))
    };
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let mut network = Network::new(None).unwrap();
    let key = SecretKey::generate();
    Fleets::fixture(second.path(), &network, &key);
    let id = key.public();
    network.bootstrap = Some(iroh_tickets::endpoint::EndpointTicket::new(id.into()));
    let lookup = iroh::address_lookup::memory::MemoryLookup::new();
    let a = Arc::new(
        Discovery::with_builder(
            first.path(),
            network,
            builder().address_lookup(lookup.clone()),
        )
        .await
        .unwrap(),
    );
    let b = Arc::new(
        Discovery::with_builder(
            second.path(),
            Network::join(&a.invite()).unwrap().network,
            builder(),
        )
        .await
        .unwrap(),
    );
    lookup.add_endpoint_info(b.running_peer.endpoint.addr());
    let mut tasks = JoinSet::new();
    run(&mut tasks, &a);
    run(&mut tasks, &b);
    timeout(Duration::from_secs(20), async {
        let requests = || {
            [
                a.running_peer.traffic.lock().unwrap().len(),
                b.running_peer.traffic.lock().unwrap().len(),
            ]
        };
        wait(|| connected(&a, &b) && requests().iter().all(|&n| n >= 2)).await;
        assert_eq!(requests(), [2, 2]);
        let sessions = connections(&a, ALPN);
        assert_eq!(sessions.len(), 2);
        let gossip = connections(&a, GOSSIP_ALPN);
        assert!(!gossip.is_empty());
        for session in sessions {
            session.closed().await;
        }
        b.running_peer.post_for_test();
        wait(|| {
            a.status(0)
                .neighbours
                .get(&id.to_string())
                .is_some_and(Option::is_some)
        })
        .await;
        assert!(gossip.iter().any(|conn| conn.close_reason().is_none()));
        for peer in [&a, &b] {
            assert!(connections(peer, ALPN).is_empty());
            let live = connections(peer, GOSSIP_ALPN);
            assert!(!live.is_empty());
            for conn in live {
                assert_eq!(conn.stats().frame_tx.max_streams_bidi, 0);
            }
        }
        assert_eq!(requests(), [2, 2]);
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_returning_laptop_retries_an_interrupted_removal_with_only_the_middle_peer_online()
-> Result<()> {
    let mut tasks = JoinSet::new();
    let start = async |dir: &Path, network| {
        Arc::new(
            Discovery::with_builder(dir, network, Endpoint::builder(presets::Minimal))
                .await
                .unwrap(),
        )
    };
    let middle_dir = tempfile::tempdir()?;
    let laptop_dir = tempfile::tempdir()?;
    let alice_dir = tempfile::tempdir()?;
    let middle = start(middle_dir.path(), Network::new(None).unwrap()).await;
    let invitation = middle.invite();
    let join = || Network::join(&invitation).unwrap().network;
    run(&mut tasks, &middle);
    let laptop = start(laptop_dir.path(), join()).await;
    run(&mut tasks, &laptop);
    let (laptop, gossip) = timeout(Duration::from_secs(20), async {
        wait(|| connected(&middle, &laptop)).await;
        let id = laptop.running_peer.endpoint.id();
        laptop.shutdown().await;
        drop(laptop);
        wait(|| !middle.running_peer.neighbours.lock().unwrap().contains(&id)).await;
        let alice = start(alice_dir.path(), join()).await;
        run(&mut tasks, &alice);
        wait(|| connected(&middle, &alice)).await;
        let fleets = &alice.running_peer.fleets;
        let target = SignedFleetBinding::new(&SecretKey::generate(), &fleets.secret);
        fleets.admit(target.peer, target)?;
        wait(|| middle.running_peer.fleets.fleet_id(target.peer).is_some()).await;
        fleets.remove(target.peer)?;
        wait(|| middle.running_peer.fleets.removed(target.peer)).await;
        alice.shutdown().await;
        drop(alice);
        let laptop = start(laptop_dir.path(), join()).await;
        assert_eq!(laptop.running_peer.endpoint.id(), id);
        let gate = laptop.running_peer.reply_gate.lock().await;
        run(&mut tasks, &laptop);
        laptop.running_peer.reached_gate.notified().await;
        wait(|| connected(&middle, &laptop)).await;
        let gossip = connections(&laptop, GOSSIP_ALPN).pop().unwrap();
        middle.running_peer.requests.pool.close(id).await?;
        laptop.running_peer.reached_gate.notified().await;
        assert!(!laptop.running_peer.fleets.removed(target.peer));
        let sent = || {
            middle
                .running_peer
                .traffic
                .lock()
                .unwrap()
                .iter()
                .filter(|(peer, _)| *peer == id)
                .count()
        };
        let before = sent();
        laptop
            .running_peer
            .lose_acceptance
            .store(true, Ordering::Relaxed);
        drop(gate);
        wait(|| laptop.running_peer.fleets.removed(target.peer) && sent() > before).await;
        assert!(!laptop.running_peer.lose_acceptance.load(Ordering::Relaxed));
        assert!(gossip.close_reason().is_none());
        assert!(connected(&middle, &laptop));
        assert_eq!(laptop.running_peer.fleets.removals().len(), 1);
        Ok::<_, anyhow::Error>((laptop, gossip))
    })
    .await??;
    timeout(
        Duration::from_secs(12),
        wait(|| connections(&middle, ALPN).is_empty() && connections(&laptop, ALPN).is_empty()),
    )
    .await?;
    let attempts = || {
        [&middle, &laptop].map(|p| {
            p.running_peer
                .requests
                .fleet_attempts
                .load(Ordering::Relaxed)
        })
    };
    let idle = attempts();
    assert!(idle.iter().all(|count| *count > 0));
    tokio::time::pause();
    for _ in 0..=updates::MAX_RETRY.as_secs() {
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(attempts(), idle);
        assert!(connections(&middle, ALPN).is_empty());
        assert!(connections(&laptop, ALPN).is_empty());
    }
    tokio::time::resume();
    assert!(gossip.close_reason().is_none());
    assert!(connected(&middle, &laptop));
    Ok(())
}

#[tokio::test]
async fn an_online_removed_peer_learns_from_signed_close_stops_reconnecting_and_persists_lock()
-> Result<()> {
    let mut tasks = JoinSet::new();
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let dir_c = tempfile::tempdir()?;
    let start = async |dir: &Path, network| {
        Arc::new(
            Discovery::with_builder(dir, network, Endpoint::builder(presets::Minimal))
                .await
                .unwrap(),
        )
    };
    let saved_a = Network::new(None).unwrap().initialise(dir_a.path())?;
    let peer_a = start(dir_a.path(), saved_a.network).await;
    let invite = peer_a.invite();
    let saved_b = Network::join(&invite)
        .unwrap()
        .network
        .initialise_fleet(dir_b.path(), FleetSecret::load(dir_a.path())?)?;
    let network_id = saved_b.network.network_id();
    let peer_b = start(dir_b.path(), saved_b.network).await;
    let peer_c = start(dir_c.path(), Network::join(&invite).unwrap().network).await;
    run(&mut tasks, &peer_a);
    run(&mut tasks, &peer_b);
    run(&mut tasks, &peer_c);
    timeout(Duration::from_secs(20), async {
        wait(|| connected(&peer_a, &peer_b) && connected(&peer_a, &peer_c)).await;
        let b_id = peer_b.running_peer.endpoint.id();
        peer_a.running_peer.fleets.remove(b_id)?;
        wait(|| peer_b.is_removed() && peer_b.status(0).neighbours.is_empty()).await;
        assert_eq!(
            peer_b.running_peer.peer_lock(),
            Some(owc_control::PeerLock::removed_from_network())
        );
        assert_eq!(peer_b.status(0).waiting(), None);
        assert!(connections(&peer_b, GOSSIP_ALPN).is_empty());
        assert!(connections(&peer_b, ALPN).is_empty());
        assert!(is_removed_on_disk(
            dir_b.path(),
            network_id,
            &owc_keys::load(dir_b.path())?
        ));
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    peer_a.shutdown().await;
    peer_b.shutdown().await;
    peer_c.shutdown().await;
    drop((peer_a, peer_b, peer_c));
    tasks.abort_all();

    let restarted = start(dir_b.path(), Network::join(&invite).unwrap().network).await;
    assert!(restarted.is_removed());
    assert_eq!(
        restarted.running_peer.peer_lock(),
        Some(owc_control::PeerLock::removed_from_network())
    );
    assert_eq!(restarted.status(0).waiting(), None);
    restarted.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn an_offline_removed_peer_learns_from_another_fleet_on_restart_and_stays_locked()
-> Result<()> {
    let mut tasks = JoinSet::new();
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let dir_c = tempfile::tempdir()?;
    let start = async |dir: &Path, network| {
        Arc::new(
            Discovery::with_builder(dir, network, Endpoint::builder(presets::Minimal))
                .await
                .unwrap(),
        )
    };
    let saved_a = Network::new(None).unwrap().initialise(dir_a.path())?;
    let peer_a = start(dir_a.path(), saved_a.network).await;
    let invite_a = peer_a.invite();
    let saved_b = Network::join(&invite_a)
        .unwrap()
        .network
        .initialise_fleet(dir_b.path(), FleetSecret::load(dir_a.path())?)?;
    let peer_b = start(dir_b.path(), saved_b.network).await;
    let peer_c = start(dir_c.path(), Network::join(&invite_a).unwrap().network).await;
    run(&mut tasks, &peer_a);
    run(&mut tasks, &peer_b);
    run(&mut tasks, &peer_c);
    let b_id = peer_b.running_peer.endpoint.id();
    let invite_c = timeout(Duration::from_secs(20), async {
        wait(|| connected(&peer_a, &peer_b) && connected(&peer_a, &peer_c)).await;
        peer_b.shutdown().await;
        drop(peer_b);
        wait(|| {
            !peer_a
                .running_peer
                .neighbours
                .lock()
                .unwrap()
                .contains(&b_id)
        })
        .await;
        peer_a.running_peer.fleets.remove(b_id)?;
        wait(|| peer_c.running_peer.fleets.removed(b_id)).await;
        let invite_c = peer_c.invite();
        peer_a.shutdown().await;
        drop(peer_a);
        Ok::<_, anyhow::Error>(invite_c)
    })
    .await??;

    let restarted = start(dir_b.path(), Network::join(&invite_c).unwrap().network).await;
    assert!(!restarted.is_removed());
    run(&mut tasks, &restarted);
    timeout(Duration::from_secs(20), async {
        wait(|| restarted.is_removed()).await;
        assert_eq!(
            restarted.running_peer.peer_lock(),
            Some(owc_control::PeerLock::removed_from_network())
        );
        assert_eq!(restarted.status(0).waiting(), None);
        assert!(restarted.status(0).neighbours.is_empty());
    })
    .await?;
    restarted.shutdown().await;
    peer_c.shutdown().await;
    drop((restarted, peer_c));
    tasks.abort_all();

    let alone = start(dir_b.path(), Network::join(&invite_c).unwrap().network).await;
    assert!(alone.is_removed());
    assert_eq!(
        alone.running_peer.peer_lock(),
        Some(owc_control::PeerLock::removed_from_network())
    );
    alone.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_peer_that_was_not_removed_ignores_forged_or_mismatched_removal_claims() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let saved = Network::new(None).unwrap().initialise(dir.path())?;
    let network_id = saved.network.network_id();
    let own_fleet = FleetSecret::load(dir.path())?;
    let peer = Arc::new(
        Discovery::with_builder(
            dir.path(),
            saved.network,
            Endpoint::builder(presets::Minimal),
        )
        .await
        .unwrap(),
    );
    let own_binding = peer.running_peer.fleets.own;

    let other_fleet = FleetSecret::generate(network_id);
    let wrong_fleet_sig = other_fleet.key.sign(&own_binding.removal());

    let sibling_key = SecretKey::generate();
    let sibling_binding = SignedFleetBinding::new(&sibling_key, &own_fleet);
    let wrong_peer_sig = own_fleet.key.sign(&sibling_binding.removal());

    let other_network_fleet = FleetSecret {
        network_id: [9; 32],
        key: own_fleet.key.clone(),
    };
    let wrong_network_binding =
        SignedFleetBinding::new(&owc_keys::load(dir.path())?, &other_network_fleet);
    let wrong_network_sig = own_fleet.key.sign(&wrong_network_binding.removal());

    let mut trailing = removal_close_reason(wrong_fleet_sig);
    trailing.push(b'0');

    let bad_reasons: Vec<Vec<u8>> = vec![
        b"removed peer ID".to_vec(),
        b"removed peer ID:not-hex".to_vec(),
        removal_close_reason(Signature::from_bytes(&[7; 64])),
        removal_close_reason(wrong_fleet_sig),
        removal_close_reason(wrong_peer_sig),
        removal_close_reason(wrong_network_sig),
        trailing,
    ];

    for reason in &bad_reasons {
        assert!(!peer.running_peer.fleets.observe_removal_close(reason).await);
        assert!(!peer.is_removed());
        assert_ne!(
            peer.running_peer.peer_lock(),
            Some(owc_control::PeerLock::removed_from_network())
        );
    }

    #[derive(Debug)]
    struct RogueReject(Vec<u8>);
    impl EndpointHooks for RogueReject {
        async fn after_handshake(&self, _conn: &Connection) -> AfterHandshakeOutcome {
            AfterHandshakeOutcome::Reject {
                error_code: 1u8.into(),
                reason: self.0.clone(),
            }
        }
    }

    for reason in [
        b"removed peer ID".to_vec(),
        removal_close_reason(wrong_fleet_sig),
    ] {
        let rogue = Endpoint::builder(presets::Minimal)
            .alpns(vec![ALPN.to_vec()])
            .hooks(RogueReject(reason))
            .bind()
            .await?;
        let _ = peer
            .running_peer
            .ask(rogue.addr(), crate::running_peer::Request::AdmitGossip)
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!peer.is_removed());
        assert_ne!(
            peer.running_peer.peer_lock(),
            Some(owc_control::PeerLock::removed_from_network())
        );
        rogue.close().await;
    }

    assert!(!is_removed_on_disk(
        dir.path(),
        network_id,
        &owc_keys::load(dir.path())?
    ));
    peer.shutdown().await;
    Ok(())
}
