#[path = "../../parse_program.rs"]
mod parse_program;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use iroh_base::{EndpointId, SecretKey};
use iroh_blobs::Hash;
use owc_keys::FleetSecret;
use owc_pack::{
    Catalog, PackIndex, PackManifest, PackTable, PackWriter, PackWriterConfig, PeerRecord, holders,
    open_blob_store,
};
use owc_parse::ParseLimits;
use owc_query::pack::{
    PackCoverage, PackRemote, RemoteError, SiteScope, decode_ipc_batches, execute_pack_query,
    extract_sites, plan_query, query_local_packs, query_local_packs_ipc, scan_local_packs_ipc,
};
use owc_query::{Answer, QueryLimits, Value};
use owc_store::SignedCapture;
use owc_store::record::{CaptureRecord, header, sha256, signed_message};

#[allow(clippy::too_many_arguments)]
fn make_capture(
    key: &SecretKey,
    fleet: &FleetSecret,
    url: &str,
    observed_at_secs: u64,
    status: u16,
    content_type: &str,
    format: &str,
    body: &[u8],
) -> SignedCapture {
    let binding = fleet.bind(key.public());
    let mut record = CaptureRecord::new(url, (observed_at_secs * 1_000_000_000) as i64, "crawl-1");
    record.http_status = Some(status);
    record.response_headers = vec![header(b"content-type", content_type.as_bytes())];
    record.media_type = Some(content_type.to_owned());
    record.format = Some(format.to_owned());
    record.byte_length = Some(body.len() as u64);
    record.body_sha256 = Some(sha256(body).into());
    record.fingerprint = Some(sha256(body).into());
    record.peer = (*key.public().as_bytes()).into();
    record.fleet_id = (*binding.fleet_id.as_bytes()).into();
    record.network_id = binding.network_id.into();
    record.fleet_signature = binding.signature.to_bytes().into();
    let encoded = record.encode();
    let signature = key.sign(&signed_message(&encoded)).to_bytes();
    SignedCapture::from_peer(
        key.public(),
        encoded,
        signature,
        Bytes::copy_from_slice(body),
        None,
    )
    .unwrap()
}

fn limits() -> QueryLimits {
    QueryLimits::of_this_machine().unwrap()
}

async fn collect_rows(mut answer: Answer) -> Vec<Vec<Value>> {
    let mut rows = Vec::new();
    while let Some(batch) = answer.next_rows().await {
        rows.extend(batch.unwrap());
    }
    rows
}

#[derive(Clone, Debug)]
struct RunSqlCall {
    peer: EndpointId,
    pack_ids: Vec<Hash>,
    sql: String,
}

#[derive(Clone, Debug)]
struct ScanCall {
    peer: EndpointId,
    table: PackTable,
    pack_ids: Vec<Hash>,
    projection: Option<Vec<usize>>,
    filter_sql: Option<String>,
    limit: Option<usize>,
}

struct MockRemote {
    indexes: HashMap<EndpointId, PackIndex>,
    down: Mutex<HashSet<EndpointId>>,
    run_sql_calls: Mutex<Vec<RunSqlCall>>,
    scan_calls: Mutex<Vec<ScanCall>>,
    limits: QueryLimits,
}

impl MockRemote {
    fn new(indexes: HashMap<EndpointId, PackIndex>) -> Arc<Self> {
        Arc::new(Self {
            indexes,
            down: Mutex::new(HashSet::new()),
            run_sql_calls: Mutex::new(Vec::new()),
            scan_calls: Mutex::new(Vec::new()),
            limits: limits(),
        })
    }

    fn set_down(&self, peer: EndpointId, offline: bool) {
        let mut down = self.down.lock().unwrap();
        if offline {
            down.insert(peer);
        } else {
            down.remove(&peer);
        }
    }

    fn clear_calls(&self) {
        self.run_sql_calls.lock().unwrap().clear();
        self.scan_calls.lock().unwrap().clear();
    }

    fn run_sql_calls(&self) -> Vec<RunSqlCall> {
        self.run_sql_calls.lock().unwrap().clone()
    }

    fn scan_calls(&self) -> Vec<ScanCall> {
        self.scan_calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl PackRemote for MockRemote {
    async fn run_sql(
        &self,
        peer: EndpointId,
        pack_ids: Vec<Hash>,
        sql: String,
    ) -> Result<Vec<u8>, RemoteError> {
        self.run_sql_calls.lock().unwrap().push(RunSqlCall {
            peer,
            pack_ids: pack_ids.clone(),
            sql: sql.clone(),
        });
        if self.down.lock().unwrap().contains(&peer) {
            return Err(RemoteError::Unreachable(format!("peer {peer} offline")));
        }
        let Some(index) = self.indexes.get(&peer) else {
            return Err(RemoteError::Unreachable(format!("unknown peer {peer}")));
        };
        if !pack_ids.iter().all(|&id| index.has_index(id)) {
            return Err(RemoteError::Unreachable("pack missing".into()));
        }
        query_local_packs_ipc(index, &pack_ids, &sql, self.limits)
            .await
            .map_err(RemoteError::Sql)
    }

    async fn scan_table(
        &self,
        peer: EndpointId,
        table: PackTable,
        pack_ids: Vec<Hash>,
        projection: Option<Vec<usize>>,
        filter_sql: Option<String>,
        limit: Option<usize>,
    ) -> Result<Vec<u8>, RemoteError> {
        self.scan_calls.lock().unwrap().push(ScanCall {
            peer,
            table,
            pack_ids: pack_ids.clone(),
            projection: projection.clone(),
            filter_sql: filter_sql.clone(),
            limit,
        });
        if self.down.lock().unwrap().contains(&peer) {
            return Err(RemoteError::Unreachable(format!("peer {peer} offline")));
        }
        let Some(index) = self.indexes.get(&peer) else {
            return Err(RemoteError::Unreachable(format!("unknown peer {peer}")));
        };
        if !pack_ids.iter().all(|&id| index.has_index(id)) {
            return Err(RemoteError::Unreachable("pack missing".into()));
        }
        scan_local_packs_ipc(
            index,
            table,
            &pack_ids,
            projection,
            filter_sql.as_deref(),
            limit,
            self.limits,
        )
        .await
        .map_err(RemoteError::Sql)
    }
}

fn seeded_key(seed: u8) -> SecretKey {
    let mut bytes = [0u8; 32];
    bytes[0] = seed;
    bytes[1] = seed.wrapping_mul(17);
    SecretKey::from_bytes(&bytes)
}

async fn build_pack(
    dir: &std::path::Path,
    blobs: &iroh_blobs::store::fs::FsStore,
    author: &SecretKey,
    network_id: [u8; 32],
    captures: &[SignedCapture],
    now: u64,
) -> Vec<PackManifest> {
    let mut writer = PackWriter::new(
        author.clone(),
        network_id,
        dir.join(format!("tmp-{}", author.public())),
        blobs.clone(),
        PackWriterConfig::default(),
    )
    .unwrap();
    for capture in captures {
        writer.push(capture, now).await.unwrap();
    }
    writer.flush_all(now + 1).await.unwrap()
}

#[test]
fn extract_sites_handles_eq_in_and_conservative_fallbacks() {
    assert_eq!(
        extract_sites("SELECT * FROM captures WHERE site = 'example.com'"),
        SiteScope::Sites(vec!["example.com".into()])
    );
    assert_eq!(
        extract_sites("SELECT url FROM pages WHERE 'example.com' = site AND http_status = 200"),
        SiteScope::Sites(vec!["example.com".into()])
    );
    assert_eq!(
        extract_sites("SELECT * FROM captures WHERE site IN ('b.com', 'a.com', 'a.com')"),
        SiteScope::Sites(vec!["a.com".into(), "b.com".into()])
    );
    assert_eq!(
        extract_sites(
            "SELECT c.url, l.target_url FROM captures c JOIN links l USING (capture_id) WHERE c.site = 'example.com'"
        ),
        SiteScope::Sites(vec!["example.com".into()])
    );
    assert_eq!(
        extract_sites("SELECT * FROM captures WHERE site = 'a.com' OR site = 'b.com'"),
        SiteScope::All
    );
    assert_eq!(
        extract_sites("SELECT * FROM captures WHERE NOT (site = 'a.com')"),
        SiteScope::All
    );
    assert_eq!(
        extract_sites("SELECT * FROM captures WHERE site NOT IN ('a.com')"),
        SiteScope::All
    );
    assert_eq!(
        extract_sites("SELECT site, count(*) FROM captures GROUP BY site"),
        SiteScope::All
    );
    assert_eq!(
        extract_sites(
            "SELECT * FROM captures WHERE site = 'a.com' AND url IN (SELECT target_url FROM links)"
        ),
        SiteScope::All
    );
    assert_eq!(
        extract_sites(
            "SELECT c.url FROM captures c JOIN links l ON c.capture_id = l.capture_id WHERE c.site = 'example.com'"
        ),
        SiteScope::Sites(vec!["example.com".into()])
    );
    assert_eq!(
        extract_sites(
            "SELECT c1.url FROM captures c1 JOIN captures c2 ON c1.capture_id = c1.capture_id WHERE c1.site = 'a.com'"
        ),
        SiteScope::All
    );
    assert_eq!(
        extract_sites(
            "SELECT c1.url FROM captures c1 JOIN links l ON capture_id = capture_id WHERE c1.site = 'a.com'"
        ),
        SiteScope::All
    );
    assert_eq!(
        extract_sites(
            "SELECT coalesce((SELECT max(url) FROM captures), '') FROM captures WHERE site = 'a.com'"
        ),
        SiteScope::All
    );
    assert_eq!(
        extract_sites(
            "SELECT url FROM captures WHERE site = 'a.com' AND (1, (SELECT count(*) FROM links)) = (1, 1)"
        ),
        SiteScope::All
    );
    assert_eq!(
        extract_sites(
            "SELECT url FROM captures WHERE site = 'a.com' ORDER BY (SELECT count(*) FROM links)"
        ),
        SiteScope::All
    );
    assert_eq!(
        extract_sites(
            "SELECT url FROM captures WHERE site = 'a.com' LIMIT (SELECT count(*) FROM links)"
        ),
        SiteScope::All
    );
    assert_eq!(
        extract_sites(
            "SELECT c.url FROM captures c JOIN links l ON c.capture_id = l.capture_id AND l.target_url = (SELECT max(url) FROM captures) WHERE c.site = 'a.com'"
        ),
        SiteScope::All
    );

    let full = PackCoverage {
        answered_packs: 18,
        total_packs: 18,
        answered_captures: 1000,
        total_captures: 1000,
        offline_sites: BTreeMap::new(),
    };
    assert_eq!(
        full.format_footer(),
        "Answered from 18 of 18 packs (1,000 of 1,000 captures)"
    );

    let partial = PackCoverage {
        answered_packs: 9,
        total_packs: 18,
        answered_captures: 500,
        total_captures: 1000,
        offline_sites: BTreeMap::from([("example.com".into(), 9)]),
    };
    assert_eq!(
        partial.format_footer(),
        "Answered from 9 of 18 packs (500 of 1,000 captures; 9 packs offline: example.com)"
    );

    let none = PackCoverage {
        answered_packs: 0,
        total_packs: 9,
        answered_captures: 0,
        total_captures: 500,
        offline_sites: BTreeMap::from([("example.com".into(), 9)]),
    };
    assert_eq!(
        none.format_footer(),
        "Answered from 0 of 9 packs (0 of 500 captures; 9 packs offline: example.com)"
    );
}

#[tokio::test]
async fn single_site_two_packs_from_two_peers_matches_all_views_and_schemas() {
    let dir = tempfile::tempdir().unwrap();
    let blobs = open_blob_store(&dir.path().join("blobs"), Duration::from_secs(60))
        .await
        .unwrap();
    let index = PackIndex::new(dir.path().join("idx"));
    let parser = parse_program::parse_program(ParseLimits::default());
    let fleet = FleetSecret::generate([9; 32]);
    let peer_a = seeded_key(1);
    let peer_b = seeded_key(2);

    let m_a = build_pack(
        dir.path(),
        &blobs,
        &peer_a,
        fleet.network_id,
        &[
            make_capture(
                &peer_a,
                &fleet,
                "https://example.com/a",
                1_700_000_001,
                200,
                "text/html",
                "html",
                b"<html><body><h2>Heading A</h2><p>Alpha</p><a href=\"https://other.org/ref\">Ref</a></body></html>",
            ),
            make_capture(
                &peer_a,
                &fleet,
                "https://example.com/data.json",
                1_700_000_002,
                200,
                "application/json",
                "json",
                br#"{"k":1}"#,
            ),
        ],
        1_700_000_010,
    )
    .await;
    let m_b = build_pack(
        dir.path(),
        &blobs,
        &peer_b,
        fleet.network_id,
        &[
            make_capture(
                &peer_b,
                &fleet,
                "https://www.example.com/b",
                1_700_000_003,
                200,
                "text/html",
                "html",
                b"<html><body><h2>Heading B</h2><p>Beta</p><a href=\"/local\">Local</a></body></html>",
            ),
            make_capture(
                &peer_b,
                &fleet,
                "https://example.com/a",
                1_700_000_005,
                200,
                "text/html",
                "html",
                b"<html><body><h2>Heading A2</h2><p>Updated</p></body></html>",
            ),
            make_capture(
                &peer_b,
                &fleet,
                "https://example.com/scores.csv",
                1_700_000_006,
                200,
                "text/csv",
                "csv",
                b"name,score\nalice,10\n",
            ),
        ],
        1_700_000_020,
    )
    .await;

    let pack_ids: Vec<Hash> = m_a.iter().chain(&m_b).map(|m| m.pack_id).collect();
    assert_eq!(pack_ids.len(), 2);
    for m in m_a.iter().chain(&m_b) {
        index
            .ensure_indexed(m, fleet.network_id, &blobs, &parser)
            .await
            .unwrap();
    }

    let expected_tables: HashMap<String, Vec<String>> = owc_query::tables()
        .await
        .unwrap()
        .into_iter()
        .map(|(name, cols)| (name, cols.into_iter().map(|(c, _)| c).collect()))
        .collect();
    for table in [
        "captures",
        "documents",
        "dom",
        "links",
        "json",
        "csv",
        "pages",
        "hosts",
    ] {
        let ans = query_local_packs(
            &index,
            &pack_ids,
            &format!("SELECT * FROM {table}"),
            limits(),
        )
        .await
        .unwrap();
        assert_eq!(
            ans.columns, expected_tables[table],
            "schema mismatch for {table}"
        );
    }

    let peer_count = collect_rows(
        query_local_packs(
            &index,
            &pack_ids,
            "SELECT count(*), count(DISTINCT peer) FROM captures",
            limits(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(peer_count, vec![vec![Value::Integer(5), Value::Integer(2)]]);

    let pages = collect_rows(
        query_local_packs(
            &index,
            &pack_ids,
            "SELECT url FROM pages ORDER BY url",
            limits(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(
        pages,
        vec![
            vec![Value::Text("https://example.com/a".into())],
            vec![Value::Text("https://example.com/data.json".into())],
            vec![Value::Text("https://example.com/scores.csv".into())],
            vec![Value::Text("https://www.example.com/b".into())],
        ]
    );

    let headings = collect_rows(
        query_local_packs(
            &index,
            &pack_ids,
            "SELECT p.url, d.text FROM dom d JOIN pages p USING (capture_id) WHERE d.name = 'h2' ORDER BY p.url",
            limits(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(
        headings,
        vec![
            vec![
                Value::Text("https://example.com/a".into()),
                Value::Text("Heading A2".into()),
            ],
            vec![
                Value::Text("https://www.example.com/b".into()),
                Value::Text("Heading B".into()),
            ],
        ]
    );

    let links = collect_rows(
        query_local_packs(
            &index,
            &pack_ids,
            "SELECT target_url FROM links ORDER BY target_url",
            limits(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(
        links,
        vec![
            vec![Value::Text("https://other.org/ref".into())],
            vec![Value::Text("https://www.example.com/local".into())],
        ]
    );

    let hosts = collect_rows(
        query_local_packs(
            &index,
            &pack_ids,
            "SELECT host, site, pages, captures FROM hosts ORDER BY host",
            limits(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(
        hosts,
        vec![
            vec![
                Value::Text("example.com".into()),
                Value::Text("example.com".into()),
                Value::Integer(3),
                Value::Integer(4),
            ],
            vec![
                Value::Text("www.example.com".into()),
                Value::Text("example.com".into()),
                Value::Integer(1),
                Value::Integer(1),
            ],
        ]
    );

    let ipc = query_local_packs_ipc(&index, &pack_ids, "SELECT count(*) FROM captures", limits())
        .await
        .unwrap();
    let (schema, batches) = decode_ipc_batches(&ipc).unwrap();
    assert_eq!(schema.fields().len(), 1);
    assert_eq!(batches.len(), 1);

    assert!(
        query_local_packs(&index, &pack_ids, "DROP TABLE captures", limits())
            .await
            .is_err()
    );
    assert!(
        scan_local_packs_ipc(
            &index,
            PackTable::Captures,
            &pack_ids,
            Some(vec![1]),
            Some("1 = 1; DROP TABLE captures"),
            None,
            limits(),
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn remote_single_site_fast_path_failover_and_all_offline_behavior() {
    let dir = tempfile::tempdir().unwrap();
    let blobs = open_blob_store(&dir.path().join("blobs"), Duration::from_secs(60))
        .await
        .unwrap();
    let parser = parse_program::parse_program(ParseLimits::default());
    let fleet = FleetSecret::generate([3; 32]);

    let local_key = seeded_key(10);
    let holder_keys = [seeded_key(11), seeded_key(12), seeded_key(13)];
    let peers: Vec<PeerRecord> = holder_keys
        .iter()
        .map(|k| PeerRecord::sign(k, fleet.network_id, 1, 10 << 30, 1, 1_700_000_000))
        .collect();
    let ranked = holders(&peers, "example.com", 3);
    assert_eq!(ranked.len(), 3);

    let m1 = build_pack(
        dir.path(),
        &blobs,
        &holder_keys[0],
        fleet.network_id,
        &[make_capture(
            &holder_keys[0],
            &fleet,
            "https://example.com/one",
            1_700_000_001,
            200,
            "text/html",
            "html",
            b"<h2>One</h2>",
        )],
        1_700_000_010,
    )
    .await;
    let m2 = build_pack(
        dir.path(),
        &blobs,
        &holder_keys[1],
        fleet.network_id,
        &[
            make_capture(
                &holder_keys[1],
                &fleet,
                "https://example.com/two",
                1_700_000_002,
                200,
                "text/html",
                "html",
                b"<h2>Two</h2>",
            ),
            make_capture(
                &holder_keys[1],
                &fleet,
                "https://example.com/three",
                1_700_000_003,
                200,
                "text/html",
                "html",
                b"<h2>Three</h2>",
            ),
        ],
        1_700_000_020,
    )
    .await;

    let catalog = Catalog::open_in_memory(fleet.network_id).unwrap();
    for m in m1.iter().chain(&m2) {
        catalog.insert_pack(m).unwrap();
    }

    let mut indexes = HashMap::new();
    for &peer in &ranked {
        let idx = PackIndex::new(dir.path().join(format!("peer-{peer}")));
        for m in m1.iter().chain(&m2) {
            idx.ensure_indexed(m, fleet.network_id, &blobs, &parser)
                .await
                .unwrap();
        }
        indexes.insert(peer, idx);
    }
    let local_index = PackIndex::new(dir.path().join("local"));
    let remote = MockRemote::new(indexes);
    let sql = "SELECT count(*) FROM captures WHERE site = 'example.com'";

    let plan = plan_query(
        local_key.public(),
        &catalog,
        &peers,
        &HashSet::new(),
        sql,
        3,
    )
    .unwrap();
    assert_eq!(plan.remote_groups.len(), 1);
    assert_eq!(plan.remote_groups[0].candidates, ranked);

    let res = execute_pack_query(&local_index, plan.clone(), sql, remote.clone(), limits())
        .await
        .unwrap();
    assert_eq!(
        collect_rows(res.answer).await,
        vec![vec![Value::Integer(3)]]
    );
    assert_eq!(
        res.coverage.format_footer(),
        "Answered from 2 of 2 packs (3 of 3 captures)"
    );
    let calls = remote.run_sql_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].peer, ranked[0]);
    assert_eq!(calls[0].pack_ids.len(), 2);
    assert_eq!(calls[0].sql, sql);
    assert!(remote.scan_calls().is_empty());

    remote.clear_calls();
    remote.set_down(ranked[0], true);
    let res = execute_pack_query(&local_index, plan.clone(), sql, remote.clone(), limits())
        .await
        .unwrap();
    assert_eq!(
        collect_rows(res.answer).await,
        vec![vec![Value::Integer(3)]]
    );
    assert_eq!(
        res.coverage.format_footer(),
        "Answered from 2 of 2 packs (3 of 3 captures)"
    );
    let calls = remote.run_sql_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].peer, ranked[0]);
    assert_eq!(calls[1].peer, ranked[1]);
    assert!(remote.scan_calls().is_empty());

    remote.clear_calls();
    let div_zero = "SELECT 1 / 0 FROM captures WHERE site = 'example.com'";
    let div_plan = plan_query(
        local_key.public(),
        &catalog,
        &peers,
        &HashSet::new(),
        div_zero,
        3,
    )
    .unwrap();
    let div_err = execute_pack_query(&local_index, div_plan, div_zero, remote.clone(), limits())
        .await
        .err()
        .expect("remote SQL error must surface instead of reporting offline");
    assert!(!div_err.is_empty());
    let div_calls = remote.run_sql_calls();
    assert_eq!(div_calls.len(), 2);
    assert_eq!(div_calls[0].peer, ranked[0]);
    assert_eq!(div_calls[1].peer, ranked[1]);

    remote.clear_calls();
    remote.set_down(ranked[1], true);
    remote.set_down(ranked[2], true);
    let res = execute_pack_query(&local_index, plan, sql, remote.clone(), limits())
        .await
        .unwrap();
    assert_eq!(res.answer.columns, vec!["count(*)"]);
    assert!(collect_rows(res.answer).await.is_empty());
    assert_eq!(res.coverage.answered_packs, 0);
    assert_eq!(res.coverage.total_packs, 2);
    assert_eq!(
        res.coverage.format_footer(),
        "Answered from 0 of 2 packs (0 of 3 captures; 2 packs offline: example.com)"
    );
    assert_eq!(remote.run_sql_calls().len(), 3);
}

#[tokio::test]
async fn multi_site_global_query_pushdown_joins_and_partial_offline_coverage() {
    let dir = tempfile::tempdir().unwrap();
    let blobs = open_blob_store(&dir.path().join("blobs"), Duration::from_secs(60))
        .await
        .unwrap();
    let parser = parse_program::parse_program(ParseLimits::default());
    let fleet = FleetSecret::generate([4; 32]);

    let local_key = seeded_key(20);
    let peer_keys = [
        seeded_key(21),
        seeded_key(22),
        seeded_key(23),
        seeded_key(24),
    ];
    let peers: Vec<PeerRecord> = peer_keys
        .iter()
        .map(|k| PeerRecord::sign(k, fleet.network_id, 1, 10 << 30, 1, 1_700_000_000))
        .collect();

    let m_ex = build_pack(
        dir.path(),
        &blobs,
        &peer_keys[0],
        fleet.network_id,
        &[
            make_capture(
                &peer_keys[0],
                &fleet,
                "https://example.com/a",
                1_700_000_001,
                200,
                "text/html",
                "html",
                b"<h2>Example</h2><a href=\"https://other.org/x\">To Other</a>",
            ),
            make_capture(
                &peer_keys[0],
                &fleet,
                "https://example.com/miss",
                1_700_000_002,
                404,
                "text/html",
                "html",
                b"<h2>Missing</h2>",
            ),
        ],
        1_700_000_010,
    )
    .await;
    let m_other = build_pack(
        dir.path(),
        &blobs,
        &peer_keys[1],
        fleet.network_id,
        &[make_capture(
            &peer_keys[1],
            &fleet,
            "https://other.org/x",
            1_700_000_003,
            200,
            "text/html",
            "html",
            b"<h2>Other</h2><a href=\"https://example.com/a\">Back</a>",
        )],
        1_700_000_020,
    )
    .await;

    let catalog = Catalog::open_in_memory(fleet.network_id).unwrap();
    for m in m_ex.iter().chain(&m_other) {
        catalog.insert_pack(m).unwrap();
    }

    let ex_holders = holders(&peers, "example.com", 2);
    let other_holders = holders(&peers, "other.org", 2);
    let mut indexes = HashMap::new();
    for k in &peer_keys {
        let peer = k.public();
        let idx = PackIndex::new(dir.path().join(format!("peer-{peer}")));
        if ex_holders.contains(&peer) {
            idx.ensure_indexed(&m_ex[0], fleet.network_id, &blobs, &parser)
                .await
                .unwrap();
        }
        if other_holders.contains(&peer) {
            idx.ensure_indexed(&m_other[0], fleet.network_id, &blobs, &parser)
                .await
                .unwrap();
        }
        indexes.insert(peer, idx);
    }

    let local_index = PackIndex::new(dir.path().join("local"));
    let remote = MockRemote::new(indexes);

    let group_sql = "SELECT site, count(*) FROM captures GROUP BY site ORDER BY site";
    let plan = plan_query(
        local_key.public(),
        &catalog,
        &peers,
        &HashSet::new(),
        group_sql,
        2,
    )
    .unwrap();
    assert_eq!(plan.remote_groups.len(), 2);

    let res = execute_pack_query(
        &local_index,
        plan.clone(),
        group_sql,
        remote.clone(),
        limits(),
    )
    .await
    .unwrap();
    assert_eq!(
        collect_rows(res.answer).await,
        vec![
            vec![Value::Text("example.com".into()), Value::Integer(2)],
            vec![Value::Text("other.org".into()), Value::Integer(1)],
        ]
    );
    assert_eq!(
        res.coverage.format_footer(),
        "Answered from 2 of 2 packs (3 of 3 captures)"
    );
    assert!(remote.run_sql_calls().is_empty());
    let scans = remote.scan_calls();
    assert_eq!(scans.len(), 2);
    assert!(scans.iter().all(|s| {
        s.table == PackTable::Captures
            && s.pack_ids.len() == 1
            && s.limit.is_none()
            && (ex_holders.contains(&s.peer) || other_holders.contains(&s.peer))
            && s.projection.as_ref().is_some_and(|p| p.len() == 1)
    }));

    remote.clear_calls();
    let count_sql = "SELECT count(*) FROM captures";
    let count_plan = plan_query(
        local_key.public(),
        &catalog,
        &peers,
        &HashSet::new(),
        count_sql,
        2,
    )
    .unwrap();
    let res = execute_pack_query(
        &local_index,
        count_plan,
        count_sql,
        remote.clone(),
        limits(),
    )
    .await
    .unwrap();
    assert_eq!(
        collect_rows(res.answer).await,
        vec![vec![Value::Integer(3)]]
    );
    assert!(
        remote
            .scan_calls()
            .iter()
            .all(|s| s.projection == Some(vec![]))
    );

    remote.clear_calls();
    let join_sql = "SELECT c.site, c.url, l.target_url FROM captures c JOIN links l USING (capture_id) ORDER BY c.site";
    let join_plan = plan_query(
        local_key.public(),
        &catalog,
        &peers,
        &HashSet::new(),
        join_sql,
        2,
    )
    .unwrap();
    let res = execute_pack_query(&local_index, join_plan, join_sql, remote.clone(), limits())
        .await
        .unwrap();
    assert_eq!(
        collect_rows(res.answer).await,
        vec![
            vec![
                Value::Text("example.com".into()),
                Value::Text("https://example.com/a".into()),
                Value::Text("https://other.org/x".into()),
            ],
            vec![
                Value::Text("other.org".into()),
                Value::Text("https://other.org/x".into()),
                Value::Text("https://example.com/a".into()),
            ],
        ]
    );

    remote.clear_calls();
    let filter_sql = "SELECT site, url FROM captures WHERE http_status = 200 ORDER BY site";
    let filter_plan = plan_query(
        local_key.public(),
        &catalog,
        &peers,
        &HashSet::new(),
        filter_sql,
        2,
    )
    .unwrap();
    let res = execute_pack_query(
        &local_index,
        filter_plan,
        filter_sql,
        remote.clone(),
        limits(),
    )
    .await
    .unwrap();
    assert_eq!(
        collect_rows(res.answer).await,
        vec![
            vec![
                Value::Text("example.com".into()),
                Value::Text("https://example.com/a".into()),
            ],
            vec![
                Value::Text("other.org".into()),
                Value::Text("https://other.org/x".into()),
            ],
        ]
    );
    let scans = remote.scan_calls();
    assert_eq!(scans.len(), 2);
    assert!(scans.iter().all(|s| {
        s.filter_sql
            .as_deref()
            .is_some_and(|f| f.contains("http_status") && f.contains("200"))
            && s.projection.as_ref().is_some_and(|p| p.len() <= 3)
    }));

    remote.clear_calls();
    let dom_sql = "SELECT d.text FROM dom d WHERE d.name = 'h2' ORDER BY d.text";
    let dom_plan = plan_query(
        local_key.public(),
        &catalog,
        &peers,
        &HashSet::new(),
        dom_sql,
        2,
    )
    .unwrap();
    let res = execute_pack_query(&local_index, dom_plan, dom_sql, remote.clone(), limits())
        .await
        .unwrap();
    assert_eq!(
        collect_rows(res.answer).await,
        vec![
            vec![Value::Text("Example".into())],
            vec![Value::Text("Missing".into())],
            vec![Value::Text("Other".into())],
        ]
    );

    let local_with_ex = PackIndex::new(dir.path().join("local-mixed"));
    local_with_ex
        .ensure_indexed(&m_ex[0], fleet.network_id, &blobs, &parser)
        .await
        .unwrap();
    remote.clear_calls();
    let mixed_plan = plan_query(
        local_key.public(),
        &catalog,
        &peers,
        &HashSet::from([m_ex[0].pack_id]),
        group_sql,
        2,
    )
    .unwrap();
    assert_eq!(mixed_plan.local_packs, vec![m_ex[0].pack_id]);
    assert_eq!(mixed_plan.remote_groups.len(), 1);
    let res = execute_pack_query(
        &local_with_ex,
        mixed_plan,
        group_sql,
        remote.clone(),
        limits(),
    )
    .await
    .unwrap();
    assert_eq!(
        collect_rows(res.answer).await,
        vec![
            vec![Value::Text("example.com".into()), Value::Integer(2)],
            vec![Value::Text("other.org".into()), Value::Integer(1)],
        ]
    );
    assert_eq!(remote.scan_calls().len(), 1);

    remote.clear_calls();
    for &peer in &ex_holders {
        if !other_holders.contains(&peer) {
            remote.set_down(peer, true);
        }
    }
    let only_ex_down_peers: Vec<PeerRecord> = peer_keys
        .iter()
        .map(|k| PeerRecord::sign(k, fleet.network_id, 1, 10 << 30, 1, 1_700_000_000))
        .collect();
    let isolated_ex = seeded_key(30);
    let isolated_other = seeded_key(31);
    let mut iso_indexes = HashMap::new();
    let idx_ex = PackIndex::new(dir.path().join("iso-ex"));
    idx_ex
        .ensure_indexed(&m_ex[0], fleet.network_id, &blobs, &parser)
        .await
        .unwrap();
    let idx_other = PackIndex::new(dir.path().join("iso-other"));
    idx_other
        .ensure_indexed(&m_other[0], fleet.network_id, &blobs, &parser)
        .await
        .unwrap();
    iso_indexes.insert(isolated_ex.public(), idx_ex);
    iso_indexes.insert(isolated_other.public(), idx_other);
    let iso_remote = MockRemote::new(iso_indexes);
    iso_remote.set_down(isolated_ex.public(), true);

    let mut partial_plan = plan_query(
        local_key.public(),
        &catalog,
        &only_ex_down_peers,
        &HashSet::new(),
        group_sql,
        2,
    )
    .unwrap();
    for group in &mut partial_plan.remote_groups {
        if group.site == "example.com" {
            group.candidates = vec![isolated_ex.public()];
        } else {
            group.candidates = vec![isolated_other.public()];
        }
    }
    let res = execute_pack_query(
        &local_index,
        partial_plan.clone(),
        group_sql,
        iso_remote.clone(),
        limits(),
    )
    .await
    .unwrap();
    assert_eq!(
        collect_rows(res.answer).await,
        vec![vec![Value::Text("other.org".into()), Value::Integer(1)]]
    );
    assert_eq!(
        res.coverage.format_footer(),
        "Answered from 1 of 2 packs (1 of 3 captures; 1 packs offline: example.com)"
    );

    let res = execute_pack_query(
        &local_index,
        partial_plan.clone(),
        "SELECT 1",
        iso_remote.clone(),
        limits(),
    )
    .await
    .unwrap();
    assert_eq!(
        collect_rows(res.answer).await,
        vec![vec![Value::Integer(1)]]
    );
    assert_eq!(res.coverage.answered_packs, 0);
    assert_eq!(res.coverage.total_packs, 2);
    assert!(res.coverage.offline_sites.is_empty());

    iso_remote.set_down(isolated_other.public(), true);
    let res = execute_pack_query(
        &local_index,
        partial_plan,
        "SELECT count(*) FROM captures",
        iso_remote,
        limits(),
    )
    .await
    .unwrap();
    assert!(collect_rows(res.answer).await.is_empty());
    assert_eq!(
        res.coverage.format_footer(),
        "Answered from 0 of 2 packs (0 of 3 captures; 2 packs offline: example.com, other.org)"
    );
}

#[tokio::test]
async fn empty_corpus_returns_zero_of_zero_packs_without_rpcs() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = Catalog::open_in_memory([8; 32]).unwrap();
    let local_index = PackIndex::new(dir.path().join("idx"));
    let local_key = seeded_key(40);
    let remote = MockRemote::new(HashMap::new());

    let sql = "SELECT count(*) FROM captures";
    let plan = plan_query(local_key.public(), &catalog, &[], &HashSet::new(), sql, 3).unwrap();
    assert_eq!(plan.total_packs, 0);
    assert_eq!(plan.total_captures, 0);

    let res = execute_pack_query(&local_index, plan, sql, remote.clone(), limits())
        .await
        .unwrap();
    assert_eq!(
        collect_rows(res.answer).await,
        vec![vec![Value::Integer(0)]]
    );
    assert_eq!(
        res.coverage.format_footer(),
        "Answered from 0 of 0 packs (0 of 0 captures)"
    );
    assert!(remote.run_sql_calls().is_empty());
    assert!(remote.scan_calls().is_empty());

    let rows_sql = "SELECT url FROM captures";
    let rows_plan = plan_query(
        local_key.public(),
        &catalog,
        &[],
        &HashSet::new(),
        rows_sql,
        3,
    )
    .unwrap();
    let res = execute_pack_query(&local_index, rows_plan, rows_sql, remote.clone(), limits())
        .await
        .unwrap();
    assert_eq!(res.answer.columns, vec!["url"]);
    assert!(collect_rows(res.answer).await.is_empty());
    assert_eq!(
        res.coverage.format_footer(),
        "Answered from 0 of 0 packs (0 of 0 captures)"
    );
}
