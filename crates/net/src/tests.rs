use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use futures::io::Cursor;
use libp2p::Multiaddr;
use tokio::net::UdpSocket;
use tokio::time::{Instant, sleep, timeout};

use crate::identity::{format_peer_id, keypair_from_secret, parse_peer_id, public_key_bytes};
use crate::line::{
    ERR_INVALID, ERR_OVERLOADED, ERR_UNAUTHORIZED, MAX_LINE_FRAME_BYTES, MAX_SMALL_MESSAGE_BYTES,
    RESP_ERROR, RESP_FORWARDED, WireRequest, read_cbor,
};
use crate::node::{NetConfig, NetHandle, NetStatus, Reach, quic_multiaddr, start_with_policy};
use crate::policy::{DialPolicy, PublicOnly};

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

fn test_config(byte: u8, listen: &str, seeds: Vec<Multiaddr>) -> NetConfig {
    let mut config = NetConfig::new([byte; 32]);
    config.listen = vec![listen.parse().unwrap()];
    config.seeds = seeds;
    config.enable_igd = false;
    config.probe_interval = Duration::from_millis(100);
    config.handshake_timeout = Duration::from_millis(800);
    config.seed_retry_interval = Duration::from_millis(200);
    config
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

fn without_p2p(addr: &Multiaddr) -> Multiaddr {
    addr.iter()
        .filter(|protocol| !matches!(protocol, libp2p::multiaddr::Protocol::P2p(_)))
        .collect()
}

async fn wait_refused(handle: &NetHandle, addr: &Multiaddr, limit: Duration) {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if handle
            .refused_addrs()
            .iter()
            .any(|seen| without_p2p(seen) == *addr)
        {
            return;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "timed out waiting for refusal of {addr}, refused: {:?}",
        handle.refused_addrs()
    );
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

    let client = start_with_policy(
        test_config(2, "/ip4/127.0.0.1/udp/0/quic-v1", vec![server_addr]),
        policy,
    )
    .await
    .unwrap();
    let client_addr = client.status().listen_addresses[0].clone();

    let status = wait_reach(&client, Reach::Open, Duration::from_secs(5)).await;
    assert!(
        status.external_addresses.contains(&client_addr),
        "expected {client_addr} in {:?}",
        status.external_addresses
    );

    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn blocked_dial_back_marks_connected_peer_closed() {
    let server = start_with_policy(
        test_config(3, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new()),
        AllowIps::of(&[]),
    )
    .await
    .unwrap();
    let server_addr: Multiaddr = server.status().listen_addresses[0].parse().unwrap();

    let client = start_with_policy(
        test_config(4, "/ip4/127.0.0.2/udp/0/quic-v1", vec![server_addr]),
        AllowIps::of(&["127.0.0.1"]),
    )
    .await
    .unwrap();

    let status = wait_reach(&client, Reach::Closed, Duration::from_secs(5)).await;
    assert!(status.external_addresses.is_empty());
    assert!(!server.refused_addrs().is_empty());

    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn verifier_blocks_private_dial_back_before_sending_udp() {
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

    let server = start_with_policy(
        test_config(6, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new()),
        AllowIps::of(&[]),
    )
    .await
    .unwrap();
    let server_addr: Multiaddr = server.status().listen_addresses[0].parse().unwrap();

    let client = start_with_policy(
        test_config(7, "/ip4/127.0.0.1/udp/0/quic-v1", vec![server_addr]),
        AllowIps::of(&["127.0.0.1"]),
    )
    .await
    .unwrap();
    client
        .probe_candidate(canary_multiaddr.clone())
        .await
        .unwrap();

    wait_refused(&server, &canary_multiaddr, Duration::from_secs(5)).await;

    let mut buf = [0u8; 64];
    let packet = timeout(Duration::from_millis(200), canary.recv_from(&mut buf)).await;
    assert!(
        packet.is_err(),
        "UDP canary must not receive any packet from blocked dial-back"
    );

    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

fn owc_id_for_byte(byte: u8) -> [u8; 32] {
    public_key_bytes(&keypair_from_secret([byte; 32]).unwrap()).unwrap()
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

    let (drop_handle, drop_id, survive_id, query_addr) =
        if first_status.open_lines.contains(&id1) && first_status.open_lines.contains(&id2) {
            (open1, id1, id2, addr2.clone())
        } else if first_status.open_lines.contains(&id1) && first_status.open_lines.contains(&id3) {
            (open1, id1, id3, addr3.clone())
        } else {
            (open2, id2, id3, addr3.clone())
        };

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut found_before = Vec::new();
    while Instant::now() < deadline {
        found_before = open3
            .client()
            .find_lines(query_addr.clone(), owc_id_for_byte(33))
            .await
            .unwrap();
        if found_before.len() == 2 {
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
        found_after = open3
            .client()
            .find_lines(query_addr.clone(), owc_id_for_byte(33))
            .await
            .unwrap();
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
    open3.shutdown().await.unwrap();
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
