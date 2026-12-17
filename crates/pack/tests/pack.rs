#[path = "../../parse_program.rs"]
mod parse_program;

use std::collections::HashSet;
use std::fs::{self, File};
use std::path::Path;
use std::time::{Duration, Instant};

use arrow_array::{Array, BooleanArray, Int64Array, StringArray};
use bytes::Bytes;
use iroh_base::{EndpointId, SecretKey, Signature};
use iroh_blobs::Hash;
use owc_keys::FleetSecret;
use owc_pack::{
    Catalog, PackIndex, PackManifest, PackTable, PackWriter, PackWriterConfig, PeerRecord, holders,
    open_blob_store, pack_tag,
};
use owc_parse::{PARSER_VERSION, ParseLimits};
use owc_store::SignedCapture;
use owc_store::record::{CaptureRecord, header, sha256, signed_message};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;

fn make_capture(
    key: &SecretKey,
    fleet: &FleetSecret,
    url: &str,
    observed_at_secs: u64,
    content_type: &str,
    format: &str,
    body: &[u8],
) -> SignedCapture {
    let binding = fleet.bind(key.public());
    let mut record = CaptureRecord::new(url, (observed_at_secs * 1_000_000_000) as i64, "crawl-1");
    record.http_status = Some(200);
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

fn read_parquet_batches(path: &Path) -> Vec<arrow_array::RecordBatch> {
    let file = File::open(path).unwrap();
    let reader = ParquetRecordBatchReaderBuilder::try_new(file)
        .unwrap()
        .build()
        .unwrap();
    reader.map(|b| b.unwrap()).collect()
}

fn count_rows(paths: &[std::path::PathBuf], expected_schema: &arrow_schema::SchemaRef) -> usize {
    let mut total = 0;
    for path in paths {
        let batches = read_parquet_batches(path);
        for batch in batches {
            assert_eq!(batch.schema(), *expected_schema);
            total += batch.num_rows();
        }
    }
    total
}

#[test]
fn manifest_and_peer_record_signatures_reject_any_tampering() {
    let key = SecretKey::generate();
    let other = SecretKey::generate();
    let net = [42u8; 32];
    let other_net = [99u8; 32];
    let manifest = PackManifest::sign(
        &key,
        net,
        Hash::new(b"pack-bytes"),
        "example.com".into(),
        1_700_000_100,
        1_700_000_000,
        1_700_000_090,
        7,
        4096,
    );
    manifest.verify(net).unwrap();
    assert!(manifest.verify(other_net).is_err());
    let wire = manifest.encode();
    let decoded = PackManifest::decode(&wire).unwrap();
    assert_eq!(decoded, manifest);
    decoded.verify(net).unwrap();
    let mut padded = wire.clone();
    padded.push(0);
    assert!(PackManifest::decode(&padded).is_err());

    let mut tampered = manifest.clone();
    tampered.pack_id = Hash::new(b"other");
    assert!(tampered.verify(net).is_err());

    let mut tampered = manifest.clone();
    tampered.author = other.public();
    assert!(tampered.verify(net).is_err());

    let mut tampered = manifest.clone();
    tampered.site = "evil.com".into();
    assert!(tampered.verify(net).is_err());

    let mut tampered = manifest.clone();
    tampered.created_at += 1;
    assert!(tampered.verify(net).is_err());

    let mut tampered = manifest.clone();
    tampered.min_ts += 1;
    assert!(tampered.verify(net).is_err());

    let mut tampered = manifest.clone();
    tampered.max_ts += 1;
    assert!(tampered.verify(net).is_err());

    let mut tampered = manifest.clone();
    tampered.capture_count += 1;
    assert!(tampered.verify(net).is_err());

    let mut tampered = manifest.clone();
    tampered.byte_size += 1;
    assert!(tampered.verify(net).is_err());

    let mut tampered = manifest.clone();
    let mut sig = tampered.signature.to_bytes();
    sig[0] ^= 1;
    tampered.signature = Signature::from_bytes(&sig);
    assert!(tampered.verify(net).is_err());

    assert_eq!(PeerRecord::next_seq(None, 100), 100);
    assert_eq!(PeerRecord::next_seq(Some(100), 95), 101);
    assert_eq!(PeerRecord::next_seq(Some(100), 150), 150);

    let peer = PeerRecord::sign(&key, net, 1_700_000_010, 10 << 30, 1, 1_700_000_010);
    peer.verify(net).unwrap();
    assert!(peer.verify(other_net).is_err());
    let peer_wire = peer.encode();
    let decoded_peer = PeerRecord::decode(&peer_wire).unwrap();
    assert_eq!(decoded_peer, peer);
    decoded_peer.verify(net).unwrap();
    let mut padded_peer = peer_wire.clone();
    padded_peer.push(0);
    assert!(PeerRecord::decode(&padded_peer).is_err());

    let mut bad = peer.clone();
    bad.peer_id = other.public();
    assert!(bad.verify(net).is_err());

    let mut bad = peer.clone();
    bad.seq += 1;
    assert!(bad.verify(net).is_err());

    let mut bad = peer.clone();
    bad.offered_bytes += 1;
    assert!(bad.verify(net).is_err());

    let mut bad = peer.clone();
    bad.version += 1;
    assert!(bad.verify(net).is_err());

    let mut bad = peer.clone();
    bad.updated_at += 1;
    assert!(bad.verify(net).is_err());

    let mut bad = peer.clone();
    let mut sig = bad.signature.to_bytes();
    sig[63] ^= 1;
    bad.signature = Signature::from_bytes(&sig);
    assert!(bad.verify(net).is_err());
}

#[test]
fn catalog_gset_is_commutative_idempotent_and_tracks_diffs_and_filters() {
    let dir = tempfile::tempdir().unwrap();
    let net = [5u8; 32];
    let cat_a = Catalog::open(&dir.path().join("a.sqlite"), net).unwrap();
    let cat_b = Catalog::open(&dir.path().join("b.sqlite"), net).unwrap();

    let key1 = SecretKey::generate();
    let key2 = SecretKey::generate();

    let p1 = PackManifest::sign(
        &key1,
        net,
        Hash::new(b"p1"),
        "a.example".into(),
        100,
        10,
        20,
        2,
        100,
    );
    let p2 = PackManifest::sign(
        &key1,
        net,
        Hash::new(b"p2"),
        "a.example".into(),
        200,
        25,
        40,
        3,
        200,
    );
    let p3 = PackManifest::sign(
        &key2,
        net,
        Hash::new(b"p3"),
        "b.example".into(),
        300,
        50,
        60,
        1,
        300,
    );

    let mut forged_pack = p1.clone();
    forged_pack.byte_size = 999;
    assert!(cat_a.insert_pack(&forged_pack).is_err());
    assert!(cat_a.all_pack_ids().unwrap().is_empty());

    let r1_old = PeerRecord::sign(&key1, net, 10, 100, 1, 1000);
    let r1_new = PeerRecord::sign(&key1, net, 12, 200, 1, 1050);
    let r2 = PeerRecord::sign(&key2, net, 5, 400, 1, 900);

    let mut forged_peer = r2.clone();
    forged_peer.offered_bytes = 999;
    assert!(cat_a.upsert_peer(&forged_peer).is_err());
    assert!(cat_a.all_peers().unwrap().is_empty());

    assert!(cat_a.insert_pack(&p1).unwrap());
    assert!(!cat_a.insert_pack(&p1).unwrap());
    assert!(cat_a.insert_pack(&p2).unwrap());
    assert!(cat_a.upsert_peer(&r1_old).unwrap());
    assert!(cat_a.upsert_peer(&r1_new).unwrap());
    assert!(!cat_a.upsert_peer(&r1_old).unwrap());

    assert!(cat_b.insert_pack(&p3).unwrap());
    assert!(cat_b.insert_pack(&p2).unwrap());
    assert!(cat_b.upsert_peer(&r2).unwrap());

    assert_ne!(cat_a.summary_hash().unwrap(), cat_b.summary_hash().unwrap());

    let b_ids = cat_b.all_pack_ids().unwrap();
    let (missing_locally, missing_remotely) = cat_a.diff_ids(&b_ids).unwrap();
    assert_eq!(missing_locally, vec![p3.pack_id]);
    assert_eq!(missing_remotely, vec![p1.pack_id]);

    for m in cat_b.manifests_for(&missing_locally).unwrap() {
        assert!(cat_a.insert_pack(&m).unwrap());
    }
    for m in cat_a.manifests_for(&missing_remotely).unwrap() {
        assert!(cat_b.insert_pack(&m).unwrap());
    }
    cat_a.upsert_peer(&r2).unwrap();
    cat_b.upsert_peer(&r1_new).unwrap();
    cat_b.upsert_peer(&r1_old).unwrap();

    let hash_before = cat_a.summary_hash().unwrap();
    assert_eq!(hash_before, cat_b.summary_hash().unwrap());
    assert!(!cat_a.insert_pack(&p1).unwrap());
    assert!(!cat_a.upsert_peer(&r1_new).unwrap());
    assert_eq!(cat_a.summary_hash().unwrap(), hash_before);

    let site_a = cat_a.packs_for(Some("a.example"), None, None).unwrap();
    assert_eq!(site_a, vec![p1.clone(), p2.clone()]);
    let window = cat_a
        .packs_for(Some("a.example"), Some(21), Some(30))
        .unwrap();
    assert_eq!(window, vec![p2.clone()]);
    let overlapping = cat_a.packs_for(None, Some(15), Some(55)).unwrap();
    assert_eq!(overlapping, vec![p1, p2, p3]);

    let active = cat_a.active_peers(1100, 100).unwrap();
    assert_eq!(active, vec![r1_new.clone()]);
    let all = cat_a.active_peers(1100, 250).unwrap();
    assert_eq!(all.len(), 2);
}

#[test]
fn ranking_is_deterministic_proportional_and_low_churn() {
    let make_peer = |seed: u8, seq: u64, offered: u64| {
        let mut bytes = [0u8; 32];
        bytes[0] = seed;
        bytes[1] = seed.wrapping_mul(31);
        let key = SecretKey::from_bytes(&bytes);
        PeerRecord::sign(&key, [1; 32], seq, offered, 1, 1000)
    };

    let zero = make_peer(1, 1, 0);
    assert!(holders(std::slice::from_ref(&zero), "example.com", 3).is_empty());

    let p1 = make_peer(2, 1, 100);
    assert_eq!(holders(std::slice::from_ref(&p1), "example.com", 0), vec![]);
    assert_eq!(
        holders(std::slice::from_ref(&p1), "example.com", 3),
        vec![p1.peer_id]
    );
    assert_eq!(
        holders(&[zero.clone(), p1.clone()], "example.com", 3),
        vec![p1.peer_id]
    );

    let p1_disabled = make_peer(2, 2, 0);
    assert!(holders(&[p1.clone(), p1_disabled], "example.com", 3).is_empty());

    for n in [1usize, 2, 4, 10, 100] {
        let peers: Vec<PeerRecord> = (0..n)
            .map(|i| {
                let mut seed = [0u8; 32];
                seed[..8].copy_from_slice(&(i as u64 + 1000).to_le_bytes());
                let key = SecretKey::from_bytes(&seed);
                PeerRecord::sign(&key, [1; 32], 1, ((i % 5) as u64 + 1) << 30, 1, 1000)
            })
            .collect();
        let mut reversed = peers.clone();
        reversed.reverse();
        for site in ["example.com", "wikipedia.org", "bbc.co.uk"] {
            let forward = holders(&peers, site, 3);
            let backward = holders(&reversed, site, 3);
            assert_eq!(forward, backward);
            assert_eq!(forward.len(), n.min(3));
            let unique: HashSet<EndpointId> = forward.iter().copied().collect();
            assert_eq!(unique.len(), forward.len());
        }
    }

    let light = make_peer(10, 1, 1 << 30);
    let heavy = make_peer(11, 1, 4 << 30);
    let mut heavy_wins = 0usize;
    for i in 0..1000 {
        let site = format!("site-{i}.example");
        let h = holders(&[light.clone(), heavy.clone()], &site, 1);
        if h[0] == heavy.peer_id {
            heavy_wins += 1;
        }
    }
    assert!(
        (740..=860).contains(&heavy_wins),
        "expected ~800 wins for 4x peer, got {heavy_wins}"
    );

    let make_equal_peers = |count: usize| -> Vec<PeerRecord> {
        (0..count)
            .map(|i| {
                let mut seed = [0u8; 32];
                seed[..8].copy_from_slice(&(i as u64 + 5000).to_le_bytes());
                let key = SecretKey::from_bytes(&seed);
                PeerRecord::sign(&key, [1; 32], 1, 1 << 30, 1, 1000)
            })
            .collect()
    };

    let peers10 = make_equal_peers(10);
    let peers11 = make_equal_peers(11);
    let moved_10: usize = (0..1000)
        .filter(|i| {
            let site = format!("churn-{i}.test");
            holders(&peers10, &site, 1) != holders(&peers11, &site, 1)
        })
        .count();
    assert!(
        (50..=150).contains(&moved_10),
        "expected ~91 moves adding 1 peer to 10, got {moved_10}"
    );

    let peers100 = make_equal_peers(100);
    let peers101 = make_equal_peers(101);
    let moved_100: usize = (0..1000)
        .filter(|i| {
            let site = format!("churn-{i}.test");
            holders(&peers100, &site, 1) != holders(&peers101, &site, 1)
        })
        .count();
    assert!(
        (1..=30).contains(&moved_100),
        "expected ~10 moves adding 1 peer to 100, got {moved_100}"
    );
}

#[tokio::test]
async fn writer_seals_by_site_age_and_size_and_cleans_temp_files() {
    let dir = tempfile::tempdir().unwrap();
    let blobs = open_blob_store(&dir.path().join("blobs"), Duration::from_secs(60))
        .await
        .unwrap();
    let temp_dir = dir.path().join("tmp");
    let key = SecretKey::generate();
    let fleet = FleetSecret::generate([7; 32]);

    let mut writer = PackWriter::new(
        key.clone(),
        fleet.network_id,
        &temp_dir,
        blobs.clone(),
        PackWriterConfig {
            max_bytes: 3000,
            max_age_secs: 20,
        },
    )
    .unwrap();

    let c1 = make_capture(
        &key,
        &fleet,
        "https://www.example.com/a",
        1000,
        "text/html",
        "html",
        b"<h1>A</h1>",
    );
    let c2 = make_capture(
        &key,
        &fleet,
        "https://news.bbc.co.uk/story",
        1005,
        "text/html",
        "html",
        b"<h1>BBC</h1>",
    );
    let c3 = make_capture(
        &key,
        &fleet,
        "https://blog.example.com/b",
        1010,
        "text/html",
        "html",
        b"<h1>B</h1>",
    );

    assert!(writer.push(&c1, 1000).await.unwrap().is_none());
    assert!(writer.push(&c2, 1005).await.unwrap().is_none());
    assert!(writer.push(&c3, 1010).await.unwrap().is_none());

    let due = writer.flush_due(1020).await.unwrap();
    assert_eq!(due.len(), 1);
    let example_manifest = &due[0];
    assert_eq!(example_manifest.site, "example.com");
    assert_eq!(example_manifest.capture_count, 2);
    assert_eq!(example_manifest.min_ts, 1000);
    assert_eq!(example_manifest.max_ts, 1010);
    example_manifest.verify(fleet.network_id).unwrap();

    let still_due = writer.flush_due(1020).await.unwrap();
    assert!(still_due.is_empty());

    let bbc_due = writer.flush_due(1025).await.unwrap();
    assert_eq!(bbc_due.len(), 1);
    assert_eq!(bbc_due[0].site, "bbc.co.uk");
    assert_eq!(bbc_due[0].capture_count, 1);

    let mut big_body = vec![0u8; 4096];
    blake3::Hasher::new()
        .update(b"incompressible-pack-test")
        .finalize_xof()
        .fill(&mut big_body);
    let c_big = make_capture(
        &key,
        &fleet,
        "https://big.test/page",
        1030,
        "application/octet-stream",
        "binary",
        &big_body,
    );
    let auto_sealed = writer.push(&c_big, 1030).await.unwrap().unwrap();
    assert_eq!(auto_sealed.site, "big.test");
    assert_eq!(auto_sealed.capture_count, 1);
    assert!(auto_sealed.byte_size >= 3000);

    assert!(writer.flush_all(1031).await.unwrap().is_empty());
    assert_eq!(fs::read_dir(&temp_dir).unwrap().count(), 0);
}

#[tokio::test]
async fn end_to_end_multi_peer_same_site_index_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let blobs = open_blob_store(&dir.path().join("blobs"), Duration::from_millis(50))
        .await
        .unwrap();
    let fleet = FleetSecret::generate([1; 32]);
    let catalog = Catalog::open(&dir.path().join("catalog.sqlite"), fleet.network_id).unwrap();
    let index = PackIndex::new(dir.path());
    let parser = parse_program::parse_program(ParseLimits::default());

    let peer_a = SecretKey::generate();
    let peer_b = SecretKey::generate();

    let mut writer_a = PackWriter::new(
        peer_a.clone(),
        fleet.network_id,
        dir.path().join("tmp-a"),
        blobs.clone(),
        PackWriterConfig::default(),
    )
    .unwrap();
    let mut writer_b = PackWriter::new(
        peer_b.clone(),
        fleet.network_id,
        dir.path().join("tmp-b"),
        blobs.clone(),
        PackWriterConfig::default(),
    )
    .unwrap();

    let html_a = b"<!doctype html><html><body><p>Hello from A</p><a href=\"https://other.org/ref\">Ref</a></body></html>";
    let json_a = br#"{"title":"pack","count":2}"#;
    let html_b =
        b"<!doctype html><html><body><p>Hello from B</p><a href=\"/local\">Local</a></body></html>";
    let csv_b = b"name,score\nalice,10\nbob,20\n";
    let html_other = b"<!doctype html><html><body><p>Other site</p></body></html>";

    writer_a
        .push(
            &make_capture(
                &peer_a,
                &fleet,
                "https://example.com/a",
                1_700_000_000,
                "text/html",
                "html",
                html_a,
            ),
            1_700_000_001,
        )
        .await
        .unwrap();
    writer_a
        .push(
            &make_capture(
                &peer_a,
                &fleet,
                "https://example.com/data.json",
                1_700_000_002,
                "application/json",
                "json",
                json_a,
            ),
            1_700_000_003,
        )
        .await
        .unwrap();
    writer_a
        .push(
            &make_capture(
                &peer_a,
                &fleet,
                "https://other.org/",
                1_700_000_004,
                "text/html",
                "html",
                html_other,
            ),
            1_700_000_005,
        )
        .await
        .unwrap();
    writer_b
        .push(
            &make_capture(
                &peer_b,
                &fleet,
                "https://www.example.com/b",
                1_700_000_010,
                "text/html",
                "html",
                html_b,
            ),
            1_700_000_011,
        )
        .await
        .unwrap();
    writer_b
        .push(
            &make_capture(
                &peer_b,
                &fleet,
                "https://example.com/scores.csv",
                1_700_000_012,
                "text/csv",
                "csv",
                csv_b,
            ),
            1_700_000_013,
        )
        .await
        .unwrap();

    let manifests_a = writer_a.flush_all(1_700_000_020).await.unwrap();
    let manifests_b = writer_b.flush_all(1_700_000_021).await.unwrap();
    assert_eq!(manifests_a.len(), 2);
    assert_eq!(manifests_b.len(), 1);

    for m in manifests_a.iter().chain(&manifests_b) {
        assert!(catalog.insert_pack(m).unwrap());
    }

    let example_packs = catalog.packs_for(Some("example.com"), None, None).unwrap();
    assert_eq!(example_packs.len(), 2);
    assert_ne!(example_packs[0].pack_id, example_packs[1].pack_id);
    assert_ne!(example_packs[0].author, example_packs[1].author);

    let other_packs = catalog.packs_for(Some("other.org"), None, None).unwrap();
    assert_eq!(other_packs.len(), 1);

    for m in example_packs.iter().rev().chain(&other_packs) {
        assert!(!index.has_index(m.pack_id));
        let indexed_dir = index
            .ensure_indexed(m, fleet.network_id, &blobs, &parser)
            .await
            .unwrap();
        assert_eq!(
            indexed_dir,
            dir.path()
                .join("packs")
                .join(PARSER_VERSION.to_string())
                .join(m.pack_id.to_hex().as_str())
        );
        assert!(index.has_index(m.pack_id));
        assert_eq!(
            index
                .ensure_indexed(m, fleet.network_id, &blobs, &parser)
                .await
                .unwrap(),
            indexed_dir
        );
    }

    let example_ids: Vec<Hash> = example_packs.iter().map(|m| m.pack_id).collect();
    let paths_for = |table: PackTable| -> Vec<std::path::PathBuf> {
        example_ids
            .iter()
            .map(|&id| index.table_path(id, table))
            .collect()
    };

    assert_eq!(
        count_rows(
            &paths_for(PackTable::Captures),
            &PackTable::Captures.schema()
        ),
        4
    );
    assert_eq!(
        count_rows(
            &paths_for(PackTable::Documents),
            &PackTable::Documents.schema()
        ),
        4
    );
    assert!(count_rows(&paths_for(PackTable::Dom), &PackTable::Dom.schema()) > 0);
    assert_eq!(
        count_rows(&paths_for(PackTable::Links), &PackTable::Links.schema()),
        2
    );
    assert!(count_rows(&paths_for(PackTable::Json), &PackTable::Json.schema()) > 0);
    assert_eq!(
        count_rows(&paths_for(PackTable::Csv), &PackTable::Csv.schema()),
        3
    );

    let mut urls = HashSet::new();
    let mut peers = HashSet::new();
    for path in paths_for(PackTable::Captures) {
        for batch in read_parquet_batches(&path) {
            let url_col = batch
                .column(1)
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap();
            let site_col = batch
                .column(3)
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap();
            let status_col = batch
                .column(10)
                .as_any()
                .downcast_ref::<Int64Array>()
                .unwrap();
            let has_body_col = batch
                .column(13)
                .as_any()
                .downcast_ref::<BooleanArray>()
                .unwrap();
            let peer_col = batch
                .column(20)
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap();
            for row in 0..batch.num_rows() {
                urls.insert(url_col.value(row).to_owned());
                assert_eq!(site_col.value(row), "example.com");
                assert_eq!(status_col.value(row), 200);
                assert!(has_body_col.value(row));
                peers.insert(peer_col.value(row).to_owned());
            }
        }
    }
    assert_eq!(urls.len(), 4);
    assert_eq!(peers.len(), 2);

    let mut link_targets = HashSet::new();
    for path in paths_for(PackTable::Links) {
        for batch in read_parquet_batches(&path) {
            let targets = batch
                .column(4)
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap();
            for row in 0..batch.num_rows() {
                link_targets.insert(targets.value(row).to_owned());
            }
        }
    }
    assert!(link_targets.contains("https://other.org/ref"));
    assert!(link_targets.contains("https://www.example.com/local"));

    let mut doc_texts = Vec::new();
    for path in paths_for(PackTable::Documents) {
        for batch in read_parquet_batches(&path) {
            let texts = batch
                .column(1)
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap();
            for row in 0..batch.num_rows() {
                doc_texts.push(texts.value(row).to_owned());
            }
        }
    }
    assert!(doc_texts.iter().any(|t| t.contains("Hello from A")));
    assert!(doc_texts.iter().any(|t| t.contains("Hello from B")));

    let deleted_id = example_ids[0];
    let kept_id = example_ids[1];
    assert!(
        blobs
            .tags()
            .get(pack_tag(deleted_id))
            .await
            .unwrap()
            .is_some()
    );
    assert!(blobs.blobs().has(deleted_id).await.unwrap());

    index.delete_pack(deleted_id, &blobs).await.unwrap();
    assert!(!index.has_index(deleted_id));
    assert!(!index.pack_dir(deleted_id).exists());
    assert!(
        blobs
            .tags()
            .get(pack_tag(deleted_id))
            .await
            .unwrap()
            .is_none()
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    while blobs.blobs().has(deleted_id).await.unwrap() {
        assert!(
            Instant::now() < deadline,
            "blob was not garbage-collected after delete_pack"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    assert!(index.has_index(kept_id));
    assert!(blobs.tags().get(pack_tag(kept_id)).await.unwrap().is_some());
    assert!(blobs.blobs().has(kept_id).await.unwrap());
}

#[tokio::test]
async fn ensure_indexed_rejects_mismatched_site_network_and_size() {
    let dir = tempfile::tempdir().unwrap();
    let blobs = open_blob_store(&dir.path().join("blobs"), Duration::from_secs(60))
        .await
        .unwrap();
    let index = PackIndex::new(dir.path());
    let parser = parse_program::parse_program(ParseLimits::default());
    let key = SecretKey::generate();
    let fleet = FleetSecret::generate([11; 32]);
    let other_net = [22; 32];

    let mut writer = PackWriter::new(
        key.clone(),
        fleet.network_id,
        dir.path().join("tmp"),
        blobs.clone(),
        PackWriterConfig::default(),
    )
    .unwrap();
    writer
        .push(
            &make_capture(
                &key,
                &fleet,
                "https://example.com/a",
                1_700_000_000,
                "text/html",
                "html",
                b"<h1>A</h1>",
            ),
            1_700_000_001,
        )
        .await
        .unwrap();
    let manifest = writer.flush_all(1_700_000_002).await.unwrap().remove(0);

    let wrong_site = PackManifest::sign(
        &key,
        fleet.network_id,
        manifest.pack_id,
        "evil.test".into(),
        manifest.created_at,
        manifest.min_ts,
        manifest.max_ts,
        manifest.capture_count,
        manifest.byte_size,
    );
    assert!(
        index
            .ensure_indexed(&wrong_site, fleet.network_id, &blobs, &parser)
            .await
            .is_err()
    );
    assert!(!index.has_index(manifest.pack_id));

    let wrong_size = PackManifest::sign(
        &key,
        fleet.network_id,
        manifest.pack_id,
        manifest.site.clone(),
        manifest.created_at,
        manifest.min_ts,
        manifest.max_ts,
        manifest.capture_count,
        manifest.byte_size + 10,
    );
    assert!(
        index
            .ensure_indexed(&wrong_size, fleet.network_id, &blobs, &parser)
            .await
            .is_err()
    );

    let wrong_net_manifest = PackManifest::sign(
        &key,
        other_net,
        manifest.pack_id,
        manifest.site.clone(),
        manifest.created_at,
        manifest.min_ts,
        manifest.max_ts,
        manifest.capture_count,
        manifest.byte_size,
    );
    assert!(
        index
            .ensure_indexed(&wrong_net_manifest, other_net, &blobs, &parser)
            .await
            .is_err()
    );

    index
        .ensure_indexed(&manifest, fleet.network_id, &blobs, &parser)
        .await
        .unwrap();
    assert!(index.has_index(manifest.pack_id));
}
