use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use libp2p::Multiaddr;
use tokio::net::UdpSocket;
use tokio::time::{Instant, sleep, timeout};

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

#[tokio::test]
async fn seed_connection_stays_alive_past_idle_timeout() {
    let policy = AllowIps::of(&["127.0.0.1"]);

    let mut server_config = test_config(8, "/ip4/127.0.0.1/udp/0/quic-v1", Vec::new());
    server_config.idle_connection_timeout = Duration::from_millis(350);
    server_config.ping_interval = Duration::from_millis(100);
    let server = start_with_policy(server_config, policy.clone())
        .await
        .unwrap();
    let server_addr: Multiaddr = server.status().listen_addresses[0].parse().unwrap();

    let mut client_config = test_config(9, "/ip4/127.0.0.1/udp/0/quic-v1", vec![server_addr]);
    client_config.idle_connection_timeout = Duration::from_millis(350);
    client_config.ping_interval = Duration::from_millis(100);
    let client = start_with_policy(client_config, policy).await.unwrap();

    let _ = wait_reach(&client, Reach::Open, Duration::from_secs(5)).await;
    sleep(Duration::from_millis(750)).await;
    assert_eq!(client.status().connected_peers, 1);

    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}
