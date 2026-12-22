mod fixture;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use owc_parse::{Format, parse};
use owc_query::{QueryLimits, Value, ask};
use owc_store::{
    CaptureRecord, Readers, RowsBuilder, RowsFile, RowsPolicy, RowsTable, Segment, Store,
    build_missing_rows,
};
use url::Url;

const WRITE_AGAIN: &str = "OWC_WRITE_ANSWERS";

#[path = "../../query_cases.rs"]
mod query_cases;
use query_cases::{FETCHES, QUESTIONS, UNSEALED, record};

fn store_with_one_open_capture(dir: &Path) {
    fixture::keys(dir);
    let mut store = Store::open(dir).unwrap();
    let mut segments = Vec::new();
    for fetch in FETCHES {
        segments.push(record(&mut store, fetch));
    }
    segments.dedup();
    for segment in &segments {
        store.finish_index(segment).unwrap();
    }
    build_missing_rows(dir, &AtomicBool::new(false)).unwrap();
    record(&mut store, &UNSEALED);
}

async fn whole(data: &Path, question: &str) -> Result<(Vec<String>, Vec<Vec<Value>>), String> {
    let mut answer = ask(
        data,
        question,
        QueryLimits::of_this_machine().unwrap(),
        &Readers::new(),
    )
    .await?;
    let mut rows = Vec::new();
    while let Some(batch) = answer.next_rows().await {
        rows.extend(batch?);
    }
    Ok((answer.columns, rows))
}

fn rendered(question: &str, columns: &[String], rows: &[Vec<Value>]) -> String {
    let mut text = format!("> {question}\n{}\n", columns.join(" | "));
    for row in rows {
        let cells: Vec<String> = row
            .iter()
            .map(|cell| match cell {
                Value::Null => "NULL".to_owned(),
                Value::Integer(number) => number.to_string(),
                Value::Float(number) => format!("{number:?}"),
                Value::Boolean(truth) => truth.to_string(),
                Value::Text(text) => format!("{text:?}"),
            })
            .collect();
        text.push_str(&cells.join(" | "));
        text.push('\n');
    }
    text
}

fn kept_file() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("answers.txt")
}

#[tokio::test]
async fn questions_over_a_small_store_give_the_kept_answers() {
    let dir = tempfile::tempdir().unwrap();
    store_with_one_open_capture(dir.path());
    let mut all = Vec::new();
    for question in QUESTIONS {
        let (columns, rows) = whole(dir.path(), question).await.unwrap();
        all.push(rendered(question, &columns, &rows));
    }
    let all = all.join("\n");
    if std::env::var_os(WRITE_AGAIN).is_some() {
        fs::write(kept_file(), &all).unwrap();
        return;
    }
    let kept = fs::read_to_string(kept_file()).unwrap_or_default();
    assert!(
        kept == all,
        "the answers changed; if that is meant, run `make query-answers` and read the diff\n\n{all}"
    );
}

#[tokio::test]
async fn a_store_with_nothing_sealed_answers_with_no_rows() {
    let dir = tempfile::tempdir().unwrap();
    for question in [
        "SELECT host, url FROM captures",
        "SELECT * FROM captures ORDER BY url",
        "SELECT * FROM hosts",
        "SELECT * FROM documents",
        "SELECT * FROM dom",
        "SELECT * FROM links",
        "SELECT * FROM json",
        "SELECT * FROM csv",
    ] {
        let (_, rows) = whole(dir.path(), question).await.unwrap();
        assert!(rows.is_empty(), "{question}");
    }
}

#[tokio::test]
async fn only_questions_are_answered() {
    let dir = tempfile::tempdir().unwrap();
    store_with_one_open_capture(dir.path());
    let outside = dir.path().join("outside.csv");
    fs::write(&outside, "secret\n").unwrap();
    let outside = outside.display();
    for statement in [
        format!("CREATE EXTERNAL TABLE stolen STORED AS CSV LOCATION '{outside}'"),
        format!("SELECT * FROM '{outside}'"),
        "CREATE TABLE copied AS SELECT * FROM captures".to_owned(),
        "INSERT INTO captures (url) VALUES ('https://example.com/forged')".to_owned(),
        format!("COPY (SELECT * FROM captures) TO '{outside}'"),
        "SET datafusion.execution.batch_size = 1".to_owned(),
    ] {
        assert!(
            whole(dir.path(), &statement).await.is_err(),
            "{statement} was not refused"
        );
    }
    assert_eq!(
        fs::read_to_string(dir.path().join("outside.csv")).unwrap(),
        "secret\n"
    );
}

#[tokio::test]
async fn link_targets_can_be_grouped_by_site_without_exposing_the_suffix_helper() {
    let dir = tempfile::tempdir().unwrap();
    let sql = "SELECT site_of(host), site_of('shop.example.com') FROM (VALUES ('a.b.co.uk'), ('static.github.io'), (NULL)) AS targets(host)";
    let (_, rows) = whole(dir.path(), sql).await.unwrap();
    assert_eq!(
        rows,
        [
            Value::Text("b.co.uk".into()),
            Value::Text("github.io".into()),
            Value::Null
        ]
        .map(|site| vec![site, Value::Text("example.com".into())])
    );
    assert!(
        whole(dir.path(), "SELECT suffix_of('shop.example.com')")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_chunk_in_another_sites_segment_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    store_with_one_open_capture(dir.path());
    let segments = dir.path().join("parts");
    let chunk = fs::read_dir(segments.join(Segment::from_key("example.org").dir()))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "offsets")
        })
        .unwrap();
    fs::rename(
        &chunk,
        segments
            .join(Segment::from_key("example.com").dir())
            .join(chunk.file_name().unwrap()),
    )
    .unwrap();
    let answer = whole(dir.path(), "SELECT url, site FROM captures").await;
    assert!(answer.is_err(), "{answer:?}");
}

#[tokio::test]
async fn a_missing_batch_is_an_error_not_a_smaller_answer() {
    let dir = tempfile::tempdir().unwrap();
    store_with_one_open_capture(dir.path());
    let sql = "SELECT count(*) FROM dom";
    let (_, rows) = whole(dir.path(), sql).await.unwrap();
    assert_ne!(rows[0][0], Value::Integer(0));
    let files = owc_store::snapshot(dir.path()).unwrap();
    fs::remove_file(
        &files[0].ranges[0]
            .iter()
            .find(|f| f.table == RowsTable::Dom)
            .unwrap()
            .path,
    )
    .unwrap();
    let error = whole(dir.path(), sql).await.unwrap_err();
    assert!(error.contains("dom.arrows"), "{error}");
    fs::remove_dir_all(dir.path().join("parts")).unwrap();
    let error = whole(dir.path(), sql).await.unwrap_err();
    assert!(error.contains("missing archive"), "{error}");
}

#[tokio::test]
async fn out_of_order_and_repeated_projections_keep_columns_in_requested_order() {
    let dir = tempfile::tempdir().unwrap();
    store_with_one_open_capture(dir.path());
    let (_, natural) = whole(
        dir.path(),
        "SELECT node_index, target_host FROM links ORDER BY node_index, target_host",
    )
    .await
    .unwrap();
    let (_, reordered) = whole(
        dir.path(),
        "SELECT target_host, node_index, target_host AS again FROM links ORDER BY node_index, target_host",
    )
    .await
    .unwrap();
    let expected: Vec<Vec<Value>> = natural
        .into_iter()
        .map(|row| vec![row[1].clone(), row[0].clone(), row[1].clone()])
        .collect();
    assert!(!expected.is_empty());
    assert_eq!(reordered, expected);
}

fn separate_files(dir: &Path, table: RowsTable) -> Vec<RowsFile> {
    let builder = RowsBuilder::start_with(
        dir.to_owned(),
        Readers::new(),
        RowsPolicy {
            stream_bytes: 1,
            ..Default::default()
        },
        |error| panic!("{error}"),
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !builder.is_waiting() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    owc_store::snapshot(dir)
        .unwrap()
        .remove(0)
        .ranges
        .remove(0)
        .into_iter()
        .filter(|file| file.table == table)
        .collect()
}

#[tokio::test]
async fn rows_tables_stream_across_many_chunks_and_honor_limit() {
    let dir = tempfile::tempdir().unwrap();
    fixture::keys(dir.path());
    let mut store = Store::open(dir.path()).unwrap();
    let segment = Segment::from_key("example.com");
    for n in 0..6 {
        let mut record = CaptureRecord::new(
            &format!("https://example.com/{n}.csv"),
            1_780_000_000_000_000_000 + n,
            "crawl-1",
        );
        record.http_status = Some(200);
        record.media_type = Some("text/csv".to_owned());
        record.format = Some("csv".to_owned());
        let body = format!("row{n},\"v, {n}\"\n");
        store
            .record_response(
                &segment,
                record,
                Some(body.as_bytes()),
                Some(body.as_bytes()),
            )
            .unwrap();
        store.finish_index(&segment).unwrap();
    }
    let files = separate_files(dir.path(), RowsTable::Csv);
    assert_eq!(files.len(), 6);
    let (_, counted) = whole(dir.path(), "SELECT count(*) FROM csv").await.unwrap();
    assert_eq!(counted, vec![vec![Value::Integer(6)]]);
    for file in &files[4..] {
        fs::write(&file.path, vec![0; file.bytes as usize]).unwrap();
    }
    let (_, limited) = whole(dir.path(), "SELECT cells FROM csv LIMIT 1")
        .await
        .unwrap();
    assert_eq!(limited.len(), 1);
    assert!(whole(dir.path(), "SELECT cells FROM csv").await.is_err());
}

#[tokio::test]
async fn documents_decodes_charset_and_skips_chunk_when_text_is_not_selected() {
    let dir = tempfile::tempdir().unwrap();
    fixture::keys(dir.path());
    let mut store = Store::open(dir.path()).unwrap();
    let segment = Segment::from_key("example.com");
    let mut plain = CaptureRecord::new(
        "https://example.com/cafe.txt",
        1_780_000_000_000_000_000,
        "crawl-1",
    );
    plain.http_status = Some(200);
    plain.media_type = Some("text/plain".to_owned());
    plain.format = Some("unparsed".to_owned());
    plain.response_headers = vec![owc_store::header(
        b"Content-Type",
        b"text/plain; charset=windows-1252",
    )];
    store
        .record_response(&segment, plain, Some(b"caf\xE9"), Some(b"caf\xE9"))
        .unwrap();
    let mut broken = CaptureRecord::new(
        "https://example.com/bad.xml",
        1_780_000_000_000_000_001,
        "crawl-1",
    );
    broken.http_status = Some(200);
    broken.media_type = Some("application/xml".to_owned());
    broken.format = Some("xml".to_owned());
    store
        .record_response(&segment, broken, Some(b"<a><b>"), Some(b"<a><b>"))
        .unwrap();
    let chunk_name = store.finish_index(&segment).unwrap().unwrap();
    build_missing_rows(dir.path(), &AtomicBool::new(false)).unwrap();

    let (_, rows) = whole(
        dir.path(),
        "SELECT parse_error, text, text AS again FROM documents ORDER BY text",
    )
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            vec![
                Value::Text("document_malformed".to_owned()),
                Value::Text("<a><b>".to_owned()),
                Value::Text("<a><b>".to_owned()),
            ],
            vec![
                Value::Null,
                Value::Text("café".to_owned()),
                Value::Text("café".to_owned()),
            ],
        ]
    );

    let chunk = dir
        .path()
        .join("parts")
        .join(Segment::from_key("example.com").dir())
        .join(chunk_name);
    fs::write(&chunk, b"damaged").unwrap();

    let (_, counted) = whole(dir.path(), "SELECT count(*) FROM documents")
        .await
        .unwrap();
    assert_eq!(counted, vec![vec![Value::Integer(2)]]);
    let (_, errors) = whole(
        dir.path(),
        "SELECT parse_error FROM documents WHERE parse_error IS NOT NULL",
    )
    .await
    .unwrap();
    assert_eq!(
        errors,
        vec![vec![Value::Text("document_malformed".to_owned())]]
    );
    assert!(
        whole(dir.path(), "SELECT text FROM documents")
            .await
            .is_err()
    );
}

fn page_address(number: usize) -> String {
    format!("https://example.com/{number}")
}

fn store_with_pages(dir: &Path, pages: &[String]) {
    fixture::keys(dir);
    let mut store = Store::open(dir).unwrap();
    let segment = Segment::from_key("example.com");
    for (number, page) in pages.iter().enumerate() {
        let second = i64::try_from(number).unwrap();
        let at = 1_780_000_000_000_000_000 + second * 1_000_000_000;
        let mut record = CaptureRecord::new(&page_address(number), at, "crawl-1");
        record.http_status = Some(200);
        record.media_type = Some("text/html".to_owned());
        record.format = Some("html".to_owned());
        store
            .record_response(
                &segment,
                record,
                Some(page.as_bytes()),
                Some(page.as_bytes()),
            )
            .unwrap();
    }
    store.finish_index(&segment).unwrap();
    build_missing_rows(dir, &AtomicBool::new(false)).unwrap();
}

fn parsed_texts(number: usize, page: &str) -> Vec<(Option<String>, String)> {
    let address = Url::parse(&page_address(number)).unwrap();
    let dom = parse(page.as_bytes(), Format::Html, Some("text/html"), &address)
        .unwrap()
        .dom
        .unwrap();
    dom.nodes
        .iter()
        .map(|node| (node.name.clone(), dom.text_of(node.node_index).to_owned()))
        .collect()
}

#[tokio::test]
async fn every_node_has_the_text_the_parser_gave_it() {
    let blocks: String = (0..3000)
        .map(|number| format!("<h2>Café 😀 {number}</h2><p>naïve<span></span>{number} ünï</p>"))
        .collect();
    let pages = vec![blocks, "<p>é</p><b></b>😀".to_owned()];
    let dir = tempfile::tempdir().unwrap();
    store_with_pages(dir.path(), &pages);
    let mut every = Vec::new();
    let mut headings = Vec::new();
    for (number, page) in pages.iter().enumerate() {
        for (node, (name, text)) in parsed_texts(number, page).into_iter().enumerate() {
            let address = Value::Text(page_address(number));
            let node = Value::Integer(i64::try_from(node).unwrap());
            let text = Value::Text(text);
            if name.as_deref() == Some("h2") {
                headings.push(vec![address.clone(), node.clone(), text.clone()]);
            }
            every.push(vec![address, text.clone(), node, text]);
        }
    }
    assert!(every.len() > 2 * 8192);
    let (_, rows) = whole(
        dir.path(),
        "SELECT c.url, d.text, d.node_index, d.text AS again FROM dom d JOIN captures c USING (capture_id) ORDER BY c.url, d.node_index",
    )
    .await
    .unwrap();
    assert!(rows == every, "the text of some node differs");
    let (_, rows) = whole(
        dir.path(),
        "SELECT c.url, d.node_index, d.text FROM dom d JOIN captures c USING (capture_id) WHERE d.name = 'h2' ORDER BY c.url, d.node_index",
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 3000);
    assert!(rows == headings, "the text of some heading differs");
    let (_, rows) = whole(dir.path(), "SELECT count(*) FROM dom").await.unwrap();
    assert_eq!(
        rows,
        [[Value::Integer(i64::try_from(every.len()).unwrap())]]
    );
}

#[tokio::test]
async fn documents_refuses_a_rows_folder_that_does_not_match_its_chunk() {
    let dir = tempfile::tempdir().unwrap();
    fixture::keys(dir.path());
    let mut store = Store::open(dir.path()).unwrap();
    let segment = Segment::from_key("example.com");
    for (n, body) in [(1, b"first".as_slice()), (2, b"second".as_slice())] {
        let mut record = CaptureRecord::new(
            &format!("https://example.com/{n}.txt"),
            1_780_000_000_000_000_000 + n,
            "crawl-1",
        );
        record.http_status = Some(200);
        record.media_type = Some("text/plain".to_owned());
        record.format = Some("unparsed".to_owned());
        store
            .record_response(&segment, record, Some(body), Some(body))
            .unwrap();
        store.finish_index(&segment).unwrap();
    }
    let files = separate_files(dir.path(), RowsTable::Documents);
    fs::copy(&files[1].path, &files[0].path).unwrap();
    assert!(
        whole(dir.path(), "SELECT text FROM documents")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn documents_stops_before_reading_later_chunks_under_limit() {
    let dir = tempfile::tempdir().unwrap();
    fixture::keys(dir.path());
    let mut store = Store::open(dir.path()).unwrap();
    let segment = Segment::from_key("example.com");
    let mut chunks = Vec::new();
    for n in 0..6 {
        let mut record = CaptureRecord::new(
            &format!("https://example.com/{n}.txt"),
            1_780_000_000_000_000_000 + n,
            "crawl-1",
        );
        record.http_status = Some(200);
        record.media_type = Some("text/plain".to_owned());
        record.format = Some("unparsed".to_owned());
        let body = format!("document {n}");
        store
            .record_response(
                &segment,
                record,
                Some(body.as_bytes()),
                Some(body.as_bytes()),
            )
            .unwrap();
        let name = store.finish_index(&segment).unwrap().unwrap();
        chunks.push(
            dir.path()
                .join("parts")
                .join(Segment::from_key("example.com").dir())
                .join(name),
        );
    }
    build_missing_rows(dir.path(), &AtomicBool::new(false)).unwrap();
    fs::write(&chunks[4], b"damaged").unwrap();
    fs::write(&chunks[5], b"damaged").unwrap();
    let (_, limited) = whole(dir.path(), "SELECT text FROM documents LIMIT 1")
        .await
        .unwrap();
    assert_eq!(limited.len(), 1);
    assert!(
        whole(dir.path(), "SELECT text FROM documents")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn the_text_of_a_deep_page_comes_in_batches_of_bounded_size() {
    let depth = 400;
    let text = "é".repeat(40_000);
    let page = format!("{}{text}{}", "<div>".repeat(depth), "</div>".repeat(depth));
    let dir = tempfile::tempdir().unwrap();
    store_with_pages(dir.path(), &[page]);
    for question in [
        "SELECT text FROM dom",
        "SELECT text FROM dom WHERE name = 'div'",
    ] {
        let mut answer = ask(
            dir.path(),
            question,
            QueryLimits::of_this_machine().unwrap(),
            &Readers::new(),
        )
        .await
        .unwrap();
        let mut whole_text = 0;
        while let Some(batch) = answer.next_rows().await {
            let mut bytes = 0;
            for row in batch.unwrap() {
                if let [Value::Text(row)] = row.as_slice() {
                    bytes += row.len();
                }
            }
            assert!(bytes <= 4 << 20, "{question}: {bytes} bytes in one batch");
            whole_text += bytes;
        }
        assert!(whole_text >= depth * text.len(), "{question}");
    }
}

#[tokio::test]
async fn browser_captures_expose_method_and_browser_and_keep_rendered_utf8_text() {
    let dir = tempfile::tempdir().unwrap();
    fixture::keys(dir.path());
    let mut store = Store::open(dir.path()).unwrap();
    let segment = Segment::from_key("example.com");

    let mut rendered = CaptureRecord::new(
        "https://example.com/rendered",
        1_780_000_000_000_000_000,
        "crawl-1",
    );
    rendered.fetch_method = "browser".to_owned();
    rendered.fetch_browser = Some("HeadlessChrome/159.0.8154.112".to_owned());
    rendered.http_status = Some(200);
    rendered.media_type = Some("text/html".to_owned());
    rendered.format = Some("html".to_owned());
    rendered.response_headers = vec![
        owc_store::header(b"content-encoding", b"gzip"),
        owc_store::header(b"content-type", b"text/html; charset=windows-1252"),
    ];
    let html = "<h1>Café</h1>".as_bytes();
    store
        .record_response(&segment, rendered, Some(html), Some(html))
        .unwrap();

    let mut plain = CaptureRecord::new(
        "https://example.com/plain",
        1_780_000_000_000_000_001,
        "crawl-1",
    );
    plain.http_status = Some(200);
    plain.media_type = Some("text/html".to_owned());
    plain.format = Some("html".to_owned());
    let plain_html = b"<p>plain</p>";
    store
        .record_response(&segment, plain, Some(plain_html), Some(plain_html))
        .unwrap();

    store.finish_index(&segment).unwrap();
    build_missing_rows(dir.path(), &AtomicBool::new(false)).unwrap();

    let expected = vec![
        vec![
            Value::Text("https://example.com/plain".to_owned()),
            Value::Text("http".to_owned()),
            Value::Null,
        ],
        vec![
            Value::Text("https://example.com/rendered".to_owned()),
            Value::Text("browser".to_owned()),
            Value::Text("HeadlessChrome/159.0.8154.112".to_owned()),
        ],
    ];

    let (_, rows) = whole(
        dir.path(),
        "SELECT url, fetch_method, fetch_browser FROM captures ORDER BY url",
    )
    .await
    .unwrap();
    assert_eq!(rows, expected);

    let (_, page_rows) = whole(
        dir.path(),
        "SELECT url, fetch_method, fetch_browser FROM pages ORDER BY url",
    )
    .await
    .unwrap();
    assert_eq!(page_rows, expected);

    let (_, docs) = whole(
        dir.path(),
        "SELECT d.text FROM documents d JOIN captures c USING (capture_id) WHERE c.fetch_method = 'browser'",
    )
    .await
    .unwrap();
    assert_eq!(docs, vec![vec![Value::Text("<h1>Café</h1>".to_owned())]]);

    let (_, headings) = whole(
        dir.path(),
        "SELECT d.text FROM dom d JOIN captures c USING (capture_id) WHERE c.fetch_method = 'browser' AND d.name = 'h1'",
    )
    .await
    .unwrap();
    assert_eq!(headings, vec![vec![Value::Text("Café".to_owned())]]);
}

#[tokio::test]
async fn corrupt_parquet_captures_footer_fails_count_instead_of_returning_zero() {
    let dir = tempfile::tempdir().unwrap();
    fixture::keys(dir.path());
    let mut store = Store::open(dir.path()).unwrap();
    let segment = Segment::from_key("example.com");
    for i in 0..8 {
        let mut record = CaptureRecord::new(&format!("https://example.com/p{i}"), i + 1, "c1");
        record.http_status = Some(200);
        record.format = Some("html".into());
        let body = b"<p>hello</p>";
        store
            .record_response(&segment, record, Some(body), Some(body))
            .unwrap();
    }
    store.finish_index(&segment).unwrap();
    let policy = RowsPolicy {
        stream_bytes: 1,
        ..Default::default()
    };
    owc_store::build_missing_rows_with(dir.path(), policy, &AtomicBool::new(false)).unwrap();
    let snap = owc_store::snapshot(dir.path()).unwrap();
    let cap_file = snap[0]
        .ranges
        .iter()
        .flatten()
        .find(|f| f.table == RowsTable::Captures && f.format == owc_store::RowsFormat::Parquet)
        .unwrap();
    let original_len = fs::metadata(&cap_file.path).unwrap().len();
    fs::write(&cap_file.path, vec![0u8; original_len as usize]).unwrap();
    let error = whole(dir.path(), "SELECT count(*) FROM captures")
        .await
        .unwrap_err();
    assert!(!error.is_empty());
}

#[tokio::test]
async fn range_pruning_row_group_pruning_filtered_documents_and_join_selection_match_unpruned() {
    let dir = tempfile::tempdir().unwrap();
    fixture::keys(dir.path());
    let mut store = Store::open(dir.path()).unwrap();
    let segment = Segment::from_key("example.com");
    let mut target_id = String::new();
    for i in 0..40 {
        let url = format!("https://example.com/item-{i:02}");
        let mut record = CaptureRecord::new(&url, 1_780_000_000_000_000_000 + i, "c1");
        record.http_status = Some(if i % 5 == 0 { 404 } else { 200 });
        record.format = Some("html".into());
        let body = format!("<h1>Page {i}</h1><a href='/next/{i}'>link</a>");
        let stored = store
            .record_response(
                &segment,
                record,
                Some(body.as_bytes()),
                Some(body.as_bytes()),
            )
            .unwrap();
        if i == 17 {
            target_id = owc_store::hex(&stored.capture_id);
        }
    }
    store.finish_index(&segment).unwrap();
    let policy = RowsPolicy {
        stream_bytes: 1,
        split_bytes: 8 << 10,
        ..Default::default()
    };
    owc_store::build_missing_rows_with(dir.path(), policy, &AtomicBool::new(false)).unwrap();
    let snap = owc_store::snapshot(dir.path()).unwrap();
    assert!(snap[0].ranges.len() > 2, "expected multiple ranges");
    let total_cap_files = snap[0]
        .ranges
        .iter()
        .flatten()
        .filter(|f| f.table == RowsTable::Captures)
        .count();

    let limits = QueryLimits::of_this_machine().unwrap();
    let q_url = "SELECT url, http_status FROM captures WHERE url = 'https://example.com/item-17'";
    let ans_url = ask(dir.path(), q_url, limits, &Readers::new())
        .await
        .unwrap();
    let plan_url = ans_url.cost.display();
    let scanned: usize = plan_url
        .split("files=")
        .nth(1)
        .and_then(|r| r.split(',').next())
        .and_then(|n| n.parse().ok())
        .expect("RowsExec displays file count");
    assert!(
        scanned < total_cap_files,
        "expected range pruning ({scanned} of {total_cap_files}):\n{plan_url}"
    );
    let (_, rows_url) = whole(dir.path(), q_url).await.unwrap();
    assert_eq!(
        rows_url,
        vec![vec![
            Value::Text("https://example.com/item-17".into()),
            Value::Integer(200),
        ]]
    );

    let (_, rows_404) = whole(
        dir.path(),
        "SELECT count(*) FROM captures WHERE http_status = 404",
    )
    .await
    .unwrap();
    assert_eq!(rows_404, vec![vec![Value::Integer(8)]]);

    let (_, rows_doc) = whole(
        dir.path(),
        &format!("SELECT text FROM documents WHERE capture_id = '{target_id}'"),
    )
    .await
    .unwrap();
    assert_eq!(
        rows_doc,
        vec![vec![Value::Text(
            "<h1>Page 17</h1><a href='/next/17'>link</a>".into()
        )]]
    );

    let join_sql = "SELECT c.url, count(*) FROM captures c JOIN dom d USING (capture_id) WHERE c.url = 'https://example.com/item-17' GROUP BY c.url";
    let fast_join = ask(dir.path(), join_sql, limits, &Readers::new())
        .await
        .unwrap();
    assert!(
        fast_join.cost.display().contains("HashJoinExec"),
        "{}",
        fast_join.cost.display()
    );
    let tiny = QueryLimits {
        memory: 1,
        ..limits
    };
    let spill_join = ask(dir.path(), join_sql, tiny, &Readers::new())
        .await
        .unwrap();
    assert!(
        spill_join.cost.display().contains("SortMergeJoinExec"),
        "{}",
        spill_join.cost.display()
    );
}

#[tokio::test]
async fn bloom_pruning_lazy_dom_and_damage_checks_hold_with_cache_and_open_chunk() {
    use std::time::{Duration, UNIX_EPOCH};

    let dir = tempfile::tempdir().unwrap();
    fixture::keys(dir.path());
    let mut store = Store::open(dir.path()).unwrap();
    let segment = Segment::from_key("example.com");
    let mut target_id = String::new();
    let mut big_html = String::from("<html><body>");
    for n in 0..4_500 {
        big_html.push_str(&format!("<p>paragraph {n}</p>"));
    }
    big_html.push_str("<footer>TrailingFooter</footer></body></html>");

    for i in 0..300 {
        let url = format!("https://example.com/p-{i:03}");
        let mut record = CaptureRecord::new(&url, 1_780_000_000_000_000_000 + i, "c1");
        record.http_status = Some(200);
        record.format = Some("html".into());
        let body = if i == 50 {
            big_html.clone()
        } else {
            format!("<h1>Page {i}</h1><a href='/next/{i}'>link</a>")
        };
        let stored = store
            .record_response(
                &segment,
                record,
                Some(body.as_bytes()),
                Some(body.as_bytes()),
            )
            .unwrap();
        if i == 25 {
            target_id = owc_store::hex(&stored.capture_id);
        }
    }
    store.finish_index(&segment).unwrap();

    let policy = |secs: u64| RowsPolicy {
        split_bytes: 320 << 10,
        now: Box::new(move || UNIX_EPOCH + Duration::from_secs(secs)),
        ..Default::default()
    };
    owc_store::build_missing_rows_with(dir.path(), policy(10_000), &AtomicBool::new(false))
        .unwrap();
    owc_store::build_missing_rows_with(dir.path(), policy(20_000), &AtomicBool::new(false))
        .unwrap();

    let snap = owc_store::snapshot(dir.path()).unwrap();
    assert!(snap[0].ranges.len() > 2);
    for table in [RowsTable::Captures, RowsTable::Links, RowsTable::Documents] {
        assert!(
            snap[0]
                .ranges
                .iter()
                .flatten()
                .any(|f| f.table == table && f.format == owc_store::RowsFormat::Parquet),
            "expected {table:?} to seal to Parquet below 32 MiB: {:?}",
            snap[0].ranges
        );
    }

    let limits = QueryLimits::of_this_machine().unwrap();
    let total_cap_files = snap[0]
        .ranges
        .iter()
        .flatten()
        .filter(|f| f.table == RowsTable::Captures)
        .count();
    let q_id = format!("SELECT url FROM captures WHERE capture_id = '{target_id}'");
    let ans_id = ask(dir.path(), &q_id, limits, &Readers::new())
        .await
        .unwrap();
    let plan_id = ans_id.cost.display();
    let scanned_id: usize = plan_id
        .split("files=")
        .nth(1)
        .and_then(|r| r.split(',').next())
        .and_then(|n| n.parse().ok())
        .expect("RowsExec displays file count");
    assert!(
        scanned_id < total_cap_files,
        "expected Bloom pruning ({scanned_id} of {total_cap_files}):\n{plan_id}"
    );
    let (_, rows_id) = whole(dir.path(), &q_id).await.unwrap();
    assert_eq!(
        rows_id,
        vec![vec![Value::Text("https://example.com/p-025".into())]]
    );

    let (_, footer) = whole(dir.path(), "SELECT text FROM dom WHERE name = 'footer'")
        .await
        .unwrap();
    assert_eq!(footer, vec![vec![Value::Text("TrailingFooter".into())]]);

    let (_, headings) = whole(dir.path(), "SELECT text FROM dom WHERE name = 'h1'")
        .await
        .unwrap();
    assert_eq!(headings.len(), 299);

    let cap_file = snap[0]
        .ranges
        .iter()
        .flatten()
        .find(|f| f.table == RowsTable::Captures && f.format == owc_store::RowsFormat::Parquet)
        .unwrap()
        .clone();
    let saved_cap = fs::read(&cap_file.path).unwrap();
    let meta = owc_store::parquet_metadata(&cap_file).unwrap().unwrap();
    let bf_offset = meta
        .metadata()
        .row_group(0)
        .column(0)
        .bloom_filter_offset()
        .expect("capture_id Bloom filter present") as usize;
    let mut bad_bloom = saved_cap.clone();
    for b in &mut bad_bloom[bf_offset..bf_offset + 16] {
        *b ^= 0xff;
    }
    let tmp = cap_file.path.with_extension("corrupt");
    fs::write(&tmp, &bad_bloom).unwrap();
    fs::rename(&tmp, &cap_file.path).unwrap();
    let missing_q = "SELECT url FROM captures WHERE capture_id = '0000000000000000000000000000000000000000000000000000000000000000'";
    assert!(
        whole(dir.path(), missing_q).await.is_err(),
        "damaged Bloom filter header must fail loudly"
    );

    let mut bad_footer = saved_cap.clone();
    let len = bad_footer.len();
    for b in &mut bad_footer[len - 16..] {
        *b = 0;
    }
    fs::write(&tmp, &bad_footer).unwrap();
    fs::rename(&tmp, &cap_file.path).unwrap();
    assert!(
        whole(dir.path(), missing_q).await.is_err(),
        "damaged Parquet footer must fail loudly even after cache warm"
    );
    fs::write(&tmp, &saved_cap).unwrap();
    fs::rename(&tmp, &cap_file.path).unwrap();

    for i in 0..4 {
        let url = format!("https://example.com/open-{i}");
        let mut record = CaptureRecord::new(&url, 1_780_000_001_000_000_000 + i, "c2");
        record.http_status = Some(200);
        record.format = Some("html".into());
        let body = format!("<p>open {i}</p>");
        store
            .record_response(
                &segment,
                record,
                Some(body.as_bytes()),
                Some(body.as_bytes()),
            )
            .unwrap();
    }
    owc_store::build_missing_rows_with(dir.path(), policy(20_000), &AtomicBool::new(false))
        .unwrap();
    let mut extra_record = CaptureRecord::new(
        "https://example.com/open-tail",
        1_780_000_002_000_000_000,
        "c2",
    );
    extra_record.http_status = Some(200);
    extra_record.format = Some("html".into());
    store
        .record_response(
            &segment,
            extra_record,
            Some(b"<p>tail</p>"),
            Some(b"<p>tail</p>"),
        )
        .unwrap();

    let readers = Readers::new();
    let guard = readers.enter();
    let (_, view) = owc_store::ReadView::open(dir.path(), segment.clone(), Some(&guard)).unwrap();
    let seg_files = view.ready_files(&guard).unwrap();
    let open_archive = seg_files
        .archives
        .iter()
        .find(|a| a.open() && !a.ready())
        .expect("unfinished open chunk")
        .archive
        .path
        .clone();
    let deadline = tokio::time::Instant::now() + limits.time;
    let mut ans = owc_query::ask_snapshot(
        vec![seg_files],
        "SELECT count(*) FROM captures WHERE url LIKE 'https://example.com/open-%'",
        limits,
        deadline,
        guard,
    )
    .await
    .unwrap();
    let mut open_rows = Vec::new();
    while let Some(batch) = ans.next_rows().await {
        open_rows.extend(batch.unwrap());
    }
    assert_eq!(open_rows, vec![vec![Value::Integer(4)]]);

    let saved_open = fs::read(&open_archive).unwrap();
    fs::write(&open_archive, &saved_open[..saved_open.len() / 2]).unwrap();
    let guard = readers.enter();
    let (_, view) = owc_store::ReadView::open(dir.path(), segment.clone(), Some(&guard)).unwrap();
    assert!(
        view.ready_files(&guard).is_err(),
        "truncated open chunk must fail loudly"
    );
    drop(guard);

    fs::write(&open_archive, vec![0xffu8; saved_open.len()]).unwrap();
    let guard = readers.enter();
    let (_, view) = owc_store::ReadView::open(dir.path(), segment.clone(), Some(&guard)).unwrap();
    let seg_files = view.ready_files(&guard).unwrap();
    let deadline = tokio::time::Instant::now() + limits.time;
    let mut ans = owc_query::ask_snapshot(
        vec![seg_files],
        "SELECT text FROM documents",
        limits,
        deadline,
        guard,
    )
    .await
    .unwrap();
    let mut failed = false;
    while let Some(batch) = ans.next_rows().await {
        if batch.is_err() {
            failed = true;
            break;
        }
    }
    assert!(
        failed,
        "corrupted open chunk must fail loudly when reading documents.text"
    );
    fs::write(&open_archive, &saved_open).unwrap();
}
