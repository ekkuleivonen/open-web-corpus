#[path = "../../test_peer.rs"]
mod test_peer;

use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, UNIX_EPOCH};

use owc_query::{QueryLimits, Value, ask};
use owc_store::{
    CaptureRecord, Readers, RowsPolicy, Segment, Store, build_missing_rows_with, snapshot,
};

async fn measure(
    dir: &std::path::Path,
    label: &str,
    sql: &str,
    limits: QueryLimits,
) -> Vec<Vec<Value>> {
    let started = Instant::now();
    let mut answer = ask(dir, sql, limits, &Readers::new()).await.unwrap();
    let mut rows = Vec::new();
    while let Some(batch) = answer.next_rows().await {
        rows.extend(batch.unwrap());
    }
    let elapsed = started.elapsed();
    let (out_rows, peak_mem, spills) = answer.cost.measurements();
    let plan = answer.cost.display();
    let join_kind = if plan.contains("HashJoinExec") {
        "HashJoin"
    } else if plan.contains("SortMergeJoinExec") {
        "SortMergeJoin"
    } else {
        "NoJoin"
    };
    println!(
        "{label}: {:?} | rows={} (plan_rows={}) | peak_mem={} KiB | spills={} KiB | {join_kind}",
        elapsed,
        rows.len(),
        out_rows,
        peak_mem >> 10,
        spills >> 10,
    );
    rows
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn benchmark_sql_queries_over_multi_range_corpus() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let segment = Segment::from_key("example.com");
    let base_ns: i64 = 1_780_000_000_000_000_000;
    let body = b"<html><body><nav><a href=\"/home\">Home</a><a href=\"/about\">About</a><a href=\"https://other.example.org/p\">Out</a></nav><main><h1>Title</h1><p>Body paragraph one with some representative text for DOM indexing.</p><p>Second paragraph with another <a href=\"/detail\">link</a> inside main.</p></main></body></html>";
    let urls = 400usize;
    let versions = 5usize;
    let mut sample_id = String::new();
    for version in 0..versions {
        for i in 0..urls {
            let url = format!("https://example.com/page-{i:04}");
            let observed_at = base_ns + (version as i64) * 1_000_000_000 + (i as i64);
            let mut record = CaptureRecord::new(&url, observed_at, "bench");
            let status = match (i + version) % 20 {
                0 => 404,
                1 => 500,
                _ => 200,
            };
            record.http_status = Some(status);
            if status == 500 {
                record.flag = Some("http_error".into());
            }
            let has_body = status == 200;
            if has_body {
                record.media_type = Some("text/html".into());
                record.format = Some("html".into());
            }
            let payload = has_body.then_some(body.as_slice());
            let stored = store
                .record_response(&segment, record, payload, payload)
                .unwrap();
            if version == 2 && i == 42 {
                sample_id = owc_store::hex(&stored.capture_id);
            }
        }
        store.finish_index(&segment).unwrap();
    }
    let build_started = Instant::now();
    let policy = RowsPolicy {
        stream_bytes: 64 << 10,
        split_bytes: 256 << 10,
        now: Box::new(|| UNIX_EPOCH + Duration::from_secs(10_000)),
        ..Default::default()
    };
    build_missing_rows_with(dir.path(), policy, &AtomicBool::new(false)).unwrap();
    let build_elapsed = build_started.elapsed();
    let snap = snapshot(dir.path()).unwrap();
    println!(
        "corpus: {} captures, {} ranges, parsed_bytes={} KiB, build={:?}",
        urls * versions,
        snap[0].ranges.len(),
        snap[0].parsed_bytes >> 10,
        build_elapsed,
    );
    assert!(snap[0].ranges.len() > 1);
    let limits = QueryLimits::of_this_machine().unwrap();
    let tight = QueryLimits {
        memory: (snap[0].parsed_bytes as usize * 5).max(4 << 20),
        ..limits
    };

    let q1 = "SELECT observed_at, http_status FROM captures WHERE url = 'https://example.com/page-0042' ORDER BY observed_at DESC";
    let q2 = "SELECT count(*) FROM captures";
    let q3 = "SELECT http_status, count(*) FROM captures WHERE site = 'example.com' AND observed_at >= '2026-05-28T20:26:42Z' GROUP BY http_status ORDER BY http_status";
    let q4 = "SELECT host, pages, captures FROM hosts WHERE site = 'example.com'";
    let q5 = "SELECT d.capture_id, l.target_url FROM dom d JOIN links l ON d.capture_id = l.capture_id AND l.node_index BETWEEN d.node_index AND d.subtree_end_index WHERE d.name = 'nav' LIMIT 100";
    let q6 = format!(
        "SELECT d.text, d.parse_error FROM captures c JOIN documents d USING (capture_id) WHERE c.site = 'example.com' AND c.capture_id = '{sample_id}' LIMIT 1"
    );
    let q7 = "SELECT c.url, count(*) FROM captures c JOIN dom d USING (capture_id) WHERE c.url = 'https://example.com/page-0042' GROUP BY c.url";

    let r1 = measure(dir.path(), "Q1_url_history", q1, limits).await;
    assert_eq!(r1.len(), versions);
    let r2 = measure(dir.path(), "Q2_count_all", q2, limits).await;
    assert_eq!(r2, vec![vec![Value::Integer((urls * versions) as i64)]]);
    let r3 = measure(dir.path(), "Q3_time_group_by", q3, limits).await;
    assert!(!r3.is_empty());
    let r4 = measure(dir.path(), "Q4_hosts", q4, limits).await;
    assert_eq!(r4.len(), 1);
    let r5 = measure(dir.path(), "Q5_dom_links_subtree", q5, limits).await;
    assert_eq!(r5.len(), 100);
    let r6 = measure(dir.path(), "Q6_document_text_by_id", &q6, limits).await;
    assert_eq!(r6.len(), 1);
    let r7 = measure(dir.path(), "Q7_url_dom_join_tight_mem", q7, tight).await;
    assert_eq!(r7.len(), 1);
    let total_capture_files = snap[0]
        .ranges
        .iter()
        .flatten()
        .filter(|f| f.table == owc_store::RowsTable::Captures)
        .count();
    let plan_q1 = ask(dir.path(), q1, limits, &Readers::new())
        .await
        .unwrap()
        .cost
        .display();
    let scanned_files: usize = plan_q1
        .split("files=")
        .nth(1)
        .and_then(|rest| rest.split(',').next())
        .and_then(|n| n.parse().ok())
        .expect("RowsExec displays file count");
    assert!(
        scanned_files < total_capture_files / 2,
        "expected range pruning to skip most capture files ({scanned_files} of {total_capture_files}):\n{plan_q1}"
    );
    let plan_q7 = ask(dir.path(), q7, tight, &Readers::new())
        .await
        .unwrap()
        .cost
        .display();
    assert!(plan_q7.contains("HashJoinExec"), "{plan_q7}");
}
