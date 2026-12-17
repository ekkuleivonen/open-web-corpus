#[allow(dead_code)]
#[path = "../../test_server.rs"]
mod test_server;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use futures::future::join_all;
use iroh::{EndpointId, SecretKey};
use owc::mesh::crawl::PageFetcher;
use owc::mesh::{Mesh, MeshConfig};
use owc::network::Network;
use owc_crawl::{CrawlRequest, Pattern, Signal};
use owc_fetcher::{Fetcher, Limits, Pace};
use owc_keys::FleetSecret;
use owc_logs::Logs;
use owc_pack::{PeerRecord, holders};
use owc_parse::{ParseLimits, ParseProgram};
use owc_query::{QueryLimits, Value};
use test_server::{OnlyThis, TestLookup};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};

struct MultiSiteServer {
    addr: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for MultiSiteServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MultiSiteServer {
    async fn start(pages_per_site: usize, delay: Duration) -> Self {
        let listener = TcpListener::bind((IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let Ok(n) = stream.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let host = req
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("host").then(|| v.trim())
                        })
                        .unwrap_or("site-1.test");
                    let host_name = host.split(':').next().unwrap_or(host);
                    if !delay.is_zero() {
                        sleep(delay).await;
                    }
                    let body = render_page(host_name, path, pages_per_site);
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Self { addr, task }
    }

    fn fetcher(&self) -> Arc<dyn PageFetcher> {
        Arc::new(Fetcher::with(
            TestLookup::new(),
            OnlyThis(self.addr),
            Limits::default(),
            Pace {
                interval: Duration::from_millis(1),
                longest_wait: Duration::from_secs(2),
            },
        ))
    }

    fn pattern(&self, site: &str) -> String {
        format!("http://{site}:{}/*", self.addr.port())
    }
}

fn render_page(host: &str, path: &str, pages_per_site: usize) -> String {
    if path == "/" {
        let links: String = (1..pages_per_site)
            .map(|i| format!(r#"<a href="/p{i}">Page {i}</a>"#))
            .collect();
        format!(
            "<html><head><title>{host} home</title></head><body><h1>{host}</h1>{links}</body></html>"
        )
    } else {
        format!(
            r#"<html><head><title>{host} {path}</title></head><body><h1>{host}{path}</h1><a href="/">Home</a></body></html>"#
        )
    }
}

fn parse_program() -> ParseProgram {
    ParseProgram::new(env!("CARGO_BIN_EXE_owc"), ParseLimits::default())
}

fn fast_config() -> MeshConfig {
    MeshConfig {
        pack_seal_interval: Duration::from_millis(500),
        pack_max_bytes: 16 << 20,
        pack_max_age_secs: 20,
        pull_gc_interval: Duration::from_millis(200),
        reconcile_interval: Duration::from_millis(400),
        peer_record_refresh_secs: 3600,
        peer_ttl_secs: 3 * 86_400,
        gc_grace_secs: 0,
        replication_k: 3,
        lease_ttl_ms: 5_000,
        lease_wait: Duration::from_millis(150),
        host_pace_ms: 0,
        blob_gc_interval: Duration::from_secs(60),
        rpc_timeout: Duration::from_secs(2),
    }
}

struct PeerNode {
    dir: tempfile::TempDir,
    mesh: Arc<Mesh>,
    task: JoinHandle<()>,
}

impl PeerNode {
    async fn start_with_key(
        dir: tempfile::TempDir,
        network: Network,
        key: SecretKey,
        fetcher: Arc<dyn PageFetcher>,
        config: MeshConfig,
    ) -> Self {
        if !dir.path().join("peer.key").exists() {
            let fleet = FleetSecret::generate(network.network_id());
            owc_keys::save_private(&dir.path().join("peer.key"), &key.to_bytes()).unwrap();
            fleet.save(&dir.path().join(owc_keys::FLEET_KEY)).unwrap();
        }
        let mesh = Mesh::start(
            dir.path().to_path_buf(),
            network,
            key,
            fetcher,
            parse_program(),
            Logs::default(),
            config,
        )
        .await
        .unwrap();
        let run_mesh = Arc::clone(&mesh);
        let task = tokio::spawn(async move {
            let _ = run_mesh.run().await;
        });
        Self { dir, mesh, task }
    }

    async fn stop(self) -> tempfile::TempDir {
        self.mesh.shutdown().await;
        let _ = timeout(Duration::from_secs(5), self.task).await;
        self.dir
    }
}

async fn stop_all_peers(peers: Vec<PeerNode>) {
    join_all(peers.into_iter().map(PeerNode::stop)).await;
}

async fn wait_for<F, Fut>(label: &str, limit: Duration, mut pred: F) -> Duration
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let started = Instant::now();
    let deadline = started + limit;
    loop {
        if pred().await {
            return started.elapsed();
        }
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        sleep(Duration::from_millis(25)).await;
    }
}

async fn collect_rows(
    mesh: &Arc<Mesh>,
    sql: &str,
) -> (Vec<Vec<Value>>, owc_query::pack::PackCoverage, Duration) {
    let started = Instant::now();
    let mut res = mesh
        .run_sql(sql, QueryLimits::of_this_machine().unwrap())
        .await
        .unwrap();
    let mut rows = Vec::new();
    while let Some(batch) = res.answer.next_rows().await {
        rows.extend(batch.unwrap());
    }
    (rows, res.coverage, started.elapsed())
}

async fn wait_catalog_converged(
    peers: &[PeerNode],
    expected_peers: usize,
    limit: Duration,
) -> Duration {
    wait_for(
        "identical catalog summary_hash across all peers",
        limit,
        || {
            let meshes: Vec<_> = peers.iter().map(|p| Arc::clone(&p.mesh)).collect();
            async move {
                let mut first_hash = None;
                for m in &meshes {
                    let Ok(active) = m.active_peers() else {
                        return false;
                    };
                    if active.len() != expected_peers {
                        return false;
                    }
                    let Ok(h) = m.catalog_summary_hash() else {
                        return false;
                    };
                    match first_hash {
                        None => first_hash = Some(h),
                        Some(prev) if prev != h => return false,
                        _ => {}
                    }
                }
                first_hash.is_some()
            }
        },
    )
    .await
}

async fn wait_captures_converged(
    peers: &[PeerNode],
    expected_captures: u32,
    limit: Duration,
) -> Duration {
    wait_for(
        "all sealed packs visible across all catalogs",
        limit,
        || {
            let meshes: Vec<_> = peers.iter().map(|p| Arc::clone(&p.mesh)).collect();
            async move {
                let mut first_hash = None;
                for m in &meshes {
                    let Ok(packs) = m.catalog_packs() else {
                        return false;
                    };
                    let total: u32 = packs.iter().map(|p| p.capture_count).sum();
                    if total != expected_captures {
                        return false;
                    }
                    let Ok(h) = m.catalog_summary_hash() else {
                        return false;
                    };
                    match first_hash {
                        None => first_hash = Some(h),
                        Some(prev) if prev != h => return false,
                        _ => {}
                    }
                }
                first_hash.is_some()
            }
        },
    )
    .await
}

async fn wait_replicated_and_gc(peers: &[PeerNode], k: usize, limit: Duration) -> Duration {
    wait_for(
        "every pack held and indexed by its K ranked holders and GCd by non-holders",
        limit,
        || {
            let meshes: Vec<_> = peers.iter().map(|p| Arc::clone(&p.mesh)).collect();
            async move {
                let Ok(active) = meshes[0].active_peers() else {
                    return false;
                };
                let Ok(packs) = meshes[0].catalog_packs() else {
                    return false;
                };
                if packs.is_empty() {
                    return false;
                }
                for pack in &packs {
                    let expected: HashSet<EndpointId> =
                        holders(&active, &pack.site, k).into_iter().collect();
                    for m in &meshes {
                        let has = m.has_local_pack(pack.pack_id).await;
                        if expected.contains(&m.peer_id()) {
                            if !has || !m.has_pack_index(pack.pack_id) {
                                return false;
                            }
                        } else if has {
                            return false;
                        }
                    }
                }
                true
            }
        },
    )
    .await
}

fn wire_bytes_snapshot(peers: &[PeerNode]) -> Vec<(u64, u64, u64, u64, u64)> {
    peers
        .iter()
        .map(|p| {
            let s = &p.mesh.endpoint().metrics().socket;
            let sent = s.send_ipv4.get() + s.send_ipv6.get() + s.send_relay.get();
            let recv = s.recv_data_ipv4.get() + s.recv_data_ipv6.get() + s.recv_data_relay.get();
            (
                sent,
                recv,
                s.num_conns_opened.get(),
                s.num_conns_closed.get(),
                s.recv_datagrams.get(),
            )
        })
        .collect()
}

fn choose_four_keys_with_distinct_non_holders(sites: &[&str; 4]) -> [SecretKey; 4] {
    let base: Vec<SecretKey> = (1u8..=40)
        .map(|b| {
            let mut seed = [0u8; 32];
            seed[0] = b;
            seed[1] = b.wrapping_mul(37);
            SecretKey::from_bytes(&seed)
        })
        .collect();
    for i in 0..base.len() {
        for j in (i + 1)..base.len() {
            for k in (j + 1)..base.len() {
                for l in (k + 1)..base.len() {
                    let keys = [&base[i], &base[j], &base[k], &base[l]];
                    let records: Vec<PeerRecord> = keys
                        .iter()
                        .map(|key| PeerRecord::sign(key, [1; 32], 1, 1 << 30, 1, 1))
                        .collect();
                    let non_holders: Vec<EndpointId> = sites
                        .iter()
                        .map(|site| {
                            let h = holders(&records, site, 3);
                            keys.iter()
                                .map(|k| k.public())
                                .find(|id| !h.contains(id))
                                .unwrap()
                        })
                        .collect();
                    let uniq: HashSet<_> = non_holders.iter().copied().collect();
                    if uniq.len() == 4 {
                        return [
                            keys[0].clone(),
                            keys[1].clone(),
                            keys[2].clone(),
                            keys[3].clone(),
                        ];
                    }
                }
            }
        }
    }
    panic!("failed to find 4 keys with distinct non-holders across 4 sites")
}

async fn run_one_peer_scenario() {
    let pages = 20usize;
    let expected_links = 2 * (pages - 1) as i64;
    let server = MultiSiteServer::start(pages, Duration::ZERO).await;
    let peer = PeerNode::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::new(None).unwrap(),
        SecretKey::generate(),
        server.fetcher(),
        fast_config(),
    )
    .await;

    let pattern_str = server.pattern("solo.test");
    let (_tx, cancel) = watch::channel(Signal::Running);
    let crawl_start = Instant::now();
    let report = peer
        .mesh
        .start_crawl(
            pattern_str.clone(),
            CrawlRequest {
                pattern: Pattern::parse(&pattern_str).unwrap(),
                from: None,
                limit: 100,
            },
            None,
            cancel,
        )
        .await
        .unwrap();
    let crawl_elapsed = crawl_start.elapsed();
    assert_eq!(report.captured, pages as u64);
    assert!(!report.capped);

    let (cap_rows, cap_cov, cap_ms) = collect_rows(
        &peer.mesh,
        "SELECT COUNT(*) AS n FROM captures WHERE site = 'solo.test'",
    )
    .await;
    assert_eq!(cap_rows, vec![vec![Value::Integer(pages as i64)]]);
    assert_eq!(cap_cov.answered_packs, 1);
    assert_eq!(cap_cov.total_packs, 1);
    assert!(
        cap_cov
            .format_footer()
            .starts_with("Answered from 1 of 1 packs"),
        "{}",
        cap_cov.format_footer()
    );

    let (page_rows, page_cov, page_ms) = collect_rows(
        &peer.mesh,
        "SELECT COUNT(*) AS n FROM pages WHERE site = 'solo.test'",
    )
    .await;
    assert_eq!(page_rows, vec![vec![Value::Integer(pages as i64)]]);
    assert_eq!(page_cov.answered_packs, 1);
    assert_eq!(page_cov.total_packs, 1);

    let (link_rows, link_cov, link_ms) =
        collect_rows(&peer.mesh, "SELECT COUNT(*) AS n FROM links").await;
    assert_eq!(link_rows, vec![vec![Value::Integer(expected_links)]]);
    assert_eq!(link_cov.answered_packs, 1);
    assert_eq!(link_cov.total_packs, 1);

    eprintln!(
        "[1-peer] crawl={pages} pages in {:?} | captures={pages} ({:?}) | pages={pages} ({:?}) | links={expected_links} ({:?}) | footer={}",
        crawl_elapsed,
        cap_ms,
        page_ms,
        link_ms,
        cap_cov.format_footer()
    );
    peer.stop().await;
}

async fn run_two_peer_scenario() {
    let pages = 20usize;
    let total_pages = (pages * 2) as u32;
    let server = MultiSiteServer::start(pages, Duration::from_millis(5)).await;

    let join_start = Instant::now();
    let peer_a = PeerNode::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::new(None).unwrap(),
        SecretKey::generate(),
        server.fetcher(),
        fast_config(),
    )
    .await;
    let ticket = peer_a.mesh.invite();
    let peer_b = PeerNode::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::join(&ticket).unwrap().network,
        SecretKey::generate(),
        server.fetcher(),
        fast_config(),
    )
    .await;
    let mut peers = vec![peer_a, peer_b];
    let converge_elapsed = wait_catalog_converged(&peers, 2, Duration::from_secs(20)).await;
    let join_total = join_start.elapsed();

    let (_tx, cancel) = watch::channel(Signal::Running);
    let p1 = server.pattern("pair-1.test");
    let p2 = server.pattern("pair-2.test");
    let crawl_start = Instant::now();
    let (r1, r2) = tokio::join!(
        peers[0].mesh.start_crawl(
            p1.clone(),
            CrawlRequest {
                pattern: Pattern::parse(&p1).unwrap(),
                from: None,
                limit: 100,
            },
            None,
            cancel.clone(),
        ),
        peers[0].mesh.start_crawl(
            p2.clone(),
            CrawlRequest {
                pattern: Pattern::parse(&p2).unwrap(),
                from: None,
                limit: 100,
            },
            None,
            cancel,
        )
    );
    let crawl_elapsed = crawl_start.elapsed();
    assert_eq!(r1.unwrap().captured, pages as u64);
    assert_eq!(r2.unwrap().captured, pages as u64);

    wait_captures_converged(&peers, total_pages, Duration::from_secs(20)).await;
    let repl_elapsed = wait_replicated_and_gc(&peers, 3, Duration::from_secs(20)).await;

    let all_packs = peers[1].mesh.catalog_packs().unwrap();
    for p in &peers {
        assert_eq!(p.mesh.local_pack_ids().await.len(), all_packs.len());
    }

    let peer_b_owned = peers.pop().unwrap();
    let peer_a_owned = peers.pop().unwrap();
    peer_a_owned.stop().await;

    let (rows, cov, query_elapsed) = collect_rows(
        &peer_b_owned.mesh,
        "SELECT site, COUNT(*) AS n FROM captures GROUP BY site ORDER BY site",
    )
    .await;
    assert_eq!(
        rows,
        vec![
            vec![
                Value::Text("pair-1.test".into()),
                Value::Integer(pages as i64)
            ],
            vec![
                Value::Text("pair-2.test".into()),
                Value::Integer(pages as i64)
            ],
        ]
    );
    assert_eq!(cov.answered_packs, all_packs.len());
    assert_eq!(cov.total_packs, all_packs.len());
    assert!(cov.offline_sites.is_empty());

    let (page_rows, page_cov, _) =
        collect_rows(&peer_b_owned.mesh, "SELECT COUNT(*) AS n FROM pages").await;
    assert_eq!(
        page_rows,
        vec![vec![Value::Integer(i64::from(total_pages))]]
    );
    assert!(page_cov.offline_sites.is_empty());

    eprintln!(
        "[2-peer] join+converge={:?} (wait={:?}) | crawl={total_pages} pages in {:?} | repl={:?} | packs={} (both hold 100%) | failover_sql={:?} | footer={}",
        join_total,
        converge_elapsed,
        crawl_elapsed,
        repl_elapsed,
        all_packs.len(),
        query_elapsed,
        cov.format_footer()
    );
    peer_b_owned.stop().await;
}

async fn run_four_peer_scenario() {
    let sites = ["quad-1.test", "quad-2.test", "quad-3.test", "quad-4.test"];
    let pages = 20usize;
    let expected_links_per_site = 2 * (pages - 1) as i64;
    let total_pages = (pages * sites.len()) as u32;
    let server = MultiSiteServer::start(pages, Duration::from_millis(10)).await;
    let keys = choose_four_keys_with_distinct_non_holders(&sites);

    let join_start = Instant::now();
    let peer_0 = PeerNode::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::new(None).unwrap(),
        keys[0].clone(),
        server.fetcher(),
        fast_config(),
    )
    .await;
    let ticket = peer_0.mesh.invite();
    let mut peers = vec![peer_0];
    for key in &keys[1..] {
        let joined = Network::join(&ticket).unwrap().network;
        peers.push(
            PeerNode::start_with_key(
                tempfile::tempdir().unwrap(),
                joined,
                key.clone(),
                server.fetcher(),
                fast_config(),
            )
            .await,
        );
    }
    let converge_elapsed = wait_catalog_converged(&peers, 4, Duration::from_secs(20)).await;
    let join_total = join_start.elapsed();

    let (_tx, cancel) = watch::channel(Signal::Running);
    let crawl_start = Instant::now();
    let (r0, r1, r2, r3) = tokio::join!(
        peers[0].mesh.start_crawl(
            server.pattern(sites[0]),
            CrawlRequest {
                pattern: Pattern::parse(&server.pattern(sites[0])).unwrap(),
                from: None,
                limit: 100,
            },
            None,
            cancel.clone(),
        ),
        peers[0].mesh.start_crawl(
            server.pattern(sites[1]),
            CrawlRequest {
                pattern: Pattern::parse(&server.pattern(sites[1])).unwrap(),
                from: None,
                limit: 100,
            },
            None,
            cancel.clone(),
        ),
        peers[0].mesh.start_crawl(
            server.pattern(sites[2]),
            CrawlRequest {
                pattern: Pattern::parse(&server.pattern(sites[2])).unwrap(),
                from: None,
                limit: 100,
            },
            None,
            cancel.clone(),
        ),
        peers[0].mesh.start_crawl(
            server.pattern(sites[3]),
            CrawlRequest {
                pattern: Pattern::parse(&server.pattern(sites[3])).unwrap(),
                from: None,
                limit: 100,
            },
            None,
            cancel,
        ),
    );
    let crawl_elapsed = crawl_start.elapsed();
    for r in [r0, r1, r2, r3] {
        assert_eq!(r.unwrap().captured, pages as u64);
    }

    wait_captures_converged(&peers, total_pages, Duration::from_secs(20)).await;
    let repl_gc_elapsed = wait_replicated_and_gc(&peers, 3, Duration::from_secs(25)).await;

    let active = peers[0].mesh.active_peers().unwrap();
    let all_packs = peers[0].mesh.catalog_packs().unwrap();
    let authors: HashSet<EndpointId> = all_packs.iter().map(|p| p.author).collect();
    assert!(
        authors.len() >= 2,
        "expected >= 2 distinct pack authors, got {}",
        authors.len()
    );

    let victim_site = sites[0];
    let victim_holders = holders(&active, victim_site, 3);
    let survivor_idx = peers
        .iter()
        .position(|p| !victim_holders.contains(&p.mesh.peer_id()))
        .unwrap();
    let survivor = Arc::clone(&peers[survivor_idx].mesh);

    let before_rpcs: Vec<u64> = peers.iter().map(|p| p.mesh.query_rpcs_handled()).collect();
    let (single_rows, single_cov, single_ms) = collect_rows(
        &survivor,
        &format!("SELECT COUNT(*) AS n FROM captures WHERE site = '{victim_site}'"),
    )
    .await;
    let rpc_deltas: Vec<u64> = peers
        .iter()
        .enumerate()
        .map(|(i, p)| p.mesh.query_rpcs_handled() - before_rpcs[i])
        .collect();
    let contacted_single = rpc_deltas.iter().filter(|&&d| d > 0).count();
    assert_eq!(
        contacted_single, 1,
        "single-site SQL contacted {rpc_deltas:?}"
    );
    assert_eq!(single_rows, vec![vec![Value::Integer(pages as i64)]]);
    assert!(single_cov.offline_sites.is_empty());

    let (global_rows, global_cov, global_ms) = collect_rows(
        &survivor,
        "SELECT site, COUNT(*) AS n FROM captures GROUP BY site ORDER BY site",
    )
    .await;
    let expected_global: Vec<Vec<Value>> = sites
        .iter()
        .map(|s| vec![Value::Text((*s).into()), Value::Integer(pages as i64)])
        .collect();
    assert_eq!(global_rows, expected_global);
    assert_eq!(global_cov.answered_packs, all_packs.len());
    assert_eq!(global_cov.answered_captures, u64::from(total_pages));
    assert!(global_cov.offline_sites.is_empty());

    let (join_rows, join_cov, join_ms) = collect_rows(
        &survivor,
        "SELECT c.site, COUNT(*) AS n FROM captures c JOIN links l USING (capture_id) GROUP BY c.site ORDER BY c.site",
    )
    .await;
    let expected_join: Vec<Vec<Value>> = sites
        .iter()
        .map(|s| {
            vec![
                Value::Text((*s).into()),
                Value::Integer(expected_links_per_site),
            ]
        })
        .collect();
    assert_eq!(join_rows, expected_join);
    assert!(join_cov.offline_sites.is_empty());

    let mut holder_peers = Vec::new();
    let mut survivor_peer = None;
    for p in peers {
        if victim_holders.contains(&p.mesh.peer_id()) {
            holder_peers.push(p);
        } else {
            survivor_peer = Some(p);
        }
    }
    let survivor_peer = survivor_peer.unwrap();
    assert_eq!(holder_peers.len(), 3);

    let paused_holder = holder_peers.pop().unwrap();
    let paused_id = paused_holder.mesh.peer_id();
    let paused_key = keys
        .iter()
        .find(|k| k.public() == paused_id)
        .unwrap()
        .clone();
    let paused_dir = paused_holder.stop().await;

    let (failover_rows, failover_cov, failover_ms) = collect_rows(
        &survivor_peer.mesh,
        &format!("SELECT COUNT(*) AS n FROM captures WHERE site = '{victim_site}'"),
    )
    .await;
    assert_eq!(failover_rows, vec![vec![Value::Integer(pages as i64)]]);
    assert!(failover_cov.offline_sites.is_empty());

    let gc_url = format!("http://{victim_site}:{}/p1", server.addr.port());
    let (_gc_tx, gc_cancel) = watch::channel(Signal::Running);
    let gc_report = survivor_peer
        .mesh
        .start_crawl(
            gc_url.clone(),
            CrawlRequest {
                pattern: Pattern::parse(&gc_url).unwrap(),
                from: None,
                limit: 1,
            },
            None,
            gc_cancel,
        )
        .await
        .unwrap();
    assert_eq!(gc_report.captured, 1);

    let known_ids: HashSet<_> = all_packs.iter().map(|p| p.pack_id).collect();
    let gc_pack_id = survivor_peer
        .mesh
        .catalog_packs()
        .unwrap()
        .into_iter()
        .find(|p| p.site == victim_site && !known_ids.contains(&p.pack_id))
        .unwrap()
        .pack_id;

    wait_for(
        "2 online holders pull the new pack while 3rd holder is offline",
        Duration::from_secs(15),
        || {
            let online: Vec<_> = holder_peers.iter().map(|p| Arc::clone(&p.mesh)).collect();
            async move {
                for h in online {
                    if !h.has_local_pack(gc_pack_id).await {
                        return false;
                    }
                }
                true
            }
        },
    )
    .await;
    survivor_peer.mesh.run_pull_and_gc_once().await;
    assert!(
        survivor_peer.mesh.has_local_pack(gc_pack_id).await,
        "4th non-holder must NOT GC pack before all 3 holders confirm"
    );

    let resumed_holder = PeerNode::start_with_key(
        paused_dir,
        Network::join(&ticket).unwrap().network,
        paused_key,
        server.fetcher(),
        fast_config(),
    )
    .await;
    wait_for(
        "3rd holder confirms pack and 4th non-holder safely GCs it",
        Duration::from_secs(20),
        || {
            let h = Arc::clone(&resumed_holder.mesh);
            let s = Arc::clone(&survivor_peer.mesh);
            async move { h.has_local_pack(gc_pack_id).await && !s.has_local_pack(gc_pack_id).await }
        },
    )
    .await;
    holder_peers.push(resumed_holder);

    stop_all_peers(holder_peers).await;
    let total_packs_after = survivor_peer.mesh.catalog_packs().unwrap().len();
    let victim_pack_count = survivor_peer
        .mesh
        .catalog_packs()
        .unwrap()
        .iter()
        .filter(|p| p.site == victim_site)
        .count();
    let (partial_rows, partial_cov, partial_ms) = collect_rows(
        &survivor_peer.mesh,
        "SELECT site, COUNT(*) AS n FROM captures GROUP BY site ORDER BY site",
    )
    .await;
    let expected_partial: Vec<Vec<Value>> = sites[1..]
        .iter()
        .map(|s| vec![Value::Text((*s).into()), Value::Integer(pages as i64)])
        .collect();
    assert_eq!(partial_rows, expected_partial);
    assert_eq!(
        partial_cov.offline_sites,
        BTreeMap::from([(victim_site.to_owned(), victim_pack_count)])
    );
    assert_eq!(
        partial_cov.answered_packs,
        total_packs_after - victim_pack_count
    );
    assert_eq!(partial_cov.total_packs, total_packs_after);

    let (offline_rows, offline_cov, offline_ms) = collect_rows(
        &survivor_peer.mesh,
        &format!("SELECT COUNT(*) AS n FROM captures WHERE site = '{victim_site}'"),
    )
    .await;
    assert!(
        offline_rows.is_empty(),
        "expected 0 rows when all holders offline, got {offline_rows:?}"
    );
    assert_eq!(offline_cov.answered_packs, 0);
    assert_eq!(offline_cov.total_packs, victim_pack_count);
    assert!(
        offline_cov
            .format_footer()
            .contains(&format!("Answered from 0 of {victim_pack_count} packs")),
        "{}",
        offline_cov.format_footer()
    );

    eprintln!(
        "[4-peer] join+converge={:?} (wait={:?}) | crawl={total_pages} pages in {:?} (authors={}) | repl+gc={:?} | packs={} | single_sql={:?} (contacted={contacted_single}) | global_sql={:?} | join_sql={:?} | failover_1_down={:?} | partial_3_down={:?} | offline_site={:?}",
        join_total,
        converge_elapsed,
        crawl_elapsed,
        authors.len(),
        repl_gc_elapsed,
        all_packs.len(),
        single_ms,
        global_ms,
        join_ms,
        failover_ms,
        partial_ms,
        offline_ms
    );

    survivor_peer.stop().await;
}

async fn run_ten_peer_scenario(site_count: usize, pages_per_site: usize, config: MeshConfig) {
    let sites: Vec<String> = (1..=site_count)
        .map(|i| format!("scale-{i}.test"))
        .collect();
    let total_pages = (site_count * pages_per_site) as u32;
    let expected_links_per_site = 2 * (pages_per_site - 1) as i64;
    let server = MultiSiteServer::start(pages_per_site, Duration::from_millis(8)).await;

    let join_start = Instant::now();
    let peer_0 = PeerNode::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::new(None).unwrap(),
        SecretKey::generate(),
        server.fetcher(),
        config.clone(),
    )
    .await;
    let ticket = peer_0.mesh.invite();
    let mut peers = vec![peer_0];
    for _ in 1..10 {
        let joined = Network::join(&ticket).unwrap().network;
        peers.push(
            PeerNode::start_with_key(
                tempfile::tempdir().unwrap(),
                joined,
                SecretKey::generate(),
                server.fetcher(),
                config.clone(),
            )
            .await,
        );
    }
    let converge_elapsed = wait_catalog_converged(&peers, 10, Duration::from_secs(45)).await;
    let join_total = join_start.elapsed();

    let (_tx, cancel) = watch::channel(Signal::Running);
    let crawl_start = Instant::now();
    let mut crawl_tasks = Vec::with_capacity(sites.len());
    for (idx, site) in sites.iter().enumerate() {
        let mesh = Arc::clone(&peers[idx % peers.len()].mesh);
        let pattern = server.pattern(site);
        let cancel = cancel.clone();
        crawl_tasks.push(tokio::spawn(async move {
            mesh.start_crawl(
                pattern.clone(),
                CrawlRequest {
                    pattern: Pattern::parse(&pattern).unwrap(),
                    from: None,
                    limit: 100,
                },
                None,
                cancel,
            )
            .await
        }));
    }
    for task in crawl_tasks {
        let report = task.await.unwrap().unwrap();
        assert_eq!(report.captured, pages_per_site as u64);
    }
    let crawl_elapsed = crawl_start.elapsed();

    let catalog_sync_elapsed =
        wait_captures_converged(&peers, total_pages, Duration::from_secs(45)).await;
    let repl_gc_elapsed = wait_replicated_and_gc(&peers, 3, Duration::from_secs(45)).await;

    let active = peers[0].mesh.active_peers().unwrap();
    let all_packs = peers[0].mesh.catalog_packs().unwrap();
    let authors: HashSet<EndpointId> = all_packs.iter().map(|p| p.author).collect();
    assert!(
        authors.len() >= 3,
        "expected >= 3 distinct pack authors across 10 peers, got {}",
        authors.len()
    );

    let mut held_per_peer = Vec::with_capacity(peers.len());
    for p in &peers {
        held_per_peer.push(p.mesh.local_pack_ids().await.len());
    }
    let total_replicas: usize = held_per_peer.iter().sum();
    assert_eq!(total_replicas, all_packs.len() * 3);
    for pack in &all_packs {
        let mut count = 0usize;
        for p in &peers {
            if p.mesh.has_local_pack(pack.pack_id).await {
                count += 1;
            }
        }
        assert_eq!(count, 3, "pack {} held by {count} peers", pack.pack_id);
    }

    let query_site = &sites[0];
    let query_holders = holders(&active, query_site, 3);
    let non_holder_idx = peers
        .iter()
        .position(|p| !query_holders.contains(&p.mesh.peer_id()))
        .unwrap();
    let querier = Arc::clone(&peers[non_holder_idx].mesh);

    let before_rpcs: Vec<u64> = peers.iter().map(|p| p.mesh.query_rpcs_handled()).collect();
    let (single_rows, single_cov, single_ms) = collect_rows(
        &querier,
        &format!("SELECT COUNT(*) AS n FROM captures WHERE site = '{query_site}'"),
    )
    .await;
    let rpc_deltas: Vec<u64> = peers
        .iter()
        .enumerate()
        .map(|(i, p)| p.mesh.query_rpcs_handled() - before_rpcs[i])
        .collect();
    let contacted_single = rpc_deltas.iter().filter(|&&d| d > 0).count();
    let total_single_rpcs: u64 = rpc_deltas.iter().sum();
    assert_eq!(
        contacted_single, 1,
        "single-site SQL must contact only 1 remote peer, deltas={rpc_deltas:?}"
    );
    assert_eq!(total_single_rpcs, 1);
    assert_eq!(
        single_rows,
        vec![vec![Value::Integer(pages_per_site as i64)]]
    );
    assert!(single_cov.offline_sites.is_empty());

    let (global_rows, global_cov, global_ms) = collect_rows(
        &querier,
        "SELECT site, COUNT(*) AS n FROM captures GROUP BY site ORDER BY site",
    )
    .await;
    let mut sorted_sites = sites.clone();
    sorted_sites.sort();
    let expected_global: Vec<Vec<Value>> = sorted_sites
        .iter()
        .map(|s| {
            vec![
                Value::Text(s.clone()),
                Value::Integer(pages_per_site as i64),
            ]
        })
        .collect();
    assert_eq!(global_rows, expected_global);
    assert_eq!(global_cov.answered_packs, all_packs.len());
    assert_eq!(global_cov.answered_captures, u64::from(total_pages));
    assert!(global_cov.offline_sites.is_empty());

    let (join_rows, join_cov, join_ms) = collect_rows(
        &querier,
        "SELECT c.site, COUNT(*) AS n FROM captures c JOIN links l USING (capture_id) GROUP BY c.site ORDER BY c.site",
    )
    .await;
    let expected_join: Vec<Vec<Value>> = sorted_sites
        .iter()
        .map(|s| {
            vec![
                Value::Text(s.clone()),
                Value::Integer(expected_links_per_site),
            ]
        })
        .collect();
    assert_eq!(join_rows, expected_join);
    assert!(join_cov.offline_sites.is_empty());

    let mut survivors = Vec::new();
    let mut killed = Vec::new();
    for (i, p) in peers.into_iter().enumerate() {
        if i != non_holder_idx && killed.len() < 2 {
            killed.push(p);
        } else {
            survivors.push(p);
        }
    }
    let killed_ids: HashSet<EndpointId> = killed.iter().map(|p| p.mesh.peer_id()).collect();
    stop_all_peers(killed).await;

    let expected_offline: BTreeMap<String, usize> = sites
        .iter()
        .filter_map(|site| {
            let h = holders(&active, site, 3);
            let all_down = h.iter().all(|id| killed_ids.contains(id));
            all_down.then(|| {
                let count = all_packs.iter().filter(|p| &p.site == site).count();
                (site.clone(), count)
            })
        })
        .collect();

    let (after_kill_rows, after_kill_cov, after_kill_ms) = collect_rows(
        &querier,
        "SELECT site, COUNT(*) AS n FROM captures GROUP BY site ORDER BY site",
    )
    .await;
    let expected_after: Vec<Vec<Value>> = sorted_sites
        .iter()
        .filter(|s| !expected_offline.contains_key(*s))
        .map(|s| {
            vec![
                Value::Text(s.clone()),
                Value::Integer(pages_per_site as i64),
            ]
        })
        .collect();
    assert_eq!(after_kill_rows, expected_after);
    assert_eq!(after_kill_cov.offline_sites, expected_offline);
    let expected_offline_packs: usize = expected_offline.values().sum();
    assert_eq!(
        after_kill_cov.answered_packs,
        all_packs.len() - expected_offline_packs
    );

    let min_held = *held_per_peer.iter().min().unwrap();
    let max_held = *held_per_peer.iter().max().unwrap();
    let avg_share = (total_replicas as f64) / (10.0 * all_packs.len() as f64) * 100.0;

    eprintln!(
        "[10-peer] join+converge={:?} (wait={:?}) | crawl={total_pages} pages ({site_count} sites) in {:?} (authors={}) | catalog_sync={:?} | repl+gc={:?} | packs={} | held_per_peer={:?} (min={min_held}, max={max_held}, avg={avg_share:.1}%) | single_sql={:?} (contacted={contacted_single}) | global_sql={:?} | join_sql={:?} | kill_2_sql={:?} (offline={:?})",
        join_total,
        converge_elapsed,
        crawl_elapsed,
        authors.len(),
        catalog_sync_elapsed,
        repl_gc_elapsed,
        all_packs.len(),
        held_per_peer,
        single_ms,
        global_ms,
        join_ms,
        after_kill_ms,
        after_kill_cov.offline_sites
    );

    stop_all_peers(survivors).await;
}

async fn run_idle_traffic_sample(peer_count: usize, sample_duration: Duration) {
    let server = MultiSiteServer::start(5, Duration::ZERO).await;
    let config = MeshConfig::default();

    let join_start = Instant::now();
    let peer_0 = PeerNode::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::new(None).unwrap(),
        SecretKey::generate(),
        server.fetcher(),
        config.clone(),
    )
    .await;
    let ticket = peer_0.mesh.invite();
    let mut peers = vec![peer_0];
    for _ in 1..peer_count {
        let joined = Network::join(&ticket).unwrap().network;
        peers.push(
            PeerNode::start_with_key(
                tempfile::tempdir().unwrap(),
                joined,
                SecretKey::generate(),
                server.fetcher(),
                config.clone(),
            )
            .await,
        );
    }
    let converge = wait_catalog_converged(&peers, peer_count, Duration::from_secs(45)).await;
    let join_total = join_start.elapsed();

    sleep(Duration::from_secs(2)).await;

    let before = wire_bytes_snapshot(&peers);
    let before_alpn: u64 = peers.iter().map(|p| p.mesh.alpn_rpcs_handled()).sum();
    let before_gossip: u64 = peers.iter().map(|p| p.mesh.gossip_msgs_received()).sum();
    let started = Instant::now();
    sleep(sample_duration).await;
    let elapsed = started.elapsed();
    let after = wire_bytes_snapshot(&peers);
    let alpn_rpcs: u64 = peers
        .iter()
        .map(|p| p.mesh.alpn_rpcs_handled())
        .sum::<u64>()
        - before_alpn;
    let gossip_msgs: u64 = peers
        .iter()
        .map(|p| p.mesh.gossip_msgs_received())
        .sum::<u64>()
        - before_gossip;

    let sent_per_peer: Vec<u64> = before
        .iter()
        .zip(&after)
        .map(|(a, b)| b.0.saturating_sub(a.0))
        .collect();
    let recv_per_peer: Vec<u64> = before
        .iter()
        .zip(&after)
        .map(|(a, b)| b.1.saturating_sub(a.1))
        .collect();
    let conns_opened: u64 = before
        .iter()
        .zip(&after)
        .map(|(a, b)| b.2.saturating_sub(a.2))
        .sum();
    let conns_closed: u64 = before
        .iter()
        .zip(&after)
        .map(|(a, b)| b.3.saturating_sub(a.3))
        .sum();
    let datagrams: u64 = before
        .iter()
        .zip(&after)
        .map(|(a, b)| b.4.saturating_sub(a.4))
        .sum();
    let total_sent: u64 = sent_per_peer.iter().sum();
    let total_recv: u64 = recv_per_peer.iter().sum();
    let secs = elapsed.as_secs_f64();
    let avg_sent_mb_hr =
        (total_sent as f64 / peer_count as f64) * (3600.0 / secs) / (1024.0 * 1024.0);
    let avg_recv_mb_hr =
        (total_recv as f64 / peer_count as f64) * (3600.0 / secs) / (1024.0 * 1024.0);
    let total_sent_mb_hr = (total_sent as f64) * (3600.0 / secs) / (1024.0 * 1024.0);

    eprintln!(
        "[idle-{peer_count}-peers] default_config join+converge={:?} (wait={:?}) | sample={:.2}s | owc_alpn_rpcs={alpn_rpcs} owc_gossip_msgs={gossip_msgs} | conns_opened={conns_opened} conns_closed={conns_closed} datagrams={datagrams} | sent_per_peer_bytes={:?} | total_sent={} B | total_recv={} B | avg_per_peer={:.4} MB/hr sent, {:.4} MB/hr recv | cluster_total={:.4} MB/hr sent",
        join_total,
        converge,
        secs,
        sent_per_peer,
        total_sent,
        total_recv,
        avg_sent_mb_hr,
        avg_recv_mb_hr,
        total_sent_mb_hr
    );

    stop_all_peers(peers).await;
}

fn owc_bin() -> &'static str {
    env!("CARGO_BIN_EXE_owc")
}

async fn run_cli(args: &[&str], stdin_data: Option<&str>) -> std::process::Output {
    let mut cmd = Command::new(owc_bin());
    cmd.args(args)
        .env("OWC_DIRECT_ONLY", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn().unwrap();
    if let Some(data) = stdin_data {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(data.as_bytes()).await.unwrap();
        drop(stdin);
    }
    child.wait_with_output().await.unwrap()
}

async fn wait_cli_ready(child: &mut Child, data: &Path) -> serde_json::Value {
    let data_arg = data.to_str().unwrap().to_owned();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        assert_eq!(child.try_wait().unwrap(), None, "owc peer run exited early");
        let out = run_cli(&["--data", &data_arg, "status", "--json"], None).await;
        if out.status.success()
            && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&out.stdout)
            && v["peer"]["state"] == "running"
        {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for owc peer");
        sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn one_peer_crawl_and_query() {
    run_one_peer_scenario().await;
}

#[tokio::test]
async fn two_peer_replication_and_failover() {
    run_two_peer_scenario().await;
}

#[tokio::test]
async fn four_peer_distributed_crawl_gc_sql_and_failover() {
    run_four_peer_scenario().await;
}

#[tokio::test]
async fn ten_peer_distributed_crawl_spread_query_and_failover() {
    run_ten_peer_scenario(8, 25, fast_config()).await;
}

#[tokio::test]
async fn four_peer_cli_processes_join_and_refuse_private_addresses() {
    let dirs: Vec<_> = (0..4)
        .map(|_| {
            tempfile::Builder::new()
                .prefix("owc")
                .tempdir_in("/tmp")
                .unwrap()
        })
        .collect();

    let create = run_cli(
        &[
            "--data",
            dirs[0].path().to_str().unwrap(),
            "network",
            "create",
            "--yes",
            "--no-start",
        ],
        None,
    )
    .await;
    assert!(create.status.success(), "{create:?}");

    let mut procs = Vec::new();
    let mut p0 = Command::new(owc_bin())
        .args(["--data", dirs[0].path().to_str().unwrap(), "peer", "run"])
        .env("OWC_DIRECT_ONLY", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    wait_cli_ready(&mut p0, dirs[0].path()).await;

    let inv = run_cli(
        &[
            "--data",
            dirs[0].path().to_str().unwrap(),
            "network",
            "invite",
        ],
        None,
    )
    .await;
    assert!(inv.status.success(), "{inv:?}");
    let ticket = String::from_utf8(inv.stdout).unwrap().trim().to_owned();
    procs.push(p0);

    for dir in &dirs[1..] {
        let join = run_cli(
            &[
                "--data",
                dir.path().to_str().unwrap(),
                "join",
                "--stdin",
                "--yes",
                "--no-start",
            ],
            Some(&format!("{ticket}\n")),
        )
        .await;
        assert!(join.status.success(), "{join:?}");
        let mut child = Command::new(owc_bin())
            .args(["--data", dir.path().to_str().unwrap(), "peer", "run"])
            .env("OWC_DIRECT_ONLY", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        wait_cli_ready(&mut child, dir.path()).await;
        procs.push(child);
    }

    let peer_ids: BTreeSet<String> = {
        let mut set = BTreeSet::new();
        for dir in &dirs {
            let out = run_cli(
                &["--data", dir.path().to_str().unwrap(), "status", "--json"],
                None,
            )
            .await;
            let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            set.insert(v["peer"]["peerId"].as_str().unwrap().to_owned());
        }
        set
    };
    assert_eq!(peer_ids.len(), 4);

    wait_for(
        "all 4 CLI peers discover peers",
        Duration::from_secs(20),
        || {
            let paths: Vec<_> = dirs.iter().map(|d| d.path().to_path_buf()).collect();
            async move {
                for path in paths {
                    let out = run_cli(
                        &["--data", path.to_str().unwrap(), "status", "--json"],
                        None,
                    )
                    .await;
                    if !out.status.success() {
                        return false;
                    }
                    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
                    let neighbours = v["peer"]["neighbourCount"].as_u64().unwrap_or(0);
                    if neighbours == 0 {
                        return false;
                    }
                }
                true
            }
        },
    )
    .await;

    for dir in &dirs {
        let doc = run_cli(
            &["--data", dir.path().to_str().unwrap(), "doctor", "--json"],
            None,
        )
        .await;
        assert!(doc.status.success(), "{doc:?}");
        let v: serde_json::Value = serde_json::from_slice(&doc.stdout).unwrap();
        assert_eq!(v["problems"].as_array().unwrap().len(), 0, "{v}");

        let sql = run_cli(
            &[
                "--data",
                dir.path().to_str().unwrap(),
                "sql",
                "SELECT COUNT(*) AS n FROM captures",
            ],
            None,
        )
        .await;
        assert!(sql.status.success(), "{sql:?}");
    }

    let refused = run_cli(
        &[
            "--data",
            dirs[0].path().to_str().unwrap(),
            "crawl",
            "http://127.0.0.1:9/",
            "--limit",
            "1",
        ],
        None,
    )
    .await;
    let out_text = format!(
        "{}{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(out_text.contains("refused"), "{out_text}");

    for (dir, mut proc) in dirs.into_iter().zip(procs) {
        let stop = run_cli(
            &["--data", dir.path().to_str().unwrap(), "peer", "stop"],
            None,
        )
        .await;
        assert!(stop.status.success(), "{stop:?}");
        let status = timeout(Duration::from_secs(10), proc.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(status.success(), "{status:?}");
    }
}

#[tokio::test]
#[ignore]
async fn release_scale_benchmark() {
    run_one_peer_scenario().await;
    run_two_peer_scenario().await;
    run_four_peer_scenario().await;
    run_ten_peer_scenario(10, 25, fast_config()).await;
}

#[tokio::test]
#[ignore]
async fn idle_traffic_30s_benchmark() {
    run_idle_traffic_sample(4, Duration::from_secs(30)).await;
    run_idle_traffic_sample(10, Duration::from_secs(30)).await;
}
