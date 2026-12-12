use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use futures::io::Cursor;
use libp2p::core::Transport;
use libp2p::core::muxing::StreamMuxerBox;
use libp2p::request_response::{self, Message, ProtocolSupport};
use libp2p::swarm::{Swarm, SwarmEvent};
use libp2p::{Multiaddr, PeerId, quic};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};

use minicbor::bytes::ByteArray;
use owc_membership::{
    ANNOUNCEMENT_LABEL, AnnouncedOffer, AnnouncementPayload, MAX_ANNOUNCEMENT_BYTES, MemberKey,
    NetworkSettings, NetworkState, PeerKey, PeerPass, RecordChange, SignedAccessRequest,
    SignedAnnouncement, SignedEnvelope, SignedMemberApproval, SignedNetworkRecord,
};

use crate::auth::{PASS_PROTOCOL, PassCodec, PassResponse};
use crate::identity::{
    format_peer_id, keypair_from_secret, parse_peer_id, public_key_bytes, wire_peer_id,
};
use crate::igd::{IgdApplied, IgdSlot, IgdTaskOutcome, MapFailure};
use crate::line::{
    ERR_INVALID, ERR_OVERLOADED, ERR_UNAUTHORIZED, LINE_PROTOCOL, LineCodec, MAX_LINE_FRAME_BYTES,
    MAX_SMALL_MESSAGE_BYTES, RESP_ERROR, RESP_FORWARDED, WireRequest, WireResponse, read_cbor,
};
use crate::membership::NetMembershipConfig;
use crate::node::{
    ConnectError, NetConfig, NetHandle, NetStatus, PortMapState, WAN_CHANGE_COOLDOWN,
    quic_multiaddr, start_with_policy,
};
use crate::policy::{DialPolicy, PublicOnly};
use crate::probe::{
    MAX_INBOUND_PER_PEER, PROBE_INVALID, PROBE_OVERLOADED, PROBE_PATH_MISMATCH, ProbeBehaviour,
};
use crate::reach::{CandidateSource, CandidateStatus, CandidateTable, IpFamily, Reach};
use crate::state_proto::{
    MAX_ITEMS_PAGE, MAX_PUSH_ITEMS, MAX_RECORDS_PAGE, News, STATE_ERR_OVERLOADED,
    STATE_ERR_UNAUTHORIZED, STATE_PROTOCOL, STATE_REQ_LET_GO, STATE_REQ_NEIGHBOUR,
    STATE_RESP_ACCEPTED, STATE_RESP_ERROR, STATE_RESP_ITEMS, STATE_RESP_SUMMARY, StateCodec,
    StateRequest, StateResponse, StateSummary,
};
use crate::work::{
    IncomingWork, MAX_ASKED_PER_PEER, MAX_WAITING_PER_PEER, MAX_WORK_BODY_BYTES, MAX_WORK_ID_BYTES,
    WORK_VERSION, WorkError, WorkMessage, WorkRequestFrame,
};

#[derive(Clone)]
struct AllowIps(HashSet<IpAddr>);

impl AllowIps {
    fn of(ips: &[&str]) -> Self {
        Self(ips.iter().map(|ip| ip.parse().unwrap()).collect())
    }
}

impl DialPolicy for AllowIps {
    fn allows(&self, ip: IpAddr) -> bool {
        self.0.contains(&ip)
    }
}

fn shared_test_membership(peer_secret: [u8; 32]) -> NetMembershipConfig {
    let owner = MemberKey::from_secret([0xA5; 32]);
    let peer = PeerKey::from_secret(peer_secret);
    let genesis =
        SignedNetworkRecord::sign_genesis(NetworkSettings::default_for("test-net"), &owner)
            .unwrap();
    let network_id = genesis.network_id();
    let approval = SignedMemberApproval::sign(network_id, owner.public(), 1, &owner);
    let pass = PeerPass::sign(&approval, peer.public(), &owner).unwrap();
    let state = NetworkState::from_genesis(genesis, approval).unwrap();
    NetMembershipConfig {
        dir: None,
        member_key: owner,
        pass: Some(pass),
        pending_request: None,
        seeds: Vec::new(),
        state,
        fetch_full_state: false,
    }
}

fn test_config(byte: u8, listen: &str, seeds: Vec<Multiaddr>) -> NetConfig {
    let secret = [byte; 32];
    let mut config = NetConfig::new(secret, shared_test_membership(secret));
    config.listen = vec![listen.parse().unwrap()];
    config.seeds = seeds;
    config.enable_igd = false;
    config.probe_tick_interval = Duration::from_millis(50);
    config.reach_recheck_interval = Duration::from_secs(30);
    config.failed_recheck_interval = Duration::from_secs(30);
    config.recheck_retry_delay = Duration::from_millis(120);
    config.inconclusive_retry_delay = Duration::from_millis(120);
    config.verifier_probe_timeout = Duration::from_millis(350);
    config.probe_request_timeout = Duration::from_millis(900);
    config.handshake_timeout = Duration::from_millis(300);
    config.seed_retry_interval = Duration::from_millis(200);
    config.max_probes_per_caller = 64;
    config.join_poll_interval = Duration::from_millis(150);
    config.compare_interval = Duration::from_secs(30);
    config
}

fn socket_addr_from_multiaddr(addr: &str) -> SocketAddr {
    let parsed: Multiaddr = addr.parse().unwrap();
    let mut ip = None;
    let mut port = None;
    for proto in parsed.iter() {
        match proto {
            libp2p::multiaddr::Protocol::Ip4(v4) => ip = Some(IpAddr::V4(v4)),
            libp2p::multiaddr::Protocol::Ip6(v6) => ip = Some(IpAddr::V6(v6)),
            libp2p::multiaddr::Protocol::Udp(p) => port = Some(p),
            _ => {}
        }
    }
    SocketAddr::new(ip.unwrap(), port.unwrap())
}

struct LocalNatRouter {
    seed_addrs: Vec<Multiaddr>,
    outside_addrs: Vec<SocketAddr>,
    forward_inbound: Arc<AtomicBool>,
    tasks: Vec<JoinHandle<()>>,
}

impl LocalNatRouter {
    async fn spawn(
        outside_ip: IpAddr,
        targets: Vec<(IpAddr, SocketAddr, PeerId)>,
        symmetric: bool,
        initial_forward_inbound: bool,
    ) -> LocalNatRouter {
        let forward_inbound = Arc::new(AtomicBool::new(initial_forward_inbound));
        let mut seed_addrs = Vec::new();
        let mut outside_addrs = Vec::new();
        let mut tasks = Vec::new();

        if symmetric {
            for (inside_ip, target_addr, target_peer) in targets {
                let inside = Arc::new(
                    UdpSocket::bind(SocketAddr::new(inside_ip, 0))
                        .await
                        .unwrap(),
                );
                let outside = Arc::new(
                    UdpSocket::bind(SocketAddr::new(outside_ip, 0))
                        .await
                        .unwrap(),
                );
                let mut seed = quic_multiaddr(inside.local_addr().unwrap());
                seed.push(libp2p::multiaddr::Protocol::P2p(target_peer));
                seed_addrs.push(seed);
                outside_addrs.push(outside.local_addr().unwrap());

                let client_addr: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));
                let inside_tx = Arc::clone(&inside);
                let outside_tx = Arc::clone(&outside);
                let client_for_out = Arc::clone(&client_addr);
                tasks.push(tokio::spawn(async move {
                    let mut buf = [0u8; 65535];
                    while let Ok((len, src)) = inside_tx.recv_from(&mut buf).await {
                        *client_for_out.lock().unwrap() = Some(src);
                        let _ = outside_tx.send_to(&buf[..len], target_addr).await;
                    }
                }));

                let inside_rx = Arc::clone(&inside);
                let outside_rx = Arc::clone(&outside);
                let client_for_in = Arc::clone(&client_addr);
                tasks.push(tokio::spawn(async move {
                    let mut buf = [0u8; 65535];
                    while let Ok((len, src)) = outside_rx.recv_from(&mut buf).await {
                        let client = *client_for_in.lock().unwrap();
                        if src == target_addr
                            && let Some(client) = client
                        {
                            let _ = inside_rx.send_to(&buf[..len], client).await;
                        }
                    }
                }));
            }
        } else {
            let outside = Arc::new(
                UdpSocket::bind(SocketAddr::new(outside_ip, 0))
                    .await
                    .unwrap(),
            );
            outside_addrs.push(outside.local_addr().unwrap());
            let client_addr: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));
            let mut target_map: HashMap<SocketAddr, Arc<UdpSocket>> = HashMap::new();

            for (inside_ip, target_addr, target_peer) in targets {
                let inside = Arc::new(
                    UdpSocket::bind(SocketAddr::new(inside_ip, 0))
                        .await
                        .unwrap(),
                );
                let mut seed = quic_multiaddr(inside.local_addr().unwrap());
                seed.push(libp2p::multiaddr::Protocol::P2p(target_peer));
                seed_addrs.push(seed);
                target_map.insert(target_addr, Arc::clone(&inside));

                let outside_tx = Arc::clone(&outside);
                let client_for_out = Arc::clone(&client_addr);
                tasks.push(tokio::spawn(async move {
                    let mut buf = [0u8; 65535];
                    while let Ok((len, src)) = inside.recv_from(&mut buf).await {
                        *client_for_out.lock().unwrap() = Some(src);
                        let _ = outside_tx.send_to(&buf[..len], target_addr).await;
                    }
                }));
            }

            let outside_rx = Arc::clone(&outside);
            let client_for_in = Arc::clone(&client_addr);
            let fwd_flag = Arc::clone(&forward_inbound);
            tasks.push(tokio::spawn(async move {
                let mut buf = [0u8; 65535];
                let mut dnat_socks: HashMap<SocketAddr, Arc<UdpSocket>> = HashMap::new();
                while let Ok((len, src)) = outside_rx.recv_from(&mut buf).await {
                    let Some(client) = *client_for_in.lock().unwrap() else {
                        continue;
                    };
                    if let Some(inside) = target_map.get(&src) {
                        let _ = inside.send_to(&buf[..len], client).await;
                    } else if let Some(existing) = dnat_socks.get(&src) {
                        let _ = existing.send_to(&buf[..len], client).await;
                    } else if fwd_flag.load(Ordering::Relaxed) {
                        let created = Arc::new(
                            UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
                                .await
                                .unwrap(),
                        );
                        let reply_in = Arc::clone(&created);
                        let reply_out = Arc::clone(&outside_rx);
                        tokio::spawn(async move {
                            let mut rbuf = [0u8; 65535];
                            while let Ok((rlen, _)) = reply_in.recv_from(&mut rbuf).await {
                                let _ = reply_out.send_to(&rbuf[..rlen], src).await;
                            }
                        });
                        dnat_socks.insert(src, Arc::clone(&created));
                        let _ = created.send_to(&buf[..len], client).await;
                    }
                }
            }));
        }

        LocalNatRouter {
            seed_addrs,
            outside_addrs,
            forward_inbound,
            tasks,
        }
    }

    fn set_forward_inbound(&self, allow: bool) {
        self.forward_inbound.store(allow, Ordering::Relaxed);
    }

    fn stop(self) {
        for task in self.tasks {
            task.abort();
        }
    }
}

async fn wait_reach(handle: &NetHandle, expected: Reach, limit: Duration) -> NetStatus {
    let mut rx = handle.subscribe();
    timeout(limit, async {
        loop {
            let status = rx.borrow_and_update().clone();
            if status.reach == expected {
                return status;
            }
            if rx.changed().await.is_err() {
                return status;
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "timed out waiting for reach {:?}, last status: {:?}",
            expected,
            handle.status()
        )
    })
}

fn owc_id_for_byte(byte: u8) -> [u8; 32] {
    public_key_bytes(&keypair_from_secret([byte; 32]).unwrap()).unwrap()
}

fn wire_id_for_byte(byte: u8) -> PeerId {
    wire_peer_id(owc_id_for_byte(byte)).unwrap()
}

async fn wait_status<F>(handle: &NetHandle, predicate: F, label: &str, limit: Duration) -> NetStatus
where
    F: Fn(&NetStatus) -> bool,
{
    let mut rx = handle.subscribe();
    timeout(limit, async {
        loop {
            let status = rx.borrow_and_update().clone();
            if predicate(&status) {
                return status;
            }
            if rx.changed().await.is_err() {
                return status;
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "timed out waiting for {label}, last status: {:?}",
            handle.status()
        )
    })
}

async fn start_verified_open_pair(
    first_byte: u8,
    second_byte: u8,
    policy: AllowIps,
) -> (NetHandle, Multiaddr, NetHandle, Multiaddr) {
    let mut cfg1 = test_config(first_byte, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    cfg1.line_maintain_interval = Duration::from_millis(100);
    let peer1 = start_with_policy(cfg1, policy.clone()).await.unwrap();
    let addr1: Multiaddr = peer1.status().listen_addresses[0].parse().unwrap();

    let mut cfg2 = test_config(
        second_byte,
        "/ip4/127.0.0.1/udp/0/quic-v1",
        vec![addr1.clone()],
    );
    cfg2.line_maintain_interval = Duration::from_millis(100);
    let peer2 = start_with_policy(cfg2, policy).await.unwrap();
    let addr2: Multiaddr = peer2.status().listen_addresses[0].parse().unwrap();

    let _ = peer1.dial(addr2.clone()).await.unwrap();
    let _ = wait_reach(&peer1, Reach::Open, Duration::from_secs(5)).await;
    let _ = wait_reach(&peer2, Reach::Open, Duration::from_secs(5)).await;
    (peer1, addr1, peer2, addr2)
}

#[tokio::test]
async fn verified_dial_back_promotes_peer_to_open() {
    let policy = AllowIps::of(&["127.0.0.1"]);

    let server = start_with_policy(
        test_config(1, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new()),
        policy.clone(),
    )
    .await
    .unwrap();
    let server_addr: Multiaddr = server.status().listen_addresses[0].parse().unwrap();

    let folder = tempfile::tempdir().unwrap();
    let mut client_config = test_config(2, "/ip4/127.0.0.1/udp/0/quic-v1", vec![server_addr]);
    client_config.diary = owc_diary::Diary::open(folder.path());
    let client = start_with_policy(client_config, policy).await.unwrap();
    let client_addr = client.status().listen_addresses[0].clone();

    let status = wait_reach(&client, Reach::Open, Duration::from_secs(5)).await;
    assert!(
        status.external_addresses.contains(&client_addr),
        "expected {client_addr} in {:?}",
        status.external_addresses
    );
    let dial_backs = diary_lines(folder.path(), "dial_back", 1).await;
    assert!(dial_backs[0].get("problem").is_none(), "{dial_backs:?}");

    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn requests_between_two_peers_are_answered_while_each_dials_the_other_back() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let held_config = |byte: u8, seeds: Vec<Multiaddr>| {
        let mut config = test_config(byte, "/ip4/127.0.0.1/udp/0/quic-v1", seeds);
        config.hold_dial_back_acks = true;
        config.verifier_probe_timeout = Duration::from_secs(10);
        config.probe_request_timeout = Duration::from_secs(10);
        config.compare_interval = Duration::from_secs(600);
        config
    };
    let first = start_with_policy(held_config(5, Vec::new()), policy.clone())
        .await
        .unwrap();
    let first_addr: Multiaddr = first.status().listen_addresses[0].parse().unwrap();
    let second = start_with_policy(held_config(6, vec![first_addr]), policy)
        .await
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while first.held_dial_back_acks().await == 0 || second.held_dial_back_acks().await == 0 {
        assert!(
            Instant::now() < deadline,
            "each peer must be dialled back by the other"
        );
        sleep(Duration::from_millis(20)).await;
    }

    for (asker, asked) in [
        (&first, wire_id_for_byte(6)),
        (&second, wire_id_for_byte(5)),
    ] {
        for _ in 0..4 {
            let answer = asker.send_raw_state(asked, StateRequest::summary()).await;
            assert!(
                matches!(&answer, Ok(response) if response.kind == STATE_RESP_SUMMARY),
                "{answer:?}"
            );
        }
    }

    second.shutdown().await.unwrap();
    first.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_peer_that_stops_while_dialling_back_leaves_no_dial_back_open() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let mut verifier_config = test_config(7, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    verifier_config.verifier_probe_timeout = Duration::from_secs(60);
    let verifier = start_with_policy(verifier_config, policy.clone())
        .await
        .unwrap();
    let verifier_addr: Multiaddr = verifier.status().listen_addresses[0].parse().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let mut asker_config = test_config(8, "/ip4/127.0.0.1/udp/0/quic-v1", vec![verifier_addr]);
    asker_config.hold_dial_back_acks = true;
    asker_config.probe_request_timeout = Duration::from_secs(60);
    asker_config.diary = owc_diary::Diary::open(folder.path());
    let asker = start_with_policy(asker_config, policy).await.unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while asker.held_dial_back_acks().await == 0 {
        assert!(
            Instant::now() < deadline,
            "the asker was never dialled back"
        );
        sleep(Duration::from_millis(20)).await;
    }
    let verifier_text = format_peer_id(&owc_id_for_byte(7));
    let connected = diary_line_where(folder.path(), |line| {
        line["what"] == "connected" && line["peer"] != verifier_text.as_str()
    })
    .await;
    let one_off = connected["peer"].clone();

    verifier.shutdown().await.unwrap();

    let disconnected = diary_line_where(folder.path(), |line| {
        line["what"] == "disconnected" && line["peer"] == one_off
    })
    .await;
    assert!(
        diary_gap(&connected, &disconnected) < Duration::from_millis(3500),
        "the dial-back outlived the shutdown of the peer that made it: {connected} {disconnected}"
    );

    asker.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_strangers_connection_carries_one_dial_back_and_is_closed() {
    let folder = tempfile::tempdir().unwrap();
    let diary = owc_diary::Diary::open(folder.path());
    let mut config = test_config(9, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    config.diary = diary.clone();
    let peer = start_with_policy(config, AllowIps::of(&["127.0.0.1"]))
        .await
        .unwrap();
    let peer_addr: Multiaddr = peer.status().listen_addresses[0].parse().unwrap();

    let keypair = libp2p::identity::Keypair::generate_ed25519();
    let transport = quic::tokio::Transport::new(quic::Config::new(&keypair))
        .map(|(peer, muxer), _| (peer, StreamMuxerBox::new(muxer)))
        .boxed();
    let mut stranger = Swarm::new(
        transport,
        ProbeBehaviour::new(),
        keypair.public().to_peer_id(),
        libp2p::swarm::Config::with_tokio_executor()
            .with_idle_connection_timeout(Duration::from_secs(30)),
    );
    stranger.dial(peer_addr).unwrap();
    let mut answers = Vec::new();
    timeout(Duration::from_secs(5), async {
        loop {
            match stranger.select_next_some().await {
                SwarmEvent::ConnectionEstablished {
                    peer_id,
                    connection_id,
                    ..
                } => {
                    for nonce in 1..=4u8 {
                        let (reply, answer) = oneshot::channel();
                        stranger.behaviour_mut().send_dialback_on_existing(
                            peer_id,
                            connection_id,
                            [nonce; 8],
                            reply,
                        );
                        answers.push(answer);
                    }
                }
                SwarmEvent::ConnectionClosed { .. } => break,
                _ => {}
            }
        }
    })
    .await
    .expect("the stranger's connection was closed");
    for answer in answers {
        assert!(!matches!(answer.await, Ok(Ok(()))));
    }

    let dial_backs: Vec<_> = diary_written(&diary, folder.path())
        .into_iter()
        .filter(|line| line["what"] == "dial_back")
        .collect();
    assert_eq!(dial_backs.len(), 1, "{dial_backs:?}");
    assert!(dial_backs[0].get("problem").is_some(), "{dial_backs:?}");

    peer.shutdown().await.unwrap();
}

#[tokio::test]
async fn blocked_dial_back_marks_connected_peer_closed() {
    let policy = AllowIps::of(&["127.0.0.1", "127.0.0.10", "127.0.0.20"]);
    let server = start_with_policy(
        test_config(3, "/ip4/127.0.0.10/udp/0/quic-v1", Vec::new()),
        policy.clone(),
    )
    .await
    .unwrap();
    let server_sock = socket_addr_from_multiaddr(&server.status().listen_addresses[0]);

    let nat = LocalNatRouter::spawn(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 20)),
        vec![(
            IpAddr::V4(Ipv4Addr::new(127, 0, 1, 10)),
            server_sock,
            wire_id_for_byte(3),
        )],
        false,
        false,
    )
    .await;

    let client = start_with_policy(
        test_config(4, "/ip4/127.0.0.30/udp/0/quic-v1", nat.seed_addrs.clone()),
        AllowIps::of(&["127.0.1.10", "127.0.0.20"]),
    )
    .await
    .unwrap();

    let status = wait_reach(&client, Reach::Closed, Duration::from_secs(5)).await;
    assert!(status.external_addresses.is_empty());

    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
    nat.stop();
}

#[tokio::test]
async fn verifier_blocks_private_and_mismatched_dial_back_before_sending_udp() {
    let canary = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::new(127, 0, 0, 2),
        0,
    )))
    .await
    .unwrap();
    let canary_multiaddr = quic_multiaddr(canary.local_addr().unwrap());

    let public_peer = start_with_policy(
        test_config(5, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new()),
        PublicOnly,
    )
    .await
    .unwrap();
    assert!(public_peer.dial(canary_multiaddr.clone()).await.is_err());
    assert!(public_peer.refused_addrs().contains(&canary_multiaddr));
    public_peer.shutdown().await.unwrap();

    let server_strict = start_with_policy(
        test_config(6, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new()),
        AllowIps::of(&[]),
    )
    .await
    .unwrap();
    let strict_addr: Multiaddr = server_strict.status().listen_addresses[0].parse().unwrap();

    let server_open = start_with_policy(
        test_config(8, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new()),
        AllowIps::of(&["127.0.0.1", "127.0.0.2"]),
    )
    .await
    .unwrap();
    let open_addr: Multiaddr = server_open.status().listen_addresses[0].parse().unwrap();

    let client = start_with_policy(
        test_config(7, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new()),
        AllowIps::of(&["127.0.0.1"]),
    )
    .await
    .unwrap();

    let invalid_resp = client
        .send_raw_probe(strict_addr, canary_multiaddr.to_string(), [1u8; 8])
        .await
        .unwrap();
    assert_eq!(invalid_resp.status, PROBE_INVALID);

    let mismatch_resp = client
        .send_raw_probe(open_addr, canary_multiaddr.to_string(), [2u8; 8])
        .await
        .unwrap();
    assert_eq!(mismatch_resp.status, PROBE_PATH_MISMATCH);

    let mut buf = [0u8; 64];
    let packet = timeout(Duration::from_millis(200), canary.recv_from(&mut buf)).await;
    assert!(
        packet.is_err(),
        "UDP canary must not receive any packet from blocked or mismatched dial-back"
    );

    client.shutdown().await.unwrap();
    server_open.shutdown().await.unwrap();
    server_strict.shutdown().await.unwrap();
}

#[tokio::test]
async fn quiet_open_line_survives_past_idle_timeout() {
    let open_policy = AllowIps::of(&["127.0.0.1"]);

    let mut cfg1 = test_config(20, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    cfg1.idle_connection_timeout = Duration::from_millis(350);
    cfg1.ping_interval = Duration::from_secs(60);
    cfg1.line_expiry = Duration::from_millis(900);
    let open1 = start_with_policy(cfg1, open_policy.clone()).await.unwrap();
    let addr1: Multiaddr = open1.status().listen_addresses[0].parse().unwrap();

    let mut cfg2 = test_config(21, "/ip4/127.0.0.1/udp/0/quic-v1", vec![addr1.clone()]);
    cfg2.idle_connection_timeout = Duration::from_secs(60);
    let open2 = start_with_policy(cfg2, open_policy.clone()).await.unwrap();
    let addr2: Multiaddr = open2.status().listen_addresses[0].parse().unwrap();
    let _ = open1.dial(addr2).await.unwrap();
    let _ = wait_reach(&open1, Reach::Open, Duration::from_secs(5)).await;
    open2.shutdown().await.unwrap();

    let mut closed_cfg = test_config(22, "/ip4/127.0.0.2/udp/0/quic-v1", vec![addr1]);
    closed_cfg.idle_connection_timeout = Duration::from_millis(350);
    closed_cfg.ping_interval = Duration::from_secs(60);
    closed_cfg.seed_retry_interval = Duration::from_secs(60);
    closed_cfg.line_renew_interval = Duration::from_millis(120);
    closed_cfg.line_maintain_interval = Duration::from_millis(100);
    closed_cfg.target_open_lines = 1;
    let closed = start_with_policy(closed_cfg, open_policy).await.unwrap();

    let _ = wait_status(
        &closed,
        |status| status.reach == Reach::Closed && status.open_lines.len() == 1,
        "closed peer with 1 open line",
        Duration::from_secs(5),
    )
    .await;

    let mut closed_rx = closed.subscribe();
    let mut open_rx = open1.subscribe();
    let watch_until = Instant::now() + Duration::from_millis(900);
    while Instant::now() < watch_until {
        let remaining = watch_until.saturating_duration_since(Instant::now());
        tokio::select! {
            changed = closed_rx.changed() => {
                changed.unwrap();
                let snapshot = closed_rx.borrow().clone();
                assert_eq!(snapshot.open_lines.len(), 1, "quiet open line dropped: {snapshot:?}");
                assert_eq!(snapshot.connected_peers, 1, "quiet line connection dropped: {snapshot:?}");
            }
            changed = open_rx.changed() => {
                changed.unwrap();
                let snapshot = open_rx.borrow().clone();
                assert_eq!(snapshot.held_lines, 1, "open peer lost held line: {snapshot:?}");
            }
            _ = sleep(remaining) => break,
        }
    }
    assert_eq!(closed.status().open_lines.len(), 1);
    assert_eq!(open1.status().held_lines, 1);

    closed.shutdown().await.unwrap();
    open1.shutdown().await.unwrap();
}

#[tokio::test]
async fn closed_peer_replaces_dropped_line_while_second_line_survives() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let (open1, addr1, open2, addr2) = start_verified_open_pair(30, 31, policy.clone()).await;

    let mut cfg3 = test_config(32, "/ip4/127.0.0.1/udp/0/quic-v1", vec![addr2.clone()]);
    cfg3.line_maintain_interval = Duration::from_millis(100);
    let open3 = start_with_policy(cfg3, policy.clone()).await.unwrap();
    let addr3: Multiaddr = open3.status().listen_addresses[0].parse().unwrap();
    let _ = wait_reach(&open3, Reach::Open, Duration::from_secs(5)).await;

    let mut closed_cfg = test_config(
        33,
        "/ip4/127.0.0.2/udp/0/quic-v1",
        vec![addr1.clone(), addr2.clone(), addr3.clone()],
    );
    closed_cfg.target_open_lines = 2;
    closed_cfg.line_maintain_interval = Duration::from_millis(100);
    closed_cfg.dial_cooldown = Duration::from_millis(100);
    let closed = start_with_policy(closed_cfg, policy).await.unwrap();

    let first_status = wait_status(
        &closed,
        |status| status.reach == Reach::Closed && status.open_lines.len() == 2,
        "2 open lines",
        Duration::from_secs(5),
    )
    .await;
    let id1 = format_peer_id(&owc_id_for_byte(30));
    let id2 = format_peer_id(&owc_id_for_byte(31));
    let id3 = format_peer_id(&owc_id_for_byte(32));
    assert_eq!(first_status.open_lines.len(), 2);

    let (drop_handle, spare_handle, drop_id, survive_id, query_addr) =
        if first_status.open_lines.contains(&id1) && first_status.open_lines.contains(&id2) {
            (open1, open3, id1, id2, addr2.clone())
        } else if first_status.open_lines.contains(&id1) && first_status.open_lines.contains(&id3) {
            (open1, open2, id1, id3, addr3.clone())
        } else {
            (open2, open1, id2, id3, addr3.clone())
        };

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut found_before = Vec::new();
    while Instant::now() < deadline {
        let lookup = spare_handle
            .client()
            .find_lines(query_addr.clone(), owc_id_for_byte(33))
            .await
            .unwrap();
        found_before = lookup.holders;
        if found_before.len() == 2 {
            assert_eq!(lookup.reach, Reach::Closed);
            break;
        }
        sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(
        found_before.len(),
        2,
        "expected both holders announced: {found_before:?}"
    );

    drop_handle.shutdown().await.unwrap();

    let after_status = wait_status(
        &closed,
        |status| {
            status.open_lines.len() == 2
                && !status.open_lines.contains(&drop_id)
                && status.open_lines.contains(&survive_id)
        },
        "replacement open line while surviving line stays up",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(after_status.open_lines.len(), 2);

    let withdraw_deadline = Instant::now() + Duration::from_secs(3);
    let mut found_after = Vec::new();
    while Instant::now() < withdraw_deadline {
        let lookup = spare_handle
            .client()
            .find_lines(query_addr.clone(), owc_id_for_byte(33))
            .await
            .unwrap();
        found_after = lookup.holders;
        let ids: HashSet<String> = found_after
            .iter()
            .map(|holder| format_peer_id(&holder.peer_id))
            .collect();
        if ids.len() == 2 && !ids.contains(&drop_id) && ids.contains(&survive_id) {
            break;
        }
        sleep(Duration::from_millis(30)).await;
    }
    let after_ids: HashSet<String> = found_after
        .iter()
        .map(|holder| format_peer_id(&holder.peer_id))
        .collect();
    assert!(
        after_ids.len() == 2 && !after_ids.contains(&drop_id) && after_ids.contains(&survive_id),
        "expected dropped holder withdrawn and replacement announced: {found_after:?}"
    );

    closed.shutdown().await.unwrap();
    spare_handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn small_message_delivered_and_forged_or_overloaded_rejected() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let (open1, addr1, open2, _addr2) = start_verified_open_pair(40, 41, policy.clone()).await;

    let mut closed_cfg = test_config(42, "/ip4/127.0.0.2/udp/0/quic-v1", vec![addr1.clone()]);
    closed_cfg.target_open_lines = 1;
    closed_cfg.max_inbox_messages = 2;
    closed_cfg.max_inbox_per_sender = 1;
    closed_cfg.line_maintain_interval = Duration::from_millis(100);
    let closed = start_with_policy(closed_cfg, policy.clone()).await.unwrap();
    let closed_addr: Multiaddr = closed.status().listen_addresses[0].parse().unwrap();

    let _ = wait_status(
        &closed,
        |status| status.reach == Reach::Closed && status.open_lines.len() == 1,
        "closed peer line registered",
        Duration::from_secs(5),
    )
    .await;

    let max_payload = vec![0xab; MAX_SMALL_MESSAGE_BYTES];
    open2
        .client()
        .send_small_message(addr1.clone(), owc_id_for_byte(42), max_payload.clone())
        .await
        .unwrap();

    let per_sender_full = open2
        .send_raw_line(
            addr1.clone(),
            WireRequest::deliver(owc_id_for_byte(42), b"second from same sender".to_vec()),
        )
        .await
        .unwrap();
    assert_eq!(per_sender_full.kind, RESP_ERROR);
    assert_eq!(per_sender_full.error_code, Some(ERR_OVERLOADED));

    let stranger = start_with_policy(
        test_config(43, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new()),
        AllowIps::of(&["127.0.0.1", "127.0.0.2"]),
    )
    .await
    .unwrap();
    stranger
        .client()
        .send_small_message(addr1, owc_id_for_byte(42), b"from second sender".to_vec())
        .await
        .unwrap();

    let inbox = closed.client().take_messages().await.unwrap();
    assert_eq!(inbox.len(), 2);
    assert_eq!(inbox[0].from, owc_id_for_byte(41));
    assert_eq!(inbox[0].payload, max_payload);
    assert_eq!(inbox[1].from, owc_id_for_byte(43));
    assert_eq!(inbox[1].payload, b"from second sender");

    let forged_msg = stranger
        .send_raw_line(
            closed_addr.clone(),
            WireRequest::incoming_message(owc_id_for_byte(41), b"forged".to_vec()),
        )
        .await
        .unwrap();
    assert_eq!(forged_msg.kind, RESP_ERROR);
    assert_eq!(forged_msg.error_code, Some(ERR_UNAUTHORIZED));

    let forged_cb = stranger
        .send_raw_line(
            closed_addr,
            WireRequest::callback_notice(
                owc_id_for_byte(41),
                vec!["/ip4/127.0.0.1/udp/4001/quic-v1".to_owned()],
            ),
        )
        .await
        .unwrap();
    assert_eq!(forged_cb.kind, RESP_ERROR);
    assert_eq!(forged_cb.error_code, Some(ERR_UNAUTHORIZED));
    assert!(closed.client().take_messages().await.unwrap().is_empty());

    stranger.shutdown().await.unwrap();
    closed.shutdown().await.unwrap();
    open2.shutdown().await.unwrap();
    open1.shutdown().await.unwrap();
}

#[tokio::test]
async fn direct_callback_connects_and_survives_holder_shutdown() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let (open1, addr1, open2, _addr2) = start_verified_open_pair(50, 51, policy.clone()).await;

    let mut closed_cfg = test_config(52, "/ip4/127.0.0.2/udp/0/quic-v1", vec![addr1.clone()]);
    closed_cfg.target_open_lines = 1;
    closed_cfg.line_maintain_interval = Duration::from_millis(100);
    let closed = start_with_policy(closed_cfg, policy).await.unwrap();

    let _ = wait_status(
        &closed,
        |status| status.reach == Reach::Closed && status.open_lines.len() == 1,
        "closed peer line registered",
        Duration::from_secs(5),
    )
    .await;

    open2
        .client()
        .request_callback(addr1, owc_id_for_byte(52))
        .await
        .unwrap();

    open1.shutdown().await.unwrap();

    let _ = wait_status(
        &closed,
        |status| status.open_lines.is_empty(),
        "holder disconnect observed",
        Duration::from_secs(5),
    )
    .await;

    open2
        .client()
        .send_direct_message(owc_id_for_byte(52), b"direct after holder died".to_vec())
        .await
        .unwrap();
    let messages = closed.client().take_messages().await.unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].from, owc_id_for_byte(51));
    assert_eq!(messages[0].payload, b"direct after holder died");

    closed.shutdown().await.unwrap();
    open2.shutdown().await.unwrap();
}

#[tokio::test]
async fn callback_filters_dual_stack_rejects_mismatched_ip_and_enforces_rate_limit() {
    let open_policy = AllowIps::of(&["127.0.0.1", "127.0.0.2"]);

    let mut cfg1 = test_config(60, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    cfg1.max_callbacks_per_caller = 1;
    let open1 = start_with_policy(cfg1, open_policy.clone()).await.unwrap();
    let addr1: Multiaddr = open1.status().listen_addresses[0].parse().unwrap();

    let mut cfg2 = test_config(61, "/ip4/127.0.0.1/udp/0/quic-v1", vec![addr1.clone()]);
    cfg2.line_maintain_interval = Duration::from_millis(100);
    let open2 = start_with_policy(cfg2, open_policy.clone()).await.unwrap();
    let addr2: Multiaddr = open2.status().listen_addresses[0].parse().unwrap();
    let _ = open1.dial(addr2.clone()).await.unwrap();
    let _ = wait_reach(&open1, Reach::Open, Duration::from_secs(5)).await;
    let _ = wait_reach(&open2, Reach::Open, Duration::from_secs(5)).await;

    let mut closed_cfg = test_config(62, "/ip4/127.0.0.3/udp/0/quic-v1", vec![addr1.clone()]);
    closed_cfg.target_open_lines = 1;
    closed_cfg.line_maintain_interval = Duration::from_millis(100);
    let closed = start_with_policy(closed_cfg, open_policy).await.unwrap();

    let _ = wait_status(
        &closed,
        |status| status.reach == Reach::Closed && status.open_lines.len() == 1,
        "closed peer line registered",
        Duration::from_secs(5),
    )
    .await;

    let canary = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::new(127, 0, 0, 2),
        0,
    )))
    .await
    .unwrap();
    let victim_addr = quic_multiaddr(canary.local_addr().unwrap()).to_string();

    let mismatched = open2
        .send_raw_line(
            addr1.clone(),
            WireRequest::request_callback(owc_id_for_byte(62), vec![victim_addr.clone()]),
        )
        .await
        .unwrap();
    assert_eq!(mismatched.kind, RESP_ERROR);
    assert_eq!(mismatched.error_code, Some(ERR_INVALID));

    let mixed = open2
        .send_raw_line(
            addr1.clone(),
            WireRequest::request_callback(
                owc_id_for_byte(62),
                vec![victim_addr, addr2.to_string()],
            ),
        )
        .await
        .unwrap();
    assert_eq!(mixed.kind, RESP_FORWARDED);

    let burst = open2
        .send_raw_line(
            addr1,
            WireRequest::request_callback(owc_id_for_byte(62), vec![addr2.to_string()]),
        )
        .await
        .unwrap();
    assert_eq!(burst.kind, RESP_ERROR);
    assert_eq!(burst.error_code, Some(ERR_OVERLOADED));

    let mut buf = [0u8; 64];
    let packet = timeout(Duration::from_millis(200), canary.recv_from(&mut buf)).await;
    assert!(
        packet.is_err(),
        "UDP canary must not receive any packet from rejected or filtered callback"
    );

    closed.shutdown().await.unwrap();
    open2.shutdown().await.unwrap();
    open1.shutdown().await.unwrap();
}

#[test]
fn parse_peer_id_rejects_non_ascii_without_panicking() {
    let multibyte = "é".repeat(32);
    assert_eq!(multibyte.len(), 64);
    assert!(parse_peer_id(&multibyte).is_err());
    assert!(parse_peer_id("zz").is_err());
}

#[tokio::test]
async fn malformed_and_oversized_line_frames_are_refused() {
    let mut empty = Cursor::new(0u32.to_be_bytes().to_vec());
    assert!(read_cbor::<WireRequest, _>(&mut empty).await.is_err());

    let mut oversized = Cursor::new(((MAX_LINE_FRAME_BYTES + 1) as u32).to_be_bytes().to_vec());
    assert!(read_cbor::<WireRequest, _>(&mut oversized).await.is_err());

    let valid = minicbor::to_vec(WireRequest::unregister_line()).unwrap();
    let mut trailing = ((valid.len() + 1) as u32).to_be_bytes().to_vec();
    trailing.extend_from_slice(&valid);
    trailing.push(0x00);
    let mut cursor = Cursor::new(trailing);
    assert!(read_cbor::<WireRequest, _>(&mut cursor).await.is_err());
}

#[tokio::test]
async fn nat_classification_single_duplicate_ip_easy_hard_and_disconnect() {
    let policy = AllowIps::of(&["127.0.0.1", "127.0.0.10", "127.0.0.11", "127.0.0.20"]);

    let obs1 = start_with_policy(
        test_config(70, "/ip4/127.0.0.10/udp/0/quic-v1", Vec::new()),
        policy.clone(),
    )
    .await
    .unwrap();
    let obs1_dup = start_with_policy(
        test_config(71, "/ip4/127.0.0.10/udp/0/quic-v1", Vec::new()),
        policy.clone(),
    )
    .await
    .unwrap();
    let obs2 = start_with_policy(
        test_config(72, "/ip4/127.0.0.11/udp/0/quic-v1", Vec::new()),
        policy.clone(),
    )
    .await
    .unwrap();

    let sock1 = socket_addr_from_multiaddr(&obs1.status().listen_addresses[0]);
    let sock1_dup = socket_addr_from_multiaddr(&obs1_dup.status().listen_addresses[0]);
    let sock2 = socket_addr_from_multiaddr(&obs2.status().listen_addresses[0]);

    let in1 = IpAddr::V4(Ipv4Addr::new(127, 0, 1, 10));
    let in2 = IpAddr::V4(Ipv4Addr::new(127, 0, 1, 11));

    let dup_nat = LocalNatRouter::spawn(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 20)),
        vec![
            (in1, sock1, wire_id_for_byte(70)),
            (in1, sock1_dup, wire_id_for_byte(71)),
        ],
        false,
        false,
    )
    .await;
    let client_dup = start_with_policy(
        test_config(
            73,
            "/ip4/127.0.0.30/udp/0/quic-v1",
            dup_nat.seed_addrs.clone(),
        ),
        AllowIps::of(&["127.0.1.10", "127.0.0.20"]),
    )
    .await
    .unwrap();
    let dup_status = wait_status(
        &client_dup,
        |s| s.connected_peers == 2 && s.reach == Reach::Closed,
        "duplicate observer IP stays Closed",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(dup_status.family_reach.v4, Reach::Closed);
    client_dup.shutdown().await.unwrap();
    dup_nat.stop();

    let easy_nat = LocalNatRouter::spawn(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 20)),
        vec![
            (in1, sock1, wire_id_for_byte(70)),
            (in2, sock2, wire_id_for_byte(72)),
        ],
        false,
        false,
    )
    .await;
    let mut easy_cfg = test_config(
        74,
        "/ip4/127.0.0.30/udp/0/quic-v1",
        vec![easy_nat.seed_addrs[0].clone()],
    );
    easy_cfg.seed_retry_interval = Duration::from_secs(60);
    let client_easy = start_with_policy(
        easy_cfg,
        AllowIps::of(&["127.0.1.10", "127.0.1.11", "127.0.0.20"]),
    )
    .await
    .unwrap();
    let _ = wait_reach(&client_easy, Reach::Closed, Duration::from_secs(5)).await;

    let _ = client_easy
        .dial(easy_nat.seed_addrs[1].clone())
        .await
        .unwrap();
    let easy_status = wait_reach(&client_easy, Reach::Easy, Duration::from_secs(5)).await;
    assert_eq!(easy_status.family_reach.v4, Reach::Easy);

    client_easy.disconnect_peer(wire_id_for_byte(72)).await;
    let after_drop = wait_reach(&client_easy, Reach::Closed, Duration::from_secs(5)).await;
    assert_eq!(after_drop.family_reach.v4, Reach::Closed);
    client_easy.shutdown().await.unwrap();
    easy_nat.stop();

    let hard_nat = LocalNatRouter::spawn(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 20)),
        vec![
            (in1, sock1, wire_id_for_byte(70)),
            (in2, sock2, wire_id_for_byte(72)),
        ],
        true,
        false,
    )
    .await;
    let client_hard = start_with_policy(
        test_config(
            75,
            "/ip4/127.0.0.30/udp/0/quic-v1",
            hard_nat.seed_addrs.clone(),
        ),
        AllowIps::of(&["127.0.1.10", "127.0.1.11", "127.0.0.20"]),
    )
    .await
    .unwrap();
    let hard_status = wait_reach(&client_hard, Reach::Hard, Duration::from_secs(5)).await;
    assert_eq!(hard_status.family_reach.v4, Reach::Hard);

    client_hard.shutdown().await.unwrap();
    hard_nat.stop();
    obs2.shutdown().await.unwrap();
    obs1_dup.shutdown().await.unwrap();
    obs1.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_second_observer_seeing_the_same_new_outside_address_after_the_cooldown_joins_its_generation()
 {
    let policy = AllowIps::of(&["127.0.0.1", "127.0.0.20", "127.0.0.21"]);
    let mut observers = Vec::new();
    let mut first_targets = Vec::new();
    let mut second_targets = Vec::new();
    for index in 0..2u8 {
        let byte = 144 + index;
        let mut config = test_config(
            byte,
            &format!("/ip4/127.0.0.{}/udp/0/quic-v1", 10 + index),
            Vec::new(),
        );
        config.handshake_timeout = Duration::from_secs(5);
        let observer = start_with_policy(config, policy.clone()).await.unwrap();
        let target = socket_addr_from_multiaddr(&observer.status().listen_addresses[0]);
        first_targets.push((
            IpAddr::V4(Ipv4Addr::new(127, 0, 1, 10 + index)),
            target,
            wire_id_for_byte(byte),
        ));
        second_targets.push((
            IpAddr::V4(Ipv4Addr::new(127, 0, 2, 10 + index)),
            target,
            wire_id_for_byte(byte),
        ));
        observers.push(observer);
    }
    let first = LocalNatRouter::spawn(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 20)),
        first_targets,
        false,
        false,
    )
    .await;
    let second = LocalNatRouter::spawn(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 21)),
        second_targets,
        false,
        false,
    )
    .await;
    let mut config = test_config(
        146,
        "/ip4/127.0.0.30/udp/0/quic-v1",
        first.seed_addrs.clone(),
    );
    config.handshake_timeout = Duration::from_secs(5);
    config.seed_retry_interval = Duration::from_secs(60);
    let client = start_with_policy(
        config,
        AllowIps::of(&[
            "127.0.0.20",
            "127.0.0.21",
            "127.0.1.10",
            "127.0.1.11",
            "127.0.2.10",
            "127.0.2.11",
        ]),
    )
    .await
    .unwrap();
    let _ = wait_reach(&client, Reach::Easy, Duration::from_secs(5)).await;

    client.dial(second.seed_addrs[0].clone()).await.unwrap();
    let _ = wait_reach(&client, Reach::Closed, Duration::from_secs(5)).await;
    sleep(WAN_CHANGE_COOLDOWN + Duration::from_millis(500)).await;
    client.dial(second.seed_addrs[1].clone()).await.unwrap();
    let _ = wait_reach(&client, Reach::Easy, Duration::from_secs(5)).await;

    client.shutdown().await.unwrap();
    first.stop();
    second.stop();
    for observer in observers {
        observer.shutdown().await.unwrap();
    }
}

struct Sightings {
    observers: Vec<NetHandle>,
    client: NetHandle,
    first_byte: u8,
}

const SEEN_A: &str = "/ip4/198.51.100.1/udp/4000/quic-v1";
const SEEN_B: &str = "/ip4/198.51.100.2/udp/4000/quic-v1";
const SEEN_C: &str = "/ip4/198.51.100.3/udp/4000/quic-v1";

impl Sightings {
    async fn start(first_byte: u8, count: u8, v6: bool) -> Sightings {
        let mut observers = Vec::new();
        let mut seeds = Vec::new();
        let mut allowed = vec![
            "198.51.100.1".to_owned(),
            "198.51.100.2".to_owned(),
            "198.51.100.3".to_owned(),
            "2001:db8::1".to_owned(),
            "2001:db8::2".to_owned(),
            "::1".to_owned(),
        ];
        for index in 0..count {
            let ip = format!("127.0.0.{}", 10 + index);
            let mut config = test_config(
                first_byte + index,
                &format!("/ip4/{ip}/udp/0/quic-v1"),
                Vec::new(),
            );
            if v6 {
                config
                    .listen
                    .push("/ip6/::1/udp/0/quic-v1".parse().unwrap());
            }
            let observer = start_with_policy(config, AllowIps::of(&["127.0.0.30", "::1"]))
                .await
                .unwrap();
            seeds.push(observer.status().listen_addresses[0].parse().unwrap());
            observers.push(observer);
            allowed.push(ip);
        }
        let mut config = test_config(first_byte + count, "/ip4/127.0.0.30/udp/0/quic-v1", seeds);
        if v6 {
            config
                .listen
                .push("/ip6/::1/udp/0/quic-v1".parse().unwrap());
        }
        let allowed: Vec<&str> = allowed.iter().map(String::as_str).collect();
        let client = start_with_policy(config, AllowIps::of(&allowed))
            .await
            .unwrap();
        wait_until_connected(&client, count.into()).await;
        Sightings {
            observers,
            client,
            first_byte,
        }
    }

    fn observer(&self, index: u8) -> PeerId {
        wire_id_for_byte(self.first_byte + index)
    }

    async fn reconnect(&self, index: u8, family: &str) {
        let mut addr: Multiaddr = self.observers[usize::from(index)]
            .status()
            .listen_addresses
            .iter()
            .find(|addr| addr.starts_with(family))
            .unwrap()
            .parse()
            .unwrap();
        addr.push(libp2p::multiaddr::Protocol::P2p(self.observer(index)));
        self.client.dial(addr).await.unwrap();
    }

    async fn see(&self, index: u8, observed: &str) -> u64 {
        self.client
            .report_observed_outbound(self.observer(index), observed.parse().unwrap())
            .await
            .unwrap()
    }

    async fn wait_v4(&self, expected: Reach) {
        wait_status(
            &self.client,
            |status| status.family_reach.v4 == expected,
            "IPv4 reach",
            Duration::from_secs(5),
        )
        .await;
    }

    fn v4(&self) -> Reach {
        self.client.status().family_reach.v4
    }

    async fn stop(self) {
        self.client.shutdown().await.unwrap();
        for observer in self.observers {
            observer.shutdown().await.unwrap();
        }
    }
}

#[tokio::test]
async fn a_first_report_on_a_connection_made_before_the_change_was_seen_joins_its_generation() {
    let world = Sightings::start(147, 2, false).await;
    world.see(0, SEEN_A).await;
    world.wait_v4(Reach::Closed).await;
    let changed = world.see(0, SEEN_B).await;
    let joined = world.see(1, SEEN_B).await;
    let reach = world.v4();
    world.stop().await;
    assert_eq!(joined, changed);
    assert_eq!(reach, Reach::Easy);
}

#[tokio::test]
async fn an_old_connection_repeating_the_old_outside_address_is_left_out() {
    let world = Sightings::start(150, 3, false).await;
    for index in 0..3 {
        world.see(index, SEEN_A).await;
    }
    world.wait_v4(Reach::Easy).await;
    world.reconnect(0, "/ip4/").await;
    world.see(0, SEEN_B).await;
    world.see(2, SEEN_A).await;
    let one_new = world.v4();
    world.reconnect(1, "/ip4/").await;
    world.see(1, SEEN_B).await;
    world.see(2, SEEN_A).await;
    let two_new = world.v4();
    world.stop().await;
    assert_eq!(one_new, Reach::Closed);
    assert_eq!(two_new, Reach::Easy);
}

#[tokio::test]
async fn an_old_connection_repeating_an_address_the_peer_changed_back_to_is_left_out() {
    let world = Sightings::start(154, 2, false).await;
    world.see(0, SEEN_A).await;
    world.see(1, SEEN_A).await;
    world.wait_v4(Reach::Easy).await;
    world.reconnect(0, "/ip4/").await;
    world.see(0, SEEN_B).await;
    sleep(WAN_CHANGE_COOLDOWN + Duration::from_millis(500)).await;
    world.reconnect(0, "/ip4/").await;
    world.see(0, SEEN_A).await;
    world.see(1, SEEN_A).await;
    let repeated = world.v4();
    world.reconnect(1, "/ip4/").await;
    world.see(1, SEEN_A).await;
    let reconnected = world.v4();
    world.stop().await;
    assert_eq!(repeated, Reach::Closed);
    assert_eq!(reconnected, Reach::Easy);
}

#[tokio::test]
async fn after_a_listener_change_neither_a_second_sighting_nor_an_old_repeat_counts() {
    let world = Sightings::start(176, 2, false).await;
    world.see(0, SEEN_A).await;
    world.see(1, SEEN_A).await;
    world.wait_v4(Reach::Easy).await;
    world.reconnect(0, "/ip4/").await;
    world.see(0, SEEN_B).await;
    let before = world.client.status().listen_addresses;
    world
        .client
        .move_listener("/ip4/127.0.0.30/udp/0/quic-v1".parse().unwrap())
        .await;
    wait_status(
        &world.client,
        |status| status.listen_addresses.len() == 1 && status.listen_addresses != before,
        "the listening socket moved",
        Duration::from_secs(5),
    )
    .await;
    sleep(WAN_CHANGE_COOLDOWN + Duration::from_millis(500)).await;
    world.reconnect(1, "/ip4/").await;
    let second = world.see(1, SEEN_B).await;
    let repeated = world.see(0, SEEN_B).await;
    let reach = world.v4();
    world.stop().await;
    assert_eq!(repeated, second);
    assert_eq!(reach, Reach::Closed);
}

#[tokio::test]
async fn a_change_back_inside_the_cooldown_does_not_hide_the_next_change() {
    let world = Sightings::start(157, 2, false).await;
    world.see(0, SEEN_A).await;
    world.see(1, SEEN_A).await;
    world.wait_v4(Reach::Easy).await;
    world.reconnect(0, "/ip4/").await;
    let changed = world.see(0, SEEN_B).await;
    world.reconnect(0, "/ip4/").await;
    let back = world.see(0, SEEN_A).await;
    sleep(WAN_CHANGE_COOLDOWN + Duration::from_millis(500)).await;
    world.reconnect(1, "/ip4/").await;
    let later = world.see(1, SEEN_B).await;
    world.stop().await;
    assert_eq!(back, changed);
    assert_eq!(later, changed + 1);
}

#[tokio::test]
async fn an_observer_changing_back_to_what_its_own_older_connection_saw_starts_a_generation() {
    let world = Sightings::start(170, 2, false).await;
    world.see(0, SEEN_A).await;
    world.see(1, SEEN_A).await;
    world.wait_v4(Reach::Easy).await;
    world.reconnect(0, "/ip4/").await;
    let changed = world.see(0, SEEN_B).await;
    world.reconnect(0, "/ip4/").await;
    world.see(0, SEEN_A).await;
    sleep(WAN_CHANGE_COOLDOWN + Duration::from_millis(500)).await;
    world.reconnect(0, "/ip4/").await;
    let later = world.see(0, SEEN_B).await;
    world.stop().await;
    assert_eq!(later, changed + 1);
}

#[tokio::test]
async fn a_second_observer_seeing_the_new_ip_on_another_port_after_the_cooldown_starts_a_generation()
 {
    let world = Sightings::start(173, 2, false).await;
    world.see(0, SEEN_A).await;
    world.see(1, SEEN_A).await;
    world.wait_v4(Reach::Easy).await;
    world.reconnect(0, "/ip4/").await;
    let changed = world.see(0, SEEN_B).await;
    sleep(WAN_CHANGE_COOLDOWN + Duration::from_millis(500)).await;
    world.reconnect(1, "/ip4/").await;
    let later = world.see(1, "/ip4/198.51.100.2/udp/4001/quic-v1").await;
    let reach = world.v4();
    world.stop().await;
    assert_eq!(later, changed + 1);
    assert_eq!(reach, Reach::Closed);
}

#[tokio::test]
async fn known_observers_reconnecting_to_different_pooled_addresses_make_the_peer_hard() {
    let world = Sightings::start(160, 2, false).await;
    world.see(0, SEEN_A).await;
    world.see(1, SEEN_A).await;
    world.wait_v4(Reach::Easy).await;
    world.reconnect(0, "/ip4/").await;
    world.see(0, SEEN_B).await;
    sleep(Duration::from_secs(1)).await;
    world.reconnect(1, "/ip4/").await;
    world.see(1, SEEN_C).await;
    let reach = world.v4();
    world.stop().await;
    assert_eq!(reach, Reach::Hard);
}

#[tokio::test]
async fn a_new_observer_seeing_an_address_first_does_not_let_later_sightings_join_the_old_generation()
 {
    let world = Sightings::start(163, 3, false).await;
    world.see(0, SEEN_A).await;
    world.see(1, SEEN_A).await;
    world.wait_v4(Reach::Easy).await;
    world.see(2, SEEN_B).await;
    let first_seen = world.v4();
    world.reconnect(0, "/ip4/").await;
    world.see(0, SEEN_B).await;
    let one_known = world.v4();
    world.reconnect(1, "/ip4/").await;
    world.see(1, SEEN_B).await;
    let two_known = world.v4();
    world.stop().await;
    assert_eq!(first_seen, Reach::Hard);
    assert_eq!(one_known, Reach::Closed);
    assert_eq!(two_known, Reach::Easy);
}

#[tokio::test]
async fn back_to_the_first_ip_on_a_new_port_with_two_observers_agreeing_is_easy() {
    let world = Sightings::start(179, 2, false).await;
    world.see(0, SEEN_A).await;
    world.see(1, SEEN_A).await;
    world.wait_v4(Reach::Easy).await;
    world.reconnect(0, "/ip4/").await;
    world.see(0, SEEN_B).await;
    let one_saw_b = world.v4();
    sleep(WAN_CHANGE_COOLDOWN + Duration::from_millis(500)).await;
    world.reconnect(0, "/ip4/").await;
    world.see(0, "/ip4/198.51.100.1/udp/4001/quic-v1").await;
    world.reconnect(1, "/ip4/").await;
    world.see(1, "/ip4/198.51.100.1/udp/4001/quic-v1").await;
    let reach = world.v4();
    world.stop().await;
    assert_eq!(one_saw_b, Reach::Closed);
    assert_eq!(reach, Reach::Easy);
}

#[tokio::test]
async fn a_change_of_the_ipv6_outside_address_leaves_the_ipv4_generation_alone() {
    let world = Sightings::start(167, 2, true).await;
    world.see(0, SEEN_A).await;
    world.see(1, SEEN_A).await;
    world.wait_v4(Reach::Easy).await;
    world.reconnect(0, "/ip6/").await;
    let before = world.see(0, "/ip6/2001:db8::1/udp/4000/quic-v1").await;
    sleep(WAN_CHANGE_COOLDOWN + Duration::from_millis(500)).await;
    let after = world.see(0, "/ip6/2001:db8::2/udp/4000/quic-v1").await;
    let reach = world.v4();
    world.stop().await;
    assert!(after > before);
    assert_eq!(reach, Reach::Easy);
}

#[tokio::test]
async fn ephemeral_probe_connections_do_not_pollute_nat_classification() {
    let verifier_policy = AllowIps::of(&["127.0.0.11", "127.0.0.12"]);
    let verifier = start_with_policy(
        test_config(80, "/ip4/127.0.0.10/udp/0/quic-v1", Vec::new()),
        verifier_policy,
    )
    .await
    .unwrap();
    let verifier_addr: Multiaddr = verifier.status().listen_addresses[0].parse().unwrap();

    let peer_a = start_with_policy(
        test_config(
            81,
            "/ip4/127.0.0.11/udp/0/quic-v1",
            vec![verifier_addr.clone()],
        ),
        AllowIps::of(&["127.0.0.10", "127.0.0.11"]),
    )
    .await
    .unwrap();
    let peer_b = start_with_policy(
        test_config(82, "/ip4/127.0.0.12/udp/0/quic-v1", vec![verifier_addr]),
        AllowIps::of(&["127.0.0.10", "127.0.0.12"]),
    )
    .await
    .unwrap();

    let _ = wait_reach(&peer_a, Reach::Open, Duration::from_secs(5)).await;
    let _ = wait_reach(&peer_b, Reach::Open, Duration::from_secs(5)).await;
    sleep(Duration::from_millis(250)).await;

    let v_status = verifier.status();
    assert_eq!(
        v_status.reach,
        Reach::Unknown,
        "verifier must not classify NAT from its ephemeral dialback connections: {v_status:?}"
    );
    assert_eq!(v_status.connected_peers, 2);

    peer_b.shutdown().await.unwrap();
    peer_a.shutdown().await.unwrap();
    verifier.shutdown().await.unwrap();
}

#[tokio::test]
async fn dual_stack_pinning_and_inconclusive_errors_never_demote_open() {
    let policy = AllowIps::of(&["127.0.0.1", "::1"]);
    let mut server_cfg = test_config(90, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    server_cfg
        .listen
        .push("/ip6/::1/udp/0/quic-v1".parse().unwrap());
    server_cfg.max_probes_per_caller = 2;
    let server = start_with_policy(server_cfg, policy.clone()).await.unwrap();
    let server_addrs: Vec<Multiaddr> = server
        .status()
        .listen_addresses
        .iter()
        .map(|s| s.parse().unwrap())
        .collect();
    assert_eq!(server_addrs.len(), 2);

    let mut client_cfg = test_config(91, "/ip4/127.0.0.1/udp/0/quic-v1", server_addrs.clone());
    client_cfg
        .listen
        .push("/ip6/::1/udp/0/quic-v1".parse().unwrap());
    client_cfg.reach_recheck_interval = Duration::from_millis(120);
    client_cfg.recheck_retry_delay = Duration::from_millis(80);
    client_cfg.inconclusive_retry_delay = Duration::from_millis(80);
    let client = start_with_policy(client_cfg, policy).await.unwrap();

    let status = wait_status(
        &client,
        |s| s.family_reach.v4 == Reach::Open && s.family_reach.v6 == Reach::Open,
        "dual-stack v4 and v6 both open",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(status.reach, Reach::Open);

    let overloaded = client
        .send_raw_probe(
            server_addrs[0].clone(),
            client.status().listen_addresses[0].clone(),
            [9u8; 8],
        )
        .await
        .unwrap();
    assert_eq!(overloaded.status, PROBE_OVERLOADED);

    sleep(Duration::from_millis(450)).await;
    assert_eq!(
        client.status().reach,
        Reach::Open,
        "PROBE_OVERLOADED must be inconclusive and never demote Open"
    );

    server.shutdown().await.unwrap();
    sleep(Duration::from_millis(350)).await;
    assert_eq!(
        client.status().reach,
        Reach::Open,
        "observer disconnect must preserve Open instead of demoting"
    );

    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn reversed_event_order_succeeds_and_fail_success_fail_resets_counter() {
    let policy = AllowIps::of(&["127.0.0.1", "127.0.0.10", "127.0.0.11", "127.0.0.20"]);

    let mut reversed_server_cfg = test_config(100, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    reversed_server_cfg.delay_dialback_after_ok = true;
    let reversed_server = start_with_policy(reversed_server_cfg, policy.clone())
        .await
        .unwrap();
    let rev_addr: Multiaddr = reversed_server.status().listen_addresses[0]
        .parse()
        .unwrap();

    let rev_client = start_with_policy(
        test_config(101, "/ip4/127.0.0.1/udp/0/quic-v1", vec![rev_addr]),
        policy.clone(),
    )
    .await
    .unwrap();
    let _ = wait_reach(&rev_client, Reach::Open, Duration::from_secs(5)).await;
    rev_client.shutdown().await.unwrap();
    reversed_server.shutdown().await.unwrap();

    let mut obs1_cfg = test_config(102, "/ip4/127.0.0.10/udp/0/quic-v1", Vec::new());
    obs1_cfg.verifier_probe_timeout = Duration::from_millis(180);
    let obs1 = start_with_policy(obs1_cfg, policy.clone()).await.unwrap();
    let mut obs2_cfg = test_config(
        103,
        "/ip4/127.0.0.11/udp/0/quic-v1",
        vec![obs1.status().listen_addresses[0].parse().unwrap()],
    );
    obs2_cfg.verifier_probe_timeout = Duration::from_millis(180);
    let obs2 = start_with_policy(obs2_cfg, policy.clone()).await.unwrap();
    for observer in [&obs1, &obs2] {
        wait_reach(observer, Reach::Open, Duration::from_secs(5)).await;
    }
    let sock1 = socket_addr_from_multiaddr(&obs1.status().listen_addresses[0]);
    let sock2 = socket_addr_from_multiaddr(&obs2.status().listen_addresses[0]);

    let nat = LocalNatRouter::spawn(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 20)),
        vec![
            (
                IpAddr::V4(Ipv4Addr::new(127, 0, 1, 10)),
                sock1,
                wire_id_for_byte(102),
            ),
            (
                IpAddr::V4(Ipv4Addr::new(127, 0, 1, 11)),
                sock2,
                wire_id_for_byte(103),
            ),
        ],
        false,
        true,
    )
    .await;

    let mut client_cfg = test_config(104, "/ip4/127.0.0.30/udp/0/quic-v1", nat.seed_addrs.clone());
    client_cfg.reach_recheck_interval = Duration::from_millis(350);
    client_cfg.recheck_retry_delay = Duration::from_millis(550);
    client_cfg.failed_recheck_interval = Duration::from_millis(250);
    let client = start_with_policy(
        client_cfg,
        AllowIps::of(&["127.0.1.10", "127.0.1.11", "127.0.0.20"]),
    )
    .await
    .unwrap();

    let _ = wait_reach(&client, Reach::Open, Duration::from_secs(5)).await;

    nat.set_forward_inbound(false);
    sleep(Duration::from_millis(620)).await;
    assert_eq!(
        client.status().reach,
        Reach::Open,
        "first failure must not withdraw Open immediately"
    );

    nat.set_forward_inbound(true);
    sleep(Duration::from_millis(650)).await;
    assert_eq!(client.status().reach, Reach::Open);

    nat.set_forward_inbound(false);
    sleep(Duration::from_millis(550)).await;
    assert_eq!(
        client.status().reach,
        Reach::Open,
        "success must have reset consecutive failure counter"
    );

    let demoted = wait_reach(&client, Reach::Easy, Duration::from_secs(5)).await;
    assert!(demoted.external_addresses.is_empty());

    nat.set_forward_inbound(true);
    let recovered = wait_reach(&client, Reach::Open, Duration::from_secs(5)).await;
    assert!(!recovered.external_addresses.is_empty());

    client.shutdown().await.unwrap();
    obs2.shutdown().await.unwrap();
    obs1.shutdown().await.unwrap();
    nat.stop();
}

#[tokio::test]
async fn spoofed_probe_ok_and_preexisting_inbound_dialback_rejected_and_limits_enforced() {
    let policy = AllowIps::of(&["127.0.0.1"]);

    let mut spoof_cfg = test_config(110, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    spoof_cfg.spoof_probe_ok = true;
    let spoof_server = start_with_policy(spoof_cfg, policy.clone()).await.unwrap();
    let spoof_addr: Multiaddr = spoof_server.status().listen_addresses[0].parse().unwrap();

    let spoof_client = start_with_policy(
        test_config(111, "/ip4/127.0.0.1/udp/0/quic-v1", vec![spoof_addr]),
        policy.clone(),
    )
    .await
    .unwrap();
    sleep(Duration::from_millis(800)).await;
    assert_ne!(
        spoof_client.status().reach,
        Reach::Open,
        "spoofed PROBE_OK without fresh dialback must never promote to Open"
    );
    spoof_client.shutdown().await.unwrap();
    spoof_server.shutdown().await.unwrap();

    let mut reuse_cfg = test_config(112, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    reuse_cfg.dialback_on_existing = true;
    let reuse_server = start_with_policy(reuse_cfg, policy.clone()).await.unwrap();
    let reuse_addr: Multiaddr = reuse_server.status().listen_addresses[0].parse().unwrap();

    let mut reuse_client_cfg = test_config(113, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    reuse_client_cfg.probe_request_timeout = Duration::from_millis(600);
    let reuse_client = start_with_policy(reuse_client_cfg, policy.clone())
        .await
        .unwrap();
    let client_addr: Multiaddr = reuse_client.status().listen_addresses[0].parse().unwrap();

    let _ = reuse_server.dial(client_addr).await.unwrap();
    sleep(Duration::from_millis(100)).await;
    let _ = reuse_client.dial(reuse_addr).await.unwrap();
    sleep(Duration::from_millis(900)).await;
    assert_ne!(
        reuse_client.status().reach,
        Reach::Open,
        "dialback over pre-existing inbound connection must be rejected"
    );
    reuse_client.shutdown().await.unwrap();
    reuse_server.shutdown().await.unwrap();

    let limit_server = start_with_policy(
        test_config(114, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new()),
        AllowIps::of(&[]),
    )
    .await
    .unwrap();
    let limit_addr: Multiaddr = limit_server.status().listen_addresses[0].parse().unwrap();
    let limit_peer = wire_id_for_byte(114);

    let limit_client = start_with_policy(
        test_config(115, "/ip4/127.0.0.2/udp/0/quic-v1", Vec::new()),
        AllowIps::of(&["127.0.0.1"]),
    )
    .await
    .unwrap();
    for _ in 0..MAX_INBOUND_PER_PEER {
        limit_client
            .dial_fresh(limit_peer, limit_addr.clone())
            .await
            .unwrap();
    }
    sleep(Duration::from_millis(100)).await;
    assert_eq!(limit_server.total_connections().await, MAX_INBOUND_PER_PEER);

    let _ = limit_client.dial_fresh(limit_peer, limit_addr).await;
    sleep(Duration::from_millis(200)).await;
    assert_eq!(
        limit_server.total_connections().await,
        MAX_INBOUND_PER_PEER,
        "5th inbound connection from one peer must be rejected"
    );
    assert_eq!(
        limit_client.total_connections().await,
        MAX_INBOUND_PER_PEER,
        "5th connection must be closed by server"
    );

    limit_client.shutdown().await.unwrap();
    limit_server.shutdown().await.unwrap();
}

#[tokio::test]
async fn ipv4_igd_withdrawal_triggers_repair_while_ipv6_stays_open_and_stale_igd_ignored() {
    let now = Instant::now();
    let mut slot = IgdSlot::new(true, now);
    let gen_before = slot.generation();
    slot.request_remap(now, Duration::from_secs(5));
    assert!(slot.generation() > gen_before);
    let stale_renew = slot.apply_outcome(
        Ok(IgdTaskOutcome::Renew {
            generation: gen_before,
            result: Err("stale renewal failure".to_owned()),
        }),
        now,
        Duration::from_secs(60),
        Duration::from_secs(5),
    );
    assert!(matches!(stale_renew, IgdApplied::IgnoredStale));
    let stale_map = slot.apply_outcome(
        Ok(IgdTaskOutcome::Map {
            generation: gen_before,
            result: Err(MapFailure::Unavailable("stale".to_owned())),
        }),
        now,
        Duration::from_secs(60),
        Duration::from_secs(5),
    );
    assert!(matches!(stale_map, IgdApplied::IgnoredStale));
    let current_fail = slot.apply_outcome(
        Ok(IgdTaskOutcome::Map {
            generation: slot.generation(),
            result: Err(MapFailure::NonPublicExternal(IpAddr::V4(Ipv4Addr::new(
                100, 64, 0, 20,
            )))),
        }),
        now,
        Duration::from_secs(60),
        Duration::from_secs(5),
    );
    assert!(matches!(
        current_fail,
        IgdApplied::MapFailed(PortMapState::NonPublicExternal(_))
    ));

    let policy = AllowIps::of(&["127.0.0.1", "127.0.0.10", "127.0.0.20", "::1"]);
    let mut obs_cfg = test_config(120, "/ip4/127.0.0.10/udp/0/quic-v1", Vec::new());
    obs_cfg
        .listen
        .push("/ip6/::1/udp/0/quic-v1".parse().unwrap());
    let obs = start_with_policy(obs_cfg, policy.clone()).await.unwrap();
    let obs_v4 = obs
        .status()
        .listen_addresses
        .iter()
        .find(|a| a.starts_with("/ip4/"))
        .unwrap()
        .clone();
    let obs_v6: Multiaddr = obs
        .status()
        .listen_addresses
        .iter()
        .find(|a| a.starts_with("/ip6/"))
        .unwrap()
        .parse()
        .unwrap();

    let nat = LocalNatRouter::spawn(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 20)),
        vec![(
            IpAddr::V4(Ipv4Addr::new(127, 0, 1, 10)),
            socket_addr_from_multiaddr(&obs_v4),
            wire_id_for_byte(120),
        )],
        false,
        true,
    )
    .await;

    let mut dual_cfg = test_config(
        121,
        "/ip4/127.0.0.30/udp/0/quic-v1",
        vec![nat.seed_addrs[0].clone(), obs_v6],
    );
    dual_cfg
        .listen
        .push("/ip6/::1/udp/0/quic-v1".parse().unwrap());
    dual_cfg.enable_igd = true;
    dual_cfg.igd_search_timeout = Duration::from_millis(50);
    dual_cfg.igd_remap_cooldown = Duration::from_secs(30);
    dual_cfg.reach_recheck_interval = Duration::from_millis(200);
    dual_cfg.recheck_retry_delay = Duration::from_millis(100);
    dual_cfg.failed_recheck_interval = Duration::from_secs(30);
    dual_cfg.verifier_probe_timeout = Duration::from_millis(250);
    let dual = start_with_policy(dual_cfg, AllowIps::of(&["127.0.1.10", "127.0.0.20", "::1"]))
        .await
        .unwrap();

    let igd_addr = quic_multiaddr(nat.outside_addrs[0]);
    let _ = wait_status(
        &dual,
        |s| s.family_reach.v6 == Reach::Open,
        "v6 open",
        Duration::from_secs(5),
    )
    .await;
    dual.probe_candidate_with_source(igd_addr.clone(), CandidateSource::Igd)
        .await
        .unwrap();
    let _ = wait_status(
        &dual,
        |s| s.family_reach.v4 == Reach::Open && s.family_reach.v6 == Reach::Open,
        "both v4 IGD and v6 open",
        Duration::from_secs(5),
    )
    .await;

    let (gen_before_loss, _) = dual.igd_debug_state().await;
    nat.set_forward_inbound(false);

    let after_loss = wait_status(
        &dual,
        |s| s.family_reach.v4 != Reach::Open && s.family_reach.v6 == Reach::Open,
        "v4 withdrawn while v6 stays open",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(after_loss.reach, Reach::Open);
    let (gen_after_loss, remap_pending) = dual.igd_debug_state().await;
    assert!(gen_after_loss > gen_before_loss);
    assert!(remap_pending);

    dual.shutdown().await.unwrap();
    obs.shutdown().await.unwrap();
    nat.stop();
}

#[tokio::test]
async fn line_announcements_update_reach_and_line_closed_triggers_failover_and_rejoin() {
    let policy = AllowIps::of(&[
        "127.0.0.1",
        "127.0.0.10",
        "127.0.0.11",
        "127.0.0.20",
        "127.0.0.21",
    ]);

    let mut obs1_cfg = test_config(130, "/ip4/127.0.0.10/udp/0/quic-v1", Vec::new());
    obs1_cfg.line_maintain_interval = Duration::from_millis(100);
    let obs1 = start_with_policy(obs1_cfg, policy.clone()).await.unwrap();
    let obs1_addr_str = obs1.status().listen_addresses[0].clone();
    let obs1_addr: Multiaddr = obs1_addr_str.parse().unwrap();
    let obs1_sock = socket_addr_from_multiaddr(&obs1_addr_str);

    let mut obs2_cfg = test_config(
        131,
        "/ip4/127.0.0.11/udp/0/quic-v1",
        vec![obs1_addr.clone()],
    );
    obs2_cfg.line_maintain_interval = Duration::from_millis(100);
    let obs2 = start_with_policy(obs2_cfg, policy.clone()).await.unwrap();
    let obs2_addr_str = obs2.status().listen_addresses[0].clone();
    let obs2_addr: Multiaddr = obs2_addr_str.parse().unwrap();
    let obs2_sock = socket_addr_from_multiaddr(&obs2_addr_str);

    let _ = obs1.dial(obs2_addr.clone()).await.unwrap();
    let _ = wait_reach(&obs1, Reach::Open, Duration::from_secs(5)).await;
    let _ = wait_reach(&obs2, Reach::Open, Duration::from_secs(5)).await;

    let in1 = IpAddr::V4(Ipv4Addr::new(127, 0, 1, 10));
    let in2 = IpAddr::V4(Ipv4Addr::new(127, 0, 1, 11));

    let child_nat = LocalNatRouter::spawn(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 20)),
        vec![
            (in1, obs1_sock, wire_id_for_byte(130)),
            (in2, obs2_sock, wire_id_for_byte(131)),
        ],
        false,
        false,
    )
    .await;

    let mut child_cfg = test_config(
        132,
        "/ip4/127.0.0.30/udp/0/quic-v1",
        vec![child_nat.seed_addrs[0].clone()],
    );
    child_cfg.target_open_lines = 1;
    child_cfg.line_maintain_interval = Duration::from_millis(80);
    let child = start_with_policy(
        child_cfg,
        AllowIps::of(&[
            "127.0.0.10",
            "127.0.0.11",
            "127.0.1.10",
            "127.0.1.11",
            "127.0.0.20",
        ]),
    )
    .await
    .unwrap();

    let _ = wait_status(
        &child,
        |s| s.reach == Reach::Closed && s.open_lines.len() == 1,
        "child Closed with 1 line",
        Duration::from_secs(5),
    )
    .await;
    let lookup_closed = obs2
        .client()
        .find_lines(obs1_addr.clone(), owc_id_for_byte(132))
        .await
        .unwrap();
    assert_eq!(lookup_closed.reach, Reach::Closed);

    let _ = child.dial(child_nat.seed_addrs[1].clone()).await.unwrap();
    let _ = wait_reach(&child, Reach::Easy, Duration::from_secs(5)).await;

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut updated_reach = Reach::Unknown;
    while Instant::now() < deadline {
        let lookup = obs2
            .client()
            .find_lines(obs1_addr.clone(), owc_id_for_byte(132))
            .await
            .unwrap();
        updated_reach = lookup.reach;
        if updated_reach == Reach::Easy {
            break;
        }
        sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(updated_reach, Reach::Easy);
    child.shutdown().await.unwrap();
    child_nat.stop();

    let holder_nat = LocalNatRouter::spawn(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 21)),
        vec![
            (in1, obs1_sock, wire_id_for_byte(130)),
            (in2, obs2_sock, wire_id_for_byte(131)),
        ],
        false,
        true,
    )
    .await;
    let mut holder_cfg = test_config(
        133,
        "/ip4/127.0.0.31/udp/0/quic-v1",
        holder_nat.seed_addrs.clone(),
    );
    holder_cfg.reach_recheck_interval = Duration::from_millis(200);
    holder_cfg.recheck_retry_delay = Duration::from_millis(100);
    holder_cfg.failed_recheck_interval = Duration::from_millis(200);
    holder_cfg.verifier_probe_timeout = Duration::from_millis(200);
    holder_cfg.line_maintain_interval = Duration::from_millis(100);
    let holder = start_with_policy(
        holder_cfg,
        AllowIps::of(&[
            "127.0.0.10",
            "127.0.0.11",
            "127.0.1.10",
            "127.0.1.11",
            "127.0.0.21",
        ]),
    )
    .await
    .unwrap();
    let holder_ext = wait_reach(&holder, Reach::Open, Duration::from_secs(5))
        .await
        .external_addresses[0]
        .parse::<Multiaddr>()
        .unwrap();
    let holder_id = format_peer_id(&owc_id_for_byte(133));
    let obs2_id = format_peer_id(&owc_id_for_byte(131));

    let mut failover_child_cfg = test_config(
        134,
        "/ip4/127.0.0.2/udp/0/quic-v1",
        vec![holder_ext, obs2_addr.clone()],
    );
    failover_child_cfg.target_open_lines = 1;
    failover_child_cfg.line_maintain_interval = Duration::from_millis(80);
    failover_child_cfg.non_open_cooldown = Duration::from_millis(400);
    let failover_child = start_with_policy(
        failover_child_cfg,
        AllowIps::of(&["127.0.0.1", "127.0.0.11", "127.0.0.21"]),
    )
    .await
    .unwrap();
    let initial_lines = wait_status(
        &failover_child,
        |s| s.open_lines.len() == 1,
        "failover child opens 1 line",
        Duration::from_secs(5),
    )
    .await
    .open_lines;
    if initial_lines != vec![holder_id.clone()] {
        failover_child.disconnect_peer(wire_id_for_byte(131)).await;
        let _ = wait_status(
            &failover_child,
            |s| s.open_lines == vec![holder_id.clone()],
            "failover child switches to holder",
            Duration::from_secs(5),
        )
        .await;
    }

    holder_nat.set_forward_inbound(false);
    let _ = wait_reach(&holder, Reach::Easy, Duration::from_secs(5)).await;
    let failed_over = wait_status(
        &failover_child,
        |s| s.open_lines == vec![obs2_id.clone()],
        "child failed over from holder to obs2 on REQ_LINE_CLOSED",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(failed_over.open_lines, vec![obs2_id]);

    holder_nat.set_forward_inbound(true);
    let _ = wait_reach(&holder, Reach::Open, Duration::from_secs(5)).await;
    sleep(Duration::from_millis(500)).await;
    obs2.shutdown().await.unwrap();

    let rejoined = wait_status(
        &failover_child,
        |s| s.open_lines == vec![holder_id.clone()],
        "recovered holder rejoins after non_open_until expires",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(rejoined.open_lines, vec![holder_id]);

    failover_child.shutdown().await.unwrap();
    holder.shutdown().await.unwrap();
    obs1.shutdown().await.unwrap();
    holder_nat.stop();
}

#[test]
fn an_address_offered_by_a_peer_that_chose_this_one_never_pushes_another_out() {
    let mut table = CandidateTable::new();
    let now = Instant::now();
    let addr = |i: u8| -> Multiaddr { format!("/ip4/2.2.2.{i}/udp/4001/quic-v1").parse().unwrap() };
    for i in 1..=7u8 {
        table.upsert(
            addr(i),
            IpAddr::V4(Ipv4Addr::new(2, 2, 2, i)),
            CandidateSource::Observed,
            now,
        );
    }
    assert!(table.offer(addr(8), IpAddr::V4(Ipv4Addr::new(2, 2, 2, 8)), now));
    assert!(!table.offer(addr(9), IpAddr::V4(Ipv4Addr::new(2, 2, 2, 9)), now));
    assert!((1..=8).all(|i| table.get(&addr(i)).is_some()));
}

#[test]
fn candidate_table_bounds_eviction_and_generation_bump() {
    let mut table = CandidateTable::new();
    let t0 = Instant::now();

    for i in 1..=5u16 {
        let addr: Multiaddr = format!("/ip4/1.1.1.{i}/udp/4001/quic-v1").parse().unwrap();
        let added = table.upsert(
            addr,
            IpAddr::V4(Ipv4Addr::new(1, 1, 1, i as u8)),
            CandidateSource::Listener,
            t0,
        );
        assert_eq!(added, i <= 4);
    }

    for i in 1..=10u16 {
        let addr: Multiaddr = format!("/ip4/2.2.2.{i}/udp/4001/quic-v1").parse().unwrap();
        let added = table.upsert(
            addr,
            IpAddr::V4(Ipv4Addr::new(2, 2, 2, i as u8)),
            CandidateSource::Observed,
            t0 + Duration::from_millis(u64::from(i)),
        );
        assert!(added);
    }
    assert!(
        table
            .get(&"/ip4/1.1.1.1/udp/4001/quic-v1".parse().unwrap())
            .is_some()
    );
    assert!(
        table
            .get(&"/ip4/2.2.2.1/udp/4001/quic-v1".parse().unwrap())
            .is_none()
    );
    assert!(
        table
            .get(&"/ip4/2.2.2.10/udp/4001/quic-v1".parse().unwrap())
            .is_some()
    );

    let v4_addr: Multiaddr = "/ip4/1.1.1.1/udp/4001/quic-v1".parse().unwrap();
    let v6_addr: Multiaddr = "/ip6/2001:db8::1/udp/4001/quic-v1".parse().unwrap();
    table.upsert(
        v6_addr.clone(),
        IpAddr::V6(Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 1)),
        CandidateSource::Observed,
        t0,
    );
    let old_v4_gen = table.get(&v4_addr).unwrap().generation;
    let old_v6_gen = table.get(&v6_addr).unwrap().generation;
    table.get_mut(&v4_addr).unwrap().status = CandidateStatus::Verified;
    table.schedule_immediate_recheck(IpFamily::V4, t0 + Duration::from_secs(10));
    assert!(table.get(&v4_addr).unwrap().generation > old_v4_gen);
    assert_eq!(table.get(&v6_addr).unwrap().generation, old_v6_gen);

    let empty: BTreeMap<_, _> = BTreeMap::new();
    assert_eq!(
        crate::reach::classify_family_nat(&empty, IpFamily::V4, 1, 2),
        None
    );
}

#[tokio::test]
async fn igd_shutdown_waits_for_in_flight_map_instead_of_detaching() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use crate::igd::{IgdSlot, IgdTaskOutcome, MapFailure};

    let finished = Arc::new(AtomicBool::new(false));
    let finished_bg = Arc::clone(&finished);
    let mut slot = IgdSlot::new(true, Instant::now());
    slot.set_in_flight_for_test(tokio::spawn(async move {
        sleep(Duration::from_millis(80)).await;
        finished_bg.store(true, Ordering::Release);
        IgdTaskOutcome::Map {
            generation: 1,
            result: Err(MapFailure::Unavailable("stopped".to_owned())),
        }
    }));

    let result = slot.shutdown(Duration::from_millis(10)).await;
    assert!(result.is_ok(), "unexpected shutdown error: {result:?}");
    assert!(
        finished.load(Ordering::Acquire),
        "shutdown detached in-flight IGD task instead of waiting for it to settle"
    );
}

#[tokio::test]
async fn late_register_response_after_line_closed_does_not_reinsert_holder() {
    let policy = AllowIps::of(&["127.0.0.1", "127.0.0.2"]);
    let (open1, addr1, open2, _addr2) = start_verified_open_pair(140, 141, policy.clone()).await;
    open1.hold_register_responses(true).await;

    let mut closed_cfg = test_config(142, "/ip4/127.0.0.2/udp/0/quic-v1", vec![addr1.clone()]);
    closed_cfg.target_open_lines = 1;
    closed_cfg.line_maintain_interval = Duration::from_millis(80);
    closed_cfg.non_open_cooldown = Duration::from_secs(30);
    let closed = start_with_policy(closed_cfg, AllowIps::of(&["127.0.0.1"]))
        .await
        .unwrap();
    let closed_addr: Multiaddr = closed.status().listen_addresses[0].parse().unwrap();

    let open1_id = format_peer_id(&owc_id_for_byte(140));
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if open1.status().held_lines == 1 {
            break;
        }
        sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(open1.status().held_lines, 1);
    assert!(closed.status().open_lines.is_empty());

    let closed_ack = open1
        .send_raw_line(closed_addr, WireRequest::line_closed())
        .await
        .unwrap();
    assert_eq!(closed_ack.kind, crate::line::RESP_ACCEPTED);

    let released = open1.release_held_register_responses().await;
    assert_eq!(released, 1);

    sleep(Duration::from_millis(250)).await;
    assert!(
        !closed.status().open_lines.contains(&open1_id),
        "delayed RESP_REGISTERED after REQ_LINE_CLOSED reinserted holder: {:?}",
        closed.status()
    );

    closed.shutdown().await.unwrap();
    open2.shutdown().await.unwrap();
    open1.shutdown().await.unwrap();
}

#[tokio::test]
async fn listener_closed_withdraws_verified_listen_address_and_open_reach() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let (open1, _addr1, open2, _addr2) = start_verified_open_pair(145, 146, policy).await;
    assert_eq!(open1.status().reach, Reach::Open);
    assert!(!open1.status().external_addresses.is_empty());

    open1.close_all_listeners().await;

    let after = wait_status(
        &open1,
        |status| {
            status.reach != Reach::Open
                && status.external_addresses.is_empty()
                && status.listen_addresses.is_empty()
        },
        "listener closed withdraws open reach and verified external addresses",
        Duration::from_secs(5),
    )
    .await;
    assert_ne!(after.reach, Reach::Open);
    assert!(after.external_addresses.is_empty());
    assert!(after.listen_addresses.is_empty());

    open2.shutdown().await.unwrap();
    open1.shutdown().await.unwrap();
}

async fn start_closed_line_peer(
    byte: u8,
    listen_ip: &str,
    holder_addr: Multiaddr,
    policy: AllowIps,
) -> NetHandle {
    let mut cfg = test_config(
        byte,
        &format!("/ip4/{listen_ip}/udp/0/quic-v1"),
        vec![holder_addr],
    );
    cfg.target_open_lines = 1;
    cfg.line_maintain_interval = Duration::from_millis(100);
    let handle = start_with_policy(cfg, policy).await.unwrap();
    let _ = wait_status(
        &handle,
        |status| status.reach == Reach::Closed && status.open_lines.len() == 1,
        "closed peer registered line",
        Duration::from_secs(5),
    )
    .await;
    handle
}

mod mock_behaviour {
    #![allow(unreachable_code)]

    use libp2p::request_response;

    use crate::auth::PassCodec;
    use crate::line::LineCodec;

    #[derive(libp2p::swarm::NetworkBehaviour)]
    pub(super) struct MockBehaviour {
        pub(super) line: request_response::Behaviour<LineCodec>,
        pub(super) pass: request_response::Behaviour<PassCodec>,
    }
}

use mock_behaviour::{MockBehaviour, MockBehaviourEvent};

mod mock_state_behaviour {
    #![allow(unreachable_code)]

    use libp2p::request_response;

    use crate::auth::PassCodec;
    use crate::state_proto::StateCodec;

    #[derive(libp2p::swarm::NetworkBehaviour)]
    pub(super) struct MockStateBehaviour {
        pub(super) pass: request_response::Behaviour<PassCodec>,
        pub(super) state: request_response::Behaviour<StateCodec>,
    }
}

use mock_state_behaviour::{MockStateBehaviour, MockStateBehaviourEvent};

async fn spawn_crossing_neighbour(
    secret_byte: u8,
) -> (Multiaddr, mpsc::UnboundedReceiver<u32>, oneshot::Sender<()>) {
    let secret = [secret_byte; 32];
    let membership = shared_test_membership(secret);
    let local_pass = membership.pass.unwrap();
    let local_version = membership.state.latest_version();
    let local_digest = membership.state.removed_list_digest();
    let keypair = keypair_from_secret(secret).unwrap();
    let peer_id = keypair.public().to_peer_id();
    let transport = quic::tokio::Transport::new(quic::Config::new(&keypair))
        .map(|(peer, muxer), _| (peer, StreamMuxerBox::new(muxer)))
        .boxed();
    let pass = request_response::Behaviour::with_codec(
        PassCodec,
        [(PASS_PROTOCOL, ProtocolSupport::Full)],
        request_response::Config::default(),
    );
    let state = request_response::Behaviour::with_codec(
        StateCodec,
        [(STATE_PROTOCOL, ProtocolSupport::Full)],
        request_response::Config::default(),
    );
    let mut swarm = Swarm::new(
        transport,
        MockStateBehaviour { pass, state },
        peer_id,
        libp2p::swarm::Config::with_tokio_executor(),
    );
    swarm
        .listen_on("/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap())
        .unwrap();
    let addr = loop {
        if let SwarmEvent::NewListenAddr { address, .. } = swarm.select_next_some().await {
            break address.with(libp2p::multiaddr::Protocol::P2p(peer_id));
        }
    };
    let (heard_tx, heard_rx) = mpsc::unbounded_channel();
    let (stop_tx, mut stop_rx) = oneshot::channel();
    tokio::spawn(async move {
        let mut held = None;
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                event = swarm.select_next_some() => match event {
                    SwarmEvent::Behaviour(MockStateBehaviourEvent::Pass(
                        request_response::Event::Message {
                            message: Message::Request { channel, .. },
                            ..
                        },
                    )) => {
                        let _ = swarm.behaviour_mut().pass.send_response(
                            channel,
                            PassResponse::ok(
                                local_pass.clone(),
                                local_version,
                                None,
                                local_digest,
                                Vec::new(),
                            ),
                        );
                    }
                    SwarmEvent::Behaviour(MockStateBehaviourEvent::State(
                        request_response::Event::Message {
                            peer,
                            message: Message::Request { request, channel, .. },
                            ..
                        },
                    )) => {
                        let _ = heard_tx.send(request.kind);
                        if request.kind == STATE_REQ_NEIGHBOUR && held.is_none() {
                            held = Some(channel);
                            swarm
                                .behaviour_mut()
                                .state
                                .send_request(&peer, StateRequest::neighbour());
                        } else {
                            let _ = swarm.behaviour_mut().state.send_response(
                                channel,
                                StateResponse::error(STATE_ERR_OVERLOADED, "busy"),
                            );
                        }
                    }
                    SwarmEvent::Behaviour(MockStateBehaviourEvent::State(
                        request_response::Event::Message {
                            message: Message::Response { response, .. },
                            ..
                        },
                    )) => {
                        let _ = heard_tx.send(response.kind);
                        if let Some(channel) = held.take() {
                            let _ = swarm.behaviour_mut().state.send_response(
                                channel,
                                StateResponse {
                                    neighbour: Some(false),
                                    ..StateResponse::accepted()
                                },
                            );
                        }
                    }
                    _ => {}
                },
            }
        }
    });
    (addr, heard_rx, stop_tx)
}

async fn spawn_raw_line_responder(
    secret_byte: u8,
    reply: Option<WireResponse>,
) -> (Multiaddr, oneshot::Sender<()>) {
    let secret = [secret_byte; 32];
    let membership = shared_test_membership(secret);
    let local_pass = membership.pass.unwrap();
    let local_version = membership.state.latest_version();
    let local_digest = membership.state.removed_list_digest();
    let keypair = keypair_from_secret(secret).unwrap();
    let peer_id = keypair.public().to_peer_id();
    let transport = quic::tokio::Transport::new(quic::Config::new(&keypair))
        .map(|(peer, muxer), _| (peer, StreamMuxerBox::new(muxer)))
        .boxed();
    let line = request_response::Behaviour::with_codec(
        LineCodec,
        [(LINE_PROTOCOL, ProtocolSupport::Full)],
        request_response::Config::default(),
    );
    let pass = request_response::Behaviour::with_codec(
        PassCodec,
        [(PASS_PROTOCOL, ProtocolSupport::Full)],
        request_response::Config::default(),
    );
    let mut swarm = Swarm::new(
        transport,
        MockBehaviour { line, pass },
        peer_id,
        libp2p::swarm::Config::with_tokio_executor(),
    );
    swarm
        .listen_on("/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap())
        .unwrap();
    let addr = loop {
        if let SwarmEvent::NewListenAddr { address, .. } = swarm.select_next_some().await {
            break address;
        }
    };
    let (stop_tx, mut stop_rx) = oneshot::channel();
    tokio::spawn(async move {
        let mut reply = reply;
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                event = swarm.select_next_some() => {
                    match event {
                        SwarmEvent::Behaviour(MockBehaviourEvent::Pass(
                            request_response::Event::Message {
                                message: Message::Request { channel, .. },
                                ..
                            },
                        )) => {
                            let _ = swarm.behaviour_mut().pass.send_response(
                                channel,
                                PassResponse::ok(
                                    local_pass.clone(),
                                    local_version,
                                    None,
                                    local_digest,
                                    Vec::new(),
                                ),
                            );
                        }
                        SwarmEvent::Behaviour(MockBehaviourEvent::Line(
                            request_response::Event::Message {
                                message: Message::Request { channel, .. },
                                ..
                            },
                        )) => {
                            if let Some(response) = reply.take() {
                                let _ = swarm.behaviour_mut().line.send_response(channel, response);
                            } else {
                                drop(swarm);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    });
    (addr, stop_tx)
}

async fn spawn_delayed_line_responder(
    secret_byte: u8,
    reply: WireResponse,
    release: oneshot::Receiver<()>,
) -> (Multiaddr, oneshot::Receiver<()>, oneshot::Sender<()>) {
    let secret = [secret_byte; 32];
    let membership = shared_test_membership(secret);
    let local_pass = membership.pass.unwrap();
    let local_version = membership.state.latest_version();
    let local_digest = membership.state.removed_list_digest();
    let keypair = keypair_from_secret(secret).unwrap();
    let peer_id = keypair.public().to_peer_id();
    let transport = quic::tokio::Transport::new(quic::Config::new(&keypair))
        .map(|(peer, muxer), _| (peer, StreamMuxerBox::new(muxer)))
        .boxed();
    let line = request_response::Behaviour::with_codec(
        LineCodec,
        [(LINE_PROTOCOL, ProtocolSupport::Full)],
        request_response::Config::default(),
    );
    let pass = request_response::Behaviour::with_codec(
        PassCodec,
        [(PASS_PROTOCOL, ProtocolSupport::Full)],
        request_response::Config::default(),
    );
    let mut swarm = Swarm::new(
        transport,
        MockBehaviour { line, pass },
        peer_id,
        libp2p::swarm::Config::with_tokio_executor(),
    );
    swarm
        .listen_on("/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap())
        .unwrap();
    let addr = loop {
        if let SwarmEvent::NewListenAddr { address, .. } = swarm.select_next_some().await {
            break address;
        }
    };
    let (received_tx, received_rx) = oneshot::channel();
    let (stop_tx, mut stop_rx) = oneshot::channel();
    tokio::spawn(async move {
        let mut received_tx = Some(received_tx);
        let mut reply = Some(reply);
        let mut held_channel = None;
        let mut release = Some(release);
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                _ = async {
                    match release.as_mut() {
                        Some(rx) => { let _ = rx.await; }
                        None => std::future::pending().await,
                    }
                }, if release.is_some() && held_channel.is_some() => {
                    release = None;
                    if let (Some(channel), Some(response)) = (held_channel.take(), reply.take()) {
                        let _ = swarm.behaviour_mut().line.send_response(channel, response);
                    }
                }
                event = swarm.select_next_some() => {
                    match event {
                        SwarmEvent::Behaviour(MockBehaviourEvent::Pass(
                            request_response::Event::Message {
                                message: Message::Request { channel, .. },
                                ..
                            },
                        )) => {
                            let _ = swarm.behaviour_mut().pass.send_response(
                                channel,
                                PassResponse::ok(
                                    local_pass.clone(),
                                    local_version,
                                    None,
                                    local_digest,
                                    Vec::new(),
                                ),
                            );
                        }
                        SwarmEvent::Behaviour(MockBehaviourEvent::Line(
                            request_response::Event::Message {
                                message: Message::Request { channel, .. },
                                ..
                            },
                        )) => {
                            held_channel = Some(channel);
                            if let Some(tx) = received_tx.take() {
                                let _ = tx.send(());
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    });
    (addr, received_rx, stop_tx)
}

#[tokio::test]
async fn simultaneous_dial_coalesces_duplicates_under_single_request_limit() {
    let holder_policy = AllowIps::of(&["127.0.0.1", "127.0.0.2", "127.0.0.3"]);
    let mut cfg1 = test_config(70, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    cfg1.max_punches_per_caller = 1;
    let open1 = start_with_policy(cfg1, holder_policy.clone())
        .await
        .unwrap();
    let addr1: Multiaddr = open1.status().listen_addresses[0].parse().unwrap();

    let mut cfg2 = test_config(71, "/ip4/127.0.0.1/udp/0/quic-v1", vec![addr1.clone()]);
    cfg2.line_maintain_interval = Duration::from_millis(100);
    let open2 = start_with_policy(cfg2, holder_policy.clone())
        .await
        .unwrap();
    let addr2: Multiaddr = open2.status().listen_addresses[0].parse().unwrap();
    let _ = open1.dial(addr2).await.unwrap();
    let _ = wait_reach(&open1, Reach::Open, Duration::from_secs(5)).await;
    let _ = wait_reach(&open2, Reach::Open, Duration::from_secs(5)).await;

    let peer_a = start_closed_line_peer(
        72,
        "127.0.0.2",
        addr1.clone(),
        AllowIps::of(&["127.0.0.1", "127.0.0.3"]),
    )
    .await;
    let peer_b = start_closed_line_peer(
        73,
        "127.0.0.3",
        addr1.clone(),
        AllowIps::of(&["127.0.0.1", "127.0.0.2"]),
    )
    .await;

    let client_a = peer_a.client();
    let (first, second) = tokio::join!(
        client_a.request_punch(addr1.clone(), owc_id_for_byte(73)),
        client_a.request_punch(addr1, owc_id_for_byte(73)),
    );
    first.unwrap();
    second.unwrap();

    peer_a
        .client()
        .send_direct_message(owc_id_for_byte(73), b"direct after punch".to_vec())
        .await
        .unwrap();
    let inbox = peer_b.client().take_messages().await.unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].from, owc_id_for_byte(72));
    assert_eq!(inbox[0].payload, b"direct after punch");

    peer_b.shutdown().await.unwrap();
    peer_a.shutdown().await.unwrap();
    open2.shutdown().await.unwrap();
    open1.shutdown().await.unwrap();
}

#[tokio::test]
async fn late_punch_response_after_timeout_does_not_corrupt_retry() {
    let (release_stale_tx, release_stale_rx) = oneshot::channel();
    let (stale_holder_addr, stale_received_rx, stop_stale) = spawn_delayed_line_responder(
        74,
        WireResponse::error(crate::line::ERR_NOT_HELD, "stale failure"),
        release_stale_rx,
    )
    .await;

    let target = start_with_policy(
        test_config(75, "/ip4/127.0.0.3/udp/0/quic-v1", Vec::new()),
        AllowIps::of(&["127.0.0.1", "127.0.0.2"]),
    )
    .await
    .unwrap();
    let target_addr = target.status().listen_addresses[0].clone();

    let (release_fresh_tx, release_fresh_rx) = oneshot::channel();
    let (fresh_holder_addr, fresh_received_rx, stop_fresh) =
        spawn_delayed_line_responder(76, WireResponse::punch_ready(target_addr), release_fresh_rx)
            .await;

    let mut caller_cfg = test_config(77, "/ip4/127.0.0.2/udp/0/quic-v1", Vec::new());
    caller_cfg.punch_timeout = Duration::from_millis(600);
    let caller = start_with_policy(caller_cfg, AllowIps::of(&["127.0.0.1", "127.0.0.3"]))
        .await
        .unwrap();

    let first_err = caller
        .client()
        .request_punch(stale_holder_addr, owc_id_for_byte(75))
        .await
        .unwrap_err();
    assert!(
        matches!(first_err, ConnectError::HolderUnavailable(_)),
        "{first_err}"
    );
    stale_received_rx.await.unwrap();

    let retry_client = caller.client();
    let retry_task = tokio::spawn(async move {
        retry_client
            .request_punch(fresh_holder_addr, owc_id_for_byte(75))
            .await
    });
    fresh_received_rx.await.unwrap();
    let _ = release_stale_tx.send(());
    sleep(Duration::from_millis(100)).await;
    let _ = release_fresh_tx.send(());
    retry_task.await.unwrap().unwrap();

    let _ = stop_fresh.send(());
    let _ = stop_stale.send(());
    caller.shutdown().await.unwrap();
    target.shutdown().await.unwrap();
}

#[tokio::test]
async fn punch_guards_reject_unauthorized_disallowed_multi_listener_not_held_and_rate_limits() {
    let holder_policy = AllowIps::of(&["127.0.0.1", "127.0.0.2", "127.0.0.3", "127.0.0.4"]);
    let mut cfg1 = test_config(80, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    cfg1.max_punches_per_caller = 1;
    let open1 = start_with_policy(cfg1, holder_policy.clone())
        .await
        .unwrap();
    let addr1: Multiaddr = open1.status().listen_addresses[0].parse().unwrap();

    let mut cfg2 = test_config(81, "/ip4/127.0.0.1/udp/0/quic-v1", vec![addr1.clone()]);
    cfg2.line_maintain_interval = Duration::from_millis(100);
    let open2 = start_with_policy(cfg2, holder_policy.clone())
        .await
        .unwrap();
    let addr2: Multiaddr = open2.status().listen_addresses[0].parse().unwrap();
    let _ = open1.dial(addr2).await.unwrap();
    let _ = wait_reach(&open1, Reach::Open, Duration::from_secs(5)).await;
    let _ = wait_reach(&open2, Reach::Open, Duration::from_secs(5)).await;

    let mut closed_b_cfg = test_config(82, "/ip4/127.0.0.3/udp/0/quic-v1", vec![addr1.clone()]);
    closed_b_cfg.target_open_lines = 1;
    closed_b_cfg.line_maintain_interval = Duration::from_millis(100);
    closed_b_cfg.max_target_punch_dials = 1;
    let closed_b = start_with_policy(closed_b_cfg, AllowIps::of(&["127.0.0.1", "127.0.0.2"]))
        .await
        .unwrap();
    let _ = wait_status(
        &closed_b,
        |status| status.reach == Reach::Closed && status.open_lines.len() == 1,
        "closed_b registered line",
        Duration::from_secs(5),
    )
    .await;
    let closed_b_addr: Multiaddr = closed_b.status().listen_addresses[0].parse().unwrap();

    let allowed_canary = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::new(127, 0, 0, 2),
        0,
    )))
    .await
    .unwrap();
    let allowed_canary_addr = quic_multiaddr(allowed_canary.local_addr().unwrap()).to_string();

    let stranger = start_with_policy(
        test_config(83, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new()),
        holder_policy.clone(),
    )
    .await
    .unwrap();
    let unauthorized = stranger
        .send_raw_line(
            closed_b_addr.clone(),
            WireRequest::punch_notice(owc_id_for_byte(83), allowed_canary_addr.clone()),
        )
        .await
        .unwrap();
    assert_eq!(unauthorized.kind, RESP_ERROR);
    assert_eq!(unauthorized.error_code, Some(ERR_UNAUTHORIZED));

    let blocked_canary = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::new(127, 0, 0, 4),
        0,
    )))
    .await
    .unwrap();
    let blocked_canary_addr = quic_multiaddr(blocked_canary.local_addr().unwrap()).to_string();

    let disallowed_from_holder = open1
        .send_raw_line(
            closed_b_addr.clone(),
            WireRequest::punch_notice(owc_id_for_byte(83), blocked_canary_addr),
        )
        .await
        .unwrap();
    assert_eq!(disallowed_from_holder.kind, RESP_ERROR);
    assert_eq!(disallowed_from_holder.error_code, Some(ERR_INVALID));

    let mut buf = [0u8; 64];
    assert!(
        timeout(
            Duration::from_millis(200),
            allowed_canary.recv_from(&mut buf)
        )
        .await
        .is_err(),
        "unauthorized punch notice must not send any UDP packet"
    );
    assert!(
        timeout(
            Duration::from_millis(200),
            blocked_canary.recv_from(&mut buf)
        )
        .await
        .is_err(),
        "disallowed punch notice from active holder must not send any UDP packet"
    );

    let first_notice = open1
        .send_raw_line(
            closed_b_addr.clone(),
            WireRequest::punch_notice(owc_id_for_byte(93), allowed_canary_addr),
        )
        .await
        .unwrap();
    assert_eq!(first_notice.kind, crate::line::RESP_ACCEPTED);

    let rate_limit_canary = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::new(127, 0, 0, 2),
        0,
    )))
    .await
    .unwrap();
    let rate_limit_canary_addr =
        quic_multiaddr(rate_limit_canary.local_addr().unwrap()).to_string();
    let target_overloaded = open1
        .send_raw_line(
            closed_b_addr,
            WireRequest::punch_notice(owc_id_for_byte(94), rate_limit_canary_addr),
        )
        .await
        .unwrap();
    assert_eq!(target_overloaded.kind, RESP_ERROR);
    assert_eq!(target_overloaded.error_code, Some(ERR_OVERLOADED));
    assert!(
        timeout(
            Duration::from_millis(200),
            rate_limit_canary.recv_from(&mut buf)
        )
        .await
        .is_err(),
        "target rate-limited punch notice must not send any UDP packet"
    );

    let mut multi_cfg = test_config(84, "/ip4/127.0.0.2/udp/0/quic-v1", vec![addr1.clone()]);
    multi_cfg
        .listen
        .push("/ip4/127.0.0.3/udp/0/quic-v1".parse().unwrap());
    multi_cfg.target_open_lines = 1;
    multi_cfg.line_maintain_interval = Duration::from_millis(100);
    let multi = start_with_policy(multi_cfg, AllowIps::of(&["127.0.0.1"]))
        .await
        .unwrap();
    let _ = wait_status(
        &multi,
        |status| status.reach == Reach::Closed && status.open_lines.len() == 1,
        "multi-listener target registered line",
        Duration::from_secs(5),
    )
    .await;

    let caller_multi_err = multi
        .client()
        .request_punch(addr1.clone(), owc_id_for_byte(82))
        .await
        .unwrap_err();
    assert!(
        matches!(caller_multi_err, ConnectError::CannotPunch(_)),
        "{caller_multi_err}"
    );

    let not_held = stranger
        .client()
        .request_punch(addr1.clone(), owc_id_for_byte(99))
        .await
        .unwrap_err();
    assert!(matches!(not_held, ConnectError::NotHeld(_)), "{not_held}");

    let caller2 = start_with_policy(
        test_config(92, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new()),
        holder_policy,
    )
    .await
    .unwrap();
    let target_multi_err = caller2
        .client()
        .request_punch(addr1.clone(), owc_id_for_byte(84))
        .await
        .unwrap_err();
    assert!(
        matches!(target_multi_err, ConnectError::CannotPunch(_)),
        "{target_multi_err}"
    );
    let rate_limited = caller2
        .client()
        .request_punch(addr1, owc_id_for_byte(82))
        .await
        .unwrap_err();
    assert!(
        matches!(rate_limited, ConnectError::Overloaded(_)),
        "{rate_limited}"
    );

    caller2.shutdown().await.unwrap();
    multi.shutdown().await.unwrap();
    stranger.shutdown().await.unwrap();
    closed_b.shutdown().await.unwrap();
    open2.shutdown().await.unwrap();
    open1.shutdown().await.unwrap();
}

#[tokio::test]
async fn punch_reports_direct_failed_sync_reject_invalid_ready_and_holder_loss() {
    let silent = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::new(127, 0, 0, 3),
        0,
    )))
    .await
    .unwrap();
    let silent_addr = quic_multiaddr(silent.local_addr().unwrap()).to_string();

    let (ready_holder_addr, stop_ready) =
        spawn_raw_line_responder(85, Some(WireResponse::punch_ready(silent_addr))).await;

    let mut caller_cfg = test_config(86, "/ip4/127.0.0.2/udp/0/quic-v1", Vec::new());
    caller_cfg.handshake_timeout = Duration::from_millis(400);
    caller_cfg.punch_timeout = Duration::from_secs(3);
    let caller = start_with_policy(
        caller_cfg,
        AllowIps::of(&["127.0.0.1", "127.0.0.2", "127.0.0.3"]),
    )
    .await
    .unwrap();
    let caller_listen_addr = caller.status().listen_addresses[0].clone();

    let started = Instant::now();
    let direct_err = caller
        .client()
        .request_punch(ready_holder_addr, owc_id_for_byte(87))
        .await
        .unwrap_err();
    assert!(
        matches!(direct_err, ConnectError::DirectFailed(_)),
        "{direct_err}"
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    let _ = stop_ready.send(());

    let (sync_holder_addr, stop_sync) =
        spawn_raw_line_responder(95, Some(WireResponse::punch_ready(caller_listen_addr))).await;
    let sync_started = Instant::now();
    let sync_err = caller
        .client()
        .request_punch(sync_holder_addr, owc_id_for_byte(96))
        .await
        .unwrap_err();
    assert!(
        matches!(sync_err, ConnectError::DirectFailed(_)),
        "{sync_err}"
    );
    assert!(sync_started.elapsed() < Duration::from_secs(1));
    let _ = stop_sync.send(());

    let disallowed_canary = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::new(127, 0, 0, 4),
        0,
    )))
    .await
    .unwrap();
    let disallowed_addr = quic_multiaddr(disallowed_canary.local_addr().unwrap()).to_string();
    let (bad_holder_addr, stop_bad) =
        spawn_raw_line_responder(88, Some(WireResponse::punch_ready(disallowed_addr))).await;
    let invalid_err = caller
        .client()
        .request_punch(bad_holder_addr, owc_id_for_byte(89))
        .await
        .unwrap_err();
    assert!(
        matches!(invalid_err, ConnectError::Invalid(_)),
        "{invalid_err}"
    );
    let mut buf = [0u8; 64];
    assert!(
        timeout(
            Duration::from_millis(200),
            disallowed_canary.recv_from(&mut buf)
        )
        .await
        .is_err(),
        "malformed or disallowed punch_ready must not send any UDP packet"
    );
    let _ = stop_bad.send(());

    let (drop_holder_addr, stop_drop) = spawn_raw_line_responder(90, None).await;
    let drop_err = caller
        .client()
        .request_punch(drop_holder_addr, owc_id_for_byte(91))
        .await
        .unwrap_err();
    assert!(
        matches!(drop_err, ConnectError::HolderUnavailable(_)),
        "{drop_err}"
    );
    let _ = stop_drop.send(());

    caller.shutdown().await.unwrap();
}

fn test_owner_bundle(
    owner_secret: u8,
    peer_secret: u8,
    name: &str,
) -> (MemberKey, PeerKey, NetworkState, PeerPass) {
    let owner = MemberKey::from_secret([owner_secret; 32]);
    let peer = PeerKey::from_secret([peer_secret; 32]);
    let genesis =
        SignedNetworkRecord::sign_genesis(NetworkSettings::default_for(name), &owner).unwrap();
    let network_id = genesis.network_id();
    let approval = SignedMemberApproval::sign(network_id, owner.public(), 100, &owner);
    let pass = PeerPass::sign(&approval, peer.public(), &owner).unwrap();
    let state = NetworkState::from_genesis(genesis, approval).unwrap();
    (owner, peer, state, pass)
}

#[tokio::test]
async fn foreign_network_forged_and_wrong_peer_passes_are_refused() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let (owner_a, peer_a, state_a, pass_a) = test_owner_bundle(0x11, 0x21, "net-a");
    let mut cfg_a = NetConfig::new(
        peer_a.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: owner_a.clone(),
            pass: Some(pass_a),
            pending_request: None,
            seeds: Vec::new(),
            state: state_a.clone(),
            fetch_full_state: true,
        },
    );
    cfg_a.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_a.enable_igd = false;
    cfg_a.auth_timeout = Duration::from_millis(500);
    let node_a = start_with_policy(cfg_a, policy.clone()).await.unwrap();
    let addr_a: Multiaddr = node_a.status().listen_addresses[0].parse().unwrap();

    let (owner_b, peer_b, state_b, pass_b) = test_owner_bundle(0x12, 0x22, "net-b");
    let mut cfg_b = NetConfig::new(
        peer_b.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: owner_b,
            pass: Some(pass_b),
            pending_request: None,
            seeds: Vec::new(),
            state: state_b,
            fetch_full_state: false,
        },
    );
    cfg_b.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_b.enable_igd = false;
    let node_b = start_with_policy(cfg_b, policy.clone()).await.unwrap();
    assert!(node_b.dial(addr_a.clone()).await.is_err());

    let peer_c = PeerKey::from_secret([0x23; 32]);
    let other_peer = PeerKey::from_secret([0x24; 32]);
    let approval_c =
        SignedMemberApproval::sign(state_a.network_id(), owner_a.public(), 101, &owner_a);
    let wrong_peer_pass = PeerPass::sign(&approval_c, other_peer.public(), &owner_a).unwrap();
    let mut cfg_c = NetConfig::new(
        peer_c.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: owner_a,
            pass: Some(wrong_peer_pass),
            pending_request: None,
            seeds: Vec::new(),
            state: state_a,
            fetch_full_state: false,
        },
    );
    cfg_c.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_c.enable_igd = false;
    let node_c = start_with_policy(cfg_c, policy).await.unwrap();
    assert!(node_c.dial(addr_a).await.is_err());

    assert_eq!(node_a.status().connected_peers, 0);
    let _ = node_c.shutdown().await;
    let _ = node_b.shutdown().await;
    let _ = node_a.shutdown().await;
}

#[tokio::test]
async fn unauthenticated_peer_cannot_use_line_or_state_protocols() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let mut cfg_a = test_config(0x31, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    cfg_a.auth_timeout = Duration::from_secs(2);
    let node_a = start_with_policy(cfg_a, policy.clone()).await.unwrap();
    let addr_a: Multiaddr = node_a.status().listen_addresses[0].parse().unwrap();
    let peer_a_id = keypair_from_secret([0x31; 32])
        .unwrap()
        .public()
        .to_peer_id();

    let mut cfg_b = test_config(0x32, "/ip4/127.0.0.1/udp/0/quic-v1", vec![addr_a]);
    cfg_b.skip_auto_handshake = true;
    cfg_b.auth_timeout = Duration::from_secs(5);
    let node_b = start_with_policy(cfg_b, policy).await.unwrap();

    sleep(Duration::from_millis(200)).await;
    assert_eq!(node_a.status().connected_peers, 0);

    let line_resp = node_b
        .send_raw_line_unauth(peer_a_id, WireRequest::find_lines([0x31; 32]))
        .await;
    if let Ok(resp) = line_resp {
        assert_eq!(resp.kind, RESP_ERROR);
        assert_eq!(resp.error_code, Some(ERR_UNAUTHORIZED));
    }

    let state_resp = node_b
        .send_raw_state(peer_a_id, StateRequest::summary())
        .await;
    if let Ok(resp) = state_resp {
        assert_eq!(resp.kind, STATE_RESP_ERROR);
        assert_eq!(resp.error_code, Some(STATE_ERR_UNAUTHORIZED));
    }

    assert_eq!(node_a.status().connected_peers, 0);
    let _ = node_b.shutdown().await;
    let _ = node_a.shutdown().await;
}

#[tokio::test]
async fn unknown_newer_admin_recovers_during_handshake_without_deadlock() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let (owner, peer_a, mut state_v1, pass_a) = test_owner_bundle(0x41, 0x51, "chain-net");
    let peer_b = PeerKey::from_secret([0x52; 32]);
    let pass_b = PeerPass::sign(
        state_v1.approval(&owner.public()).unwrap(),
        peer_b.public(),
        &owner,
    )
    .unwrap();

    let mut cfg_b = NetConfig::new(
        peer_b.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: owner.clone(),
            pass: Some(pass_b),
            pending_request: None,
            seeds: Vec::new(),
            state: state_v1.clone(),
            fetch_full_state: true,
        },
    );
    cfg_b.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_b.enable_igd = false;
    let node_b = start_with_policy(cfg_b, policy.clone()).await.unwrap();
    let addr_b: Multiaddr = node_b.status().listen_addresses[0].parse().unwrap();

    let alice = MemberKey::from_secret([0x42; 32]);
    state_v1
        .approve_member(alice.public(), 200, &owner)
        .unwrap();
    let v2 = state_v1
        .build_next_record(RecordChange::AddAdmin(alice.public()), &owner)
        .unwrap();
    state_v1.apply_record_chain(&[v2]).unwrap();

    let charlie = MemberKey::from_secret([0x43; 32]);
    let peer_c = PeerKey::from_secret([0x53; 32]);
    let charlie_approval = state_v1
        .approve_member(charlie.public(), 201, &alice)
        .unwrap();
    let pass_c = PeerPass::sign(&charlie_approval, peer_c.public(), &charlie).unwrap();

    let mut cfg_c = NetConfig::new(
        peer_c.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: charlie.clone(),
            pass: Some(pass_c),
            pending_request: None,
            seeds: Vec::new(),
            state: state_v1,
            fetch_full_state: false,
        },
    );
    cfg_c.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_c.enable_igd = false;
    let node_c = start_with_policy(cfg_c, policy).await.unwrap();

    node_c.dial(addr_b).await.unwrap();
    assert_eq!(node_b.status().connected_peers, 1);
    assert_eq!(node_b.status().network_record_version, 2);
    assert_eq!(
        node_b.client().connected_peer_members().await.unwrap(),
        vec![(peer_c.public(), charlie.public())]
    );

    let _ = (peer_a, pass_a);
    let _ = node_c.shutdown().await;
    let _ = node_b.shutdown().await;
}

#[tokio::test]
async fn newcomer_joins_via_access_request_and_becomes_authenticated_after_approval() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let (owner, peer_a, state_a, pass_a) = test_owner_bundle(0x61, 0x71, "join-net");
    let network_id = state_a.network_id();
    let mut cfg_a = NetConfig::new(
        peer_a.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: owner,
            pass: Some(pass_a),
            pending_request: None,
            seeds: Vec::new(),
            state: state_a,
            fetch_full_state: true,
        },
    );
    cfg_a.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_a.enable_igd = false;
    let node_a = start_with_policy(cfg_a, policy.clone()).await.unwrap();
    let addr_a: Multiaddr = node_a.status().listen_addresses[0].parse().unwrap();

    let sam = MemberKey::from_secret([0x62; 32]);
    let peer_sam = PeerKey::from_secret([0x72; 32]);
    let req =
        SignedAccessRequest::sign(network_id, 300, Some("Hi, I am Sam".to_owned()), &sam).unwrap();
    let mut cfg_sam = NetConfig::new(
        peer_sam.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: sam.clone(),
            pass: None,
            pending_request: Some(req),
            seeds: vec![addr_a.to_string()],
            state: NetworkState::from_anchor(network_id, []),
            fetch_full_state: false,
        },
    );
    cfg_sam.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_sam.seeds = vec![addr_a];
    cfg_sam.enable_igd = false;
    cfg_sam.join_poll_interval = Duration::from_millis(120);
    let node_sam = start_with_policy(cfg_sam, policy).await.unwrap();

    let mut received_note = None;
    for _ in 0..30 {
        let requests = node_a.client().access_requests().await.unwrap();
        if let Some(found) = requests.iter().find(|r| r.member_id() == sam.public()) {
            received_note = found.note().map(ToOwned::to_owned);
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(received_note.as_deref(), Some("Hi, I am Sam"));
    assert_eq!(node_a.status().connected_peers, 0);
    assert_eq!(node_sam.status().role, "pending");

    node_a
        .client()
        .approve_member(sam.public(), 301)
        .await
        .unwrap();

    for _ in 0..40 {
        if node_sam.status().role == "member" && node_a.status().connected_peers == 1 {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(node_sam.status().role, "member");
    assert_eq!(node_a.status().connected_peers, 1);
    assert_eq!(
        node_a.client().connected_peer_members().await.unwrap(),
        vec![(peer_sam.public(), sam.public())]
    );

    let _ = node_sam.shutdown().await;
    let _ = node_a.shutdown().await;
}

#[tokio::test]
async fn live_removal_evicts_connected_peer_and_marks_peer_removed() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let (owner, peer_a, mut state_a, pass_a) = test_owner_bundle(0x81, 0x91, "evict-net");
    let bob = MemberKey::from_secret([0x82; 32]);
    let peer_bob = PeerKey::from_secret([0x92; 32]);
    let bob_approval = state_a.approve_member(bob.public(), 400, &owner).unwrap();
    let bob_pass = PeerPass::sign(&bob_approval, peer_bob.public(), &bob).unwrap();

    let mut cfg_a = NetConfig::new(
        peer_a.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: owner.clone(),
            pass: Some(pass_a),
            pending_request: None,
            seeds: Vec::new(),
            state: state_a.clone(),
            fetch_full_state: true,
        },
    );
    cfg_a.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_a.enable_igd = false;
    let node_a = start_with_policy(cfg_a, policy.clone()).await.unwrap();
    let addr_a: Multiaddr = node_a.status().listen_addresses[0].parse().unwrap();

    let mut cfg_bob = NetConfig::new(
        peer_bob.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: bob.clone(),
            pass: Some(bob_pass),
            pending_request: None,
            seeds: Vec::new(),
            state: NetworkState::from_anchor(state_a.network_id(), [owner.public()]),
            fetch_full_state: false,
        },
    );
    cfg_bob.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_bob.enable_igd = false;
    let node_bob = start_with_policy(cfg_bob, policy).await.unwrap();

    node_bob.dial(addr_a.clone()).await.unwrap();
    assert_eq!(node_a.status().connected_peers, 1);

    node_a
        .client()
        .remove_member(bob.public(), 401)
        .await
        .unwrap();

    for _ in 0..40 {
        if node_a.status().connected_peers == 0 {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(node_a.status().connected_peers, 0);
    assert!(node_bob.dial(addr_a.clone()).await.is_err());

    for _ in 0..40 {
        if node_bob.status().role == "removed" {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(node_bob.status().role, "removed");
    assert!(node_bob.dial(addr_a).await.is_err());

    let _ = node_bob.shutdown().await;
    let _ = node_a.shutdown().await;
}

#[tokio::test]
async fn ordinary_peer_with_only_pass_and_admin_id_fetches_state_on_demand() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let (owner, peer_a, mut state_a, pass_a) = test_owner_bundle(0xa1, 0xb1, "fetch-net");
    let v2 = state_a
        .build_next_record(
            RecordChange::Settings(NetworkSettings::default_for("fetch-net-v2")),
            &owner,
        )
        .unwrap();
    state_a.apply_record_chain(&[v2]).unwrap();
    let charlie = MemberKey::from_secret([0xa2; 32]);
    let peer_c = PeerKey::from_secret([0xb2; 32]);
    let approval_c = state_a
        .approve_member(charlie.public(), 500, &owner)
        .unwrap();
    let pass_c = PeerPass::sign(&approval_c, peer_c.public(), &charlie).unwrap();

    let mut cfg_a = NetConfig::new(
        peer_a.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: owner.clone(),
            pass: Some(pass_a),
            pending_request: None,
            seeds: Vec::new(),
            state: state_a.clone(),
            fetch_full_state: true,
        },
    );
    cfg_a.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_a.enable_igd = false;
    let node_a = start_with_policy(cfg_a, policy.clone()).await.unwrap();
    let addr_a: Multiaddr = node_a.status().listen_addresses[0].parse().unwrap();

    let mut cfg_c = NetConfig::new(
        peer_c.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: charlie.clone(),
            pass: Some(pass_c),
            pending_request: None,
            seeds: Vec::new(),
            state: NetworkState::from_anchor(state_a.network_id(), [owner.public()]),
            fetch_full_state: false,
        },
    );
    cfg_c.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_c.enable_igd = false;
    let node_c = start_with_policy(cfg_c, policy).await.unwrap();
    assert!(node_c.client().network_record().await.is_err());

    node_c.dial(addr_a).await.unwrap();
    node_c.client().sync_state().await.unwrap();

    let record = node_c.client().network_record().await.unwrap();
    assert_eq!(record.version(), 2);
    assert_eq!(record.payload().settings.name, "fetch-net-v2");
    let members = node_c.client().member_list().await.unwrap();
    assert_eq!(
        members.len(),
        2,
        "expected 2 members, got {}",
        members.len()
    );
    assert!(members.iter().any(|m| m.member_id() == owner.public()));
    assert!(members.iter().any(|m| m.member_id() == charlie.public()));

    let _ = node_c.shutdown().await;
    let _ = node_a.shutdown().await;
}

#[tokio::test]
async fn ordinary_member_cannot_fetch_or_receive_access_requests() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let owner = MemberKey::generate().unwrap();
    let member = MemberKey::generate().unwrap();
    let newcomer = MemberKey::generate().unwrap();
    let peer_a = PeerKey::generate().unwrap();
    let peer_b = PeerKey::generate().unwrap();

    let genesis =
        SignedNetworkRecord::sign_genesis(NetworkSettings::default_for("secret-notes"), &owner)
            .unwrap();
    let network_id = genesis.network_id();
    let owner_approval = SignedMemberApproval::sign(network_id, owner.public(), 100, &owner);
    let pass_a = PeerPass::sign(&owner_approval, peer_a.public(), &owner).unwrap();
    let mut state_a = NetworkState::from_genesis(genesis, owner_approval).unwrap();
    let member_approval = state_a
        .approve_member(member.public(), 101, &owner)
        .unwrap();
    let pass_b = PeerPass::sign(&member_approval, peer_b.public(), &member).unwrap();
    let req = SignedAccessRequest::sign(
        network_id,
        102,
        Some("private note only for admins".to_owned()),
        &newcomer,
    )
    .unwrap();
    state_a.add_access_request(req).unwrap();

    let mut cfg_a = NetConfig::new(
        peer_a.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: owner,
            pass: Some(pass_a),
            pending_request: None,
            seeds: Vec::new(),
            state: state_a.clone(),
            fetch_full_state: true,
        },
    );
    cfg_a.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_a.enable_igd = false;
    let node_a = start_with_policy(cfg_a, policy.clone()).await.unwrap();
    let addr_a: Multiaddr = node_a.status().listen_addresses[0].parse().unwrap();
    let peer_a_id = wire_peer_id(peer_a.public()).unwrap();

    let mut cfg_b = NetConfig::new(
        peer_b.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: member,
            pass: Some(pass_b),
            pending_request: None,
            seeds: Vec::new(),
            state: NetworkState::from_anchor(
                network_id,
                [state_a.latest_record().unwrap().signed_by()],
            ),
            fetch_full_state: false,
        },
    );
    cfg_b.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_b.enable_igd = false;
    let node_b = start_with_policy(cfg_b, policy).await.unwrap();

    node_b.dial(addr_a).await.unwrap();
    node_b.client().sync_state().await.unwrap();
    assert!(node_b.client().access_requests().await.unwrap().is_empty());

    let raw = node_b
        .send_raw_state(peer_a_id, StateRequest::access_requests(None, 64))
        .await
        .unwrap();
    assert_eq!(raw.kind, STATE_RESP_ERROR);
    assert_eq!(raw.error_code, Some(STATE_ERR_UNAUTHORIZED));

    let _ = node_b.shutdown().await;
    let _ = node_a.shutdown().await;
}

#[tokio::test]
async fn equal_height_fork_converges_and_evicts_losing_branch_peer() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let mut k1 = MemberKey::generate().unwrap();
    let mut k2 = MemberKey::generate().unwrap();
    if k1.public() > k2.public() {
        std::mem::swap(&mut k1, &mut k2);
    }
    let winner_owner = k1;
    let loser_owner = k2;
    let losing_admin = MemberKey::generate().unwrap();
    let losing_member = MemberKey::generate().unwrap();

    let peer_winner = PeerKey::generate().unwrap();
    let peer_loser = PeerKey::generate().unwrap();
    let peer_member = PeerKey::generate().unwrap();

    let genesis =
        SignedNetworkRecord::sign_genesis(NetworkSettings::default_for("fork-net"), &winner_owner)
            .unwrap();
    let network_id = genesis.network_id();
    let winner_approval =
        SignedMemberApproval::sign(network_id, winner_owner.public(), 100, &winner_owner);
    let pass_winner =
        PeerPass::sign(&winner_approval, peer_winner.public(), &winner_owner).unwrap();
    let mut base = NetworkState::from_genesis(genesis, winner_approval).unwrap();
    let loser_approval = base
        .approve_member(loser_owner.public(), 101, &winner_owner)
        .unwrap();
    let pass_loser = PeerPass::sign(&loser_approval, peer_loser.public(), &loser_owner).unwrap();
    base.approve_member(losing_admin.public(), 102, &winner_owner)
        .unwrap();

    let v2 = base
        .build_next_record(RecordChange::AddAdmin(loser_owner.public()), &winner_owner)
        .unwrap();
    base.apply_record_chain(std::slice::from_ref(&v2)).unwrap();
    let v3 = base
        .build_next_record(RecordChange::AddOwner(loser_owner.public()), &winner_owner)
        .unwrap();
    base.apply_record_chain(std::slice::from_ref(&v3)).unwrap();

    let mut state_winner = base.clone();
    let mut win_settings = state_winner
        .latest_record()
        .unwrap()
        .payload()
        .settings
        .clone();
    win_settings.name = "winner-v4".to_owned();
    let v4_win = state_winner
        .build_next_record(RecordChange::Settings(win_settings), &winner_owner)
        .unwrap();
    state_winner
        .apply_record_chain(std::slice::from_ref(&v4_win))
        .unwrap();

    let mut state_loser = base.clone();
    let v4_lose = state_loser
        .build_next_record(RecordChange::AddAdmin(losing_admin.public()), &loser_owner)
        .unwrap();
    state_loser
        .apply_record_chain(std::slice::from_ref(&v4_lose))
        .unwrap();
    let losing_member_approval = state_loser
        .approve_member(losing_member.public(), 105, &losing_admin)
        .unwrap();
    let pass_losing_member = PeerPass::sign(
        &losing_member_approval,
        peer_member.public(),
        &losing_member,
    )
    .unwrap();

    let mut cfg_loser = NetConfig::new(
        peer_loser.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: loser_owner,
            pass: Some(pass_loser),
            pending_request: None,
            seeds: Vec::new(),
            state: state_loser.clone(),
            fetch_full_state: true,
        },
    );
    cfg_loser.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_loser.enable_igd = false;
    let node_loser = start_with_policy(cfg_loser, policy.clone()).await.unwrap();
    let addr_loser: Multiaddr = node_loser.status().listen_addresses[0].parse().unwrap();

    let mut cfg_member = NetConfig::new(
        peer_member.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: losing_member.clone(),
            pass: Some(pass_losing_member),
            pending_request: None,
            seeds: Vec::new(),
            state: state_loser,
            fetch_full_state: false,
        },
    );
    cfg_member.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_member.enable_igd = false;
    cfg_member.seeds = vec![addr_loser.clone()];
    let node_member = start_with_policy(cfg_member, policy.clone()).await.unwrap();
    node_member.dial(addr_loser.clone()).await.unwrap();
    assert_eq!(node_loser.status().connected_peers, 1);

    let mut cfg_winner = NetConfig::new(
        peer_winner.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: winner_owner,
            pass: Some(pass_winner),
            pending_request: None,
            seeds: Vec::new(),
            state: state_winner,
            fetch_full_state: true,
        },
    );
    cfg_winner.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_winner.enable_igd = false;
    let node_winner = start_with_policy(cfg_winner, policy).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while node_loser
        .client()
        .announcement_number(peer_member.public())
        .await
        .unwrap()
        .is_none()
    {
        assert!(
            Instant::now() < deadline,
            "the loser never held the member's announcement"
        );
        sleep(Duration::from_millis(20)).await;
    }

    node_winner.dial(addr_loser).await.unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let rec = node_loser.client().network_record().await.unwrap();
        let connected = node_loser.client().connected_peer_members().await.unwrap();
        let losing_member_still_connected = connected
            .iter()
            .any(|(_, member_id)| *member_id == losing_member.public());
        if rec.version() == 4
            && rec.payload().settings.name == "winner-v4"
            && !losing_member_still_connected
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "loser never converged to winner-v4 and evicted losing-branch member; rec={}, connected={}",
            rec.payload().settings.name,
            connected.len()
        );
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        node_loser
            .client()
            .announcement_number(peer_member.public())
            .await
            .unwrap(),
        None
    );

    let _ = node_member.shutdown().await;
    let _ = node_winner.shutdown().await;
    let _ = node_loser.shutdown().await;
}

#[tokio::test]
async fn newcomer_joins_network_past_64_versions_with_large_rules() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let owner = MemberKey::generate().unwrap();
    let late_admin = MemberKey::generate().unwrap();
    let newcomer = MemberKey::generate().unwrap();
    let peer_a = PeerKey::generate().unwrap();
    let peer_b = PeerKey::generate().unwrap();

    let mut settings = NetworkSettings::default_for("deep-net");
    settings.rules = "x".repeat(12 * 1024);
    let genesis = SignedNetworkRecord::sign_genesis(settings.clone(), &owner).unwrap();
    let network_id = genesis.network_id();
    let owner_approval = SignedMemberApproval::sign(network_id, owner.public(), 100, &owner);
    let pass_a = PeerPass::sign(&owner_approval, peer_a.public(), &owner).unwrap();
    let mut state_a = NetworkState::from_genesis(genesis, owner_approval).unwrap();
    state_a
        .approve_member(late_admin.public(), 101, &owner)
        .unwrap();

    for i in 2..=67u64 {
        settings.name = format!("deep-net-v{i}");
        let rec = state_a
            .build_next_record(RecordChange::Settings(settings.clone()), &owner)
            .unwrap();
        state_a
            .apply_record_chain(std::slice::from_ref(&rec))
            .unwrap();
    }
    let v68 = state_a
        .build_next_record(RecordChange::AddAdmin(late_admin.public()), &owner)
        .unwrap();
    state_a
        .apply_record_chain(std::slice::from_ref(&v68))
        .unwrap();
    state_a
        .approve_member(newcomer.public(), 200, &late_admin)
        .unwrap();

    let mut cfg_a = NetConfig::new(
        peer_a.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: owner,
            pass: Some(pass_a),
            pending_request: None,
            seeds: Vec::new(),
            state: state_a,
            fetch_full_state: true,
        },
    );
    cfg_a.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_a.enable_igd = false;
    let node_a = start_with_policy(cfg_a, policy.clone()).await.unwrap();
    let addr_a: Multiaddr = node_a.status().listen_addresses[0].parse().unwrap();

    let join_req = SignedAccessRequest::sign(network_id, 201, None, &newcomer).unwrap();
    let mut cfg_b = NetConfig::new(
        peer_b.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: newcomer,
            pass: None,
            pending_request: Some(join_req),
            seeds: vec![addr_a.to_string()],
            state: NetworkState::from_anchor(network_id, []),
            fetch_full_state: false,
        },
    );
    cfg_b.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_b.seeds = vec![addr_a];
    cfg_b.enable_igd = false;
    let node_b = start_with_policy(cfg_b, policy).await.unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = node_b.status();
        if status.role == "member" && status.connected_peers == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "newcomer never finished multi-page join past v64: {status:?}"
        );
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        node_b.client().network_record().await.unwrap().version(),
        68
    );

    let _ = node_b.shutdown().await;
    let _ = node_a.shutdown().await;
}

#[tokio::test]
async fn join_check_without_signed_request_is_rejected_without_leaking_records() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let owner = MemberKey::generate().unwrap();
    let peer_a = PeerKey::generate().unwrap();
    let outsider = MemberKey::generate().unwrap();
    let peer_outsider = PeerKey::generate().unwrap();

    let genesis =
        SignedNetworkRecord::sign_genesis(NetworkSettings::default_for("private-net"), &owner)
            .unwrap();
    let network_id = genesis.network_id();
    let owner_approval = SignedMemberApproval::sign(network_id, owner.public(), 100, &owner);
    let pass_a = PeerPass::sign(&owner_approval, peer_a.public(), &owner).unwrap();
    let state_a = NetworkState::from_genesis(genesis, owner_approval).unwrap();

    let mut cfg_a = NetConfig::new(
        peer_a.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: owner.clone(),
            pass: Some(pass_a),
            pending_request: None,
            seeds: Vec::new(),
            state: state_a,
            fetch_full_state: true,
        },
    );
    cfg_a.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_a.enable_igd = false;
    let node_a = start_with_policy(cfg_a, policy.clone()).await.unwrap();
    let addr_a: Multiaddr = node_a.status().listen_addresses[0].parse().unwrap();

    let mut cfg_outsider = NetConfig::new(
        peer_outsider.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: outsider,
            pass: None,
            pending_request: None,
            seeds: vec![addr_a.to_string()],
            state: NetworkState::from_anchor(network_id, []),
            fetch_full_state: false,
        },
    );
    cfg_outsider.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_outsider.seeds = vec![addr_a];
    cfg_outsider.enable_igd = false;
    let node_outsider = start_with_policy(cfg_outsider, policy).await.unwrap();

    sleep(Duration::from_millis(400)).await;
    assert_eq!(node_outsider.status().connected_peers, 0);
    assert!(node_outsider.client().network_record().await.is_err());

    let _ = node_outsider.shutdown().await;
    let _ = node_a.shutdown().await;
}

#[tokio::test]
async fn local_mutation_returns_error_when_disk_persist_fails() {
    let blocked = std::env::temp_dir().join(format!(
        "owc-net-persist-fail-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::write(&blocked, b"file").unwrap();

    let owner = MemberKey::generate().unwrap();
    let peer_a = PeerKey::generate().unwrap();
    let candidate = MemberKey::generate().unwrap();
    let genesis =
        SignedNetworkRecord::sign_genesis(NetworkSettings::default_for("disk-fail"), &owner)
            .unwrap();
    let network_id = genesis.network_id();
    let owner_approval = SignedMemberApproval::sign(network_id, owner.public(), 100, &owner);
    let pass_a = PeerPass::sign(&owner_approval, peer_a.public(), &owner).unwrap();
    let state_a = NetworkState::from_genesis(genesis, owner_approval).unwrap();

    let mut cfg = NetConfig::new(
        peer_a.secret(),
        NetMembershipConfig {
            dir: Some(blocked.clone()),
            member_key: owner,
            pass: Some(pass_a),
            pending_request: None,
            seeds: Vec::new(),
            state: state_a,
            fetch_full_state: true,
        },
    );
    cfg.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg.enable_igd = false;
    let node = start_with_policy(cfg, AllowIps::of(&["127.0.0.1"]))
        .await
        .unwrap();

    let err = node
        .client()
        .approve_member(candidate.public(), 200)
        .await
        .unwrap_err();
    assert!(
        err.contains("saving membership state failed"),
        "expected persistence failure, got: {err}"
    );
    assert!(
        !node
            .client()
            .member_list()
            .await
            .unwrap()
            .iter()
            .any(|m| m.member_id() == candidate.public())
    );

    let _ = node.shutdown().await;
    let _ = std::fs::remove_file(&blocked);
}

fn work_message(crawl: &str, body: &[u8]) -> WorkMessage {
    WorkMessage {
        crawl_request: Some("request-1".to_owned()),
        crawl: Some(crawl.to_owned()),
        lease: None,
        kind: 7,
        body: body.to_vec(),
    }
}

fn work_frame(version: u32, message: WorkMessage) -> WorkRequestFrame {
    WorkRequestFrame { version, message }
}

async fn next_work(work: &mut mpsc::Receiver<IncomingWork>) -> IncomingWork {
    timeout(Duration::from_secs(10), work.recv())
        .await
        .expect("no work came")
        .expect("work channel closed")
}

fn busy_with(result: Result<WorkMessage, WorkError>, problem: &str) {
    match result {
        Err(WorkError::Busy(said)) if said.contains(problem) => {}
        other => panic!("expected busy with {problem:?}, got {other:?}"),
    }
}

fn refused_with(result: Result<WorkMessage, WorkError>, problem: &str) {
    match result {
        Err(WorkError::Refused(said)) if said.contains(problem) => {}
        other => panic!("expected refused with {problem:?}, got {other:?}"),
    }
}

fn whole_diary_lines(folder: &std::path::Path) -> Vec<serde_json::Value> {
    let text = std::fs::read_to_string(folder.join(owc_diary::NEWEST)).unwrap_or_default();
    let whole = text.rfind('\n').map_or(0, |end| end + 1);
    text[..whole]
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

async fn diary_line_where(
    folder: &std::path::Path,
    keep: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(line) = whole_diary_lines(folder)
            .into_iter()
            .find(|line| keep(line))
        {
            return line;
        }
        assert!(Instant::now() < deadline, "the diary never had the line");
        sleep(Duration::from_millis(20)).await;
    }
}

fn diary_gap(earlier: &serde_json::Value, later: &serde_json::Value) -> Duration {
    let split = |line: &serde_json::Value| {
        let time = line["time"].as_str().unwrap().to_owned();
        let (date, clock) = time.trim_end_matches('Z').split_once('T').unwrap();
        let mut parts = clock.split(':').map(|part| part.parse::<f64>().unwrap());
        let seconds =
            parts.next().unwrap() * 3_600.0 + parts.next().unwrap() * 60.0 + parts.next().unwrap();
        (date.to_owned(), seconds)
    };
    let (earlier_date, earlier_seconds) = split(earlier);
    let (later_date, later_seconds) = split(later);
    let next_day = if later_date == earlier_date {
        0.0
    } else {
        86_400.0
    };
    Duration::from_secs_f64(later_seconds + next_day - earlier_seconds)
}

async fn diary_lines(folder: &std::path::Path, what: &str, count: usize) -> Vec<serde_json::Value> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let lines: Vec<serde_json::Value> = whole_diary_lines(folder)
            .into_iter()
            .filter(|line| line["what"] == what)
            .collect();
        if lines.len() >= count {
            return lines;
        }
        assert!(
            Instant::now() < deadline,
            "{} of {count} {what} lines came: {lines:?}",
            lines.len()
        );
        sleep(Duration::from_millis(20)).await;
    }
}

fn line_for<'a>(lines: &'a [serde_json::Value], crawl: &str) -> &'a serde_json::Value {
    lines
        .iter()
        .find(|line| line["crawl"] == crawl)
        .unwrap_or_else(|| panic!("no line for {crawl} in {lines:?}"))
}

async fn wait_until_connected(handle: &NetHandle, peers: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while handle
        .client()
        .connected_peer_members()
        .await
        .unwrap()
        .len()
        < peers
    {
        assert!(Instant::now() < deadline, "peers never connected");
        sleep(Duration::from_millis(20)).await;
    }
}

struct WorkPair {
    holder: NetHandle,
    asker: NetHandle,
    work: Option<mpsc::Receiver<IncomingWork>>,
}

async fn start_work_pair(
    holder_byte: u8,
    asker_byte: u8,
    capacity: Option<usize>,
    holder_diary: owc_diary::Diary,
    asker_diary: owc_diary::Diary,
) -> WorkPair {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let mut holder_cfg = test_config(holder_byte, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    holder_cfg.max_probes_per_caller = 0;
    holder_cfg.diary = holder_diary;
    let work = capacity.map(|capacity| {
        let (sender, receiver) = mpsc::channel(capacity);
        holder_cfg.work_requests = Some(sender);
        receiver
    });
    let holder = start_with_policy(holder_cfg, policy.clone()).await.unwrap();
    let holder_addr: Multiaddr = holder.status().listen_addresses[0].parse().unwrap();
    let mut asker_cfg = test_config(asker_byte, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    asker_cfg.max_probes_per_caller = 0;
    asker_cfg.diary = asker_diary;
    let asker = start_with_policy(asker_cfg, policy).await.unwrap();
    asker.dial(holder_addr).await.unwrap();
    wait_until_connected(&asker, 1).await;
    wait_until_connected(&holder, 1).await;
    WorkPair {
        holder,
        asker,
        work,
    }
}

fn ask_in_background(
    asker: &NetHandle,
    target: [u8; 32],
    message: WorkMessage,
    limit: Duration,
) -> JoinHandle<Result<WorkMessage, WorkError>> {
    let client = asker.client();
    tokio::spawn(async move { client.ask_work(target, message, limit).await })
}

#[tokio::test]
async fn closed_peer_reached_by_call_back_keeps_answering_work_past_the_idle_time() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let (open1, addr1, open2, _addr2) = start_verified_open_pair(0xE1, 0xE2, policy.clone()).await;

    let idle = Duration::from_millis(350);
    let (sender, mut work) = mpsc::channel(4);
    let mut closed_cfg = test_config(0xE3, "/ip4/127.0.0.2/udp/0/quic-v1", vec![addr1.clone()]);
    closed_cfg.idle_connection_timeout = idle;
    closed_cfg.ping_interval = Duration::from_secs(60);
    closed_cfg.line_renew_interval = Duration::from_millis(120);
    closed_cfg.line_maintain_interval = Duration::from_millis(100);
    closed_cfg.target_open_lines = 1;
    closed_cfg.work_requests = Some(sender);
    let closed = start_with_policy(closed_cfg, policy).await.unwrap();
    let _ = wait_status(
        &closed,
        |status| status.reach == Reach::Closed && status.open_lines.len() == 1,
        "closed peer line registered",
        Duration::from_secs(5),
    )
    .await;

    open2
        .client()
        .request_callback(addr1, owc_id_for_byte(0xE3))
        .await
        .unwrap();

    let waiting = ask_in_background(
        &open2,
        owc_id_for_byte(0xE3),
        work_message("crawl-1", b"first"),
        Duration::from_secs(10),
    );
    let incoming = next_work(&mut work).await;
    assert_eq!(incoming.peer, owc_id_for_byte(0xE2));
    assert_eq!(incoming.message, work_message("crawl-1", b"first"));
    sleep(idle * 3).await;
    incoming.answer(work_message("crawl-1", b"answer")).unwrap();
    assert_eq!(
        waiting.await.unwrap(),
        Ok(work_message("crawl-1", b"answer"))
    );

    let again = ask_in_background(
        &open2,
        owc_id_for_byte(0xE3),
        work_message("crawl-1", b"second"),
        Duration::from_secs(10),
    );
    next_work(&mut work)
        .await
        .answer(work_message("crawl-1", b"again"))
        .unwrap();
    assert_eq!(again.await.unwrap(), Ok(work_message("crawl-1", b"again")));

    let deadline = Instant::now() + Duration::from_secs(10);
    while !closed
        .client()
        .connected_peer_members()
        .await
        .unwrap()
        .iter()
        .all(|(peer, _)| *peer != owc_id_for_byte(0xE2))
    {
        assert!(Instant::now() < deadline, "the idle connection stayed open");
        sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        open2
            .client()
            .ask_work(
                owc_id_for_byte(0xE3),
                work_message("crawl-1", b"late"),
                Duration::from_secs(5),
            )
            .await,
        Err(WorkError::NotConnected)
    );

    closed.shutdown().await.unwrap();
    open2.shutdown().await.unwrap();
    open1.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_connection_made_for_work_closes_an_idle_time_after_the_work_while_a_neighbour_stays() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let idle = Duration::from_millis(500);
    let quiet = |config: &mut NetConfig| {
        config.idle_connection_timeout = idle;
        config.ping_interval = Duration::from_secs(60);
        config.compare_interval = idle / 4;
        config.reach_recheck_interval = idle / 3;
        config.failed_recheck_interval = idle / 3;
    };
    let (sender, mut work) = mpsc::channel(4);
    let mut holder_cfg = neighbour_config(0xEC, Vec::new());
    quiet(&mut holder_cfg);
    holder_cfg.work_requests = Some(sender);
    holder_cfg.accepted_neighbours = 1;
    holder_cfg.neighbours = 0;
    let holder = start_with_policy(holder_cfg, policy.clone()).await.unwrap();
    let holder_addr: Multiaddr = holder.status().listen_addresses[0].parse().unwrap();

    let neighbour_folder = tempfile::tempdir().unwrap();
    let mut neighbour_cfg = neighbour_config(0xED, vec![holder_addr.clone()]);
    quiet(&mut neighbour_cfg);
    let neighbour_diary = owc_diary::Diary::open(neighbour_folder.path());
    neighbour_cfg.diary = neighbour_diary.clone();
    let neighbour = start_with_policy(neighbour_cfg, policy.clone())
        .await
        .unwrap();
    let neighbour_addr: Multiaddr = neighbour.status().listen_addresses[0].parse().unwrap();
    wait_status(
        &neighbour,
        |status| status.neighbours.len() == 1,
        "the neighbour picked the holder",
        Duration::from_secs(10),
    )
    .await;
    let mut asker_cfg = neighbour_config(0xEE, vec![neighbour_addr]);
    quiet(&mut asker_cfg);
    asker_cfg.neighbours = 1;
    let asker = start_with_policy(asker_cfg, policy).await.unwrap();
    wait_status(
        &asker,
        |status| status.neighbours.len() == 1,
        "the asker has a neighbour of its own",
        Duration::from_secs(10),
    )
    .await;
    asker.dial(holder_addr).await.unwrap();

    let waiting = ask_in_background(
        &asker,
        owc_id_for_byte(0xEC),
        work_message("crawl-1", b"first"),
        Duration::from_secs(10),
    );
    let incoming = next_work(&mut work).await;
    sleep(idle * 2).await;
    incoming.answer(work_message("crawl-1", b"done")).unwrap();
    assert_eq!(waiting.await.unwrap(), Ok(work_message("crawl-1", b"done")));
    let answered = Instant::now();
    let closed = wait_status(
        &asker,
        |status| status.connected_peers == 1 && status.neighbours.len() == 1,
        "the connection made for work closed",
        idle * 6,
    )
    .await;
    let open_for = answered.elapsed();
    assert!(
        open_for >= idle * 3 / 4,
        "closed after {open_for:?}: {closed:?}"
    );
    assert!(open_for <= idle * 4, "closed after {open_for:?}");
    sleep(idle * 2).await;
    let status = neighbour.status();
    assert_eq!(status.connected_peers, 2, "{status:?}");
    assert_eq!(status.neighbours.len(), 2, "{status:?}");

    asker.shutdown().await.unwrap();
    neighbour.shutdown().await.unwrap();
    holder.shutdown().await.unwrap();
    let written = diary_written(&neighbour_diary, neighbour_folder.path());
    let count = |what: &str| written.iter().filter(|line| line["what"] == what).count();
    assert_eq!((count("neighbour_picked"), count("neighbour_lost")), (1, 0));
}

#[tokio::test]
async fn waiting_work_times_out_at_the_callers_limit_and_unanswered_work_frees_its_place() {
    let holder_folder = tempfile::tempdir().unwrap();
    let asker_folder = tempfile::tempdir().unwrap();
    let holder_diary = owc_diary::Diary::open(holder_folder.path());
    let asker_diary = owc_diary::Diary::open(asker_folder.path());
    let pair = start_work_pair(
        0xE4,
        0xE5,
        Some(4),
        holder_diary.clone(),
        asker_diary.clone(),
    )
    .await;
    let mut work = pair.work.unwrap();
    let holder_id = owc_id_for_byte(0xE4);

    let limit = Duration::from_millis(300);
    let started = Instant::now();
    let result = pair
        .asker
        .client()
        .ask_work(holder_id, work_message("crawl-late", b"secret body"), limit)
        .await;
    assert_eq!(result, Err(WorkError::TimedOut));
    assert!(started.elapsed() < Duration::from_secs(10));
    let late = next_work(&mut work).await;

    let dropped = ask_in_background(
        &pair.asker,
        holder_id,
        work_message("crawl-dropped", b"dropped"),
        Duration::from_secs(10),
    );
    drop(next_work(&mut work).await);
    busy_with(dropped.await.unwrap(), "not answered");

    late.answer(work_message("crawl-late", b"secret answer"))
        .unwrap();
    let answered = ask_in_background(
        &pair.asker,
        holder_id,
        work_message("crawl-done", b"next"),
        Duration::from_secs(10),
    );
    next_work(&mut work)
        .await
        .answer(work_message("crawl-done", b"done"))
        .unwrap();
    assert_eq!(
        answered.await.unwrap(),
        Ok(work_message("crawl-done", b"done"))
    );

    for (what, crawl) in [
        ("work_timed_out", "crawl-late"),
        ("work_refused", "crawl-dropped"),
        ("work_answered", "crawl-done"),
    ] {
        let lines = diary_lines(asker_folder.path(), what, 1).await;
        let line = line_for(&lines, crawl);
        assert_eq!(line["crawl_request"], "request-1");
        assert_eq!(line["kind"], 7);
    }

    let handled = diary_lines(holder_folder.path(), "work_handled", 3).await;
    assert_eq!(
        line_for(&handled, "crawl-dropped")["problem"],
        "the work was not answered"
    );
    assert!(line_for(&handled, "crawl-done").get("problem").is_none());
    assert!(line_for(&handled, "crawl-late").get("problem").is_some());

    pair.asker.shutdown().await.unwrap();
    pair.holder.shutdown().await.unwrap();
    holder_diary.close();
    asker_diary.close();
    for folder in [&holder_folder, &asker_folder] {
        let written = std::fs::read_to_string(folder.path().join(owc_diary::NEWEST)).unwrap();
        assert!(!written.contains("secret"));
    }
}

#[tokio::test]
async fn work_is_refused_as_busy_without_holding_up_the_peer() {
    let pair = start_work_pair(
        0xE6,
        0xE7,
        None,
        owc_diary::Diary::default(),
        owc_diary::Diary::default(),
    )
    .await;
    for _ in 0..2 * MAX_WAITING_PER_PEER {
        busy_with(
            pair.asker
                .client()
                .ask_work(
                    owc_id_for_byte(0xE6),
                    work_message("crawl-3", b"a"),
                    Duration::from_secs(5),
                )
                .await,
            "takes no work",
        );
    }
    pair.asker.shutdown().await.unwrap();
    pair.holder.shutdown().await.unwrap();

    let pair = start_work_pair(
        0xE8,
        0xE9,
        Some(1),
        owc_diary::Diary::default(),
        owc_diary::Diary::default(),
    )
    .await;
    let work = pair.work.unwrap();
    let first = ask_in_background(
        &pair.asker,
        owc_id_for_byte(0xE8),
        work_message("crawl-3", b"b"),
        Duration::from_secs(10),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while work.is_empty() {
        assert!(
            Instant::now() < deadline,
            "the first work request never came"
        );
        sleep(Duration::from_millis(20)).await;
    }
    busy_with(
        pair.asker
            .client()
            .ask_work(
                owc_id_for_byte(0xE8),
                work_message("crawl-3", b"c"),
                Duration::from_secs(10),
            )
            .await,
        "too much work is waiting",
    );
    assert_eq!(
        timeout(
            Duration::from_secs(5),
            pair.holder.client().connected_peer_members()
        )
        .await
        .unwrap()
        .unwrap()
        .len(),
        1
    );

    drop(work);
    busy_with(first.await.unwrap(), "not answered");
    busy_with(
        pair.asker
            .client()
            .ask_work(
                owc_id_for_byte(0xE8),
                work_message("crawl-3", b"d"),
                Duration::from_secs(5),
            )
            .await,
        "takes no work",
    );

    pair.asker.shutdown().await.unwrap();
    pair.holder.shutdown().await.unwrap();
}

#[tokio::test]
async fn limits_on_asked_and_waiting_work_hold_between_two_peers() {
    let pair = start_work_pair(
        0xD3,
        0xD4,
        Some(4 * MAX_WAITING_PER_PEER),
        owc_diary::Diary::default(),
        owc_diary::Diary::default(),
    )
    .await;
    let mut work = pair.work.unwrap();
    let holder_id = owc_id_for_byte(0xD3);
    let holder_peer = wire_id_for_byte(0xD3);

    let mut asking = Vec::new();
    let mut held = Vec::new();
    for _ in 0..MAX_ASKED_PER_PEER {
        asking.push(ask_in_background(
            &pair.asker,
            holder_id,
            work_message("crawl-6", b"held"),
            Duration::from_secs(60),
        ));
        held.push(next_work(&mut work).await);
    }
    busy_with(
        pair.asker
            .client()
            .ask_work(
                holder_id,
                work_message("crawl-6", b"one more"),
                Duration::from_secs(5),
            )
            .await,
        "being asked already",
    );
    busy_with(
        pair.asker
            .send_raw_work(
                holder_peer,
                work_frame(WORK_VERSION, work_message("crawl-6", b"raw")),
            )
            .await,
        "too much work is waiting",
    );

    held.pop()
        .unwrap()
        .answer(work_message("crawl-6", b"answer"))
        .unwrap();
    assert_eq!(
        asking.pop().unwrap().await.unwrap(),
        Ok(work_message("crawl-6", b"answer"))
    );
    let through = ask_in_background(
        &pair.asker,
        holder_id,
        work_message("crawl-6", b"freed"),
        Duration::from_secs(10),
    );
    next_work(&mut work)
        .await
        .answer(work_message("crawl-6", b"freed"))
        .unwrap();
    assert_eq!(
        through.await.unwrap(),
        Ok(work_message("crawl-6", b"freed"))
    );

    for asking in &asking {
        asking.abort();
    }
    let last = ask_in_background(
        &pair.asker,
        holder_id,
        work_message("crawl-6", b"after the callers left"),
        Duration::from_secs(10),
    );
    held.push(next_work(&mut work).await);
    busy_with(
        pair.asker
            .client()
            .ask_work(
                holder_id,
                work_message("crawl-6", b"one too many"),
                Duration::from_secs(5),
            )
            .await,
        "too much work is waiting",
    );

    drop(held);
    busy_with(last.await.unwrap(), "not answered");
    pair.asker.shutdown().await.unwrap();
    pair.holder.shutdown().await.unwrap();
}

#[tokio::test]
async fn work_that_breaks_the_rules_is_refused_and_written_down_without_its_text() {
    let holder_folder = tempfile::tempdir().unwrap();
    let holder_diary = owc_diary::Diary::open(holder_folder.path());
    let pair = start_work_pair(
        0xD5,
        0xD6,
        Some(4),
        holder_diary.clone(),
        owc_diary::Diary::default(),
    )
    .await;
    let mut work = pair.work.unwrap();
    let holder_id = owc_id_for_byte(0xD5);
    let holder_peer = wire_id_for_byte(0xD5);

    refused_with(
        timeout(
            Duration::from_secs(10),
            pair.asker.send_raw_work(
                holder_peer,
                work_frame(WORK_VERSION + 1, work_message("crawl-new", b"x")),
            ),
        )
        .await
        .unwrap(),
        "version",
    );
    let long_id = "l".repeat(MAX_WORK_ID_BYTES + 1);
    refused_with(
        timeout(
            Duration::from_secs(10),
            pair.asker.send_raw_work(
                holder_peer,
                work_frame(WORK_VERSION, work_message(&long_id, b"x")),
            ),
        )
        .await
        .unwrap(),
        "longer",
    );
    let too_large = WorkMessage {
        body: vec![0; MAX_WORK_BODY_BYTES + 1],
        ..work_message("crawl-large", b"")
    };
    assert!(matches!(
        pair.asker
            .client()
            .ask_work(holder_id, too_large.clone(), Duration::from_secs(5))
            .await,
        Err(WorkError::Failed(_))
    ));

    let longest_id = "i".repeat(MAX_WORK_ID_BYTES);
    let largest = WorkMessage {
        lease: Some(longest_id.clone()),
        body: vec![1; MAX_WORK_BODY_BYTES],
        ..work_message(&longest_id, b"")
    };
    let asking = ask_in_background(
        &pair.asker,
        holder_id,
        largest.clone(),
        Duration::from_secs(10),
    );
    let incoming = next_work(&mut work).await;
    assert_eq!(incoming.message, largest);
    assert!(incoming.answer(too_large).is_err());
    busy_with(asking.await.unwrap(), "larger");
    assert!(work.try_recv().is_err());

    let handled = diary_lines(holder_folder.path(), "work_handled", 3).await;
    let refused: Vec<&serde_json::Value> = handled
        .iter()
        .filter(|line| line.get("crawl").is_none())
        .collect();
    assert_eq!(refused.len(), 2);
    for line in refused {
        assert!(line.get("kind").is_none());
        assert!(line.get("crawl_request").is_none());
    }
    assert!(
        line_for(&handled, &longest_id)["problem"]
            .as_str()
            .unwrap()
            .contains("larger")
    );

    pair.asker.shutdown().await.unwrap();
    pair.holder.shutdown().await.unwrap();
    holder_diary.close();
    let written = std::fs::read_to_string(holder_folder.path().join(owc_diary::NEWEST)).unwrap();
    assert!(!written.contains(&long_id));
}

#[tokio::test]
async fn unauthenticated_peer_gets_no_work_through() {
    let holder_folder = tempfile::tempdir().unwrap();
    let holder_diary = owc_diary::Diary::open(holder_folder.path());
    let policy = AllowIps::of(&["127.0.0.1"]);
    let (sender, mut work) = mpsc::channel(4);
    let mut cfg_a = test_config(0xEA, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    cfg_a.auth_timeout = Duration::from_secs(5);
    cfg_a.max_probes_per_caller = 0;
    cfg_a.work_requests = Some(sender);
    cfg_a.diary = holder_diary.clone();
    let node_a = start_with_policy(cfg_a, policy.clone()).await.unwrap();
    let addr_a: Multiaddr = node_a.status().listen_addresses[0].parse().unwrap();

    let mut cfg_b = test_config(0xEB, "/ip4/127.0.0.1/udp/0/quic-v1", vec![addr_a]);
    cfg_b.skip_auto_handshake = true;
    cfg_b.auth_timeout = Duration::from_secs(5);
    let node_b = start_with_policy(cfg_b, policy).await.unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    let refused = loop {
        let result = node_b
            .send_raw_work(
                wire_id_for_byte(0xEA),
                work_frame(WORK_VERSION, work_message("crawl-4", b"x")),
            )
            .await;
        if !matches!(result, Err(WorkError::Failed(_))) || Instant::now() > deadline {
            break result;
        }
        sleep(Duration::from_millis(20)).await;
    };
    refused_with(refused, "not authenticated");
    assert!(work.try_recv().is_err());
    let handled = diary_lines(holder_folder.path(), "work_handled", 1).await;
    assert_eq!(handled[0]["problem"], "peer is not authenticated");
    assert!(handled[0].get("crawl").is_none());
    assert!(handled[0].get("kind").is_none());

    let _ = node_b.shutdown().await;
    let _ = node_a.shutdown().await;
}

#[tokio::test]
async fn removed_members_peer_gets_no_more_work_through() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let (owner, peer_a, mut state_a, pass_a) = test_owner_bundle(0xF1, 0xF2, "work-net");
    let bob = MemberKey::from_secret([0xF3; 32]);
    let peer_bob = PeerKey::from_secret([0xF4; 32]);
    let bob_approval = state_a.approve_member(bob.public(), 400, &owner).unwrap();
    let bob_pass = PeerPass::sign(&bob_approval, peer_bob.public(), &bob).unwrap();

    let holder_folder = tempfile::tempdir().unwrap();
    let (sender, mut work) = mpsc::channel(4);
    let mut cfg_a = NetConfig::new(
        peer_a.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: owner.clone(),
            pass: Some(pass_a),
            pending_request: None,
            seeds: Vec::new(),
            state: state_a.clone(),
            fetch_full_state: true,
        },
    );
    cfg_a.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_a.enable_igd = false;
    cfg_a.diary = owc_diary::Diary::open(holder_folder.path());
    cfg_a.work_requests = Some(sender);
    let node_a = start_with_policy(cfg_a, policy.clone()).await.unwrap();
    let addr_a: Multiaddr = node_a.status().listen_addresses[0].parse().unwrap();

    let mut cfg_bob = NetConfig::new(
        peer_bob.secret(),
        NetMembershipConfig {
            dir: None,
            member_key: bob.clone(),
            pass: Some(bob_pass),
            pending_request: None,
            seeds: Vec::new(),
            state: NetworkState::from_anchor(state_a.network_id(), [owner.public()]),
            fetch_full_state: false,
        },
    );
    cfg_bob.listen = vec!["/ip4/127.0.0.1/udp/0/quic-v1".parse().unwrap()];
    cfg_bob.enable_igd = false;
    let node_bob = start_with_policy(cfg_bob, policy).await.unwrap();
    node_bob.dial(addr_a).await.unwrap();
    wait_until_connected(&node_bob, 1).await;

    let holder_id = peer_a.public();
    let waiting = ask_in_background(
        &node_bob,
        holder_id,
        work_message("crawl-5", b"before"),
        Duration::from_secs(10),
    );
    let mut incoming = next_work(&mut work).await;
    assert_eq!(incoming.member, bob.public());

    node_a
        .client()
        .remove_member(bob.public(), 401)
        .await
        .unwrap();
    timeout(Duration::from_secs(5), incoming.gone())
        .await
        .expect("the holder was never told that the asker is gone");
    assert!(matches!(
        timeout(Duration::from_secs(5), waiting)
            .await
            .unwrap()
            .unwrap(),
        Err(WorkError::Failed(_))
    ));
    incoming
        .answer(work_message("crawl-5", b"for nobody"))
        .unwrap();
    assert_eq!(
        node_bob
            .client()
            .ask_work(
                holder_id,
                work_message("crawl-5", b"after"),
                Duration::from_secs(5)
            )
            .await,
        Err(WorkError::NotConnected)
    );
    assert!(work.try_recv().is_err());
    let handled = diary_lines(holder_folder.path(), "work_handled", 1).await;
    assert_eq!(
        line_for(&handled, "crawl-5")["problem"],
        "the asking member was removed"
    );

    let _ = node_bob.shutdown().await;
    let _ = node_a.shutdown().await;
}

fn announcement_by(byte: u8, number: u64, addrs: Vec<String>) -> SignedEnvelope {
    announcement_with_secret([byte; 32], number, addrs)
}

fn announcement_with_secret(secret: [u8; 32], number: u64, addrs: Vec<String>) -> SignedEnvelope {
    announcement_storing(secret, number, addrs, 0)
}

fn announcement_storing(
    secret: [u8; 32],
    number: u64,
    addrs: Vec<String>,
    storage_used: u64,
) -> SignedEnvelope {
    let owner = MemberKey::from_secret([0xA5; 32]);
    let peer = PeerKey::from_secret(secret);
    let membership = shared_test_membership(secret);
    let payload = AnnouncementPayload {
        network_id: ByteArray::from(membership.state.network_id()),
        peer_id: ByteArray::from(peer.public()),
        member_id: ByteArray::from(owner.public()),
        number,
        reach: "open".to_owned(),
        addrs,
        holders: Vec::new(),
        offer: AnnouncedOffer::default(),
        storage_used,
        pass: membership.pass.unwrap(),
    };
    SignedAnnouncement::sign(payload, &peer)
        .unwrap()
        .envelope()
        .clone()
}

fn push_of(announcements: Vec<SignedEnvelope>) -> StateRequest {
    StateRequest::push(News {
        announcements,
        ..News::default()
    })
}

fn neighbour_config(byte: u8, seeds: Vec<Multiaddr>) -> NetConfig {
    let mut config = test_config(byte, "/ip4/127.0.0.1/udp/0/quic-v1", seeds);
    config.line_maintain_interval = Duration::from_millis(100);
    config.compare_interval = Duration::from_millis(200);
    config.dial_cooldown = Duration::from_millis(200);
    config
}

async fn number_held(handle: &NetHandle, byte: u8) -> Option<u64> {
    handle
        .client()
        .announcement_number(owc_id_for_byte(byte))
        .await
        .unwrap()
}

fn hold_from_start(config: &mut NetConfig, folder: &std::path::Path, held: Vec<SignedEnvelope>) {
    let changes: Vec<owc_membership::Change> = held
        .into_iter()
        .map(|envelope| {
            let announcement = SignedAnnouncement::from_envelope(envelope.clone()).unwrap();
            owc_membership::Change::Kept {
                peer: announcement.peer_id(),
                number: announcement.number(),
                envelope,
            }
        })
        .collect();
    owc_membership::AnnouncementLog::open(folder)
        .unwrap()
        .0
        .write(&changes)
        .unwrap();
    config.membership.dir = Some(folder.to_path_buf());
}

fn saved_peers(folder: &std::path::Path) -> Vec<[u8; 32]> {
    let mut saved: Vec<[u8; 32]> = owc_membership::AnnouncementLog::open(folder)
        .unwrap()
        .1
        .iter()
        .map(SignedAnnouncement::peer_id)
        .collect();
    saved.sort();
    saved
}

#[tokio::test]
async fn every_peer_comes_to_hold_every_announcement_and_keeps_no_more_connections_than_its_neighbours()
 {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let idle = Duration::from_millis(300);
    let bytes: Vec<u8> = (0x60..0x6A).collect();
    let mut peers = Vec::new();
    let mut seed = Vec::new();
    for &byte in &bytes {
        let mut config = neighbour_config(byte, seed.clone());
        config.neighbours = 2;
        config.swap_interval = Duration::from_secs(2);
        config.idle_connection_timeout = idle;
        config.ping_interval = Duration::from_secs(60);
        let handle = start_with_policy(config, policy.clone()).await.unwrap();
        if seed.is_empty() {
            seed = vec![handle.status().listen_addresses[0].parse().unwrap()];
        }
        peers.push(handle);
    }
    for handle in &peers {
        wait_status(
            handle,
            |status| status.reach == Reach::Open && status.announcements == bytes.len() as u32,
            "every announcement held",
            Duration::from_secs(20),
        )
        .await;
    }
    for handle in &peers {
        for &byte in &bytes {
            assert!(number_held(handle, byte).await.is_some());
        }
    }
    let last = peers.last().unwrap();
    for handle in &peers[..peers.len() - 1] {
        let addr: Multiaddr = handle.status().listen_addresses[0].parse().unwrap();
        last.dial(addr).await.unwrap();
    }
    assert_eq!(last.status().connected_peers as usize, bytes.len() - 1);
    for handle in &peers {
        wait_status(
            handle,
            |status| {
                !status.neighbours.is_empty()
                    && status.connected_peers as usize == status.neighbours.len()
            },
            "connected only to its neighbours",
            Duration::from_secs(10),
        )
        .await;
    }
    let first = &peers[1];
    let fewest = peers
        .iter()
        .map(|handle| handle.status().connected_peers)
        .min()
        .unwrap();
    assert!(
        (fewest as usize) < bytes.len() - 1,
        "every peer stayed connected to every other: {:?}",
        first.status()
    );
    for handle in peers {
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_new_announcement_is_passed_from_neighbour_to_neighbour_as_soon_as_it_is_signed() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let bytes: Vec<u8> = (0x70..0x75).collect();
    let mut peers = Vec::new();
    let mut seed = Vec::new();
    for &byte in &bytes {
        let mut config = neighbour_config(byte, seed.clone());
        config.neighbours = 1;
        config.compare_interval = Duration::from_secs(60);
        let handle = start_with_policy(config, policy.clone()).await.unwrap();
        if seed.is_empty() {
            seed = vec![handle.status().listen_addresses[0].parse().unwrap()];
        }
        peers.push(handle);
    }
    for handle in &peers {
        wait_status(
            handle,
            |status| status.announcements == bytes.len() as u32,
            "every announcement held",
            Duration::from_secs(20),
        )
        .await;
    }
    let changed = bytes[2];
    let before = number_held(&peers[2], changed).await.unwrap();
    peers[2].client().set_offer(
        AnnouncedOffer {
            cores: Some(4),
            ..AnnouncedOffer::default()
        },
        0,
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    for handle in &peers {
        while number_held(handle, changed).await <= Some(before) {
            assert!(
                Instant::now() < deadline,
                "the new announcement did not arrive"
            );
            sleep(Duration::from_millis(20)).await;
        }
    }
    for handle in peers {
        handle.shutdown().await.unwrap();
    }
}

struct HolderAndNeighbour {
    holder: NetHandle,
    neighbour: NetHandle,
    pusher: NetHandle,
    holder_peer: PeerId,
}

async fn start_holder_and_neighbour(
    bytes: [u8; 3],
    holder_config: impl FnOnce(&mut NetConfig),
) -> HolderAndNeighbour {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let mut config = neighbour_config(bytes[0], Vec::new());
    holder_config(&mut config);
    let holder = start_with_policy(config, policy.clone()).await.unwrap();
    let holder_addr: Multiaddr = holder.status().listen_addresses[0].parse().unwrap();
    let mut config = neighbour_config(bytes[1], vec![holder_addr.clone()]);
    config.compare_interval = Duration::from_secs(60);
    let neighbour = start_with_policy(config, policy.clone()).await.unwrap();
    wait_status(
        &neighbour,
        |status| status.neighbours.len() == 1,
        "the neighbour picked the holder",
        Duration::from_secs(10),
    )
    .await;
    let mut pusher_config = neighbour_config(bytes[2], Vec::new());
    pusher_config.neighbours = 0;
    let pusher = start_with_policy(pusher_config, policy).await.unwrap();
    pusher.dial(holder_addr).await.unwrap();
    wait_until_connected(&pusher, 1).await;
    HolderAndNeighbour {
        holder,
        neighbour,
        pusher,
        holder_peer: wire_id_for_byte(bytes[0]),
    }
}

#[tokio::test]
async fn an_announcement_that_fails_its_checks_or_is_not_newer_is_neither_kept_nor_passed_on() {
    let owner = MemberKey::from_secret([0xA5; 32]);
    let removed_member = MemberKey::from_secret([0x3C; 32]);
    let removed_peer = PeerKey::from_secret([0x86; 32]);
    let peers = start_holder_and_neighbour([0x80, 0x88, 0x89], |config| {
        let state = &mut config.membership.state;
        let approval = state
            .approve_member(removed_member.public(), 2, &owner)
            .unwrap();
        state.add_approval(approval).unwrap();
        let removal = state
            .remove_member(removed_member.public(), 3, &owner)
            .unwrap();
        state.add_removal(removal).unwrap();
    })
    .await;

    let mut forged = announcement_by(0x81, 1, Vec::new());
    forged.signature = ByteArray::from(PeerKey::from_secret([0x99; 32]).sign(b"something else"));
    let wrong_pass = {
        let membership = shared_test_membership([0x83; 32]);
        let peer = PeerKey::from_secret([0x82; 32]);
        let payload = AnnouncementPayload {
            network_id: ByteArray::from(membership.state.network_id()),
            peer_id: ByteArray::from(peer.public()),
            member_id: ByteArray::from(owner.public()),
            number: 1,
            reach: "open".to_owned(),
            addrs: Vec::new(),
            holders: Vec::new(),
            offer: AnnouncedOffer::default(),
            storage_used: 0,
            pass: membership.pass.unwrap(),
        };
        let bytes = minicbor::to_vec(&payload).unwrap();
        SignedEnvelope::sign(ANNOUNCEMENT_LABEL, bytes, |message| peer.sign(message))
    };
    let removed = {
        let membership = shared_test_membership([0x86; 32]);
        let approval = SignedMemberApproval::sign(
            membership.state.network_id(),
            removed_member.public(),
            2,
            &owner,
        );
        let payload = AnnouncementPayload {
            network_id: ByteArray::from(membership.state.network_id()),
            peer_id: ByteArray::from(removed_peer.public()),
            member_id: ByteArray::from(removed_member.public()),
            number: 1,
            reach: "open".to_owned(),
            addrs: Vec::new(),
            holders: Vec::new(),
            offer: AnnouncedOffer::default(),
            storage_used: 0,
            pass: PeerPass::sign(&approval, removed_peer.public(), &removed_member).unwrap(),
        };
        SignedAnnouncement::sign(payload, &removed_peer)
            .unwrap()
            .envelope()
            .clone()
    };
    let too_large = {
        let peer = PeerKey::from_secret([0x87; 32]);
        SignedEnvelope::sign(
            ANNOUNCEMENT_LABEL,
            vec![0xA0; MAX_ANNOUNCEMENT_BYTES + 1],
            |message| peer.sign(message),
        )
    };
    wait_reach(&peers.holder, Reach::Open, Duration::from_secs(5)).await;
    wait_status(
        &peers.neighbour,
        |status| status.announcements == 2,
        "the neighbour holds both announcements",
        Duration::from_secs(5),
    )
    .await;
    let heard_before = peers.neighbour.announcements_heard().await;
    let newest = announcement_by(0x84, 10, vec!["/ip4/30.77.0.4/udp/1/quic-v1".to_owned()]);
    let older = announcement_by(0x84, 5, vec!["/ip4/30.77.0.5/udp/1/quic-v1".to_owned()]);
    let good = announcement_by(0x85, 1, Vec::new());

    for push in [
        vec![newest],
        vec![forged, wrong_pass, removed, too_large, older],
        vec![good],
    ] {
        let answer = peers
            .pusher
            .send_raw_state(peers.holder_peer, push_of(push))
            .await
            .unwrap();
        assert_ne!(answer.kind, STATE_RESP_ERROR, "{answer:?}");
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while number_held(&peers.neighbour, 0x85).await != Some(1) {
        assert!(
            Instant::now() < deadline,
            "the good announcement was not passed on"
        );
        sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        peers.neighbour.announcements_heard().await - heard_before,
        2
    );
    for handle in [&peers.holder, &peers.neighbour] {
        assert_eq!(number_held(handle, 0x84).await, Some(10));
        for byte in [0x81, 0x82, 0x86, 0x87] {
            assert_eq!(number_held(handle, byte).await, None, "peer {byte:#x}");
        }
    }
    for handle in [peers.pusher, peers.neighbour, peers.holder] {
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn one_peer_cannot_make_another_hold_or_pass_on_without_bound() {
    let peers = start_holder_and_neighbour([0x90, 0x91, 0x92], |config| {
        config.max_announcements = 5;
    })
    .await;
    wait_status(
        &peers.holder,
        |status| status.announcements == 2,
        "the holder holds its own and its neighbour's announcement",
        Duration::from_secs(5),
    )
    .await;
    let many: Vec<SignedEnvelope> = (0..MAX_PUSH_ITEMS + 1)
        .map(|index| {
            let mut secret = [0x93; 32];
            secret[..8].copy_from_slice(&(index as u64).to_be_bytes());
            announcement_with_secret(secret, 1, Vec::new())
        })
        .collect();
    let too_many = peers
        .pusher
        .send_raw_state(peers.holder_peer, push_of(many.clone()))
        .await
        .unwrap();
    assert_eq!(too_many.kind, STATE_RESP_ERROR);
    assert_eq!(peers.holder.status().announcements, 2);

    let mut overloaded = false;
    for chunk in many[..MAX_PUSH_ITEMS].chunks(2).cycle().take(40) {
        let answer = peers
            .pusher
            .send_raw_state(peers.holder_peer, push_of(chunk.to_vec()))
            .await
            .unwrap();
        overloaded |= answer.error_code == Some(STATE_ERR_OVERLOADED);
    }
    assert!(overloaded, "a flood of pushes was never refused");
    assert_eq!(peers.holder.status().announcements, 5);
    sleep(Duration::from_millis(500)).await;
    assert!(peers.neighbour.status().announcements <= 5);
    for handle in [peers.pusher, peers.neighbour, peers.holder] {
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn an_open_peer_swaps_a_neighbour_for_another_now_and_then() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folder = tempfile::tempdir().unwrap();
    let bytes: Vec<u8> = (0xA0..0xA4).collect();
    let mut peers = Vec::new();
    let mut seed = Vec::new();
    for &byte in &bytes {
        let mut config = neighbour_config(byte, seed.clone());
        config.neighbours = 1;
        if byte == bytes[1] {
            config.swap_interval = Duration::from_millis(300);
            config.diary = owc_diary::Diary::open(folder.path());
        }
        let handle = start_with_policy(config, policy.clone()).await.unwrap();
        if seed.is_empty() {
            seed = vec![handle.status().listen_addresses[0].parse().unwrap()];
        }
        peers.push(handle);
    }
    let swapped = diary_lines(folder.path(), "neighbour_swapped", 2).await;
    let picked = diary_lines(folder.path(), "neighbour_picked", 3).await;
    let distinct: HashSet<&str> = picked
        .iter()
        .map(|line| line["peer"].as_str().unwrap())
        .collect();
    assert!(distinct.len() >= 2, "{picked:?} {swapped:?}");
    for handle in peers {
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_peer_that_is_not_open_is_reached_by_its_peer_id_through_the_open_peer_in_its_announcement()
 {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let (open1, addr1, open2, _addr2) = start_verified_open_pair(0xB1, 0xB2, policy.clone()).await;
    let mut closed_cfg = neighbour_config(0xB3, vec![addr1]);
    closed_cfg.listen = vec!["/ip4/127.0.0.2/udp/0/quic-v1".parse().unwrap()];
    closed_cfg.target_open_lines = 1;
    let closed = start_with_policy(closed_cfg, policy).await.unwrap();
    wait_status(
        &closed,
        |status| status.reach == Reach::Closed && status.open_lines.len() == 1,
        "closed peer holds a line",
        Duration::from_secs(5),
    )
    .await;
    let target = owc_id_for_byte(0xB3);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let how = open2.client().announced(target).await.unwrap();
        if how.is_some_and(|how| how.reach == "closed" && how.holders.len() == 1) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the announcement never named the line"
        );
        sleep(Duration::from_millis(20)).await;
    }
    assert!(
        open2
            .client()
            .connected_peer_members()
            .await
            .unwrap()
            .iter()
            .all(|(peer, _)| *peer != target)
    );
    open2.client().reach_peer(target).await.unwrap();
    assert!(
        open2
            .client()
            .connected_peer_members()
            .await
            .unwrap()
            .iter()
            .any(|(peer, _)| *peer == target)
    );
    for handle in [closed, open2, open1] {
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_newcomer_takes_the_announcements_of_the_first_peer_it_reaches_before_it_has_neighbours()
{
    let policy = AllowIps::of(&["127.0.0.1"]);
    let (open1, addr1, open2, _addr2) = start_verified_open_pair(0xC1, 0xC2, policy.clone()).await;
    wait_status(
        &open1,
        |status| status.announcements == 2,
        "the open peers hold each other's announcements",
        Duration::from_secs(10),
    )
    .await;
    let mut config = neighbour_config(0xC3, vec![addr1]);
    config.neighbours = 0;
    let newcomer = start_with_policy(config, policy).await.unwrap();
    let status = wait_status(
        &newcomer,
        |status| status.announcements == 3,
        "the newcomer holds every announcement",
        Duration::from_secs(10),
    )
    .await;
    assert!(status.neighbours.is_empty(), "{status:?}");
    for handle in [newcomer, open2, open1] {
        handle.shutdown().await.unwrap();
    }
}

fn many_announcements(range: std::ops::Range<u32>) -> Vec<SignedEnvelope> {
    many_announcements_at(range, "unknown", Vec::new())
}

fn many_announcements_at(
    range: std::ops::Range<u32>,
    reach: &str,
    addrs: Vec<String>,
) -> Vec<SignedEnvelope> {
    let owner = MemberKey::from_secret([0xA5; 32]);
    let state = shared_test_membership([0x01; 32]).state;
    let approval = state.approval(&owner.public()).unwrap();
    range
        .map(|index| {
            let mut secret = [0x5A; 32];
            secret[..4].copy_from_slice(&index.to_be_bytes());
            let peer = PeerKey::from_secret(secret);
            let payload = AnnouncementPayload {
                network_id: ByteArray::from(state.network_id()),
                peer_id: ByteArray::from(peer.public()),
                member_id: ByteArray::from(owner.public()),
                number: 1,
                reach: reach.to_owned(),
                addrs: addrs.clone(),
                holders: Vec::new(),
                offer: AnnouncedOffer::default(),
                storage_used: 0,
                pass: PeerPass::sign(approval, peer.public(), &owner).unwrap(),
            };
            SignedAnnouncement::sign(payload, &peer)
                .unwrap()
                .envelope()
                .clone()
        })
        .collect()
}

fn as_ordinary_member(config: &mut NetConfig) {
    let owner = MemberKey::from_secret([0xA5; 32]);
    let member = MemberKey::from_secret([0x5B; 32]);
    let approval = SignedMemberApproval::sign(
        config.membership.state.network_id(),
        member.public(),
        2,
        &owner,
    );
    let peer = PeerKey::from_secret(config.secret);
    config.membership.pass = Some(PeerPass::sign(&approval, peer.public(), &member).unwrap());
    config.membership.member_key = member;
}

#[tokio::test]
async fn a_newcomer_cut_off_in_its_first_pull_pulls_the_rest_from_the_next_peer_past_its_allowance()
{
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let start_holding = |byte: u8, folder: &std::path::Path, held: Vec<SignedEnvelope>| {
        let mut config = neighbour_config(byte, Vec::new());
        config.neighbours = 0;
        hold_from_start(&mut config, folder, held);
        start_with_policy(config, policy.clone())
    };
    let first = start_holding(0xD1, folders[0].path(), many_announcements(0..2_500))
        .await
        .unwrap();
    let next = start_holding(0xD2, folders[1].path(), many_announcements(0..5_000))
        .await
        .unwrap();
    let folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(0xD3, Vec::new());
    config.neighbours = 0;
    let diary = owc_diary::Diary::open(folder.path());
    config.diary = diary.clone();
    as_ordinary_member(&mut config);
    let newcomer = start_with_policy(config, policy.clone()).await.unwrap();

    newcomer
        .dial(first.status().listen_addresses[0].parse().unwrap())
        .await
        .unwrap();
    wait_status(
        &newcomer,
        |status| status.announcements > 1,
        "the newcomer starts pulling",
        Duration::from_secs(10),
    )
    .await;
    newcomer.disconnect_peer(wire_id_for_byte(0xD1)).await;
    let cut_at = newcomer.status().announcements;
    assert!(cut_at < 2_500, "the first pull was not cut: {cut_at}");

    newcomer
        .dial(next.status().listen_addresses[0].parse().unwrap())
        .await
        .unwrap();
    wait_status(
        &newcomer,
        |status| status.announcements > 5_000,
        "the newcomer holds everything the next peer holds",
        Duration::from_secs(60),
    )
    .await;
    for envelope in many_announcements(0..5_000) {
        let announced = SignedAnnouncement::from_envelope(envelope).unwrap();
        assert!(
            newcomer
                .client()
                .announcement_number(announced.peer_id())
                .await
                .unwrap()
                .is_some()
        );
    }
    for handle in [newcomer, next, first] {
        handle.shutdown().await.unwrap();
    }
    let pages = diary_written(&diary, folder.path())
        .iter()
        .filter(|line| line["what"] == "state_fetched" && line["part"] == "announcement_numbers")
        .count();
    assert!(pages >= 5, "{pages} pages of numbers in the diary");
}

fn removed_members_announcement(config: &mut NetConfig) -> SignedEnvelope {
    let owner = MemberKey::from_secret([0xA5; 32]);
    let member = MemberKey::from_secret([0x3D; 32]);
    let peer = PeerKey::from_secret([0x3E; 32]);
    let state = &mut config.membership.state;
    let approval = state.approve_member(member.public(), 2, &owner).unwrap();
    state.add_approval(approval.clone()).unwrap();
    let payload = AnnouncementPayload {
        network_id: ByteArray::from(state.network_id()),
        peer_id: ByteArray::from(peer.public()),
        member_id: ByteArray::from(member.public()),
        number: 1,
        reach: "unknown".to_owned(),
        addrs: Vec::new(),
        holders: Vec::new(),
        offer: AnnouncedOffer::default(),
        storage_used: 0,
        pass: PeerPass::sign(&approval, peer.public(), &member).unwrap(),
    };
    let removal = state.remove_member(member.public(), 3, &owner).unwrap();
    state.add_removal(removal).unwrap();
    SignedAnnouncement::sign(payload, &peer)
        .unwrap()
        .envelope()
        .clone()
}

#[test]
fn changes_waiting_to_be_saved_are_one_for_each_peer_and_a_forget_stays_before_a_later_keep() {
    let mut queue = crate::membership::SaveQueue::default();
    let envelope = announcement_by(0x40, 1, Vec::new());
    let peer = [7u8; 32];
    let kept = |number| owc_membership::Change::Kept {
        peer,
        number,
        envelope: envelope.clone(),
    };
    for number in 0..1_000 {
        queue.add(vec![kept(number)]);
    }
    assert_eq!(queue.len(), 1);
    queue.add(vec![owc_membership::Change::Forgot(peer), kept(5)]);
    assert_eq!(queue.len(), 1);
    assert_eq!(
        queue.take(),
        vec![owc_membership::Change::Forgot(peer), kept(5)]
    );
    assert_eq!(queue.len(), 0);
}

#[tokio::test]
async fn announcements_loaded_at_start_are_checked_again_and_what_is_dropped_stays_dropped() {
    let folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(0xE1, Vec::new());
    let removed = removed_members_announcement(&mut config);
    let kept = many_announcements(0..1);
    hold_from_start(&mut config, folder.path(), vec![removed, kept[0].clone()]);
    let peer = start_with_policy(config, AllowIps::of(&["127.0.0.1"]))
        .await
        .unwrap();
    wait_status(
        &peer,
        |status| status.announcements == 2,
        "its own and the one that passes its checks",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        peer.client()
            .announcement_number(PeerKey::from_secret([0x3E; 32]).public())
            .await
            .unwrap(),
        None
    );
    peer.shutdown().await.unwrap();
    let saved = saved_peers(folder.path());
    let mut expected = vec![
        owc_id_for_byte(0xE1),
        SignedAnnouncement::from_envelope(kept[0].clone())
            .unwrap()
            .peer_id(),
    ];
    expected.sort();
    assert_eq!(saved, expected);
}

#[tokio::test]
async fn a_failure_to_save_the_announcements_is_written_in_the_diary() {
    let folder = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::write(data.path().join("shared"), b"not a folder").unwrap();
    let mut config = neighbour_config(0xE2, Vec::new());
    config.membership.dir = Some(data.path().to_path_buf());
    config.diary = owc_diary::Diary::open(folder.path());
    let peer = start_with_policy(config, AllowIps::of(&["127.0.0.1"]))
        .await
        .unwrap();
    let lines = diary_lines(folder.path(), "announcements_not_saved", 1).await;
    assert!(lines[0]["problem"].as_str().unwrap().contains("shared"));
    peer.shutdown().await.unwrap();
}

fn diary_written(diary: &owc_diary::Diary, folder: &std::path::Path) -> Vec<serde_json::Value> {
    static MARKS: AtomicU64 = AtomicU64::new(0);
    let mark = MARKS.fetch_add(1, Ordering::Relaxed);
    diary.write(owc_diary::Line::new("test_mark").number("mark", mark));
    let started = std::time::Instant::now();
    loop {
        let lines = whole_diary_lines(folder);
        if lines
            .iter()
            .any(|line| line["what"] == "test_mark" && line["mark"] == mark)
        {
            return lines;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the diary never wrote mark {mark}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn diary_count(
    diary: &owc_diary::Diary,
    folder: &std::path::Path,
    what: &str,
    peer: &[u8; 32],
) -> usize {
    diary_written(diary, folder)
        .iter()
        .filter(|line| line["what"] == what && line["peer"] == format_peer_id(peer))
        .count()
}

fn unused_quic_addr() -> String {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    format!("/ip4/127.0.0.1/udp/{port}/quic-v1")
}

#[tokio::test]
async fn two_peers_that_find_each_other_are_one_pair_and_one_let_go_does_not_pick_the_other_again()
{
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let diaries = [0, 1].map(|index| owc_diary::Diary::open(folders[index].path()));
    let mut config = neighbour_config(0x21, Vec::new());
    config.diary = diaries[0].clone();
    let first = start_with_policy(config, policy.clone()).await.unwrap();
    let mut config = neighbour_config(
        0x22,
        vec![first.status().listen_addresses[0].parse().unwrap()],
    );
    config.diary = diaries[1].clone();
    let second = start_with_policy(config, policy).await.unwrap();
    for handle in [&first, &second] {
        wait_status(
            handle,
            |status| status.neighbours.len() == 1,
            "the two are neighbours",
            Duration::from_secs(10),
        )
        .await;
    }
    sleep(Duration::from_millis(500)).await;
    let picked = diary_count(
        &diaries[0],
        folders[0].path(),
        "neighbour_picked",
        &owc_id_for_byte(0x22),
    ) + diary_count(
        &diaries[1],
        folders[1].path(),
        "neighbour_picked",
        &owc_id_for_byte(0x21),
    );
    assert_eq!(picked, 1);

    let answer = first
        .send_raw_state(wire_id_for_byte(0x22), StateRequest::let_go())
        .await
        .unwrap();
    assert_ne!(answer.kind, STATE_RESP_ERROR);
    sleep(Duration::from_millis(800)).await;
    let status = second.status();
    assert!(status.neighbours.is_empty(), "{status:?}");
    for handle in [first, second] {
        handle.shutdown().await.unwrap();
    }
}

struct Pair {
    handles: [NetHandle; 2],
    bytes: [u8; 2],
    picker: usize,
    diaries: [owc_diary::Diary; 2],
    _folders: [tempfile::TempDir; 2],
}

async fn start_pair(bytes: [u8; 2], compare_interval: Duration) -> Pair {
    start_pair_with(bytes, compare_interval, |_, _| {}).await
}

async fn start_pair_with(
    bytes: [u8; 2],
    compare_interval: Duration,
    prepare: impl Fn(usize, &mut NetConfig),
) -> Pair {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let diaries = [0, 1].map(|index| owc_diary::Diary::open(folders[index].path()));
    let mut config = neighbour_config(bytes[0], Vec::new());
    config.compare_interval = compare_interval;
    config.diary = diaries[0].clone();
    prepare(0, &mut config);
    let first = start_with_policy(config, policy.clone()).await.unwrap();
    let mut config = neighbour_config(
        bytes[1],
        vec![first.status().listen_addresses[0].parse().unwrap()],
    );
    config.compare_interval = compare_interval;
    config.diary = diaries[1].clone();
    prepare(1, &mut config);
    let second = start_with_policy(config, policy).await.unwrap();
    for handle in [&first, &second] {
        wait_status(
            handle,
            |status| status.neighbours.len() == 1,
            "the two are neighbours",
            Duration::from_secs(10),
        )
        .await;
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let picker = loop {
        let picked = [0, 1].map(|index| {
            diary_count(
                &diaries[index],
                folders[index].path(),
                "neighbour_picked",
                &owc_id_for_byte(bytes[1 - index]),
            )
        });
        match picked {
            [1, 0] => break 0,
            [0, 1] => break 1,
            _ if Instant::now() < deadline => sleep(Duration::from_millis(50)).await,
            _ => panic!("picked {picked:?}"),
        }
    };
    Pair {
        handles: [first, second],
        bytes,
        picker,
        diaries,
        _folders: folders,
    }
}

#[tokio::test]
async fn a_let_go_is_taken_and_a_neighbour_is_told_whether_it_counts_over_the_limit_on_questions() {
    let compare = Duration::from_secs(1);
    let pair = start_pair([0x5C, 0xA7], compare).await;
    let from = pair.picker;
    let to = 1 - from;
    let target = wire_id_for_byte(pair.bytes[to]);
    let marked = StateRequest {
        neighbour: true,
        ..StateRequest::summary()
    };
    let answer = pair.handles[from]
        .send_raw_state(
            target,
            StateRequest {
                neighbour: true,
                ..StateRequest::records(1, MAX_RECORDS_PAGE as u32)
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (answer.kind, answer.neighbour),
        (STATE_RESP_ITEMS, Some(true))
    );
    let mut refused = false;
    for _ in 0..40 {
        let answer = pair.handles[from]
            .send_raw_state(target, StateRequest::summary())
            .await
            .unwrap();
        refused |= answer.error_code == Some(STATE_ERR_OVERLOADED);
    }
    assert!(refused);
    let answer = pair.handles[from]
        .send_raw_state(target, marked.clone())
        .await
        .unwrap();
    assert_eq!(
        (answer.error_code, answer.neighbour),
        (Some(STATE_ERR_OVERLOADED), Some(true))
    );
    let answer = pair.handles[from]
        .send_raw_state(target, StateRequest::let_go())
        .await
        .unwrap();
    assert_ne!(answer.kind, STATE_RESP_ERROR);
    let answer = pair.handles[from]
        .send_raw_state(target, marked)
        .await
        .unwrap();
    assert_eq!(answer.neighbour, Some(false));
    assert!(pair.handles[to].status().neighbours.is_empty());
    wait_status(
        &pair.handles[from],
        |status| status.neighbours.is_empty(),
        "the picker hears it is not counted and lets go",
        compare.saturating_mul(3),
    )
    .await;
    for handle in pair.handles {
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_sync_of_many_pages_longer_than_the_silence_time_keeps_the_tie_on_both_sides() {
    let compare = Duration::from_millis(20);
    let members = 16 * MAX_ITEMS_PAGE;
    let pair = start_pair_with([0x5D, 0xA6], compare, |index, config| {
        if index == 0 {
            let owner = MemberKey::from_secret([0xA5; 32]);
            let state = &mut config.membership.state;
            let network_id = state.network_id();
            for member in 0..members {
                let mut member_id = [0x77; 32];
                member_id[..8].copy_from_slice(&(member as u64).to_be_bytes());
                state
                    .add_approval(SignedMemberApproval::sign(network_id, member_id, 1, &owner))
                    .unwrap();
            }
        }
    })
    .await;
    assert_eq!(pair.picker, 1);
    let started = Instant::now();
    loop {
        let held = pair.handles[1].client().member_list().await.unwrap().len();
        if held > members {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the picker holds {held} members"
        );
        sleep(Duration::from_millis(20)).await;
    }
    sleep(compare.saturating_mul(8)).await;
    for (index, handle) in pair.handles.iter().enumerate() {
        let status = handle.status();
        assert_eq!(status.neighbours.len(), 1, "{index}: {status:?}");
        assert_eq!(
            diary_count(
                &pair.diaries[index],
                pair._folders[index].path(),
                "neighbour_lost",
                &owc_id_for_byte(pair.bytes[1 - index]),
            ),
            0
        );
    }
    for handle in pair.handles {
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_peer_told_it_is_not_counted_in_the_answer_to_its_crossing_ask_keeps_the_tie_and_sends_no_let_go()
 {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let mut config = neighbour_config(0xC7, Vec::new());
    config.neighbours = 0;
    config.accepted_neighbours = 0;
    let observer = start_with_policy(config, policy.clone()).await.unwrap();
    let (mock_addr, mut heard, stop) = spawn_crossing_neighbour(0xC8).await;
    let folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(
        0xC6,
        vec![
            observer.status().listen_addresses[0].parse().unwrap(),
            mock_addr,
        ],
    );
    config.neighbours = 1;
    config.compare_interval = Duration::from_secs(60);
    let diary = owc_diary::Diary::open(folder.path());
    config.diary = diary.clone();
    let peer = start_with_policy(config, policy).await.unwrap();
    let mut kinds = Vec::new();
    timeout(Duration::from_secs(10), async {
        while !kinds.contains(&STATE_RESP_ACCEPTED) {
            kinds.push(heard.recv().await.unwrap());
        }
    })
    .await
    .unwrap();
    assert!(kinds.contains(&STATE_REQ_NEIGHBOUR), "{kinds:?}");
    sleep(Duration::from_millis(500)).await;
    while let Ok(kind) = heard.try_recv() {
        kinds.push(kind);
    }
    assert!(!kinds.contains(&STATE_REQ_LET_GO), "{kinds:?}");
    assert_eq!(
        diary_count(
            &diary,
            folder.path(),
            "neighbour_lost",
            &owc_id_for_byte(0xC8)
        ),
        0
    );
    assert_eq!(peer.status().neighbours.len(), 1);
    let _ = stop.send(());
    for handle in [peer, observer] {
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_let_go_from_a_peer_that_is_not_a_neighbour_sends_out_no_new_status() {
    let folder = tempfile::tempdir().unwrap();
    let (peer, observer) = start_open_with(
        0xCA,
        Vec::new(),
        AllowIps::of(&["127.0.0.1"]),
        folder.path(),
        |config| config.neighbours = 0,
    )
    .await;
    let mut status = peer.subscribe();
    let started = Instant::now();
    loop {
        status.mark_unchanged();
        sleep(Duration::from_millis(300)).await;
        if !status.has_changed().unwrap() {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(10));
    }
    let answer = observer
        .send_raw_state(wire_id_for_byte(0xCA), StateRequest::let_go())
        .await
        .unwrap();
    assert_ne!(answer.kind, STATE_RESP_ERROR);
    sleep(Duration::from_millis(300)).await;
    assert!(!status.has_changed().unwrap());
    for handle in [peer, observer] {
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_failed_call_counts_against_the_announcement_it_looked_up_not_a_newer_one_that_came_in_between()
 {
    let folder = tempfile::tempdir().unwrap();
    let target = [0xCD; 32];
    let addr = unused_quic_addr();
    let (peer, observer, diary) = start_open_with_diary(
        0xCE,
        vec![open_at(target, 1, vec![addr.clone()])],
        AllowIps::of(&["127.0.0.1"]),
        folder.path(),
        |config| config.neighbours = 0,
    )
    .await;
    let id = PeerKey::from_secret(target).public();
    let looked = peer.client().look_up(id).await.unwrap();
    assert_eq!(looked.number, Some(1));
    let answer = observer
        .send_raw_state(
            wire_id_for_byte(0xCE),
            push_of(vec![open_at(target, 2, vec![addr])]),
        )
        .await
        .unwrap();
    assert_ne!(answer.kind, STATE_RESP_ERROR, "{answer:?}");
    let started = Instant::now();
    while number_held(&peer, 0xCD).await != Some(2) {
        assert!(started.elapsed() < Duration::from_secs(5));
        sleep(Duration::from_millis(20)).await;
    }
    assert!(
        peer.client()
            .call_open(id, looked.open_at, looked.number)
            .await
            .is_err()
    );
    let started = Instant::now();
    while diary_count(&diary, folder.path(), "connect_failed", &id) == 0 {
        assert!(started.elapsed() < Duration::from_secs(10));
        sleep(Duration::from_millis(20)).await;
    }
    assert!(peer.client().reach_peer(id).await.is_err());
    let started = Instant::now();
    while diary_count(&diary, folder.path(), "connect_failed", &id) < 2 {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the second call was never made"
        );
        sleep(Duration::from_millis(20)).await;
    }
    for handle in [peer, observer] {
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_peer_that_accepted_a_neighbour_that_no_longer_counts_it_lets_it_go_once_it_hears_nothing()
 {
    let compare = Duration::from_millis(200);
    let pair = start_pair([0xA9, 0xA8], compare).await;
    let accepter = 1 - pair.picker;
    let answer = pair.handles[accepter]
        .send_raw_state(
            wire_id_for_byte(pair.bytes[pair.picker]),
            StateRequest::let_go(),
        )
        .await
        .unwrap();
    assert_ne!(answer.kind, STATE_RESP_ERROR);
    wait_status(
        &pair.handles[pair.picker],
        |status| status.neighbours.is_empty(),
        "the picker lets go",
        Duration::from_secs(2),
    )
    .await;
    assert_eq!(pair.handles[accepter].status().neighbours.len(), 1);
    wait_status(
        &pair.handles[accepter],
        |status| status.neighbours.is_empty(),
        "the peer that accepted lets go once it hears nothing",
        compare.saturating_mul(10),
    )
    .await;
    for handle in pair.handles {
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_peer_that_answers_full_is_left_alone_until_the_next_swap_and_another_is_picked() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let mut config = neighbour_config(0x24, Vec::new());
    config.neighbours = 0;
    let free = start_with_policy(config, policy.clone()).await.unwrap();
    let mut config = neighbour_config(
        0x23,
        vec![free.status().listen_addresses[0].parse().unwrap()],
    );
    config.accepted_neighbours = 0;
    config.neighbours = 1;
    let full = start_with_policy(config, policy.clone()).await.unwrap();
    wait_status(
        &full,
        |status| status.neighbours.len() == 1,
        "the full peer picked the free one",
        Duration::from_secs(10),
    )
    .await;
    wait_status(
        &free,
        |status| status.announcements == 2,
        "the free peer holds the full one's announcement",
        Duration::from_secs(10),
    )
    .await;
    let folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(
        0x25,
        vec![free.status().listen_addresses[0].parse().unwrap()],
    );
    config.neighbours = 2;
    let diary = owc_diary::Diary::open(folder.path());
    config.diary = diary.clone();
    let asker = start_with_policy(config, policy).await.unwrap();
    wait_status(
        &asker,
        |status| status.neighbours == vec![format_peer_id(&owc_id_for_byte(0x24))],
        "the asker picked the free peer",
        Duration::from_secs(10),
    )
    .await;
    diary_lines(folder.path(), "neighbour_refused", 1).await;
    sleep(Duration::from_secs(1)).await;
    assert_eq!(
        diary_count(
            &diary,
            folder.path(),
            "neighbour_refused",
            &owc_id_for_byte(0x23)
        ),
        1
    );
    for handle in [asker, free, full] {
        handle.shutdown().await.unwrap();
    }
}

fn open_at(secret: [u8; 32], number: u64, addrs: Vec<String>) -> SignedEnvelope {
    announcement_with_secret(secret, number, addrs)
}

async fn start_open_with(
    byte: u8,
    held: Vec<SignedEnvelope>,
    policy: AllowIps,
    folder: &std::path::Path,
    change: impl FnOnce(&mut NetConfig),
) -> (NetHandle, NetHandle) {
    let (peer, observer, _) = start_open_with_diary(byte, held, policy, folder, change).await;
    (peer, observer)
}

async fn start_open_with_diary(
    byte: u8,
    held: Vec<SignedEnvelope>,
    policy: AllowIps,
    folder: &std::path::Path,
    change: impl FnOnce(&mut NetConfig),
) -> (NetHandle, NetHandle, owc_diary::Diary) {
    let mut config = neighbour_config(byte.wrapping_add(1), Vec::new());
    config.neighbours = 0;
    config.accepted_neighbours = 0;
    let observer = start_with_policy(config, policy.clone()).await.unwrap();
    let mut config = neighbour_config(
        byte,
        vec![observer.status().listen_addresses[0].parse().unwrap()],
    );
    hold_from_start(&mut config, &folder.join("data"), held);
    let diary = owc_diary::Diary::open(folder);
    config.diary = diary.clone();
    change(&mut config);
    let peer = start_with_policy(config, policy).await.unwrap();
    wait_reach(&peer, Reach::Open, Duration::from_secs(10)).await;
    (peer, observer, diary)
}

#[tokio::test]
async fn an_announced_address_this_peer_may_not_call_is_never_a_reason_to_let_a_neighbour_go() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(0x26, Vec::new());
    config.neighbours = 0;
    let neighbour = start_with_policy(config, policy.clone()).await.unwrap();
    let neighbour_addr: Multiaddr = neighbour.status().listen_addresses[0].parse().unwrap();
    let uncallable = [
        vec!["/ip4/10.0.0.5/udp/4001/quic-v1".to_owned()],
        vec!["/dns4/example.org/udp/4001/quic-v1".to_owned()],
        vec!["/ip4/127.0.0.1/tcp/4001".to_owned()],
        Vec::new(),
    ];
    let held: Vec<SignedEnvelope> = uncallable
        .iter()
        .enumerate()
        .map(|(index, addrs)| open_at([0x60 + index as u8; 32], 1, addrs.clone()))
        .collect();
    let mut config = neighbour_config(0x27, vec![neighbour_addr]);
    config.neighbours = 1;
    config.swap_interval = Duration::from_millis(300);
    hold_from_start(&mut config, &folder.path().join("data"), held);
    let diary = owc_diary::Diary::open(folder.path());
    config.diary = diary.clone();
    let peer = start_with_policy(config, policy).await.unwrap();
    wait_status(
        &peer,
        |status| status.neighbours.len() == 1,
        "the peer has its neighbour",
        Duration::from_secs(10),
    )
    .await;
    sleep(Duration::from_millis(1_500)).await;
    assert_eq!(
        diary_count(
            &diary,
            folder.path(),
            "neighbour_swapped",
            &owc_id_for_byte(0x26)
        ),
        0
    );
    for index in 0..uncallable.len() {
        let target = PeerKey::from_secret([0x60 + index as u8; 32]).public();
        assert_eq!(
            diary_count(&diary, folder.path(), "connect_failed", &target),
            0
        );
        let reached = timeout(Duration::from_secs(1), peer.client().reach_peer(target))
            .await
            .expect("reaching a peer at no callable address fails at once");
        assert!(
            matches!(reached, Err(ConnectError::NotHeld(_))),
            "{reached:?}"
        );
    }
    for handle in [peer, neighbour] {
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn an_announced_address_that_failed_is_left_alone_until_a_newer_announcement_and_one_address_is_called_only_so_often()
 {
    let policy = AllowIps::of(&["127.0.0.1", "127.0.0.2"]);
    let folder = tempfile::tempdir().unwrap();
    let lone = [0x70; 32];
    let lone_addr = unused_quic_addr();
    let crowded_addr = unused_quic_addr().replace("127.0.0.1", "127.0.0.2");
    let mut held = vec![open_at(lone, 1, vec![lone_addr.clone()])];
    let crowd: Vec<[u8; 32]> = (0..12u8).map(|index| [0x80 + index; 32]).collect();
    held.extend(
        crowd
            .iter()
            .map(|secret| open_at(*secret, 1, vec![crowded_addr.clone()])),
    );
    let (peer, observer, diary) =
        start_open_with_diary(0x28, held, policy, folder.path(), |config| {
            config.neighbours = 13;
        })
        .await;
    let lone_id = PeerKey::from_secret(lone).public();
    let crowd_ids: Vec<[u8; 32]> = crowd
        .iter()
        .map(|secret| PeerKey::from_secret(*secret).public())
        .collect();
    sleep(Duration::from_secs(2)).await;
    assert_eq!(
        diary_count(&diary, folder.path(), "connect_failed", &lone_id),
        1
    );
    let crowd_dials: usize = crowd_ids
        .iter()
        .map(|id| diary_count(&diary, folder.path(), "connect_failed", id))
        .sum();
    assert_eq!(crowd_dials, 8);

    let answer = observer
        .send_raw_state(
            wire_id_for_byte(0x28),
            push_of(vec![open_at(lone, 2, vec![lone_addr])]),
        )
        .await
        .unwrap();
    assert_ne!(answer.kind, STATE_RESP_ERROR, "{answer:?}");
    sleep(Duration::from_millis(600)).await;
    assert_eq!(
        diary_count(&diary, folder.path(), "connect_failed", &lone_id),
        2
    );
    for handle in [peer, observer] {
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_peer_whose_announced_peers_are_all_gone_gets_round_to_its_starting_peer_and_one_that_wants_none_does_not_call_it_again()
 {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let mut config = neighbour_config(0x29, Vec::new());
    config.neighbours = 0;
    let seed = start_with_policy(config, policy.clone()).await.unwrap();
    let seed_addr: Multiaddr = seed.status().listen_addresses[0].parse().unwrap();
    let silent: Vec<std::net::UdpSocket> = (0..10)
        .map(|_| std::net::UdpSocket::bind("127.0.0.1:0").unwrap())
        .collect();
    let gone: Vec<SignedEnvelope> = silent
        .iter()
        .enumerate()
        .map(|(index, socket)| {
            let port = socket.local_addr().unwrap().port();
            open_at(
                [0x90 + index as u8; 32],
                1,
                vec![format!("/ip4/127.0.0.1/udp/{port}/quic-v1")],
            )
        })
        .collect();
    let back_folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(0x2A, vec![seed_addr.clone()]);
    hold_from_start(&mut config, back_folder.path(), gone);
    config.handshake_timeout = Duration::from_secs(5);
    let back = start_with_policy(config, policy.clone()).await.unwrap();
    wait_status(
        &back,
        |status| status.neighbours == vec![format_peer_id(&owc_id_for_byte(0x29))],
        "the peer that came back picked its starting peer",
        Duration::from_secs(3),
    )
    .await;

    let outgoing = |diary: &owc_diary::Diary, folder: &std::path::Path| {
        diary_written(diary, folder)
            .iter()
            .filter(|line| line["what"] == "connected" && line["direction"] == "out")
            .count()
    };
    let content_folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(0x2B, vec![seed_addr]);
    config.neighbours = 0;
    let content_diary = owc_diary::Diary::open(content_folder.path());
    config.diary = content_diary.clone();
    let content = start_with_policy(config, policy.clone()).await.unwrap();

    let mut config = neighbour_config(0x2C, Vec::new());
    config.neighbours = 0;
    config.accepted_neighbours = 0;
    let lonely = start_with_policy(config, policy.clone()).await.unwrap();
    let refused_folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(
        0x2D,
        vec![lonely.status().listen_addresses[0].parse().unwrap()],
    );
    config.neighbours = 1;
    let refused_diary = owc_diary::Diary::open(refused_folder.path());
    config.diary = refused_diary.clone();
    let refused = start_with_policy(config, policy).await.unwrap();
    wait_until_connected(&content, 1).await;
    wait_until_connected(&refused, 1).await;
    sleep(Duration::from_secs(1)).await;
    assert!(content.status().neighbours.is_empty());
    assert_eq!(outgoing(&content_diary, content_folder.path()), 1);
    assert!(refused.status().neighbours.is_empty());
    assert_eq!(outgoing(&refused_diary, refused_folder.path()), 1);
    for handle in [refused, lonely, content, back, seed] {
        handle.shutdown().await.unwrap();
    }
    drop(silent);
}

#[tokio::test]
async fn an_admin_that_only_accepted_a_neighbour_pulls_an_approval_it_missed_when_compared_with() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let mut config = neighbour_config(0x2E, Vec::new());
    config.neighbours = 0;
    let accepting = start_with_policy(config, policy.clone()).await.unwrap();
    let mut config = neighbour_config(
        0x2F,
        vec![accepting.status().listen_addresses[0].parse().unwrap()],
    );
    config.neighbours = 1;
    let picking = start_with_policy(config, policy).await.unwrap();
    wait_status(
        &picking,
        |status| status.neighbours.len() == 1,
        "one admin picked the other",
        Duration::from_secs(10),
    )
    .await;
    let settled = || {
        let fingerprint = picking.status().announcements_fingerprint;
        fingerprint == accepting.status().announcements_fingerprint
            && picking.status().announcements == 2
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !settled() {
        assert!(Instant::now() < deadline, "the two never held the same");
        sleep(Duration::from_millis(50)).await;
    }
    sleep(Duration::from_secs(1)).await;
    assert!(settled());
    let mut refused = false;
    while !refused {
        let answer = picking
            .send_raw_state(wire_id_for_byte(0x2E), StateRequest::summary())
            .await
            .unwrap();
        refused = answer.error_code == Some(STATE_ERR_OVERLOADED);
    }
    let member = MemberKey::from_secret([0x3F; 32]);
    picking
        .client()
        .approve_member(member.public(), 500)
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let members = accepting.client().member_list().await.unwrap();
        if members
            .iter()
            .any(|approval| approval.member_id() == member.public())
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the accepting admin never pulled the approval"
        );
        sleep(Duration::from_millis(100)).await;
    }
    for handle in [picking, accepting] {
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_neighbour_this_peer_picked_stays_picked_when_it_asks_back_and_no_limit_is_passed() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let mut bytes = [0x31, 0x32, 0x33];
    bytes.sort_by_key(|byte| owc_id_for_byte(*byte));
    let mut others = Vec::new();
    let mut addrs = Vec::new();
    for byte in &bytes[..2] {
        let mut config = neighbour_config(*byte, Vec::new());
        config.neighbours = 0;
        let handle = start_with_policy(config, policy.clone()).await.unwrap();
        addrs.push(
            handle.status().listen_addresses[0]
                .parse::<Multiaddr>()
                .unwrap(),
        );
        others.push(handle);
    }
    let mut config = neighbour_config(bytes[2], vec![addrs[0].clone()]);
    config.neighbours = 1;
    config.accepted_neighbours = 0;
    let peer = start_with_policy(config, policy).await.unwrap();
    wait_status(
        &peer,
        |status| status.neighbours.len() == 1,
        "picked one",
        Duration::from_secs(10),
    )
    .await;
    let picked = peer.status().neighbours[0].clone();
    let index = bytes[..2]
        .iter()
        .position(|byte| format_peer_id(&owc_id_for_byte(*byte)) == picked)
        .unwrap();
    let response = others[index]
        .send_raw_state(wire_id_for_byte(bytes[2]), StateRequest::neighbour())
        .await
        .unwrap();
    assert_eq!(response.kind, crate::state_proto::STATE_RESP_ACCEPTED);
    let other = 1 - index;
    others[index]
        .send_raw_state(
            wire_id_for_byte(bytes[2]),
            push_of(vec![open_at(
                [bytes[other]; 32],
                1,
                vec![addrs[other].to_string()],
            )]),
        )
        .await
        .unwrap();
    sleep(Duration::from_secs(2)).await;
    let status = peer.status();
    peer.shutdown().await.unwrap();
    for other in others {
        other.shutdown().await.unwrap();
    }
    assert_eq!(status.neighbours, vec![picked]);
}

#[tokio::test]
async fn a_peer_with_one_place_asks_only_one_of_its_starting_peers() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let mut seeds = Vec::new();
    let mut addrs = Vec::new();
    for byte in [0x34, 0x35] {
        let mut config = neighbour_config(byte, Vec::new());
        config.neighbours = 0;
        let handle = start_with_policy(config, policy.clone()).await.unwrap();
        addrs.push(
            handle.status().listen_addresses[0]
                .parse::<Multiaddr>()
                .unwrap(),
        );
        seeds.push(handle);
    }
    let mut config = neighbour_config(0x36, addrs);
    config.neighbours = 1;
    let peer = start_with_policy(config, policy).await.unwrap();
    wait_until_connected(&peer, 2).await;
    wait_status(
        &peer,
        |status| !status.neighbours.is_empty(),
        "picked one",
        Duration::from_secs(10),
    )
    .await;
    sleep(Duration::from_secs(1)).await;
    let mine = peer.status().neighbours.len();
    let theirs: usize = seeds
        .iter()
        .map(|seed| seed.status().neighbours.len())
        .sum();
    peer.shutdown().await.unwrap();
    for seed in seeds {
        seed.shutdown().await.unwrap();
    }
    assert_eq!((mine, theirs), (1, 1));
}

#[tokio::test]
async fn a_peer_with_a_free_place_picks_another_without_letting_a_neighbour_go() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let mut config = neighbour_config(0x37, Vec::new());
    config.neighbours = 0;
    let first = start_with_policy(config, policy.clone()).await.unwrap();
    let first_addr: Multiaddr = first.status().listen_addresses[0].parse().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(0x38, vec![first_addr.clone()]);
    config.neighbours = 2;
    config.accepted_neighbours = 0;
    config.swap_interval = Duration::from_millis(50);
    let diary = owc_diary::Diary::open(folder.path());
    config.diary = diary.clone();
    let peer = start_with_policy(config, policy.clone()).await.unwrap();
    wait_status(
        &peer,
        |status| status.neighbours.len() == 1,
        "picked the first",
        Duration::from_secs(10),
    )
    .await;
    sleep(Duration::from_millis(500)).await;
    let mut config = neighbour_config(0x39, vec![first_addr]);
    config.neighbours = 1;
    let second = start_with_policy(config, policy).await.unwrap();
    wait_status(
        &peer,
        |status| status.neighbours.len() == 2,
        "picked the second as well",
        Duration::from_secs(10),
    )
    .await;
    let swapped = diary_count(
        &diary,
        folder.path(),
        "neighbour_swapped",
        &owc_id_for_byte(0x37),
    );
    for handle in [peer, second, first] {
        handle.shutdown().await.unwrap();
    }
    assert_eq!(swapped, 0);
}

#[tokio::test]
async fn the_rest_after_a_failed_call_doubles_while_the_announcement_stays_the_same() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folder = tempfile::tempdir().unwrap();
    let secret = [0x70; 32];
    let held = vec![open_at(secret, 1, vec![unused_quic_addr()])];
    let (peer, observer, diary) =
        start_open_with_diary(0x2A, held, policy, folder.path(), |config| {
            config.neighbours = 1;
        })
        .await;
    let id = PeerKey::from_secret(secret).public();
    let started = Instant::now();
    while diary_count(&diary, folder.path(), "connect_failed", &id) == 0 {
        assert!(started.elapsed() < Duration::from_secs(10));
        sleep(Duration::from_millis(20)).await;
    }
    sleep(Duration::from_secs(7)).await;
    let failures = diary_count(&diary, folder.path(), "connect_failed", &id);
    peer.shutdown().await.unwrap();
    observer.shutdown().await.unwrap();
    assert_eq!(failures, 2);
}

#[tokio::test]
async fn a_peer_with_a_free_place_does_not_go_through_every_announcement_to_pick() {
    let folder = tempfile::tempdir().unwrap();
    let held = many_announcements_at(
        0..5_000,
        "open",
        vec!["/ip4/10.0.0.5/udp/4001/quic-v1".to_owned()],
    );
    let (peer, observer) = start_open_with(
        0x3A,
        held,
        AllowIps::of(&["127.0.0.1"]),
        folder.path(),
        |config| config.line_maintain_interval = Duration::from_millis(10),
    )
    .await;
    let mut took = Vec::new();
    for _ in 0..21 {
        let started = Instant::now();
        number_held(&peer, 0x3A).await;
        took.push(started.elapsed());
        sleep(Duration::from_millis(5)).await;
    }
    peer.shutdown().await.unwrap();
    observer.shutdown().await.unwrap();
    took.sort();
    assert!(took[10] < Duration::from_millis(100), "{took:?}");
}

#[tokio::test]
async fn reaching_an_open_peer_by_its_peer_id_keeps_the_rest_after_a_failed_call() {
    let folder = tempfile::tempdir().unwrap();
    let target = [0x7D; 32];
    let held = vec![open_at(target, 1, vec![unused_quic_addr()])];
    let (peer, observer, diary) = start_open_with_diary(
        0x3E,
        held,
        AllowIps::of(&["127.0.0.1"]),
        folder.path(),
        |config| config.neighbours = 0,
    )
    .await;
    let target = PeerKey::from_secret(target).public();
    assert!(peer.client().reach_peer(target).await.is_err());
    let started = Instant::now();
    while diary_count(&diary, folder.path(), "connect_failed", &target) == 0 {
        assert!(started.elapsed() < Duration::from_secs(10));
        sleep(Duration::from_millis(20)).await;
    }
    for _ in 0..2 {
        assert!(peer.client().reach_peer(target).await.is_err());
    }
    sleep(Duration::from_millis(500)).await;
    let calls = diary_count(&diary, folder.path(), "connect_failed", &target);
    peer.shutdown().await.unwrap();
    observer.shutdown().await.unwrap();
    assert_eq!(calls, 1);
}

#[tokio::test]
async fn a_peer_that_is_not_open_rests_an_announced_open_peer_after_a_failed_call_for_a_line() {
    let folder = tempfile::tempdir().unwrap();
    let holder = start_with_policy(
        test_config(0xAB, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new()),
        AllowIps::of(&["127.0.0.1"]),
    )
    .await
    .unwrap();
    let dead = [0xAC; 32];
    let mut config = test_config(
        0xAD,
        "/ip4/127.0.0.2/udp/0/quic-v1",
        vec![holder.status().listen_addresses[0].parse().unwrap()],
    );
    config.target_open_lines = 2;
    config.line_maintain_interval = Duration::from_millis(100);
    let diary = owc_diary::Diary::open(folder.path());
    config.diary = diary.clone();
    hold_from_start(
        &mut config,
        &folder.path().join("data"),
        vec![open_at(dead, 1, vec![unused_quic_addr()])],
    );
    let peer = start_with_policy(config, AllowIps::of(&["127.0.0.1"]))
        .await
        .unwrap();
    let dead = PeerKey::from_secret(dead).public();
    let started = Instant::now();
    while diary_count(&diary, folder.path(), "connect_failed", &dead) == 0 {
        assert!(started.elapsed() < Duration::from_secs(10));
        sleep(Duration::from_millis(20)).await;
    }
    sleep(Duration::from_secs(5)).await;
    let calls = diary_count(&diary, folder.path(), "connect_failed", &dead);
    peer.shutdown().await.unwrap();
    holder.shutdown().await.unwrap();
    assert_eq!(calls, 1);
}

fn reached_through(secret: [u8; 32], holders: Vec<(PeerKey, String)>) -> SignedEnvelope {
    let owner = MemberKey::from_secret([0xA5; 32]);
    let peer = PeerKey::from_secret(secret);
    let membership = shared_test_membership(secret);
    let payload = AnnouncementPayload {
        network_id: ByteArray::from(membership.state.network_id()),
        peer_id: ByteArray::from(peer.public()),
        member_id: ByteArray::from(owner.public()),
        number: 1,
        reach: "easy".to_owned(),
        addrs: Vec::new(),
        holders: holders
            .into_iter()
            .map(|(holder, addr)| owc_membership::AnnouncedHolder {
                peer_id: ByteArray::from(holder.public()),
                addrs: vec![addr],
            })
            .collect(),
        offer: AnnouncedOffer::default(),
        storage_used: 0,
        pass: membership.pass.unwrap(),
    };
    SignedAnnouncement::sign(payload, &peer)
        .unwrap()
        .envelope()
        .clone()
}

#[tokio::test]
async fn reaching_a_peer_that_is_not_open_calls_its_line_holders_only_at_addresses_it_may_call_and_only_so_often()
 {
    let folder = tempfile::tempdir().unwrap();
    let private = PeerKey::from_secret([0x7A; 32]);
    let dead = PeerKey::from_secret([0x7B; 32]);
    let target = [0x7C; 32];
    let held = vec![reached_through(
        target,
        vec![
            (
                PeerKey::from_secret([0x7A; 32]),
                "/ip4/10.0.0.5/udp/4001/quic-v1".to_owned(),
            ),
            (PeerKey::from_secret([0x7B; 32]), unused_quic_addr()),
        ],
    )];
    let (peer, observer, diary) = start_open_with_diary(
        0x3C,
        held,
        AllowIps::of(&["127.0.0.1"]),
        folder.path(),
        |config| config.neighbours = 0,
    )
    .await;
    let target = PeerKey::from_secret(target).public();
    for _ in 0..8 {
        assert!(peer.client().announced(target).await.unwrap().is_some());
    }
    for _ in 0..12 {
        assert!(peer.client().reach_peer(target).await.is_err());
    }
    let calls = |key: &PeerKey| diary_count(&diary, folder.path(), "connect_failed", &key.public());
    let counted = (calls(&private), calls(&dead));
    peer.shutdown().await.unwrap();
    observer.shutdown().await.unwrap();
    assert_eq!(counted, (0, 8));
}

#[tokio::test]
async fn a_peer_with_no_neighbours_does_not_keep_a_connection_open_to_check_its_reach_again() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let configure = |byte, seeds| {
        let mut config = neighbour_config(byte, seeds);
        config.neighbours = 0;
        config.accepted_neighbours = 0;
        config.idle_connection_timeout = Duration::from_millis(600);
        config.reach_recheck_interval = Duration::from_millis(200);
        config.failed_recheck_interval = Duration::from_millis(200);
        config.compare_interval = Duration::from_millis(150);
        config.ping_interval = Duration::from_secs(60);
        config
    };
    let first = start_with_policy(configure(0x61, Vec::new()), policy.clone())
        .await
        .unwrap();
    let addr = first.status().listen_addresses[0].parse().unwrap();
    let second = start_with_policy(configure(0x62, vec![addr]), policy)
        .await
        .unwrap();
    wait_reach(&second, Reach::Open, Duration::from_secs(10)).await;
    sleep(Duration::from_secs(4)).await;
    let status = second.status();
    second.shutdown().await.unwrap();
    first.shutdown().await.unwrap();
    assert_eq!(status.connected_peers, 0, "{status:?}");
    assert_eq!(status.reach, Reach::Open);
}

fn pull_answers(lines: &[serde_json::Value], from: u8) -> usize {
    lines
        .iter()
        .filter(|line| {
            line["part"] == "announcement_numbers"
                && line["peer"] == format_peer_id(&owc_id_for_byte(from))
        })
        .count()
}

#[tokio::test]
async fn a_pull_that_fails_is_not_started_again_at_once_from_the_same_peer() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let mut config = neighbour_config(0x3D, Vec::new());
    config.neighbours = 0;
    config.answer_numbers_out_of_order = true;
    hold_from_start(&mut config, folders[0].path(), many_announcements(0..3));
    let holder = start_with_policy(config, policy.clone()).await.unwrap();
    let mut config = neighbour_config(0x3E, Vec::new());
    config.neighbours = 0;
    config.idle_connection_timeout = Duration::from_millis(600);
    let diary = owc_diary::Diary::open(folders[1].path());
    config.diary = diary.clone();
    let puller = start_with_policy(config, policy).await.unwrap();
    puller
        .dial(holder.status().listen_addresses[0].parse().unwrap())
        .await
        .unwrap();
    sleep(Duration::from_secs(3)).await;
    let answers = pull_answers(&diary_written(&diary, folders[1].path()), 0x3D);
    for handle in [puller, holder] {
        handle.shutdown().await.unwrap();
    }
    assert!((1..=2).contains(&answers), "{answers}");
}

#[tokio::test]
async fn a_pull_told_to_slow_down_again_and_again_ends_and_lets_the_connection_close() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let mut config = neighbour_config(0x4D, Vec::new());
    config.neighbours = 0;
    let holder = start_with_policy(config, policy.clone()).await.unwrap();
    let holder_addr: Multiaddr = holder.status().listen_addresses[0].parse().unwrap();
    let mut config = neighbour_config(0x4E, Vec::new());
    config.neighbours = 0;
    let flooder = start_with_policy(config, policy.clone()).await.unwrap();
    flooder.dial(holder_addr.clone()).await.unwrap();
    wait_until_connected(&flooder, 1).await;
    let folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(0x4F, Vec::new());
    config.neighbours = 0;
    config.idle_connection_timeout = Duration::from_secs(2);
    config.diary = owc_diary::Diary::open(folder.path());
    let puller = start_with_policy(config, policy).await.unwrap();
    let flood = async {
        loop {
            let _ = flooder
                .send_raw_state(wire_id_for_byte(0x4D), StateRequest::summary())
                .await;
        }
    };
    let watch = async {
        sleep(Duration::from_millis(500)).await;
        puller.dial(holder_addr).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(25);
        while pull_answers(&whole_diary_lines(folder.path()), 0x4D) < 2
            || puller.status().connected_peers > 0
        {
            if Instant::now() > deadline {
                return false;
            }
            sleep(Duration::from_millis(100)).await;
        }
        true
    };
    let closed = tokio::select! {
        () = flood => false,
        closed = watch => closed,
    };
    let slowed = pull_answers(&whole_diary_lines(folder.path()), 0x4D);
    for handle in [puller, flooder, holder] {
        handle.shutdown().await.unwrap();
    }
    assert!(
        closed,
        "the puller was still connected after {slowed} answers"
    );
}

#[tokio::test]
async fn a_peer_compares_with_a_neighbour_it_is_pulling_from() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let mut config = neighbour_config(0x5D, Vec::new());
    config.neighbours = 0;
    hold_from_start(&mut config, folders[0].path(), many_announcements(0..5_000));
    let holder = start_with_policy(config, policy.clone()).await.unwrap();
    let mut config = neighbour_config(
        0x5E,
        vec![holder.status().listen_addresses[0].parse().unwrap()],
    );
    config.neighbours = 1;
    let diary = owc_diary::Diary::open(folders[1].path());
    config.diary = diary.clone();
    let puller = start_with_policy(config, policy).await.unwrap();
    wait_status(
        &puller,
        |status| status.neighbours.len() == 1 && status.announcements > 100,
        "picked the holder and pulling from it",
        Duration::from_secs(20),
    )
    .await;
    let compared_before = summaries_from(&diary, folders[1].path(), 0x5D);
    sleep(Duration::from_secs(2)).await;
    let compared = summaries_from(&diary, folders[1].path(), 0x5D) - compared_before;
    let still_pulling = puller.status().announcements < 5_001;
    for handle in [puller, holder] {
        handle.shutdown().await.unwrap();
    }
    assert!(still_pulling);
    assert!(compared > 0);
}

fn summaries_from(diary: &owc_diary::Diary, folder: &std::path::Path, from: u8) -> usize {
    diary_written(diary, folder)
        .iter()
        .filter(|line| {
            line["part"] == "summary" && line["peer"] == format_peer_id(&owc_id_for_byte(from))
        })
        .count()
}

#[tokio::test]
async fn a_peer_started_again_announces_nothing_worse_before_its_first_check_of_reach() {
    let folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(0x5F, Vec::new());
    hold_from_start(
        &mut config,
        folder.path(),
        vec![open_at([0x5F; 32], 1, vec![unused_quic_addr()])],
    );
    let peer = start_with_policy(config, AllowIps::of(&["127.0.0.1"]))
        .await
        .unwrap();
    sleep(Duration::from_millis(1_500)).await;
    let held = number_held(&peer, 0x5F).await;
    let status = peer.status();
    peer.shutdown().await.unwrap();
    assert_eq!(status.reach, Reach::Unknown);
    assert_eq!(held, Some(1));
}

#[tokio::test]
async fn two_admins_holding_different_access_requests_of_the_same_number_both_come_to_hold_both() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let holding = |byte: u8, newcomer: u8, seeds: Vec<Multiaddr>| {
        let mut config = neighbour_config(byte, seeds);
        let state = &mut config.membership.state;
        let request = SignedAccessRequest::sign(
            state.network_id(),
            300,
            None,
            &MemberKey::from_secret([newcomer; 32]),
        )
        .unwrap();
        state.add_access_request(request).unwrap();
        config
    };
    let mut config = holding(0x6A, 0x6C, Vec::new());
    config.neighbours = 0;
    let accepting = start_with_policy(config, policy.clone()).await.unwrap();
    let config = holding(
        0x6B,
        0x6D,
        vec![accepting.status().listen_addresses[0].parse().unwrap()],
    );
    let picking = start_with_policy(config, policy).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut held = (0, 0);
    while held != (2, 2) && Instant::now() < deadline {
        held = (
            accepting.client().access_requests().await.unwrap().len(),
            picking.client().access_requests().await.unwrap().len(),
        );
        sleep(Duration::from_millis(100)).await;
    }
    for handle in [picking, accepting] {
        handle.shutdown().await.unwrap();
    }
    assert_eq!(held, (2, 2));
}

#[tokio::test]
async fn a_peer_that_does_not_know_yet_whether_it_is_open_says_not_yet_and_accepts_nobody() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let mut config = neighbour_config(0x6E, Vec::new());
    config.neighbours = 0;
    let unsure = start_with_policy(config, policy.clone()).await.unwrap();
    let mut config = neighbour_config(0x6F, Vec::new());
    config.neighbours = 0;
    let asker = start_with_policy(config, policy).await.unwrap();
    asker
        .dial(unsure.status().listen_addresses[0].parse().unwrap())
        .await
        .unwrap();
    wait_until_connected(&asker, 1).await;
    let answer = asker
        .send_raw_state(wire_id_for_byte(0x6E), StateRequest::neighbour())
        .await
        .unwrap();
    let status = unsure.status();
    for handle in [asker, unsure] {
        handle.shutdown().await.unwrap();
    }
    assert_eq!(status.reach, Reach::Unknown);
    assert_eq!(answer.kind, STATE_RESP_ERROR);
    assert_eq!(answer.error_code, Some(STATE_ERR_OVERLOADED));
    assert!(status.neighbours.is_empty());
}

#[tokio::test]
async fn a_peer_announces_a_change_of_its_storage_alone_only_once_a_shift() {
    let mut config = neighbour_config(0x7D, Vec::new());
    config.shift_override = Some(Duration::from_secs(2));
    let peer = start_with_policy(config, AllowIps::of(&["127.0.0.1"]))
        .await
        .unwrap();
    while number_held(&peer, 0x7D).await.is_none() {
        sleep(Duration::from_millis(20)).await;
    }
    peer.client().set_offer(AnnouncedOffer::default(), 50);
    sleep(Duration::from_millis(500)).await;
    let first = number_held(&peer, 0x7D).await;
    peer.client().set_offer(AnnouncedOffer::default(), 100);
    sleep(Duration::from_millis(500)).await;
    let within_the_shift = number_held(&peer, 0x7D).await;
    sleep(Duration::from_secs(2)).await;
    let after_the_shift = number_held(&peer, 0x7D).await;
    peer.client().set_offer(
        AnnouncedOffer {
            cores: Some(2),
            ..AnnouncedOffer::default()
        },
        200,
    );
    sleep(Duration::from_millis(500)).await;
    let changed_offer = number_held(&peer, 0x7D).await;
    peer.shutdown().await.unwrap();
    assert_eq!(within_the_shift, first);
    assert!(after_the_shift > first);
    assert!(changed_offer > after_the_shift);
}

fn saved_storage(folder: &std::path::Path, byte: u8) -> Option<u64> {
    let copy = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(copy.path().join("shared")).unwrap();
    let log = std::path::Path::new("shared").join(owc_membership::ANNOUNCEMENTS_LOG);
    std::fs::copy(folder.join(&log), copy.path().join(&log)).unwrap();
    owc_membership::AnnouncementLog::open(copy.path())
        .unwrap()
        .1
        .into_iter()
        .find(|announcement| announcement.peer_id() == owc_id_for_byte(byte))
        .map(|announcement| announcement.payload().storage_used)
}

#[tokio::test]
async fn a_peer_started_again_announces_its_last_storage_until_it_has_measured_and_then_at_once() {
    let folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(0x7E, Vec::new());
    hold_from_start(
        &mut config,
        folder.path(),
        vec![announcement_storing(
            [0x7E; 32],
            1,
            vec![unused_quic_addr()],
            500,
        )],
    );
    let offer = AnnouncedOffer {
        cores: Some(2),
        ..AnnouncedOffer::default()
    };
    config.offer = offer.clone();
    let peer = start_with_policy(config, AllowIps::of(&["127.0.0.1"]))
        .await
        .unwrap();
    let started = Instant::now();
    while number_held(&peer, 0x7E).await == Some(1) {
        assert!(started.elapsed() < Duration::from_secs(10));
        sleep(Duration::from_millis(20)).await;
    }
    sleep(Duration::from_millis(1_500)).await;
    let before_measuring = saved_storage(folder.path(), 0x7E);
    let signed_for_the_offer = number_held(&peer, 0x7E).await;
    peer.client().set_offer(offer.clone(), 700);
    sleep(Duration::from_millis(500)).await;
    let measured = number_held(&peer, 0x7E).await;
    peer.client().set_offer(offer, 800);
    sleep(Duration::from_millis(500)).await;
    let measured_again = number_held(&peer, 0x7E).await;
    peer.shutdown().await.unwrap();
    assert_eq!(before_measuring, Some(500));
    assert!(measured > signed_for_the_offer);
    assert_eq!(measured_again, measured);
    assert_eq!(saved_storage(folder.path(), 0x7E), Some(700));
}

#[tokio::test]
async fn a_neighbour_this_peer_picked_that_connected_to_it_tells_it_a_new_outside_address_and_a_new_port()
 {
    let policy = AllowIps::of(&["127.0.0.1", "198.51.100.7", "198.51.100.8"]);
    let folder = tempfile::tempdir().unwrap();
    let (peer, observer) =
        start_open_with(0xB4, Vec::new(), policy.clone(), folder.path(), |config| {
            config.neighbours = 1;
        })
        .await;
    let mut config = neighbour_config(
        0xB6,
        vec![peer.status().listen_addresses[0].parse().unwrap()],
    );
    config.neighbours = 0;
    let neighbour = start_with_policy(config, policy).await.unwrap();
    wait_until_connected(&neighbour, 1).await;
    neighbour
        .send_raw_state(
            wire_id_for_byte(0xB4),
            push_of(vec![open_at(
                [0xB6; 32],
                1,
                neighbour.status().listen_addresses.clone(),
            )]),
        )
        .await
        .unwrap();
    let id = format_peer_id(&owc_id_for_byte(0xB6));
    wait_status(
        &peer,
        |status| status.neighbours.contains(&id),
        "the peer picks the one that connected to it",
        Duration::from_secs(15),
    )
    .await;
    let from = wire_id_for_byte(0xB6);
    let reported = |addr: &str| addr.parse::<Multiaddr>().unwrap();
    let (before, _) = peer
        .report_observed(from, reported("/ip4/198.51.100.7/udp/4001/quic-v1"))
        .await;
    let (moved, _) = peer
        .report_observed(from, reported("/ip4/198.51.100.8/udp/4001/quic-v1"))
        .await;
    let (after_port, new_port) = peer
        .report_observed(from, reported("/ip4/198.51.100.8/udp/4002/quic-v1"))
        .await;
    for handle in [neighbour, peer, observer] {
        handle.shutdown().await.unwrap();
    }
    assert!(moved > before);
    assert_eq!(after_port, moved);
    assert!(new_port);
}

#[tokio::test]
async fn a_neighbour_that_picked_this_peer_only_adds_an_address_to_check_once_a_minute() {
    let policy = AllowIps::of(&["127.0.0.1", "198.51.100.7", "198.51.100.8"]);
    let folder = tempfile::tempdir().unwrap();
    let (peer, observer) =
        start_open_with(0x80, Vec::new(), policy.clone(), folder.path(), |config| {
            config.neighbours = 0;
        })
        .await;
    let mut config = neighbour_config(0x82, Vec::new());
    config.neighbours = 0;
    let neighbour = start_with_policy(config, policy).await.unwrap();
    neighbour
        .dial(peer.status().listen_addresses[0].parse().unwrap())
        .await
        .unwrap();
    wait_until_connected(&neighbour, 1).await;
    let answer = neighbour
        .send_raw_state(wire_id_for_byte(0x80), StateRequest::neighbour())
        .await
        .unwrap();
    let from = wire_id_for_byte(0x82);
    let reported = |addr: &str| addr.parse::<Multiaddr>().unwrap();
    let before = peer.status().external_addresses;
    let (first, added) = peer
        .report_observed(from, reported("/ip4/198.51.100.7/udp/4001/quic-v1"))
        .await;
    let (second, added_again) = peer
        .report_observed(from, reported("/ip4/198.51.100.8/udp/4001/quic-v1"))
        .await;
    let after = peer.status().external_addresses;
    let remembered = peer.remembered_reports(from).await;
    neighbour.disconnect_peer(wire_id_for_byte(0x80)).await;
    let started = Instant::now();
    while peer.remembered_reports(from).await > 0 {
        assert!(started.elapsed() < Duration::from_secs(5));
        sleep(Duration::from_millis(20)).await;
    }
    for handle in [neighbour, peer, observer] {
        handle.shutdown().await.unwrap();
    }
    assert_eq!(answer.kind, crate::state_proto::STATE_RESP_ACCEPTED);
    assert_eq!(remembered, 1);
    assert!(added);
    assert!(!added_again);
    assert_eq!(first, second);
    assert_eq!(before, after);
}

fn member_config(byte: u8, member: u8, seeds: Vec<Multiaddr>) -> NetConfig {
    let mut config = neighbour_config(byte, seeds);
    let owner = MemberKey::from_secret([0xA5; 32]);
    let mut state = config.membership.state.clone();
    let mut approval = None;
    for other in 0xB0..=0xBFu8 {
        let approved = state
            .approve_member(
                MemberKey::from_secret([other; 32]).public(),
                2 + i64::from(other - 0xB0),
                &owner,
            )
            .unwrap();
        if other == member {
            approval = Some(approved);
        }
    }
    let key = MemberKey::from_secret([member; 32]);
    config.membership.pass = Some(
        PeerPass::sign(
            &approval.unwrap(),
            PeerKey::from_secret([byte; 32]).public(),
            &key,
        )
        .unwrap(),
    );
    config.membership.member_key = key;
    config.membership.state = state;
    config
}

fn ranking_of(peers: &[u8]) -> owc_membership::Ranking {
    let member = MemberKey::from_secret([0xA5; 32]).public();
    let mut ranked: Vec<owc_membership::Ranked> = peers
        .iter()
        .map(|byte| owc_membership::Ranked {
            peer: ByteArray::from(owc_id_for_byte(*byte)),
            member: ByteArray::from(member),
            long: 1000,
            short: 1000,
            bandwidth: 0,
            open: true,
        })
        .collect();
    ranked.sort_by_key(|ranked| ranked.peer);
    owc_membership::Ranking {
        restart: 0,
        peers: ranked,
    }
}

fn now_shift() -> u64 {
    owc_membership::ListSettings::default().shift_at(owc_membership::unix_millis())
}

fn mark_of(ranking: &owc_membership::Ranking, shift: u64) -> owc_membership::ListMark {
    owc_membership::ListMark {
        restart: 0,
        shift,
        fingerprint: ByteArray::from(ranking.fingerprint()),
    }
}

fn hold_handed(
    config: &mut NetConfig,
    folder: &std::path::Path,
    ranking: owc_membership::Ranking,
    shift: u64,
    earlier: &[(u64, owc_membership::Ranking)],
) {
    let settings = owc_membership::ListSettings::default();
    let mut lists = owc_membership::Lists::default();
    lists.advance(now_shift(), &settings);
    lists
        .take_base(&mark_of(&ranking, shift), shift, shift, ranking, &settings)
        .unwrap();
    for (shift, ranking) in earlier {
        lists
            .take_fixed(&mark_of(ranking, *shift), ranking.clone(), &settings)
            .unwrap();
    }
    owc_membership::save_lists(folder, &lists).unwrap();
    config.membership.dir = Some(folder.to_path_buf());
}

fn hold_list(config: &mut NetConfig, folder: &std::path::Path, peers: &[u8]) -> [u8; 32] {
    hold_list_behind(config, folder, peers, 0)
}

fn hold_list_behind(
    config: &mut NetConfig,
    folder: &std::path::Path,
    peers: &[u8],
    behind: u64,
) -> [u8; 32] {
    hold_list_at(config, folder, peers, now_shift() - behind)
}

fn hold_list_at(
    config: &mut NetConfig,
    folder: &std::path::Path,
    peers: &[u8],
    shift: u64,
) -> [u8; 32] {
    let ranking = ranking_of(peers);
    let fingerprint = ranking.fingerprint();
    hold_handed(config, folder, ranking, shift, &[]);
    fingerprint
}

fn hold_fixed_lists(
    config: &mut NetConfig,
    folder: &std::path::Path,
    peers: &[u8],
    shifts: u64,
) -> Vec<owc_membership::ListMark> {
    hold_list_behind(config, folder, peers, shifts);
    let settings = owc_membership::ListSettings::default();
    let now = settings.shift_at(owc_membership::unix_millis());
    let state = &config.membership.state;
    let mut lists = owc_membership::load_lists(folder, now, state, &settings).unwrap();
    for shift in now - shifts..now {
        let list = lists.list_of(shift).unwrap();
        let watchers = lists.watchers_of(shift).unwrap().to_vec();
        for watcher in &watchers[..2] {
            let mut seen: Vec<owc_membership::Seen> = peers
                .iter()
                .map(|byte| owc_id_for_byte(*byte))
                .filter(|peer| peer != watcher)
                .map(|peer| owc_membership::Seen {
                    peer: ByteArray::from(peer),
                    member: ByteArray::from(MemberKey::from_secret([0xA5; 32]).public()),
                    online: owc_membership::WHOLE,
                    bandwidth: 0,
                    open: true,
                })
                .collect();
            seen.sort_by_key(|line| line.peer);
            let byte = peers
                .iter()
                .find(|byte| owc_id_for_byte(**byte) == *watcher)
                .unwrap();
            let note = owc_membership::SignedNote::sign(
                owc_membership::NotePayload {
                    network_id: ByteArray::from(state.network_id()),
                    restart: 0,
                    shift,
                    watcher: ByteArray::from(*watcher),
                    list: ByteArray::from(list),
                    seen,
                },
                &PeerKey::from_secret([*byte; 32]),
            )
            .unwrap();
            lists.take_note(note, state, &settings).unwrap();
        }
    }
    owc_membership::save_lists(folder, &lists).unwrap();
    lists.fixed_lists()
}

async fn fixed_lists_held(handle: &NetHandle) -> Vec<owc_membership::ListMark> {
    handle
        .client()
        .reliable_list(String::new())
        .await
        .unwrap()
        .map(|view| view.fixed_lists)
        .unwrap_or_default()
}

async fn list_held(handle: &NetHandle) -> Option<[u8; 32]> {
    handle
        .client()
        .reliable_list(String::new())
        .await
        .unwrap()
        .map(|view| *view.mark.fingerprint)
}

async fn wait_for_list(handle: &NetHandle, expected: [u8; 32], label: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        if list_held(handle).await == Some(expected) {
            return;
        }
        sleep(Duration::from_millis(50)).await;
    }
    panic!("{label}: holds {:?}", list_held(handle).await);
}

#[tokio::test]
async fn a_newcomer_is_handed_the_list_by_the_first_peer_it_reaches() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(0x30, Vec::new());
    let first = hold_list(&mut config, folder.path(), &[0x30]);
    let owner = start_with_policy(config, policy.clone()).await.unwrap();
    let seed: Multiaddr = owner.status().listen_addresses[0].parse().unwrap();
    let newcomer = start_with_policy(neighbour_config(0x31, vec![seed]), policy)
        .await
        .unwrap();
    wait_for_list(&newcomer, first, "the newcomer holds the owner's list").await;
    newcomer.shutdown().await.unwrap();
    owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_newcomer_is_told_when_the_list_it_is_handed_was_worked_out() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let mut config = neighbour_config(0xEF, Vec::new());
    let made = now_shift() - owc_membership::KEPT_SHIFTS - 4;
    let first = hold_list_at(&mut config, folders[0].path(), &[0xEF], made);
    let holder = start_with_policy(config, policy.clone()).await.unwrap();
    let seed: Multiaddr = holder.status().listen_addresses[0].parse().unwrap();
    let mut config = neighbour_config(0xE0, vec![seed]);
    config.membership.dir = Some(folders[1].path().to_path_buf());
    let state = config.membership.state.clone();
    let newcomer = start_with_policy(config, policy).await.unwrap();
    wait_for_list(&newcomer, first, "the newcomer holds the holder's list").await;
    let settings = owc_membership::ListSettings::default();
    let saved = || {
        owc_membership::load_lists(folders[1].path(), now_shift(), &state, &settings)
            .unwrap()
            .last_fixed_made()
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while saved().is_none() && tokio::time::Instant::now() < deadline {
        sleep(Duration::from_millis(50)).await;
    }
    let lists = saved();
    newcomer.shutdown().await.unwrap();
    holder.shutdown().await.unwrap();
    assert_eq!(lists, Some(made));
}

#[tokio::test]
async fn a_newcomer_is_handed_the_fixed_lists_of_the_kept_shifts() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(0x40, Vec::new());
    let fixed = hold_fixed_lists(&mut config, folder.path(), &[0x40, 0x41, 0x42], 3);
    assert_eq!(fixed.len(), 3);
    let owner = start_with_policy(config, policy.clone()).await.unwrap();
    assert_eq!(fixed_lists_held(&owner).await, fixed);
    let seed: Multiaddr = owner.status().listen_addresses[0].parse().unwrap();
    let newcomer = start_with_policy(neighbour_config(0x43, vec![seed]), policy)
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while fixed_lists_held(&newcomer).await != fixed && tokio::time::Instant::now() < deadline {
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(fixed_lists_held(&newcomer).await, fixed);
    newcomer.shutdown().await.unwrap();
    owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_peer_whose_neighbours_hold_another_list_takes_theirs() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders: Vec<tempfile::TempDir> = (0..4).map(|_| tempfile::tempdir().unwrap()).collect();
    let mut seed = Vec::new();
    let mut most = Vec::new();
    let mut held = [0u8; 32];
    for (index, byte) in [0x32u8, 0x33, 0x34].into_iter().enumerate() {
        let mut config = member_config(byte, 0xB0 + index as u8, seed.clone());
        held = hold_list(&mut config, folders[index].path(), &[0x32, 0x33, 0x34]);
        let handle = start_with_policy(config, policy.clone()).await.unwrap();
        if seed.is_empty() {
            seed = vec![handle.status().listen_addresses[0].parse().unwrap()];
        }
        most.push(handle);
    }
    for handle in &most {
        wait_status(
            handle,
            |status| status.neighbours.len() == 2,
            "the three are neighbours",
            Duration::from_secs(15),
        )
        .await;
    }
    sleep(Duration::from_millis(600)).await;
    let mut config = member_config(0x35, 0xB3, seed);
    let other = hold_list_behind(&mut config, folders[3].path(), &[0x35], 1);
    assert_ne!(other, held);
    let alone = start_with_policy(config, policy).await.unwrap();
    wait_for_list(
        &alone,
        held,
        "the peer with another list takes its neighbours'",
    )
    .await;
    for handle in &most {
        assert_eq!(list_held(handle).await, Some(held));
    }
    alone.shutdown().await.unwrap();
    for handle in most {
        handle.shutdown().await.unwrap();
    }
}

async fn in_a_network_of_two_the_peer_that_was_away_takes_the_later_list(away_picks: bool) {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders: Vec<tempfile::TempDir> = (0..2).map(|_| tempfile::tempdir().unwrap()).collect();
    let (accepts, picks) = (0x50u8, 0x51u8);
    let away = if away_picks { picks } else { accepts };
    let hold = |config: &mut NetConfig, byte: u8, folder: &std::path::Path| {
        if byte == away {
            hold_list_behind(config, folder, &[byte], owc_membership::KEPT_SHIFTS + 4)
        } else {
            hold_list(config, folder, &[accepts, picks])
        }
    };
    let mut config = member_config(accepts, 0xB0, Vec::new());
    config.neighbours = 0;
    let accepts_held = hold(&mut config, accepts, folders[0].path());
    let accepting = start_with_policy(config, policy.clone()).await.unwrap();
    let seed: Multiaddr = accepting.status().listen_addresses[0].parse().unwrap();
    let mut config = member_config(picks, 0xB1, vec![seed]);
    let picks_held = hold(&mut config, picks, folders[1].path());
    let picking = start_with_policy(config, policy).await.unwrap();
    assert_ne!(accepts_held, picks_held);
    let (stayed, stayed_held) = if away_picks {
        (&accepting, accepts_held)
    } else {
        (&picking, picks_held)
    };
    let slept = if away_picks { &picking } else { &accepting };
    wait_for_list(
        slept,
        stayed_held,
        "the peer that was away takes the later list",
    )
    .await;
    sleep(Duration::from_secs(1)).await;
    assert_eq!(list_held(stayed).await, Some(stayed_held));
    assert_eq!(list_held(slept).await, Some(stayed_held));
    picking.shutdown().await.unwrap();
    accepting.shutdown().await.unwrap();
}

#[tokio::test]
async fn in_a_network_of_two_the_peer_that_was_away_and_accepted_the_other_takes_its_later_list() {
    in_a_network_of_two_the_peer_that_was_away_takes_the_later_list(false).await;
}

#[tokio::test]
async fn in_a_network_of_two_the_peer_that_was_away_and_picked_the_other_takes_its_later_list() {
    in_a_network_of_two_the_peer_that_was_away_takes_the_later_list(true).await;
}

#[tokio::test]
async fn a_peer_with_a_current_list_is_not_moved_by_one_neighbour_naming_a_later_list() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders: Vec<tempfile::TempDir> = (0..2).map(|_| tempfile::tempdir().unwrap()).collect();
    let mut config = member_config(0x52, 0xB0, Vec::new());
    let own = hold_list(&mut config, folders[0].path(), &[0x52, 0x53]);
    let current = start_with_policy(config, policy.clone()).await.unwrap();
    let seed: Multiaddr = current.status().listen_addresses[0].parse().unwrap();
    let mut config = member_config(0x53, 0xB1, vec![seed]);
    let later = hold_list_at(&mut config, folders[1].path(), &[0x53], now_shift() + 1);
    let neighbour = start_with_policy(config, policy).await.unwrap();
    wait_status(
        &current,
        |status| status.neighbours.len() == 1,
        "the two are neighbours",
        Duration::from_secs(15),
    )
    .await;
    sleep(Duration::from_secs(2)).await;
    assert_eq!(list_held(&current).await, Some(own));
    assert_eq!(list_held(&neighbour).await, Some(later));
    neighbour.shutdown().await.unwrap();
    current.shutdown().await.unwrap();
}

#[tokio::test]
async fn nine_peers_of_one_member_do_not_move_a_peer_whose_other_neighbours_are_two_other_members()
{
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders: Vec<tempfile::TempDir> = (0..12).map(|_| tempfile::tempdir().unwrap()).collect();
    let honest = [0x60u8, 0x61, 0x62];
    let mut config = member_config(honest[0], 0xB0, Vec::new());
    config.neighbours = 0;
    let own = hold_list(&mut config, folders[0].path(), &honest);
    let watched = start_with_policy(config, policy.clone()).await.unwrap();
    let seed: Multiaddr = watched.status().listen_addresses[0].parse().unwrap();
    let mut others = Vec::new();
    for (index, byte) in honest[1..].iter().enumerate() {
        let mut config = member_config(*byte, 0xB1 + index as u8, vec![seed.clone()]);
        hold_list(&mut config, folders[1 + index].path(), &honest);
        others.push(start_with_policy(config, policy.clone()).await.unwrap());
    }
    let mut false_list = [0u8; 32];
    for index in 0..9u8 {
        let mut config = member_config(0x63 + index, 0xB3, vec![seed.clone()]);
        false_list = hold_list(&mut config, folders[3 + usize::from(index)].path(), &[0x7F]);
        others.push(start_with_policy(config, policy.clone()).await.unwrap());
    }
    assert_ne!(own, false_list);
    wait_status(
        &watched,
        |status| status.neighbours.len() == 11,
        "every other peer is a neighbour",
        Duration::from_secs(30),
    )
    .await;
    sleep(Duration::from_secs(3)).await;
    assert_eq!(list_held(&watched).await, Some(own));
    for handle in others {
        handle.shutdown().await.unwrap();
    }
    watched.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_peer_that_worked_out_its_own_lists_takes_no_earlier_fixed_list_from_anyone() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders: Vec<tempfile::TempDir> = (0..2).map(|_| tempfile::tempdir().unwrap()).collect();
    let shift = now_shift() - 2;
    let mut config = member_config(0x54, 0xB0, Vec::new());
    let member = config.membership.member_key.public();
    let lists = owc_membership::Lists::first(owc_id_for_byte(0x54), member, shift);
    owc_membership::save_lists(folders[0].path(), &lists).unwrap();
    config.membership.dir = Some(folders[0].path().to_path_buf());
    let established = start_with_policy(config, policy.clone()).await.unwrap();
    let held = fixed_lists_held(&established).await;
    let seed: Multiaddr = established.status().listen_addresses[0].parse().unwrap();
    let mut config = member_config(0x55, 0xB1, vec![seed]);
    let base = owc_membership::Ranking::first(owc_id_for_byte(0x54), member);
    assert_eq!(held, vec![mark_of(&base, shift)]);
    hold_handed(
        &mut config,
        folders[1].path(),
        base,
        shift,
        &[(shift - 1, ranking_of(&[0x7F]))],
    );
    let dishonest = start_with_policy(config, policy).await.unwrap();
    assert_eq!(fixed_lists_held(&dishonest).await.len(), 2);
    wait_status(
        &established,
        |status| status.neighbours.len() == 1,
        "the two are neighbours",
        Duration::from_secs(15),
    )
    .await;
    sleep(Duration::from_secs(2)).await;
    assert_eq!(fixed_lists_held(&established).await, held);
    dishonest.shutdown().await.unwrap();
    established.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_peer_that_was_handed_a_list_takes_no_earlier_fixed_list_that_fewer_than_half_of_its_voices_name()
 {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders: Vec<tempfile::TempDir> = (0..4).map(|_| tempfile::tempdir().unwrap()).collect();
    let shift = now_shift() - 2;
    let list = ranking_of(&[0x56, 0x57, 0x58, 0x59]);
    let mut config = member_config(0x56, 0xB0, Vec::new());
    config.neighbours = 0;
    hold_handed(&mut config, folders[0].path(), list.clone(), shift, &[]);
    let handed = start_with_policy(config, policy.clone()).await.unwrap();
    let held = fixed_lists_held(&handed).await;
    let seed: Multiaddr = handed.status().listen_addresses[0].parse().unwrap();
    let mut honest = Vec::new();
    for (index, byte) in [0x57u8, 0x58].into_iter().enumerate() {
        let mut config = member_config(byte, 0xB1 + index as u8, vec![seed.clone()]);
        hold_handed(
            &mut config,
            folders[1 + index].path(),
            list.clone(),
            shift,
            &[],
        );
        honest.push(start_with_policy(config, policy.clone()).await.unwrap());
    }
    wait_status(
        &handed,
        |status| status.neighbours.len() == 2,
        "the two honest peers are neighbours",
        Duration::from_secs(15),
    )
    .await;
    let mut config = member_config(0x59, 0xB3, vec![seed]);
    hold_handed(
        &mut config,
        folders[3].path(),
        list,
        shift,
        &[(shift - 1, ranking_of(&[0x7F]))],
    );
    let dishonest = start_with_policy(config, policy).await.unwrap();
    wait_status(
        &handed,
        |status| status.neighbours.len() == 3,
        "the dishonest peer is a neighbour too",
        Duration::from_secs(15),
    )
    .await;
    sleep(Duration::from_secs(2)).await;
    assert_eq!(fixed_lists_held(&handed).await, held);
    dishonest.shutdown().await.unwrap();
    for handle in honest {
        handle.shutdown().await.unwrap();
    }
    handed.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_neighbour_whose_announcement_this_peer_does_not_hold_is_still_a_voice() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders: Vec<tempfile::TempDir> = (0..4).map(|_| tempfile::tempdir().unwrap()).collect();
    let mut config = member_config(0xF0, 0xB0, Vec::new());
    config.neighbours = 0;
    config.max_announcements = 1;
    let own = hold_list(&mut config, folders[0].path(), &[0xF0]);
    let watched = start_with_policy(config, policy.clone()).await.unwrap();
    let seed: Multiaddr = watched.status().listen_addresses[0].parse().unwrap();
    let mut others = Vec::new();
    let mut theirs = [0u8; 32];
    for (index, byte) in [0xF1u8, 0xF2, 0xF3].into_iter().enumerate() {
        let mut config = member_config(byte, 0xB1 + index as u8, vec![seed.clone()]);
        theirs = hold_list(&mut config, folders[1 + index].path(), &[0xF1, 0xF2, 0xF3]);
        others.push(start_with_policy(config, policy.clone()).await.unwrap());
    }
    assert_ne!(own, theirs);
    wait_for_list(
        &watched,
        theirs,
        "the peer takes the list its three neighbours name",
    )
    .await;
    assert!(watched.status().announcements <= 1);
    for handle in others {
        handle.shutdown().await.unwrap();
    }
    watched.shutdown().await.unwrap();
}

async fn summary_of(asker: &NetHandle, peer: PeerId) -> Option<StateSummary> {
    asker
        .send_raw_state(peer, StateRequest::summary())
        .await
        .ok()
        .and_then(|answer| answer.summary)
}

async fn announced_open(handle: &NetHandle, bytes: [u8; 2]) -> bool {
    for byte in bytes {
        let how = handle
            .client()
            .announced(owc_id_for_byte(byte))
            .await
            .unwrap();
        if how.is_none_or(|how| how.reach != "open") {
            return false;
        }
    }
    true
}

async fn held_alike(first: (&NetHandle, u8), second: (&NetHandle, u8)) -> StateSummary {
    let bytes = [first.1, second.1];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let open = announced_open(first.0, bytes).await && announced_open(second.0, bytes).await;
        let (one, other) = if open {
            (
                summary_of(second.0, wire_id_for_byte(first.1)).await,
                summary_of(first.0, wire_id_for_byte(second.1)).await,
            )
        } else {
            (None, None)
        };
        match (one, other) {
            (Some(one), Some(other)) if one == other => return one,
            (one, other) if tokio::time::Instant::now() >= deadline => {
                panic!("the two never held the same: {one:?} {other:?}")
            }
            _ => sleep(Duration::from_millis(100)).await,
        }
    }
}

#[tokio::test]
async fn a_peer_counts_what_a_voice_said_when_it_asked_and_moves_back_once_another_voice_says_the_same()
 {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders: Vec<tempfile::TempDir> = (0..5).map(|_| tempfile::tempdir().unwrap()).collect();
    let shift = now_shift();
    let mut config = member_config(0x8A, 0xB0, Vec::new());
    config.neighbours = 0;
    config.compare_interval = Duration::from_secs(3600);
    config.hold_list_answers = true;
    let first = hold_list_at(&mut config, folders[0].path(), &[0x8A, 0x8B], shift);
    let watched = start_with_policy(config, policy.clone()).await.unwrap();
    let seed: Multiaddr = watched.status().listen_addresses[0].parse().unwrap();
    let mut config = member_config(0x8B, 0xB1, vec![seed.clone()]);
    config.neighbours = 1;
    config.accepted_neighbours = 0;
    config.compare_interval = Duration::from_secs(3600);
    let quiet = start_with_policy(config, policy.clone()).await.unwrap();
    first_to_hold_a_list_answer(&[&watched]).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while watched.asking_something_of(wire_id_for_byte(0x8B)).await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the quiet peer answers what the peer asked back"
        );
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(watched.release_held_list_answers().await, 1);
    wait_for_list(&quiet, first, "the quiet peer is handed the list").await;
    for handle in [&watched, &quiet] {
        wait_status(
            handle,
            |status| status.neighbours.len() == 1,
            "the quiet peer and the peer are neighbours",
            Duration::from_secs(15),
        )
        .await;
    }
    let said = held_alike((&watched, 0x8A), (&quiet, 0x8B)).await;
    let answer = quiet
        .send_raw_state(wire_id_for_byte(0x8A), StateRequest::compare(said.clone()))
        .await
        .unwrap();
    assert_eq!(
        answer.summary,
        Some(said),
        "the peer held what the quiet peer said"
    );
    let mut others = Vec::new();
    let mut second = [0u8; 32];
    for (index, byte) in [0x8Cu8, 0x8D, 0x8E].into_iter().enumerate() {
        let mut config = member_config(byte, 0xB2 + index as u8, vec![seed.clone()]);
        config.neighbours = 1;
        config.accepted_neighbours = 0;
        second = hold_list_at(
            &mut config,
            folders[1 + index].path(),
            &[0x8C, 0x8D, 0x8E],
            shift,
        );
        others.push(start_with_policy(config, policy.clone()).await.unwrap());
    }
    assert_ne!(first, second);
    wait_for_list(&watched, second, "the peer takes the list of the three").await;
    for handle in others {
        handle.shutdown().await.unwrap();
    }
    wait_status(
        &watched,
        |status| status.neighbours.len() == 1,
        "only the quiet peer is left",
        Duration::from_secs(15),
    )
    .await;
    let mut config = member_config(0x8F, 0xB5, vec![seed]);
    config.neighbours = 1;
    config.accepted_neighbours = 0;
    hold_list_at(&mut config, folders[4].path(), &[0x8A, 0x8B], shift);
    let again = start_with_policy(config, policy).await.unwrap();
    wait_status(
        &watched,
        |status| status.neighbours.len() == 2,
        "the second voice is a neighbour",
        Duration::from_secs(15),
    )
    .await;
    wait_for_list(
        &watched,
        first,
        "the peer moves back once a second voice names the quiet peer's list",
    )
    .await;
    again.shutdown().await.unwrap();
    quiet.shutdown().await.unwrap();
    watched.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_voice_that_does_not_hand_over_an_earlier_fixed_list_is_passed_over_for_another() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders: Vec<tempfile::TempDir> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
    let shift = now_shift() - 2;
    let list = ranking_of(&[0xF4, 0xF5, 0xF6]);
    let earlier = ranking_of(&[0xF4, 0xF5]);
    let mut config = member_config(0xF4, 0xB0, Vec::new());
    config.neighbours = 0;
    hold_handed(&mut config, folders[0].path(), list.clone(), shift, &[]);
    let handed = start_with_policy(config, policy.clone()).await.unwrap();
    let seed: Multiaddr = handed.status().listen_addresses[0].parse().unwrap();
    let silent = if wire_id_for_byte(0xF5) < wire_id_for_byte(0xF6) {
        0xF5
    } else {
        0xF6
    };
    let mut others = Vec::new();
    for (index, byte) in [0xF5u8, 0xF6].into_iter().enumerate() {
        let mut config = member_config(byte, 0xB1 + index as u8, vec![seed.clone()]);
        config.hand_no_list = byte == silent;
        hold_handed(
            &mut config,
            folders[1 + index].path(),
            list.clone(),
            shift,
            &[(shift - 1, earlier.clone())],
        );
        others.push(start_with_policy(config, policy.clone()).await.unwrap());
    }
    let wanted = mark_of(&earlier, shift - 1);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !fixed_lists_held(&handed).await.contains(&wanted)
        && tokio::time::Instant::now() < deadline
    {
        sleep(Duration::from_millis(50)).await;
    }
    assert!(fixed_lists_held(&handed).await.contains(&wanted));
    for handle in others {
        handle.shutdown().await.unwrap();
    }
    handed.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_peer_whose_voices_all_withhold_the_newest_missing_fixed_list_goes_on_to_an_older_one() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders: Vec<tempfile::TempDir> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
    let shift = now_shift() - 2;
    let list = ranking_of(&[0xF7, 0xF8, 0xF9]);
    let newer = ranking_of(&[0xF7, 0xF8]);
    let older = ranking_of(&[0xF7, 0xF9]);
    let mut config = member_config(0xF7, 0xB0, Vec::new());
    config.neighbours = 0;
    hold_handed(&mut config, folders[0].path(), list.clone(), shift, &[]);
    let handed = start_with_policy(config, policy.clone()).await.unwrap();
    let seed: Multiaddr = handed.status().listen_addresses[0].parse().unwrap();
    let mut others = Vec::new();
    for (index, byte) in [0xF8u8, 0xF9].into_iter().enumerate() {
        let mut config = member_config(byte, 0xB1 + index as u8, vec![seed.clone()]);
        config.hand_no_list_for = Some(shift - 1);
        hold_handed(
            &mut config,
            folders[1 + index].path(),
            list.clone(),
            shift,
            &[(shift - 1, newer.clone()), (shift - 2, older.clone())],
        );
        others.push(start_with_policy(config, policy.clone()).await.unwrap());
    }
    let wanted = mark_of(&older, shift - 2);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !fixed_lists_held(&handed).await.contains(&wanted)
        && tokio::time::Instant::now() < deadline
    {
        sleep(Duration::from_millis(50)).await;
    }
    let held = fixed_lists_held(&handed).await;
    for handle in others {
        handle.shutdown().await.unwrap();
    }
    handed.shutdown().await.unwrap();
    assert!(held.contains(&wanted), "{held:?}");
    assert!(!held.contains(&mark_of(&newer, shift - 1)), "{held:?}");
}

#[tokio::test]
async fn an_answer_that_hands_no_list_is_written_to_the_diary_as_failed() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let mut config = neighbour_config(0xFA, Vec::new());
    config.hand_no_list = true;
    hold_list(&mut config, folders[0].path(), &[0xFA]);
    let holder = start_with_policy(config, policy.clone()).await.unwrap();
    let seed: Multiaddr = holder.status().listen_addresses[0].parse().unwrap();
    let mut config = neighbour_config(0xFB, vec![seed]);
    config.diary = owc_diary::Diary::open(folders[1].path());
    let newcomer = start_with_policy(config, policy).await.unwrap();
    let answers = |event: &str| {
        std::fs::read_to_string(folders[1].path().join(owc_diary::NEWEST))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|line| line["part"] == "list" && line["what"] == event)
            .count()
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while answers("state_sync_failed") == 0 && tokio::time::Instant::now() < deadline {
        sleep(Duration::from_millis(50)).await;
    }
    let (failed, fetched) = (answers("state_sync_failed"), answers("state_fetched"));
    newcomer.shutdown().await.unwrap();
    holder.shutdown().await.unwrap();
    assert!(failed > 0);
    assert_eq!(fetched, 0);
}

struct ThreeNameAnother {
    watched: NetHandle,
    own: [u8; 32],
    theirs: [u8; 32],
    others: Vec<(u8, NetHandle)>,
    diary: tempfile::TempDir,
    _folders: Vec<tempfile::TempDir>,
}

async fn three_name_another_list(
    bytes: [u8; 4],
    compare_interval: Option<Duration>,
) -> ThreeNameAnother {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders: Vec<tempfile::TempDir> = (0..4).map(|_| tempfile::tempdir().unwrap()).collect();
    let diary = tempfile::tempdir().unwrap();
    let mut config = member_config(bytes[0], 0xB0, Vec::new());
    config.neighbours = 0;
    config.diary = owc_diary::Diary::open(diary.path());
    if let Some(interval) = compare_interval {
        config.compare_interval = interval;
    }
    let own = hold_list(&mut config, folders[0].path(), &bytes[..1]);
    let watched = start_with_policy(config, policy.clone()).await.unwrap();
    let seed: Multiaddr = watched.status().listen_addresses[0].parse().unwrap();
    let mut others = Vec::new();
    let mut theirs = [0u8; 32];
    for (index, byte) in bytes[1..].iter().copied().enumerate() {
        let mut config = member_config(byte, 0xB1 + index as u8, vec![seed.clone()]);
        config.hold_list_answers = true;
        if let Some(interval) = compare_interval {
            config.compare_interval = interval;
        }
        theirs = hold_list(&mut config, folders[1 + index].path(), &bytes[1..]);
        others.push((
            byte,
            start_with_policy(config, policy.clone()).await.unwrap(),
        ));
    }
    assert_ne!(own, theirs);
    wait_status(
        &watched,
        |status| status.neighbours.len() == 3,
        "the three are neighbours",
        Duration::from_secs(15),
    )
    .await;
    ThreeNameAnother {
        watched,
        own,
        theirs,
        others,
        diary,
        _folders: folders,
    }
}

fn diary_lines_kept(folder: &std::path::Path, keep: impl Fn(&serde_json::Value) -> bool) -> usize {
    std::fs::read_to_string(folder.join(owc_diary::NEWEST))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|line| keep(line))
        .count()
}

async fn held_by_each(others: &[(u8, NetHandle)]) -> Vec<usize> {
    let mut held = Vec::new();
    for (_, handle) in others {
        held.push(handle.held_list_answers().await);
    }
    held
}

async fn first_to_hold_a_list_answer(handles: &[&NetHandle]) -> usize {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        for (index, handle) in handles.iter().enumerate() {
            if handle.held_list_answers().await > 0 {
                return index;
            }
        }
        sleep(Duration::from_millis(50)).await;
    }
    panic!("no peer was asked for the list");
}

#[tokio::test]
async fn several_voices_naming_one_list_lead_to_one_ask_and_one_list_handed() {
    let world = three_name_another_list([0xC4, 0xC5, 0xC6, 0xC7], None).await;
    let others: Vec<&NetHandle> = world.others.iter().map(|(_, handle)| handle).collect();
    first_to_hold_a_list_answer(&others).await;
    world.watched.client().sync_state().await.unwrap();
    let mut released = 0;
    for handle in &others {
        released += handle.release_held_list_answers().await;
    }
    wait_for_list(
        &world.watched,
        world.theirs,
        "the peer takes the list of the three",
    )
    .await;
    let handed = || diary_lines_kept(world.diary.path(), |line| line["what"] == "list_handed");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while handed() == 0 && tokio::time::Instant::now() < deadline {
        sleep(Duration::from_millis(50)).await;
    }
    world.watched.shutdown().await.unwrap();
    let asks = released + held_by_each(&world.others).await.iter().sum::<usize>();
    let handed = handed();
    for (_, handle) in world.others {
        handle.shutdown().await.unwrap();
    }
    assert_eq!((released, asks, handed), (1, 1, 1));
}

#[tokio::test]
async fn a_late_answer_for_a_list_no_longer_wanted_changes_nothing() {
    let mut world = three_name_another_list([0xC8, 0xC9, 0xCA, 0xCB], None).await;
    let others: Vec<&NetHandle> = world.others.iter().map(|(_, handle)| handle).collect();
    let asked = first_to_hold_a_list_answer(&others).await;
    let asked = world.others.remove(asked).1;
    for (_, handle) in world.others {
        handle.shutdown().await.unwrap();
    }
    wait_status(
        &world.watched,
        |status| status.neighbours.len() == 1,
        "only the asked voice is left",
        Duration::from_secs(15),
    )
    .await;
    let released = asked.release_held_list_answers().await;
    let answers = || {
        std::fs::read_to_string(world.diary.path().join(owc_diary::NEWEST))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|line| line["part"] == "list")
            .map(|line| line["what"].as_str().unwrap_or_default().to_owned())
            .collect::<Vec<_>>()
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while answers().is_empty() && tokio::time::Instant::now() < deadline {
        sleep(Duration::from_millis(50)).await;
    }
    let answered = answers();
    let held = list_held(&world.watched).await;
    asked.shutdown().await.unwrap();
    world.watched.shutdown().await.unwrap();
    assert_eq!(released, 1);
    assert_eq!(
        answered,
        ["state_fetched"],
        "the late answer was handled, not the ask timed out before it was released"
    );
    assert_eq!(held, Some(world.own));
}

async fn take_the_list_from_all_but(
    taker: &NetHandle,
    expected: [u8; 32],
    others: &[&NetHandle],
    silent: usize,
) -> Option<[u8; 32]> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while list_held(taker).await != Some(expected) && tokio::time::Instant::now() < deadline {
        for (index, handle) in others.iter().enumerate() {
            if index != silent {
                handle.release_held_list_answers().await;
            }
        }
        sleep(Duration::from_millis(100)).await;
    }
    list_held(taker).await
}

#[tokio::test]
async fn a_voice_that_does_not_answer_an_ask_for_the_list_is_passed_over_for_another() {
    let world =
        three_name_another_list([0xCC, 0xCD, 0xCE, 0xCF], Some(Duration::from_secs(3600))).await;
    let others: Vec<&NetHandle> = world.others.iter().map(|(_, handle)| handle).collect();
    let silent = first_to_hold_a_list_answer(&others).await;
    let held = take_the_list_from_all_but(&world.watched, world.theirs, &others, silent).await;
    let silent_held = others[silent].held_list_answers().await;
    for (_, handle) in world.others {
        handle.shutdown().await.unwrap();
    }
    world.watched.shutdown().await.unwrap();
    assert_eq!(held, Some(world.theirs));
    assert_eq!(silent_held, 1);
}

#[tokio::test]
async fn a_peer_with_no_list_whose_first_ask_is_not_answered_takes_the_list_from_another_offer() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folders = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let mut config = neighbour_config(0xDA, Vec::new());
    config.compare_interval = Duration::from_secs(3600);
    let newcomer = start_with_policy(config, policy.clone()).await.unwrap();
    let seed: Multiaddr = newcomer.status().listen_addresses[0].parse().unwrap();
    let (silent_byte, other_byte) = if wire_id_for_byte(0xD8) < wire_id_for_byte(0xD9) {
        (0xD8, 0xD9)
    } else {
        (0xD9, 0xD8)
    };
    let mut config = neighbour_config(silent_byte, vec![seed.clone()]);
    config.compare_interval = Duration::from_secs(3600);
    config.hold_list_answers = true;
    let list = hold_list(&mut config, folders[0].path(), &[0xD8, 0xD9]);
    let silent = start_with_policy(config, policy.clone()).await.unwrap();
    first_to_hold_a_list_answer(&[&silent]).await;
    let mut config = neighbour_config(other_byte, vec![seed]);
    assert_eq!(
        hold_list(&mut config, folders[1].path(), &[0xD8, 0xD9]),
        list
    );
    let other = start_with_policy(config, policy).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while list_held(&newcomer).await != Some(list) && tokio::time::Instant::now() < deadline {
        sleep(Duration::from_millis(100)).await;
    }
    let held = list_held(&newcomer).await;
    newcomer.shutdown().await.unwrap();
    other.shutdown().await.unwrap();
    silent.shutdown().await.unwrap();
    assert_eq!(held, Some(list));
}

#[tokio::test]
async fn a_peer_with_no_list_and_one_seed_whose_ask_failed_asks_it_again() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(0xDB, Vec::new());
    config.hold_list_answers = true;
    let list = hold_list(&mut config, folder.path(), &[0xDB]);
    let seed = start_with_policy(config, policy.clone()).await.unwrap();
    let address: Multiaddr = seed.status().listen_addresses[0].parse().unwrap();
    let mut config = neighbour_config(0xDC, vec![address]);
    config.swap_interval = Duration::from_secs(1);
    let newcomer = start_with_policy(config, policy).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while seed.held_list_answers().await < 2 && tokio::time::Instant::now() < deadline {
        sleep(Duration::from_millis(100)).await;
    }
    let asked = seed.held_list_answers().await;
    seed.release_held_list_answers().await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while list_held(&newcomer).await != Some(list) && tokio::time::Instant::now() < deadline {
        sleep(Duration::from_millis(50)).await;
    }
    let held = list_held(&newcomer).await;
    newcomer.shutdown().await.unwrap();
    seed.shutdown().await.unwrap();
    assert_eq!(asked, 2);
    assert_eq!(held, Some(list));
}

#[tokio::test]
async fn an_owners_restart_list_names_the_peers_that_answered_and_reaches_the_others() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(0x36, Vec::new());
    let first = hold_list(&mut config, folder.path(), &[0x36]);
    let owner = start_with_policy(config, policy.clone()).await.unwrap();
    let seed: Multiaddr = owner.status().listen_addresses[0].parse().unwrap();
    let other = start_with_policy(neighbour_config(0x37, vec![seed]), policy)
        .await
        .unwrap();
    wait_for_list(&other, first, "the other peer holds the first list").await;
    wait_status(
        &owner,
        |status| status.announcements == 2,
        "the owner holds both announcements",
        Duration::from_secs(15),
    )
    .await;
    owner.client().restart_list().await.unwrap();
    let restarted = owner
        .client()
        .reliable_list(String::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restarted.mark.restart, 1);
    let named: Vec<[u8; 32]> = restarted
        .reliable
        .iter()
        .map(|ranked| *ranked.peer)
        .collect();
    assert!(named.contains(&owc_id_for_byte(0x37)));
    wait_for_list(
        &other,
        *restarted.mark.fingerprint,
        "the other peer takes the restart list",
    )
    .await;
    other.shutdown().await.unwrap();
    owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_note_that_could_not_be_saved_is_not_sent() {
    let policy = AllowIps::of(&["127.0.0.1"]);
    let folder = tempfile::tempdir().unwrap();
    let mut config = neighbour_config(0x38, Vec::new());
    let first = hold_list(&mut config, folder.path(), &[0x38]);
    let watcher = start_with_policy(config, policy.clone()).await.unwrap();
    let seed: Multiaddr = watcher.status().listen_addresses[0].parse().unwrap();
    let other = start_with_policy(neighbour_config(0x39, vec![seed]), policy)
        .await
        .unwrap();
    wait_for_list(&other, first, "the other peer holds the list").await;
    for handle in [&watcher, &other] {
        wait_status(
            handle,
            |status| status.neighbours.len() == 1,
            "the two are neighbours",
            Duration::from_secs(15),
        )
        .await;
    }
    let file = folder
        .path()
        .join(owc_membership::SHARED_DIR)
        .join(owc_membership::LIST_FILE);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let view = watcher
        .client()
        .reliable_list(String::new())
        .await
        .unwrap()
        .unwrap();
    let published = watcher
        .client()
        .publish_note(view.mark.shift, *view.mark.fingerprint, Vec::new())
        .await;
    assert!(published.is_err());
    sleep(Duration::from_secs(1)).await;
    let seen = other
        .client()
        .reliable_list(String::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen.notes, 0);
    other.shutdown().await.unwrap();
    watcher.shutdown().await.unwrap();
}
