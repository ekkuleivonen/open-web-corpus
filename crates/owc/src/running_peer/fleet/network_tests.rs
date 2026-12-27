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
