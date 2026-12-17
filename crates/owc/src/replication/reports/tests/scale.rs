use super::*;
use crate::replication::protocol::HANDSHAKE;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use futures::future::join_all;
use iroh::endpoint::{AfterHandshakeOutcome, Connection, EndpointHooks, Side};
use tempfile::TempDir;
use tokio::task::JoinHandle;

#[derive(Debug, Default, Clone)]
struct Connections(Arc<AtomicU64>);

impl EndpointHooks for Connections {
    async fn after_handshake(&self, conn: &Connection) -> AfterHandshakeOutcome {
        if conn.side() == Side::Client {
            self.0.fetch_add(1, Relaxed);
        }
        AfterHandshakeOutcome::Accept
    }
}

struct Peer {
    dir: TempDir,
    discovery: Arc<Discovery>,
    task: JoinHandle<()>,
    published: u64,
    connections: Connections,
}

impl Peer {
    async fn start(network: Network, dir: TempDir) -> Self {
        let connections = Connections::default();
        let builder = Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .hooks(connections.clone());
        let discovery = Arc::new(
            Discovery::with_builder(dir.path(), network, builder)
                .await
                .unwrap(),
        );
        let peer = discovery.clone();
        let task = tokio::spawn(async move {
            tokio::select! { result = peer.exchange(peer.replication.dir()) => result.unwrap(), _ = peer.replicate() => unreachable!() }
        });
        Self {
            dir,
            discovery,
            task,
            published: 0,
            connections,
        }
    }

    fn service(&self) -> &Arc<Replication> {
        &self.discovery.replication
    }

    fn publish(&mut self, at: u64) {
        let service = self.service();
        let contribution = self.discovery.contribution();
        let mut totals = usage::Totals::default();
        let start = Instant::now();
        totals.observe(start, Some((0, 0)), &contribution);
        totals.observe(
            start + Duration::from_secs(60),
            Some((20_000, 16 << 20)),
            &contribution,
        );
        service.publish(at, contribution, totals.take(service.used()));
        self.published = at;
    }

    async fn stop(self) -> TempDir {
        self.task.abort();
        self.discovery.shutdown().await;
        self.dir
    }
}

#[derive(Default, Debug, Clone, Copy)]
struct Cost {
    bytes: u64,
    connections: u64,
    report_bytes: u64,
}

impl Cost {
    fn add(&mut self, p: &Peer) {
        let socket = &p.service().endpoint.metrics().socket;
        self.bytes += socket.send_ipv4.get() + socket.send_ipv6.get();
        self.connections += p.connections.0.load(Relaxed);
        self.report_bytes += p.service().requests.report_bytes.load(Relaxed);
    }
}

fn cost(peers: &[Peer]) -> Cost {
    let mut cost = Cost::default();
    for p in peers {
        cost.add(p);
    }
    cost
}

fn record(
    peers: &[Peer],
    label: &str,
    start: Instant,
    before: Cost,
    extra: Cost,
) -> (usize, usize) {
    let after = cost(peers);
    let mut fresh = 0;
    let mut latest = 0;
    let mut retained = 0;
    let mut stored = 0;
    for p in peers {
        let reports = p.service().current_reports(p.service().report_time());
        retained += reports.latest.len();
        stored += reports
            .latest
            .values()
            .map(|r| serde_json::to_vec(r).unwrap().len())
            .sum::<usize>();
        for author in peers {
            if let Some(report) = reports.latest.get(&author.service().endpoint.id()) {
                fresh += 1;
                latest += usize::from(report.published == author.published);
            }
        }
    }
    eprintln!(
        "n={} {label} ms={} bytes={} connections={} reports={} fresh={fresh} latest={latest} entries={retained} encoded={stored}",
        peers.len(),
        start.elapsed().as_millis(),
        after.bytes + extra.bytes - before.bytes,
        after.connections + extra.connections - before.connections,
        after.report_bytes + extra.report_bytes - before.report_bytes
    );
    (fresh, latest)
}

async fn round(peers: &mut [Peer], at: u64, publish: bool) {
    for p in &mut *peers {
        p.service().contribution_reports.lock().unwrap().time = Some(at);
        if p.published == 0
            || publish && next(p.published, p.service().report_offset(), PERIOD) <= at
        {
            p.publish(at);
        }
    }
    join_all(peers.iter().flat_map(|p| {
        let ids = p
            .service()
            .neighbours
            .lock()
            .unwrap()
            .direct_ids()
            .collect::<Vec<_>>();
        ids.into_iter().map(|id| p.service().compare_board(id))
    }))
    .await;
}

async fn run(n: usize, on: bool) -> Result<()> {
    eprintln!("reporting={on} peers={n}");
    let mut peers: Vec<Peer> = Vec::new();
    for i in 0..n {
        let network = if i == 0 {
            Network::new(None).unwrap()
        } else {
            Network::join(&peers[(i - 1) / 3].discovery.invite())
                .unwrap()
                .network
        };
        peers.push(Peer::start(network, tempfile::tempdir()?).await);
    }
    let ready = |p: &Peer| {
        n == 1
            || p.service()
                .neighbours
                .lock()
                .unwrap()
                .direct_ids()
                .next()
                .is_some()
    };
    wait(|| peers.iter().all(ready)).await;
    let mut at = now();
    let span = Duration::from_millis(50);
    for (label, ticks, publish) in [
        ("initial", 24, false),
        ("quiet", 0, false),
        ("idle", 1, false),
        ("period1", 36, true),
        ("period2", 36, true),
    ] {
        let start = Instant::now();
        let before = cost(&peers);
        if label == "quiet" {
            tokio::time::sleep(HANDSHAKE * 2 + Duration::from_secs(1)).await;
        }
        for tick in 1..=ticks {
            let began = tokio::time::Instant::now();
            if on {
                at += PERIOD / 36;
                round(&mut peers, at, publish).await;
                if label == "initial"
                    && peers.iter().all(|p| {
                        p.service()
                            .contribution_reports
                            .lock()
                            .unwrap()
                            .latest
                            .len()
                            == n
                    })
                {
                    eprintln!("all in {tick} rounds");
                    break;
                }
            }
            tokio::time::sleep_until(began + span).await;
        }
        let (fresh, latest) = record(&peers, label, start, before, Cost::default());
        if !on {
            assert_eq!((fresh, latest), (0, 0));
        } else if label == "initial" || publish {
            let expected = n * n;
            assert!(
                fresh * 100 >= expected * 95,
                "{label}: {fresh}/{expected} fresh"
            );
            assert!(
                latest * 3 >= expected * 2,
                "{label}: {latest}/{expected} latest"
            );
        }
    }
    let mut extra = Cost::default();
    let mut before = cost(&peers);
    let mut start = Instant::now();
    for i in 0..4 {
        let mut network = Network::join(&peers[0].discovery.invite()).unwrap().network;
        if n == 1 {
            network.bootstrap = None;
        }
        let old = peers.pop().unwrap();
        let id = old.service().endpoint.id();
        extra.add(&old);
        let old_dir = old.stop().await;
        let dir = if i == 0 {
            old_dir
        } else {
            tempfile::tempdir()?
        };
        let new = Peer::start(network, dir).await;
        assert_eq!(id == new.service().endpoint.id(), i == 0);
        assert!(new.service().network_view().reports.is_empty());
        wait(|| ready(&new)).await;
        peers.push(new);
        for _ in 0..12 {
            let began = tokio::time::Instant::now();
            if on {
                at += PERIOD / 36;
                round(&mut peers, at, true).await;
            }
            tokio::time::sleep_until(began + span).await;
        }
        if i == 0 {
            record(&peers, "restart", start, before, extra);
            extra = Cost::default();
            before = cost(&peers);
            start = Instant::now();
        }
    }
    record(&peers, "churn", start, before, extra);
    for p in &peers {
        assert!(p.service().current_reports(at + FRESH).latest.is_empty());
    }
    join_all(peers.into_iter().map(Peer::stop)).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn compare_reporting_on_the_same_number_of_running_peers() -> Result<()> {
    for n in [1, 2, 4, 101] {
        for on in [false, true] {
            run(n, on).await?;
        }
    }
    Ok(())
}
