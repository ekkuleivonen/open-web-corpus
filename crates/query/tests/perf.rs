#[path = "../../test_peer.rs"]
mod test_peer;

use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, UNIX_EPOCH};

use owc_query::{QueryLimits, Value, ask, ask_snapshot};
use owc_store::{
    CaptureRecord, ReadView, Readers, RowsFormat, RowsPolicy, Segment, Store,
    build_missing_rows_with, snapshot,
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

async fn measure_browse(
    dir: &std::path::Path,
    segment: &Segment,
    label: &str,
    sql: &str,
    limits: QueryLimits,
    runs: usize,
) -> Vec<Vec<Value>> {
    let readers = Readers::new();
    let mut timings = Vec::with_capacity(runs);
    let mut ready_timings = Vec::with_capacity(runs);
    let mut rows = Vec::new();
    let mut last_plan = String::new();
    for _ in 0..runs {
        let started = Instant::now();
        let guard = readers.enter();
        let deadline = tokio::time::Instant::now() + limits.time;
        let (_, read) = ReadView::open(dir, segment.clone(), Some(&guard)).unwrap();
        let seg_files = read.ready_files(&guard).unwrap();
        let ready_elapsed = started.elapsed();
        let mut answer = ask_snapshot(vec![seg_files], sql, limits, deadline, guard)
            .await
            .unwrap();
        let mut out = Vec::new();
        while let Some(batch) = answer.next_rows().await {
            out.extend(batch.unwrap());
        }
        let elapsed = started.elapsed();
        timings.push(elapsed);
        ready_timings.push(ready_elapsed);
        last_plan = answer.cost.display();
        rows = out;
    }
    let cold = timings[0];
    let mut warm: Vec<Duration> = timings[1..].to_vec();
    warm.sort_unstable();
    let median_warm = warm[warm.len() / 2];
    ready_timings.sort_unstable();
    let median_ready = ready_timings[ready_timings.len() / 2];
    let scanned_files: Vec<&str> = last_plan
        .lines()
        .filter(|l| l.contains("RowsExec:") || l.contains("DomExec:"))
        .map(str::trim)
        .collect();
    println!(
        "{label}: cold={cold:?} | warm_median={median_warm:?} | ready_files_median={median_ready:?} | rows={} | scans=[{}]",
        rows.len(),
        scanned_files.join("; "),
    );
    rows
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn benchmark_browse_single_url_queries() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let segment = Segment::from_key("example.com");
    let base_ns: i64 = 1_780_000_000_000_000_000;

    let mut html_body = String::from(
        "<html><head><title>Article</title></head><body><nav><a href=\"/home\">Home</a><a href=\"/about\">About</a><a href=\"https://other.example.org/p\">External</a></nav><main><h1>Article Heading</h1>",
    );
    for p in 0..24 {
        html_body.push_str(&format!(
            "<section id=\"s{p}\"><h2>Section {p}</h2><p>Paragraph {p} with representative text content for DOM indexing and text slicing performance benchmarks across multi-range segments.</p><a href=\"/item/{p}\">Item {p}</a></section>"
        ));
    }
    html_body.push_str("</main></body></html>");
    let html_bytes = html_body.as_bytes();

    let mut json_items = Vec::new();
    for k in 0..30 {
        json_items.push(format!(
            "{{\"id\":{k},\"name\":\"item-{k}\",\"tags\":[\"alpha\",\"beta\"],\"price\":{}}}",
            k * 10 + 99
        ));
    }
    let json_body = format!("{{\"items\":[{}]}}", json_items.join(","));
    let json_bytes = json_body.as_bytes();

    let mut csv_body = String::from("id,name,category,value\n");
    for r in 0..30 {
        csv_body.push_str(&format!("{r},row-{r},cat-{},{}\n", r % 5, r * 100));
    }
    let csv_bytes = csv_body.as_bytes();

    let mut html_id = String::new();
    let mut json_id = String::new();
    let mut csv_id = String::new();
    let mut seq = 0i64;

    for chunk in 0..4usize {
        for i in 0..500usize {
            let url = if i < 460 {
                format!("https://example.com/page-{:04}", i % 230)
            } else if i < 480 {
                format!("https://example.com/api/item-{:03}.json", i - 460)
            } else {
                format!("https://example.com/data/table-{:03}.csv", i - 480)
            };
            let observed_at = base_ns + seq * 1_000_000;
            seq += 1;
            let mut record = CaptureRecord::new(&url, observed_at, "bench");
            record.http_status = Some(200);
            let payload = if i < 460 {
                record.media_type = Some("text/html".into());
                record.format = Some("html".into());
                html_bytes
            } else if i < 480 {
                record.media_type = Some("application/json".into());
                record.format = Some("json".into());
                json_bytes
            } else {
                record.media_type = Some("text/csv".into());
                record.format = Some("csv".into());
                csv_bytes
            };
            let stored = store
                .record_response(&segment, record, Some(payload), Some(payload))
                .unwrap();
            if chunk == 2 && i == 42 {
                html_id = owc_store::hex(&stored.capture_id);
            }
            if chunk == 2 && i == 465 {
                json_id = owc_store::hex(&stored.capture_id);
            }
            if chunk == 2 && i == 485 {
                csv_id = owc_store::hex(&stored.capture_id);
            }
        }
        store.finish_index(&segment).unwrap();
    }

    let make_policy = |secs: u64| RowsPolicy {
        stream_bytes: 512 << 10,
        split_bytes: 1 << 20,
        now: Box::new(move || UNIX_EPOCH + Duration::from_secs(secs)),
        ..Default::default()
    };
    let build_started = Instant::now();
    build_missing_rows_with(dir.path(), make_policy(10_000), &AtomicBool::new(false)).unwrap();
    build_missing_rows_with(dir.path(), make_policy(20_000), &AtomicBool::new(false)).unwrap();

    for i in 0..400usize {
        let url = format!("https://example.com/live-{i:04}");
        let observed_at = base_ns + seq * 1_000_000;
        seq += 1;
        let mut record = CaptureRecord::new(&url, observed_at, "bench");
        record.http_status = Some(200);
        record.media_type = Some("text/html".into());
        record.format = Some("html".into());
        store
            .record_response(&segment, record, Some(html_bytes), Some(html_bytes))
            .unwrap();
    }
    build_missing_rows_with(dir.path(), make_policy(20_000), &AtomicBool::new(false)).unwrap();
    for i in 400..500usize {
        let url = format!("https://example.com/live-{i:04}");
        let observed_at = base_ns + seq * 1_000_000;
        seq += 1;
        let mut record = CaptureRecord::new(&url, observed_at, "bench");
        record.http_status = Some(200);
        record.media_type = Some("text/html".into());
        record.format = Some("html".into());
        store
            .record_response(&segment, record, Some(html_bytes), Some(html_bytes))
            .unwrap();
    }
    let build_elapsed = build_started.elapsed();

    let snap = snapshot(dir.path()).unwrap();
    let seg = &snap[0];
    let parquet_files = seg
        .ranges
        .iter()
        .flatten()
        .filter(|f| f.format == RowsFormat::Parquet)
        .count();
    let arrow_files = seg
        .ranges
        .iter()
        .flatten()
        .filter(|f| f.format == RowsFormat::Arrow)
        .count();
    let open_files = seg
        .ranges
        .iter()
        .flatten()
        .filter(|f| matches!(f.format, RowsFormat::Open(_)))
        .count();
    println!(
        "browse corpus: ranges={}, parquet={parquet_files}, arrow={arrow_files}, open={open_files}, parsed_bytes={} KiB, build={build_elapsed:?}",
        seg.ranges.len(),
        seg.parsed_bytes >> 10,
    );
    assert!(seg.ranges.len() > 1);
    assert!(seg.archives.iter().any(|a| a.open() && !a.ready()));

    let limits = QueryLimits::of_this_machine().unwrap();
    let q_timeline = "SELECT capture_id, observed_at, http_status, flagged, flags, redirect_url, media_type, format, response_time, byte_length, has_body, content_sha256, requested_url, peer, fleet_id, lead(content_sha256) OVER (ORDER BY observed_at DESC, capture_id) AS previous_hash FROM captures WHERE site = 'example.com' AND url = 'https://example.com/page-0042' ORDER BY observed_at DESC, capture_id LIMIT 51 OFFSET 0";
    let q_documents = format!(
        "SELECT d.text, d.parse_error FROM captures c JOIN documents d USING (capture_id) WHERE c.site = 'example.com' AND c.capture_id = '{html_id}' LIMIT 1"
    );
    let q_links = format!(
        "SELECT site_of(l.target_host) AS target_site, l.target_url, l.anchor_text FROM captures c JOIN links l USING (capture_id) WHERE c.site = 'example.com' AND c.capture_id = '{html_id}' ORDER BY target_site, l.target_url, l.node_index LIMIT 501"
    );
    let q_dom = format!(
        "SELECT e.node_index, e.depth, e.kind, e.name, e.attributes, substr(e.text, 1, 500) AS text FROM captures c JOIN dom e USING (capture_id) WHERE c.site = 'example.com' AND c.capture_id = '{html_id}' ORDER BY e.node_index LIMIT 101 OFFSET 0"
    );
    let q_json = format!(
        "SELECT e.value_index, e.parent_index, e.path, e.array_indices, e.kind, substr(e.raw, 1, 500) AS raw FROM captures c JOIN json e USING (capture_id) WHERE c.site = 'example.com' AND c.capture_id = '{json_id}' ORDER BY e.value_index LIMIT 101 OFFSET 0"
    );
    let q_csv = format!(
        "SELECT e.row_index, e.cells, substr(e.raw, 1, 500) AS raw FROM captures c JOIN csv e USING (capture_id) WHERE c.site = 'example.com' AND c.capture_id = '{csv_id}' ORDER BY e.row_index LIMIT 101 OFFSET 0"
    );

    let r_timeline = measure_browse(
        dir.path(),
        &segment,
        "browse_timeline",
        q_timeline,
        limits,
        6,
    )
    .await;
    assert_eq!(r_timeline.len(), 8);
    let r_documents = measure_browse(
        dir.path(),
        &segment,
        "browse_documents",
        &q_documents,
        limits,
        6,
    )
    .await;
    assert_eq!(r_documents.len(), 1);
    let r_links = measure_browse(dir.path(), &segment, "browse_links", &q_links, limits, 6).await;
    assert!(!r_links.is_empty());
    let r_dom = measure_browse(dir.path(), &segment, "browse_dom", &q_dom, limits, 6).await;
    assert!(!r_dom.is_empty());
    let r_json = measure_browse(dir.path(), &segment, "browse_json", &q_json, limits, 6).await;
    assert!(!r_json.is_empty());
    let r_csv = measure_browse(dir.path(), &segment, "browse_csv", &q_csv, limits, 6).await;
    assert!(!r_csv.is_empty());
}
