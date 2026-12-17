use std::collections::{BTreeMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use iroh::{
    Endpoint, EndpointId, SecretKey, address_lookup::memory::MemoryLookup, endpoint::presets,
};
use owc_crawl::{CrawlRequest, Pattern, Signal};
use owc_fetcher::{Fetcher, Limits, Pace};
use owc_keys::FleetSecret;
use owc_logs::Logs;
use owc_pack::{PeerRecord, holders};
use owc_query::{QueryLimits, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};

use super::*;
use crate::network::Network;
use crate::parse_program::parse_program;
use crate::test_server::{OnlyThis, TestLookup};

struct LocalSiteServer {
    addr: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for LocalSiteServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl LocalSiteServer {
    async fn start(delay: Duration) -> Self {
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
                        .unwrap_or("alpha.test");
                    let host_name = host.split(':').next().unwrap_or(host);
                    if !delay.is_zero() {
                        sleep(delay).await;
                    }
                    let body = site_page(host_name, path);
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

fn site_page(host: &str, path: &str) -> String {
    match (host, path) {
        ("alpha.test", "/") => {
            let links: String = (1..=8)
                .map(|i| format!(r#"<a href="/p{i}">Page {i}</a>"#))
                .collect();
            format!(
                "<html><head><title>Alpha Home</title></head><body><h1>alpha-0</h1>{links}</body></html>"
            )
        }
        ("alpha.test", p) => {
            format!(
                "<html><head><title>Alpha {p}</title></head><body><h1>alpha-{p}</h1></body></html>"
            )
        }
        ("beta.test", "/") => {
            let links: String = (1..=6)
                .map(|i| format!(r#"<a href="/b{i}">Beta {i}</a>"#))
                .collect();
            format!(
                "<html><head><title>Beta Home</title></head><body><h1>beta-0</h1>{links}</body></html>"
            )
        }
        ("beta.test", p) => {
            format!(
                "<html><head><title>Beta {p}</title></head><body><h1>beta-{p}</h1></body></html>"
            )
        }
        _ => "<html><body>unknown</body></html>".to_owned(),
    }
}

fn fast_config() -> MeshConfig {
    MeshConfig {
        pack_seal_interval: Duration::from_millis(500),
        pack_max_bytes: 16 << 20,
        pack_max_age_secs: 20,
        pull_gc_interval: Duration::from_millis(150),
        reconcile_interval: Duration::from_millis(300),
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

struct TestPeer {
    dir: tempfile::TempDir,
    mesh: Arc<Mesh>,
    task: JoinHandle<()>,
}

impl TestPeer {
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
        let admission = Admission::default();
        let lookup = MemoryLookup::new();
        let endpoint = Endpoint::builder(presets::Minimal)
            .hooks(admission.clone())
            .address_lookup(lookup.clone())
            .secret_key(key.clone())
            .bind()
            .await
            .unwrap();
        let mesh = Mesh::from_endpoint(
            dir.path().to_path_buf(),
            network,
            key,
            endpoint,
            lookup,
            admission,
            fetcher,
            parse_program(Default::default()),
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

async fn wait_for<F, Fut>(label: &str, limit: Duration, mut pred: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + limit;
    loop {
        if pred().await {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        sleep(Duration::from_millis(25)).await;
    }
}

async fn collect_rows(
    mesh: &Arc<Mesh>,
    sql: &str,
) -> (Vec<Vec<Value>>, owc_query::pack::PackCoverage) {
    let mut res = mesh
        .run_sql(sql, QueryLimits::of_this_machine().unwrap())
        .await
        .unwrap();
    let mut rows = Vec::new();
    while let Some(batch) = res.answer.next_rows().await {
        rows.extend(batch.unwrap());
    }
    (rows, res.coverage)
}

fn choose_four_keys() -> [SecretKey; 4] {
    let base: Vec<SecretKey> = (1u8..=20)
        .map(|b| {
            let mut seed = [0u8; 32];
            seed[0] = b;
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
                    let alpha = holders(&records, "alpha.test", 3);
                    let beta = holders(&records, "beta.test", 3);
                    let d = keys[3].public();
                    let c = keys[2].public();
                    if !alpha.contains(&d) && beta.contains(&d) && !beta.contains(&c) {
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
    panic!("failed to find 4 keys with distinct non-holders for alpha.test and beta.test")
}

#[tokio::test]
async fn standalone_one_peer_crawl_and_sql() {
    let server = LocalSiteServer::start(Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let network = Network::new(None).unwrap();
    let peer = TestPeer::start_with_key(
        dir,
        network,
        SecretKey::generate(),
        server.fetcher(),
        fast_config(),
    )
    .await;

    let pattern_str = server.pattern("alpha.test");
    let request = CrawlRequest {
        pattern: Pattern::parse(&pattern_str).unwrap(),
        from: None,
        limit: 20,
    };
    let (_tx, cancel) = watch::channel(Signal::Running);
    let report = peer
        .mesh
        .start_crawl(pattern_str, request, None, cancel)
        .await
        .unwrap();
    assert_eq!(report.captured, 9);
    assert!(!report.capped);

    let (rows, coverage) = collect_rows(
        &peer.mesh,
        "SELECT COUNT(*) AS n FROM captures WHERE site = 'alpha.test'",
    )
    .await;
    assert_eq!(rows, vec![vec![Value::Integer(9)]]);
    assert_eq!(coverage.answered_packs, 1);
    assert_eq!(coverage.total_packs, 1);
    assert_eq!(coverage.answered_captures, 9);
    assert_eq!(coverage.total_captures, 9);
    assert!(
        coverage
            .format_footer()
            .starts_with("Answered from 1 of 1 packs"),
        "{}",
        coverage.format_footer()
    );

    peer.stop().await;
}

#[tokio::test]
async fn four_peer_distributed_crawl_replication_safe_gc_and_failover() {
    let server = LocalSiteServer::start(Duration::from_millis(20)).await;
    let [ka, kb, kc, kd] = choose_four_keys();

    let dir_a = tempfile::tempdir().unwrap();
    let peer_a = TestPeer::start_with_key(
        dir_a,
        Network::new(None).unwrap(),
        ka,
        server.fetcher(),
        fast_config(),
    )
    .await;
    let ticket = peer_a.mesh.invite();

    let mut peers = vec![peer_a];
    for key in [kb, kc, kd] {
        let joined = Network::join(&ticket).unwrap().network;
        let p = TestPeer::start_with_key(
            tempfile::tempdir().unwrap(),
            joined,
            key,
            server.fetcher(),
            fast_config(),
        )
        .await;
        peers.push(p);
    }

    wait_for(
        "all 4 peers in every catalog",
        Duration::from_secs(20),
        || {
            let meshes: Vec<_> = peers.iter().map(|p| Arc::clone(&p.mesh)).collect();
            async move {
                meshes.iter().all(|m| {
                    m.active_peers().is_ok_and(|list| list.len() == 4)
                        && !m.state.lock().unwrap().neighbours.is_empty()
                })
            }
        },
    )
    .await;

    let (_tx, cancel) = watch::channel(Signal::Running);
    let alpha_pattern = server.pattern("alpha.test");
    let beta_pattern = server.pattern("beta.test");
    let (alpha_report, beta_report) = tokio::join!(
        peers[0].mesh.start_crawl(
            alpha_pattern.clone(),
            CrawlRequest {
                pattern: Pattern::parse(&alpha_pattern).unwrap(),
                from: None,
                limit: 20,
            },
            None,
            cancel.clone(),
        ),
        peers[0].mesh.start_crawl(
            beta_pattern.clone(),
            CrawlRequest {
                pattern: Pattern::parse(&beta_pattern).unwrap(),
                from: None,
                limit: 20,
            },
            None,
            cancel,
        )
    );
    assert_eq!(alpha_report.unwrap().captured, 9);
    assert_eq!(beta_report.unwrap().captured, 7);

    wait_for(
        "all captures sealed and visible across all 4 catalogs",
        Duration::from_secs(20),
        || {
            let meshes: Vec<_> = peers.iter().map(|p| Arc::clone(&p.mesh)).collect();
            async move {
                meshes.iter().all(|m| {
                    let packs = m
                        .catalog
                        .lock()
                        .unwrap()
                        .packs_for(None, None, None)
                        .unwrap_or_default();
                    let total_captures: u32 = packs.iter().map(|p| p.capture_count).sum();
                    total_captures == 16
                })
            }
        },
    )
    .await;

    let all_packs = peers[3]
        .mesh
        .catalog
        .lock()
        .unwrap()
        .packs_for(None, None, None)
        .unwrap();
    let authors: HashSet<EndpointId> = all_packs.iter().map(|p| p.author).collect();
    assert!(
        authors.len() >= 2,
        "expected >= 2 distinct pack authors, got {}",
        authors.len()
    );
    let alpha_packs: Vec<_> = all_packs
        .iter()
        .filter(|p| p.site == "alpha.test")
        .map(|p| p.pack_id)
        .collect();
    let beta_packs: Vec<_> = all_packs
        .iter()
        .filter(|p| p.site == "beta.test")
        .map(|p| p.pack_id)
        .collect();
    assert!(!alpha_packs.is_empty());
    assert!(!beta_packs.is_empty());

    wait_for(
        "3 holders hold every pack and 4th non-holder safely GC'd",
        Duration::from_secs(20),
        || {
            let meshes: Vec<_> = peers.iter().map(|p| Arc::clone(&p.mesh)).collect();
            let alpha_packs = alpha_packs.clone();
            let beta_packs = beta_packs.clone();
            async move {
                for &id in &alpha_packs {
                    for holder in &meshes[0..3] {
                        if !holder.has_local_pack(id).await || !holder.pack_index.has_index(id) {
                            return false;
                        }
                    }
                    if meshes[3].has_local_pack(id).await {
                        return false;
                    }
                }
                for &id in &beta_packs {
                    for idx in [0, 1, 3] {
                        if !meshes[idx].has_local_pack(id).await
                            || !meshes[idx].pack_index.has_index(id)
                        {
                            return false;
                        }
                    }
                    if meshes[2].has_local_pack(id).await {
                        return false;
                    }
                }
                true
            }
        },
    )
    .await;

    let peer_d = Arc::clone(&peers[3].mesh);
    let (single_rows, single_cov) = collect_rows(
        &peer_d,
        "SELECT COUNT(*) AS n FROM captures WHERE site = 'alpha.test'",
    )
    .await;
    assert_eq!(single_rows, vec![vec![Value::Integer(9)]]);
    assert_eq!(single_cov.answered_packs, alpha_packs.len());
    assert_eq!(single_cov.total_packs, alpha_packs.len());
    assert_eq!(single_cov.answered_captures, 9);
    assert!(single_cov.offline_sites.is_empty());

    let (global_rows, global_cov) = collect_rows(
        &peer_d,
        "SELECT site, COUNT(*) AS n FROM captures GROUP BY site ORDER BY site",
    )
    .await;
    assert_eq!(
        global_rows,
        vec![
            vec![Value::Text("alpha.test".into()), Value::Integer(9)],
            vec![Value::Text("beta.test".into()), Value::Integer(7)],
        ]
    );
    assert_eq!(global_cov.answered_packs, all_packs.len());
    assert_eq!(global_cov.total_packs, all_packs.len());
    assert_eq!(global_cov.answered_captures, 16);
    assert!(global_cov.offline_sites.is_empty());

    let peer_d_owned = peers.pop().unwrap();
    let peer_c = peers.pop().unwrap();
    let peer_b = peers.pop().unwrap();
    let peer_a = peers.pop().unwrap();

    peer_a.stop().await;

    let (failover_rows, failover_cov) = collect_rows(
        &peer_d_owned.mesh,
        "SELECT COUNT(*) AS n FROM captures WHERE site = 'alpha.test'",
    )
    .await;
    assert_eq!(failover_rows, vec![vec![Value::Integer(9)]]);
    assert_eq!(failover_cov.answered_packs, alpha_packs.len());
    assert!(failover_cov.offline_sites.is_empty());

    peer_b.stop().await;
    peer_c.stop().await;

    let (partial_rows, partial_cov) = collect_rows(
        &peer_d_owned.mesh,
        "SELECT site, COUNT(*) AS n FROM captures GROUP BY site ORDER BY site",
    )
    .await;
    assert_eq!(
        partial_rows,
        vec![vec![Value::Text("beta.test".into()), Value::Integer(7)]]
    );
    assert_eq!(partial_cov.answered_packs, beta_packs.len());
    assert_eq!(partial_cov.total_packs, all_packs.len());
    assert_eq!(partial_cov.answered_captures, 7);
    assert_eq!(partial_cov.total_captures, 16);
    assert_eq!(
        partial_cov.offline_sites,
        BTreeMap::from([("alpha.test".to_owned(), alpha_packs.len())])
    );
    assert!(
        partial_cov
            .format_footer()
            .contains("packs offline: alpha.test"),
        "{}",
        partial_cov.format_footer()
    );

    let (offline_rows, offline_cov) = collect_rows(
        &peer_d_owned.mesh,
        "SELECT COUNT(*) AS n FROM captures WHERE site = 'alpha.test'",
    )
    .await;
    assert!(
        offline_rows.is_empty(),
        "must return 0 rows, not a fake 0 count: {offline_rows:?}"
    );
    assert_eq!(offline_cov.answered_packs, 0);
    assert_eq!(offline_cov.total_packs, alpha_packs.len());
    assert_eq!(
        offline_cov.offline_sites,
        BTreeMap::from([("alpha.test".to_owned(), alpha_packs.len())])
    );
    assert!(
        offline_cov
            .format_footer()
            .contains(&format!("Answered from 0 of {} packs", alpha_packs.len())),
        "{}",
        offline_cov.format_footer()
    );

    peer_d_owned.stop().await;
}

#[tokio::test]
async fn safe_gc_keeps_pack_until_all_three_holders_confirm() {
    let server = LocalSiteServer::start(Duration::ZERO).await;
    let [ka, kb, kc, kd] = choose_four_keys();

    let dir_a = tempfile::tempdir().unwrap();
    let peer_a = TestPeer::start_with_key(
        dir_a,
        Network::new(None).unwrap(),
        ka,
        server.fetcher(),
        fast_config(),
    )
    .await;
    let ticket = peer_a.mesh.invite();

    let peer_b = TestPeer::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::join(&ticket).unwrap().network,
        kb,
        server.fetcher(),
        fast_config(),
    )
    .await;
    let peer_c = TestPeer::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::join(&ticket).unwrap().network,
        kc.clone(),
        server.fetcher(),
        fast_config(),
    )
    .await;
    let peer_d = TestPeer::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::join(&ticket).unwrap().network,
        kd,
        server.fetcher(),
        fast_config(),
    )
    .await;

    wait_for("all 4 peers synced", Duration::from_secs(20), || {
        let meshes = [
            Arc::clone(&peer_a.mesh),
            Arc::clone(&peer_b.mesh),
            Arc::clone(&peer_c.mesh),
            Arc::clone(&peer_d.mesh),
        ];
        async move {
            meshes
                .iter()
                .all(|m| m.active_peers().is_ok_and(|list| list.len() == 4))
        }
    })
    .await;

    let c_network = Network::join(&ticket).unwrap().network;
    let c_dir = peer_c.stop().await;

    let (_tx, cancel) = watch::channel(Signal::Running);
    let url_pattern = format!("http://alpha.test:{}/", server.addr.port());
    let report = peer_d
        .mesh
        .start_crawl(
            url_pattern.clone(),
            CrawlRequest {
                pattern: Pattern::parse(&url_pattern).unwrap(),
                from: None,
                limit: 1,
            },
            None,
            cancel,
        )
        .await
        .unwrap();
    assert_eq!(report.captured, 1);

    let pack_id = peer_d
        .mesh
        .catalog
        .lock()
        .unwrap()
        .packs_for(Some("alpha.test"), None, None)
        .unwrap()[0]
        .pack_id;

    wait_for(
        "holders A and B download pack",
        Duration::from_secs(15),
        || {
            let a = Arc::clone(&peer_a.mesh);
            let b = Arc::clone(&peer_b.mesh);
            async move { a.has_local_pack(pack_id).await && b.has_local_pack(pack_id).await }
        },
    )
    .await;

    peer_d.mesh.run_pull_and_gc_once().await;
    assert!(
        peer_d.mesh.has_local_pack(pack_id).await,
        "non-holder must NOT delete pack while holder C is offline"
    );

    let c_restarted =
        TestPeer::start_with_key(c_dir, c_network, kc, server.fetcher(), fast_config()).await;

    wait_for(
        "holder C downloads pack and non-holder D safely deletes it",
        Duration::from_secs(20),
        || {
            let c = Arc::clone(&c_restarted.mesh);
            let d = Arc::clone(&peer_d.mesh);
            async move { c.has_local_pack(pack_id).await && !d.has_local_pack(pack_id).await }
        },
    )
    .await;

    peer_a.stop().await;
    peer_b.stop().await;
    c_restarted.stop().await;
    peer_d.stop().await;
}

#[tokio::test]
async fn has_blob_refuses_confirmation_when_responder_not_in_holders() {
    let server = LocalSiteServer::start(Duration::ZERO).await;
    let mut cfg = fast_config();
    cfg.replication_k = 1;
    cfg.pull_gc_interval = Duration::from_secs(60);
    cfg.reconcile_interval = Duration::from_secs(60);

    let peer_a = TestPeer::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::new(None).unwrap(),
        SecretKey::generate(),
        server.fetcher(),
        cfg.clone(),
    )
    .await;
    let ticket = peer_a.mesh.invite();
    let peer_b = TestPeer::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::join(&ticket).unwrap().network,
        SecretKey::generate(),
        server.fetcher(),
        cfg,
    )
    .await;

    wait_for("peers discover each other", Duration::from_secs(15), || {
        let a = Arc::clone(&peer_a.mesh);
        let b = Arc::clone(&peer_b.mesh);
        async move {
            a.active_peers().is_ok_and(|l| l.len() == 2)
                && b.active_peers().is_ok_and(|l| l.len() == 2)
        }
    })
    .await;

    let (_tx, cancel) = watch::channel(Signal::Running);
    let url = format!("http://alpha.test:{}/", server.addr.port());
    peer_b
        .mesh
        .start_crawl(
            url.clone(),
            CrawlRequest {
                pattern: Pattern::parse(&url).unwrap(),
                from: None,
                limit: 1,
            },
            None,
            cancel,
        )
        .await
        .unwrap();

    let pack_id = peer_b.mesh.catalog_packs().unwrap()[0].pack_id;
    assert!(peer_b.mesh.has_local_pack(pack_id).await);

    let zero_b = PeerRecord::sign(
        &peer_b.mesh.key,
        peer_b.mesh.network.network_id(),
        now_secs().saturating_add(100),
        0,
        1,
        now_secs(),
    );
    peer_b
        .mesh
        .catalog
        .lock()
        .unwrap()
        .upsert_peer(&zero_b)
        .unwrap();

    let reply = peer_a
        .mesh
        .rpc(
            peer_b.mesh.peer_id(),
            RpcRequest::HasBlob {
                pack_id: minicbor::bytes::ByteArray::from(*pack_id.as_bytes()),
            },
        )
        .await
        .unwrap();
    assert!(
        matches!(reply, RpcReply::HasBlobReply { has: false }),
        "responder that is not a holder on its own board must return has: false, got {reply:?}"
    );

    peer_a.stop().await;
    peer_b.stop().await;
}

#[tokio::test]
async fn zero_disk_bytes_advertises_zero_and_is_excluded_from_holders() {
    let server = LocalSiteServer::start(Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let mut limits = crate::contribution::Limits::default();
    limits.disk_bytes = Some(0);
    limits.save(dir.path()).unwrap();
    let peer = TestPeer::start_with_key(
        dir,
        Network::new(None).unwrap(),
        SecretKey::generate(),
        server.fetcher(),
        fast_config(),
    )
    .await;

    let active = peer.mesh.active_peers().unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].offered_bytes, 0);
    assert!(holders(&active, "alpha.test", 3).is_empty());

    peer.stop().await;
}

#[tokio::test]
async fn coordinator_paces_same_host_and_enforces_lease_owner() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = fast_config();
    cfg.host_pace_ms = 200;
    let pattern_str = "http://*.test/*".to_owned();
    let request = CrawlRequest {
        pattern: Pattern::parse(&pattern_str).unwrap(),
        from: Some(url::Url::parse("http://a.test/1").unwrap()),
        limit: 10,
    };
    let (_tx, cancel) = watch::channel(Signal::Running);
    let crawl_id = "test-pace-crawl";
    let coord = crawl::Coordinator::open(
        dir.path(),
        crawl_id,
        pattern_str,
        request,
        &cfg,
        cancel,
        None,
    )
    .unwrap();
    let db_path = dir.path().join("crawls").join(format!("{crawl_id}.sqlite"));
    assert!(db_path.exists());

    let w1 = SecretKey::generate().public();
    let w2 = SecretKey::generate().public();

    let (first, done) = coord.try_lease(w1, 8, 1_000).unwrap();
    assert!(!done);
    assert_eq!(first, vec!["http://a.test/1"]);

    coord.complete(
        w2,
        vec![protocol::UrlOutcome {
            url: "http://a.test/1".into(),
            ok: true,
            http_status: Some(200),
            flag: None,
            discovered_links: vec!["http://a.test/2".into(), "http://b.test/1".into()],
        }],
    );
    let (still_leased, _) = coord.try_lease(w2, 8, 1_500).unwrap();
    assert!(still_leased.is_empty());

    coord.complete(
        w1,
        vec![protocol::UrlOutcome {
            url: "http://a.test/1".into(),
            ok: true,
            http_status: Some(200),
            flag: None,
            discovered_links: vec![
                "http://a.test/2".into(),
                "http://a.test/3".into(),
                "http://b.test/1".into(),
            ],
        }],
    );

    let (batch, done) = coord.try_lease(w1, 8, 2_000).unwrap();
    assert!(!done);
    assert_eq!(batch.len(), 2);
    assert!(batch.contains(&"http://a.test/2".to_owned()));
    assert!(batch.contains(&"http://b.test/1".to_owned()));
    assert!(!batch.contains(&"http://a.test/3".to_owned()));

    let (too_soon, _) = coord.try_lease(w2, 8, 2_100).unwrap();
    assert!(too_soon.is_empty());

    let (after_pace, _) = coord.try_lease(w2, 8, 2_200).unwrap();
    assert_eq!(after_pace, vec!["http://a.test/3"]);

    drop(coord);
    assert!(
        !db_path.exists(),
        "crawl sqlite file must be removed when coordinator drops"
    );
}

#[tokio::test]
async fn single_url_crawl_follows_redirects() {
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
                let resp = if path == "/old" {
                    format!(
                        "HTTP/1.1 301 Moved Permanently\r\nLocation: http://redir.test:{}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        addr.port()
                    )
                } else {
                    let body = "<html><body><h1>Arrived</h1></body></html>";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    let fetcher: Arc<dyn PageFetcher> = Arc::new(Fetcher::with(
        TestLookup::new(),
        OnlyThis(addr),
        Limits::default(),
        Pace {
            interval: Duration::from_millis(1),
            longest_wait: Duration::from_secs(2),
        },
    ));
    let peer = TestPeer::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::new(None).unwrap(),
        SecretKey::generate(),
        fetcher,
        fast_config(),
    )
    .await;

    let url = format!("http://redir.test:{}/old", addr.port());
    let (_tx, cancel) = watch::channel(Signal::Running);
    let report = peer
        .mesh
        .start_crawl(
            url.clone(),
            CrawlRequest {
                pattern: Pattern::parse(&url).unwrap(),
                from: None,
                limit: 1,
            },
            None,
            cancel,
        )
        .await
        .unwrap();
    assert_eq!(report.captured, 1);

    let (rows, _) = collect_rows(
        &peer.mesh,
        "SELECT path, http_status FROM captures ORDER BY path",
    )
    .await;
    assert_eq!(
        rows,
        vec![
            vec![Value::Text("/final".into()), Value::Integer(200)],
            vec![Value::Text("/old".into()), Value::Integer(301)],
        ]
    );

    peer.stop().await;
    task.abort();
}

#[tokio::test]
async fn forged_crawl_open_is_rejected() {
    let server = LocalSiteServer::start(Duration::ZERO).await;
    let peer_a = TestPeer::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::new(None).unwrap(),
        SecretKey::generate(),
        server.fetcher(),
        fast_config(),
    )
    .await;
    let ticket = peer_a.mesh.invite();
    let peer_b = TestPeer::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::join(&ticket).unwrap().network,
        SecretKey::generate(),
        server.fetcher(),
        fast_config(),
    )
    .await;

    wait_for("peers synced", Duration::from_secs(15), || {
        let b = Arc::clone(&peer_b.mesh);
        async move { b.active_peers().is_ok_and(|l| l.len() == 2) }
    })
    .await;

    let attacker = SecretKey::generate();
    let crawl_id = "forged-crawl-1".to_owned();
    let bad_sig = attacker.sign(&protocol::crawl_open_signing_bytes(
        peer_b.mesh.network.network_id(),
        &crawl_id,
        peer_a.mesh.peer_id(),
    ));
    let forged = GossipMsg::CrawlOpen {
        crawl_id,
        coordinator: minicbor::bytes::ByteArray::from(*peer_a.mesh.peer_id().as_bytes()),
        signature: minicbor::bytes::ByteArray::from(bad_sig.to_bytes()),
    };
    peer_b
        .mesh
        .handle_gossip(peer_a.mesh.peer_id(), &forged.encode().unwrap())
        .await;
    assert_eq!(peer_b.mesh.crawl.active_worker_count(), 0);

    peer_a.stop().await;
    peer_b.stop().await;
}

#[tokio::test]
async fn removed_peer_preserves_historical_packs_and_converges_catalog() {
    let server = LocalSiteServer::start(Duration::ZERO).await;
    let net_a = Network::new(None).unwrap();
    let fleet = FleetSecret::generate(net_a.network_id());

    let dir_a = tempfile::tempdir().unwrap();
    let key_a = SecretKey::generate();
    owc_keys::save_private(&dir_a.path().join("peer.key"), &key_a.to_bytes()).unwrap();
    fleet.save(&dir_a.path().join(owc_keys::FLEET_KEY)).unwrap();
    let peer_a =
        TestPeer::start_with_key(dir_a, net_a, key_a, server.fetcher(), fast_config()).await;
    let ticket = peer_a.mesh.invite();

    let dir_b = tempfile::tempdir().unwrap();
    let key_b = SecretKey::generate();
    owc_keys::save_private(&dir_b.path().join("peer.key"), &key_b.to_bytes()).unwrap();
    fleet.save(&dir_b.path().join(owc_keys::FLEET_KEY)).unwrap();
    let peer_b = TestPeer::start_with_key(
        dir_b,
        Network::join(&ticket).unwrap().network,
        key_b,
        server.fetcher(),
        fast_config(),
    )
    .await;

    wait_for(
        "A and B discover each other",
        Duration::from_secs(15),
        || {
            let a = Arc::clone(&peer_a.mesh);
            let b = Arc::clone(&peer_b.mesh);
            async move {
                a.active_peers().is_ok_and(|l| l.len() == 2)
                    && b.active_peers().is_ok_and(|l| l.len() == 2)
            }
        },
    )
    .await;

    let (_tx, cancel) = watch::channel(Signal::Running);
    let url = format!("http://alpha.test:{}/", server.addr.port());
    peer_b
        .mesh
        .start_crawl(
            url.clone(),
            CrawlRequest {
                pattern: Pattern::parse(&url).unwrap(),
                from: None,
                limit: 1,
            },
            None,
            cancel,
        )
        .await
        .unwrap();
    let pack_id = peer_b.mesh.catalog_packs().unwrap()[0].pack_id;

    wait_for("A replicates pack from B", Duration::from_secs(15), || {
        let a = Arc::clone(&peer_a.mesh);
        async move { a.has_local_pack(pack_id).await && a.has_pack_index(pack_id) }
    })
    .await;

    let b_id = peer_b.mesh.peer_id();
    peer_b.stop().await;
    peer_a.mesh.remove_peer(b_id).await.unwrap();

    let peer_c = TestPeer::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::join(&ticket).unwrap().network,
        SecretKey::generate(),
        server.fetcher(),
        fast_config(),
    )
    .await;

    wait_for(
        "A and C converge to identical summary_hash with B's historical pack",
        Duration::from_secs(20),
        || {
            let a = Arc::clone(&peer_a.mesh);
            let c = Arc::clone(&peer_c.mesh);
            async move {
                let a_hash = a.catalog_summary_hash().ok();
                let c_hash = c.catalog_summary_hash().ok();
                let c_has_pack = c
                    .catalog_packs()
                    .is_ok_and(|ps| ps.iter().any(|p| p.pack_id == pack_id));
                let a_active = a.active_peers().unwrap_or_default();
                let c_active = c.active_peers().unwrap_or_default();
                a_hash.is_some()
                    && a_hash == c_hash
                    && c_has_pack
                    && a_active.len() == 2
                    && c_active.len() == 2
                    && a_active.iter().all(|p| p.peer_id != b_id)
                    && c_active.iter().all(|p| p.peer_id != b_id)
            }
        },
    )
    .await;

    peer_a.stop().await;
    peer_c.stop().await;
}

#[tokio::test]
async fn remote_sql_error_surfaces_instead_of_offline() {
    let server = LocalSiteServer::start(Duration::ZERO).await;
    let dir_a = tempfile::tempdir().unwrap();
    let mut limits = crate::contribution::Limits::default();
    limits.disk_bytes = Some(0);
    limits.save(dir_a.path()).unwrap();
    let mut cfg = fast_config();
    cfg.replication_k = 1;

    let peer_a = TestPeer::start_with_key(
        dir_a,
        Network::new(None).unwrap(),
        SecretKey::generate(),
        server.fetcher(),
        cfg.clone(),
    )
    .await;
    let ticket = peer_a.mesh.invite();
    let peer_b = TestPeer::start_with_key(
        tempfile::tempdir().unwrap(),
        Network::join(&ticket).unwrap().network,
        SecretKey::generate(),
        server.fetcher(),
        cfg,
    )
    .await;

    wait_for("peers synced", Duration::from_secs(15), || {
        let a = Arc::clone(&peer_a.mesh);
        let b = Arc::clone(&peer_b.mesh);
        async move {
            a.active_peers().is_ok_and(|l| l.len() == 2)
                && b.active_peers().is_ok_and(|l| l.len() == 2)
        }
    })
    .await;

    let (_tx, cancel) = watch::channel(Signal::Running);
    let url = format!("http://alpha.test:{}/", server.addr.port());
    peer_b
        .mesh
        .start_crawl(
            url.clone(),
            CrawlRequest {
                pattern: Pattern::parse(&url).unwrap(),
                from: None,
                limit: 1,
            },
            None,
            cancel,
        )
        .await
        .unwrap();

    wait_for(
        "A sees pack in catalog and B indexed it",
        Duration::from_secs(15),
        || {
            let a = Arc::clone(&peer_a.mesh);
            let b = Arc::clone(&peer_b.mesh);
            async move {
                let Ok(packs) = a.catalog_packs() else {
                    return false;
                };
                packs.len() == 1 && b.has_pack_index(packs[0].pack_id)
            }
        },
    )
    .await;

    let err = peer_a
        .mesh
        .run_sql(
            "SELECT 1 / 0 FROM captures WHERE site = 'alpha.test'",
            QueryLimits::of_this_machine().unwrap(),
        )
        .await
        .err()
        .expect("remote SQL error must fail query instead of returning offline");
    assert!(!err.is_empty());

    peer_a.stop().await;
    peer_b.stop().await;
}
