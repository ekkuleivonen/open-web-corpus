mod fixture;
#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use owc_parse::{PARSER_VERSION, ParseLimits};
use owc_query::{Answer, QueryLimits, Value, ask};
use owc_store::{
    CaptureRecord, Readers, RowsBuilder, RowsFile, RowsFormat, RowsPolicy, RowsTable, Segment,
    Store, build_missing_rows, build_missing_rows_with, published_segment, snapshot,
};

const EIGHT_TABLES: &[&str] = &[
    "SELECT capture_id, url, http_status FROM captures ORDER BY capture_id",
    "SELECT url, capture_id FROM pages ORDER BY url",
    "SELECT host, pages, captures FROM hosts ORDER BY host",
    "SELECT capture_id, text, parse_error FROM documents ORDER BY capture_id",
    "SELECT capture_id, node_index, kind, name, text FROM dom ORDER BY capture_id, node_index",
    "SELECT capture_id, node_index, target_url FROM links ORDER BY capture_id, node_index",
    "SELECT capture_id, value_index, kind, raw FROM json ORDER BY capture_id, value_index",
    "SELECT capture_id, row_index, raw FROM csv ORDER BY capture_id, row_index",
];

const PAGES: &[(&str, &str, Option<&str>)] = &[
    (
        "/page",
        "html",
        Some("<p>Hi <a href='/x'>go</a></p><script>{\"k\":[1]}</script>"),
    ),
    ("/gone", "html", None),
    ("/feed.xml", "xml", Some("<a><b>text</b></a>")),
    ("/data.json", "json", Some("{\"a\":[1,2]}")),
    ("/moved", "html", None),
    ("/table.csv", "csv", Some("a,b\nc,d\n")),
    ("/plain", "unparsed", Some("plain")),
    ("/last", "html", Some("<a href='/page'>back</a>")),
];

fn zero_limits() -> ParseLimits {
    ParseLimits {
        dom_nodes: 0,
        dom_depth: 0,
        dom_bytes: 0,
        element_attributes: 0,
        total_attributes: 0,
        json_values: 0,
        json_depth: 0,
        json_path_bytes: 0,
        csv_cells: 0,
    }
}

fn segment() -> Segment {
    Segment::from_key("example.com")
}

fn open_store(dir: &Path) -> Store {
    fixture::keys(dir);
    Store::open(dir).unwrap()
}

fn keep(store: &mut Store, at: usize, (path, format, document): (&str, &str, Option<&str>)) {
    let mut record = CaptureRecord::new(
        &format!("https://example.com{path}"),
        1_780_000_000_000_000_000 + at as i64,
        "crawl-1",
    );
    record.http_status = Some(200);
    record.format = Some(format.to_owned());
    let body = document.map(str::as_bytes);
    store
        .record_response(&segment(), record, body, body)
        .unwrap();
}

async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn indexed_through(dir: &Path) -> u64 {
    snapshot(dir)
        .unwrap()
        .into_iter()
        .flat_map(|files| files.archives)
        .map(|of| of.through)
        .max()
        .unwrap_or(0)
}

fn builder(dir: &Path, readers: &Arc<Readers>) -> RowsBuilder {
    RowsBuilder::start(dir.to_owned(), Arc::clone(readers), |error| {
        panic!("{error}")
    })
}

fn limits() -> QueryLimits {
    QueryLimits::of_this_machine().unwrap()
}

async fn rows_of(mut answer: Answer) -> Vec<Vec<Value>> {
    let mut rows = Vec::new();
    while let Some(batch) = answer.next_rows().await {
        rows.extend(batch.unwrap());
    }
    rows
}

async fn answers(dir: &Path, readers: &Arc<Readers>) -> String {
    let mut printed = String::new();
    for question in EIGHT_TABLES {
        let answer = ask(dir, question, limits(), readers).await.unwrap();
        printed.push_str(&format!("> {question}\n"));
        for row in rows_of(answer).await {
            printed.push_str(&format!("{row:?}\n"));
        }
    }
    printed
}

async fn sealed_and_parsed(pages: &[(&str, &str, Option<&str>)]) -> String {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open_store(dir.path());
    for (at, page) in pages.iter().enumerate() {
        keep(&mut store, at, *page);
    }
    store.finish_index(&segment()).unwrap();
    build_missing_rows(dir.path(), &AtomicBool::new(false)).unwrap();
    answers(dir.path(), &Readers::new()).await
}

fn files_named(dir: &Path, suffix: &str) -> Vec<PathBuf> {
    fs::read_dir(dir.join("parts").join(segment().dir()))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains(suffix))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn sealing_reuses_live_rows_without_a_second_parse() {
    let dir = tempfile::tempdir().unwrap();
    let readers = Readers::new();
    let mut store = open_store(dir.path());
    let running = builder(dir.path(), &readers);
    store.tell_when_changed(running.waker());
    for (at, page) in PAGES.iter().enumerate() {
        keep(&mut store, at, *page);
        wait_until("a batch through each capture", || {
            indexed_through(dir.path()) == at as u64 + 1
        })
        .await;
    }
    drop(running);
    let expected = sealed_and_parsed(PAGES).await;
    assert_eq!(answers(dir.path(), &readers).await, expected);
    store.finish_index(&segment()).unwrap();
    assert_eq!(
        build_missing_rows_with(
            dir.path(),
            RowsPolicy {
                parse_limits: zero_limits(),
                ..Default::default()
            },
            &AtomicBool::new(false)
        )
        .unwrap(),
        0
    );
    assert_eq!(answers(dir.path(), &readers).await, expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_seal_while_the_builder_is_behind_keeps_the_indexed_rows_and_parses_only_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let readers = Readers::new();
    let mut store = open_store(dir.path());
    let (indexed, rest) = PAGES.split_at(4);
    {
        let running = builder(dir.path(), &readers);
        store.tell_when_changed(running.waker());
        for (at, page) in indexed.iter().enumerate() {
            keep(&mut store, at, *page);
        }
        wait_until("batches through the first captures", || {
            indexed_through(dir.path()) == indexed.len() as u64
        })
        .await;
    }
    for (at, page) in rest.iter().enumerate() {
        keep(&mut store, indexed.len() + at, *page);
    }
    store.finish_index(&segment()).unwrap();
    let expected = sealed_and_parsed(PAGES).await;
    let question = "SELECT capture_id, text, parse_error FROM documents ORDER BY capture_id";
    let before = rows_of(ask(dir.path(), question, limits(), &readers).await.unwrap()).await;
    let indexed_documents = indexed
        .iter()
        .filter(|(_, _, document)| document.is_some())
        .count();
    assert_eq!(before.len(), indexed_documents);
    build_missing_rows_with(
        dir.path(),
        RowsPolicy {
            parse_limits: zero_limits(),
            ..Default::default()
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    let after = rows_of(ask(dir.path(), question, limits(), &readers).await.unwrap()).await;
    let limited: Vec<&Vec<Value>> = after
        .iter()
        .filter(|row| row[2] == Value::Text("parse_limit_exceeded".to_owned()))
        .collect();
    let rest_documented = rest
        .iter()
        .filter(|(_, format, document)| document.is_some() && *format != "unparsed")
        .count();
    assert_eq!(limited.len(), rest_documented);
    for row in &before {
        assert!(after.contains(row));
        assert!(expected.contains(&format!("{row:?}")));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_scan_of_one_query_reads_the_store_as_it_was_when_the_query_began() {
    let dir = tempfile::tempdir().unwrap();
    let readers = Readers::new();
    let mut store = open_store(dir.path());
    for (at, page) in PAGES.iter().enumerate() {
        keep(&mut store, at, *page);
    }
    build_missing_rows(dir.path(), &AtomicBool::new(false)).unwrap();
    let paused = readers.pause();
    let mut answer = ask(
        dir.path(),
        "SELECT (SELECT count(*) FROM captures) AS captures, (SELECT count(*) FROM pages) AS pages",
        limits(),
        &readers,
    )
    .await
    .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(200), answer.next_rows())
            .await
            .is_err()
    );
    for at in 0..3 {
        keep(
            &mut store,
            PAGES.len() + at,
            (&format!("/later{at}"), "html", None),
        );
    }
    store.finish_index(&segment()).unwrap();
    build_missing_rows(dir.path(), &AtomicBool::new(false)).unwrap();
    drop(paused);
    let counted = PAGES.len() as i64;
    assert_eq!(
        rows_of(answer).await,
        [vec![Value::Integer(counted), Value::Integer(counted)]]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sealed_chunk_and_its_open_successor_are_each_read_once() {
    let dir = tempfile::tempdir().unwrap();
    let readers = Readers::new();
    let mut store = open_store(dir.path());
    let (sealed, newer) = PAGES.split_at(6);
    for (at, page) in sealed.iter().enumerate() {
        keep(&mut store, at, *page);
    }
    store.seal().unwrap();
    store.finish_index(&segment()).unwrap();
    build_missing_rows(dir.path(), &AtomicBool::new(false)).unwrap();
    for (at, page) in newer.iter().enumerate() {
        keep(&mut store, sealed.len() + at, *page);
    }
    build_missing_rows(dir.path(), &AtomicBool::new(false)).unwrap();
    assert_eq!(files_named(dir.path(), ".offsets").len(), 2);
    let count = |question: &'static str| {
        let readers = Arc::clone(&readers);
        let dir = dir.path().to_owned();
        async move { rows_of(ask(&dir, question, limits(), &readers).await.unwrap()).await }
    };
    assert_eq!(
        count("SELECT count(*), count(DISTINCT capture_id) FROM captures").await,
        [vec![
            Value::Integer(PAGES.len() as i64),
            Value::Integer(PAGES.len() as i64)
        ]]
    );
    let documented = PAGES
        .iter()
        .filter(|(_, _, document)| document.is_some())
        .count() as i64;
    assert_eq!(
        count("SELECT count(*) FROM documents WHERE length(text) > 0").await,
        [vec![Value::Integer(documented)]]
    );
}

async fn split_while_reading(
    dir: &Path,
    readers: &Arc<Readers>,
    before_split: impl AsyncFnOnce(),
) -> (Store, RowsBuilder, PathBuf) {
    let mut store = open_store(dir);
    for (at, page) in PAGES.iter().enumerate() {
        keep(&mut store, at, *page);
    }
    build_missing_rows(dir, &AtomicBool::new(false)).unwrap();
    let old = snapshot(dir).unwrap()[0].ranges[0][0].path.clone();
    before_split().await;
    let running = RowsBuilder::start_with(
        dir.to_owned(),
        Arc::clone(readers),
        RowsPolicy {
            split_bytes: 1,
            ..Default::default()
        },
        |error| panic!("{error}"),
    );
    wait_until("the split is published", || {
        snapshot(dir).unwrap()[0].ranges.len() == PAGES.len() && running.is_waiting()
    })
    .await;
    (store, running, old)
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_a_query_can_read_is_deleted_until_every_query_that_saw_it_ends() {
    let dir = tempfile::tempdir().unwrap();
    let readers = Readers::new();
    let mut first = None;
    let (_store, _running, old) = split_while_reading(dir.path(), &readers, async || {
        first = Some(
            ask(dir.path(), EIGHT_TABLES[5], limits(), &readers)
                .await
                .unwrap(),
        );
    })
    .await;
    let second = ask(dir.path(), EIGHT_TABLES[5], limits(), &readers)
        .await
        .unwrap();
    assert!(old.exists());
    assert!(!rows_of(first.unwrap()).await.is_empty());
    wait_until("the superseded files are deleted", || !old.exists()).await;
    assert!(!rows_of(second).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_query_still_keeps_what_its_workers_have_yet_to_read() {
    let dir = tempfile::tempdir().unwrap();
    let readers = Readers::new();
    let mut paused = None;
    let (_store, _running, old) = split_while_reading(dir.path(), &readers, async || {
        paused = Some(readers.pause());
        let mut answer = ask(dir.path(), "SELECT * FROM links", limits(), &readers)
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(200), answer.next_rows())
                .await
                .is_err()
        );
    })
    .await;
    assert!(old.exists());
    drop(paused);
    wait_until("the superseded files are deleted", || !old.exists()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_terms_heading_has_one_signed_capture_while_open_after_sealing_and_offline() {
    terms_heading(true).await;
    terms_heading(false).await;
}

async fn terms_heading(local: bool) {
    use owc_store::header;
    use owc_store::record::sha256;
    let dir = tempfile::tempdir().unwrap();
    let readers = Readers::new();
    let mut store = open_store(dir.path());
    let running = builder(dir.path(), &readers);
    store.tell_when_changed(running.waker());
    let gzip = [
        31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 179, 201, 48, 178, 115, 78, 204, 75, 78, 205, 201, 73,
        44, 201, 204, 207, 179, 209, 7, 10, 0, 0, 38, 208, 147, 116, 21, 0, 0, 0,
    ];
    let text = b"<h2>Cancellation</h2>";
    let mut record = CaptureRecord::new(
        "https://example.com/terms",
        1_780_000_000_000_000_000,
        "crawl-1",
    );
    record.http_status = Some(200);
    record.format = Some("html".into());
    record.requested_url = "https://example.com/terms#policy".into();
    record.fetch_country = Some(("FI".into(), "operator".into()));
    record.response_headers = vec![
        header(b"content-encoding", b"gzip"),
        header(b"set-cookie", b"a=1"),
        header(b"set-cookie", b"b=2"),
    ];
    let signed = store
        .prepare(record.clone(), Some(&gzip), Some(text))
        .unwrap();
    let kept = if local {
        store.archive(&segment(), &signed).unwrap()
    } else {
        let kept = store.keep_rows(&segment(), &signed).unwrap();
        assert!(!dir.path().join("archive").exists());
        assert_eq!(store.verify().unwrap(), 0);
        kept
    };
    keep(&mut store, 1, ("/other", "html", Some("<p>other</p>")));
    wait_until("the terms rows", || indexed_through(dir.path()) == 2).await;
    let original = store.captures(&segment()).unwrap();
    assert_eq!(original[0].archived, local);
    let saved = &original[0].record;
    assert_eq!(saved.fetch_country, record.fetch_country);
    assert_eq!(saved.requested_url, record.requested_url);
    assert_eq!(saved.response_headers, record.response_headers);
    assert_eq!(saved.body_sha256.as_deref(), Some(&sha256(&gzip)));
    assert_eq!(saved.fingerprint.as_deref(), Some(&sha256(text)));
    let id: String = kept
        .capture_id
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let check = async || {
        let query = "SELECT c.capture_id, c.fetch_country, d.text, docs.text FROM captures c JOIN dom d USING (capture_id) JOIN documents docs USING (capture_id) WHERE c.url = 'https://example.com/terms' AND d.name = 'h2'";
        let answer = ask(dir.path(), query, limits(), &readers).await.unwrap();
        assert_eq!(
            rows_of(answer).await,
            [vec![
                Value::Text(id.clone()),
                Value::Text("FI".into()),
                Value::Text("Cancellation".into()),
                Value::Text("<h2>Cancellation</h2>".into())
            ]]
        );
    };
    check().await;
    drop(running);
    store.finish_index(&segment()).unwrap();
    check().await;
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    build_missing_rows(dir.path(), &AtomicBool::new(false)).unwrap();
    assert_eq!(store.captures(&segment()).unwrap(), original);
    check().await;
}

const HEADINGS: &str = "SELECT c.capture_id, c.url, c.observed_at, d.text
FROM captures c JOIN dom d USING (capture_id)
WHERE c.site = 'example.com' AND c.crawl = 'crawl-1' AND d.name = 'h2'
ORDER BY c.url, c.observed_at, c.capture_id, d.node_index";

async fn headings(dir: &Path, readers: &Arc<Readers>) -> Vec<Vec<Value>> {
    rows_of(ask(dir, HEADINGS, limits(), readers).await.unwrap()).await
}

fn ids(files: &[RowsFile]) -> Vec<String> {
    use datafusion::arrow::array::AsArray;
    use owc_store::read_rows_batches;
    let mut ids = Vec::new();
    for file in files.iter().filter(|f| f.table == RowsTable::Documents) {
        for batch in read_rows_batches(file, Some(&[0]), 128).unwrap() {
            let batch = batch.unwrap();
            ids.extend(
                batch
                    .column(0)
                    .as_string::<i32>()
                    .iter()
                    .map(|id| id.unwrap().to_owned()),
            );
        }
    }
    ids.sort();
    ids
}

fn dom(files: &[RowsFile]) -> &Path {
    &files
        .iter()
        .find(|f| f.table == RowsTable::Dom)
        .unwrap()
        .path
}

#[tokio::test(flavor = "multi_thread")]
async fn a_heavy_wiki_page_sets_the_cut_and_late_captures_do_not_move_its_neighbours() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let readers = Readers::new();
    let mut store = open_store(dir);
    let page = saved_responses::saved_responses()
        .iter()
        .find(|page| page.id == "batch-001/r049")
        .unwrap();
    let text = std::str::from_utf8(&page.body).unwrap();
    for path in [
        "/wiki/Z", "/wiki/C", "/wiki/M", "/wiki/D", "/wiki/X", "/wiki/Y",
    ] {
        keep(&mut store, 10, (path, "html", Some("<h2>Repeated</h2>")));
    }
    keep(&mut store, 12, ("/wiki/A", "html", Some(text)));
    build_missing_rows(dir, &AtomicBool::new(false)).unwrap();
    let before = snapshot(dir).unwrap().remove(0);
    assert_eq!(before.ranges.len(), 1);
    let folder = dom(&before.ranges[0]);
    let threshold = before.parsed_bytes;
    let parent = published_segment(dir, &segment(), |_| false)
        .unwrap()
        .unwrap();
    assert_eq!(parent.ranges.len(), 1);
    assert_eq!(parent.ranges[0].bytes, threshold);
    let expected = headings(dir, &readers).await;
    assert!(expected.len() > 6);
    let pause = readers.pause();
    let old = ask(dir, HEADINGS, limits(), &readers).await.unwrap();
    let warc = store.seal().unwrap().unwrap();
    let original = fs::read(&warc).unwrap();
    let builder = RowsBuilder::start_with(
        dir.to_owned(),
        Arc::clone(&readers),
        RowsPolicy {
            split_bytes: threshold,
            ..Default::default()
        },
        |error| panic!("{error}"),
    );
    store.tell_when_changed(builder.waker());
    wait_until("one large page, six small ones", || {
        snapshot(dir).unwrap()[0].ranges.len() == 2
    })
    .await;
    let split = snapshot(dir).unwrap().remove(0).ranges;
    let children = published_segment(dir, &segment(), |_| false)
        .unwrap()
        .unwrap();
    assert_eq!(parent.source, children.source);
    assert_eq!(children.ranges.len(), 2);
    assert_eq!((children.ready, children.committed), (7, 7));
    let mut covered = Vec::new();
    for (child, folders) in children.ranges.iter().zip(&split) {
        assert_ne!(child.id, parent.ranges[0].id);
        assert_ne!(child.version, parent.ranges[0].version);
        let captures = ids(folders);
        assert_eq!(child.captures as usize, captures.len());
        for row in &expected {
            let [Value::Text(id), Value::Text(url), ..] = row.as_slice() else {
                panic!()
            };
            if captures.contains(id) {
                assert!(&child.first.url <= url && url <= &child.last.url);
                covered.push(row.clone());
            }
        }
    }
    assert_eq!(covered, expected);
    let first_id = owc_store::hex(&store.records(&segment()).unwrap()[6].capture_id);
    assert_eq!(ids(&split[0]), [first_id]);
    assert_eq!(ids(&split[1]).len(), 6);
    let untouched = fs::read(dom(&split[0])).unwrap();
    keep(&mut store, 2, ("/wiki/C", "html", Some("<h2>Earlier</h2>")));
    wait_until("the earlier capture", || indexed_through(dir) == 8).await;
    let later = snapshot(dir).unwrap().remove(0).ranges;
    assert_eq!(later[0], split[0]);
    assert_eq!(fs::read(dom(&later[0])).unwrap(), untouched);
    assert_eq!(ids(&later[1]).len(), 7);
    assert_eq!(fs::read(warc).unwrap(), original);
    assert!(folder.exists());
    drop(pause);
    assert_eq!(rows_of(old).await, expected);
    let mut after = headings(dir, &readers).await;
    let complete = after.clone();
    let earlier = after
        .iter()
        .position(|row| row[3] == Value::Text("Earlier".into()))
        .unwrap();
    after.remove(earlier);
    assert_eq!(after, expected);
    wait_until("the old batch is released", || !folder.exists()).await;
    drop(builder);
    drop(store);
    let store = Store::open(dir).unwrap();
    assert_eq!(store.verify().unwrap(), 8);
    assert_eq!(build_missing_rows(dir, &AtomicBool::new(false)).unwrap(), 0);
    assert_eq!(headings(dir, &readers).await, complete);
}

#[tokio::test]
async fn one_history_splits_by_time_then_id_and_never_splits_a_single_capture() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let readers = Readers::new();
    let mut store = open_store(dir);
    for (at, text) in [(7, "b"), (1, "a"), (7, "c"), (3, "d"), (7, "e"), (4, "d")] {
        let body =
            format!("<h2>{text}</h2><h2>{text}</h2><a href='/'>home</a><script>[1]</script>");
        keep(&mut store, at, ("/wiki/A", "html", Some(&body)));
    }
    build_missing_rows(dir, &AtomicBool::new(false)).unwrap();
    let expected = headings(dir, &readers).await;
    assert_eq!(expected.len(), 12);
    let all = answers(dir, &readers).await;
    let builder = RowsBuilder::start_with(
        dir.to_owned(),
        Arc::clone(&readers),
        RowsPolicy {
            split_bytes: 1,
            ..Default::default()
        },
        |error| panic!("{error}"),
    );
    wait_until("even oversized captures are left intact", || {
        builder.is_waiting()
    })
    .await;
    let ranges = snapshot(dir).unwrap().remove(0).ranges;
    assert_eq!(ranges.len(), 6);
    let view = published_segment(dir, &segment(), |_| true)
        .unwrap()
        .unwrap();
    assert_eq!(view.ranges.len(), ranges.len());
    for ((range, description), pair) in ranges
        .iter()
        .zip(view.ranges)
        .zip(expected.as_chunks::<2>().0)
    {
        assert_eq!(description.first, description.last);
        let (_, id) = description.first.capture.unwrap();
        assert_eq!(Value::Text(owc_store::hex(id.as_slice())), pair[0][0]);
        let captures = ids(range);
        assert_eq!(captures.len(), 1);
        assert_eq!(Value::Text(captures[0].clone()), pair[0][0]);
    }
    assert_eq!(headings(dir, &readers).await, expected);
    assert_eq!(answers(dir, &readers).await, all);
}

#[tokio::test]
async fn failed_publication_keeps_the_previous_view_and_restart_only_retries_the_split() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let readers = Readers::new();
    let mut store = open_store(dir);
    for path in ["/wiki/A", "/wiki/B"] {
        keep(&mut store, 1, (path, "html", Some("<h2>Same</h2>")));
    }
    build_missing_rows(dir, &AtomicBool::new(false)).unwrap();
    let before = snapshot(dir).unwrap().remove(0).ranges;
    let expected = headings(dir, &readers).await;
    let blocked = dir
        .join("parts")
        .join(segment().dir())
        .join(format!("parsed-v{}.tmp", owc_parse::PARSER_VERSION));
    fs::create_dir(&blocked).unwrap();
    let (errors, reported) = std::sync::mpsc::channel();
    let start = || {
        RowsBuilder::start_with(
            dir.to_owned(),
            Arc::clone(&readers),
            RowsPolicy {
                split_bytes: 1,
                ..Default::default()
            },
            {
                let errors = errors.clone();
                move |error| errors.send(error).unwrap()
            },
        )
    };
    let failed = start();
    assert_eq!(
        reported
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .kind(),
        std::io::ErrorKind::IsADirectory
    );
    drop(failed);
    assert_eq!(snapshot(dir).unwrap()[0].ranges, before);
    assert_eq!(headings(dir, &readers).await, expected);
    drop(store);
    fs::remove_dir(blocked).unwrap();
    let _store = Store::open(dir).unwrap();
    let running = start();
    wait_until("the split is retried", || running.is_waiting()).await;
    assert!(reported.try_recv().is_err());
    let ranges = snapshot(dir).unwrap().remove(0).ranges;
    assert_eq!(ranges.len(), 2);
    assert!(!before[0][0].path.exists());
    assert_eq!(
        fs::read_dir(before[0][0].path.parent().unwrap().parent().unwrap())
            .unwrap()
            .count(),
        2
    );
    assert_eq!(headings(dir, &readers).await, expected);
}

#[tokio::test]
async fn a_failed_split_cannot_hide_later_captures_behind_a_successful_answer() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let readers = Readers::new();
    let mut store = open_store(dir);
    store.track_publications(readers.clone());
    for path in ["/wiki/A", "/wiki/B"] {
        keep(&mut store, 1, (path, "html", Some("<h2>Same</h2>")));
    }
    build_missing_rows(dir, &AtomicBool::new(false)).unwrap();
    let captures = snapshot(dir).unwrap()[0].ranges[0][0]
        .path
        .with_file_name("visits");
    let saved = fs::read(&captures).unwrap();
    let mut damaged = saved.clone();
    damaged[0] ^= 1;
    fs::write(&captures, damaged).unwrap();
    let (errors, reported) = std::sync::mpsc::channel();
    let running = RowsBuilder::start_with(
        dir.to_owned(),
        readers.clone(),
        RowsPolicy {
            stream_bytes: 1,
            split_bytes: 1,
            ..Default::default()
        },
        move |error| {
            errors.send(error).unwrap();
        },
    );
    store.tell_when_changed(running.waker());
    reported.recv_timeout(Duration::from_secs(10)).unwrap();
    let converted = snapshot(dir).unwrap().remove(0).ranges;
    assert!(converted[0].iter().all(|f| f.format == RowsFormat::Parquet));
    assert_eq!(headings(dir, &readers).await.len(), 2);
    keep(&mut store, 2, ("/wiki/C", "html", Some("<h2>New</h2>")));
    reported.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(snapshot(dir).unwrap()[0].ranges, converted);
    let error = ask(dir, HEADINGS, limits(), &readers)
        .await
        .err()
        .expect("the third capture is missing");
    assert!(error.contains("visits"), "{error}");
    fs::write(captures, saved).unwrap();
    running.waker().send(()).unwrap();
    wait_until("the new capture is published", || {
        indexed_through(dir) == 3 && running.is_waiting()
    })
    .await;
    assert_eq!(headings(dir, &readers).await.len(), 3);
    readers.check_rows().unwrap();
    assert!(!store.damaged("example.com"));
}

#[tokio::test]
async fn a_failed_build_is_not_a_successful_empty_answer() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let readers = Readers::new();
    let mut store = open_store(dir);
    store.track_publications(readers.clone());
    keep(&mut store, 1, ("/one", "html", Some("<h2>One</h2>")));
    let blocked = dir
        .join("parts")
        .join(segment().dir())
        .join(format!("parsed-v{PARSER_VERSION}.tmp"));
    fs::create_dir(&blocked).unwrap();
    let failed = RowsBuilder::start(dir.to_owned(), readers.clone(), |_| {});
    wait_until("the build failed", || failed.is_waiting()).await;
    let error = ask(dir, HEADINGS, limits(), &readers).await.err().unwrap();
    assert!(error.contains("could not build parsed rows"), "{error}");
    drop(failed);
    fs::remove_dir(&blocked).unwrap();
    let running = builder(dir, &readers);
    wait_until("the rows are ready", || running.is_waiting()).await;
    assert_eq!(headings(dir, &readers).await.len(), 1);
    assert!(!store.damaged("example.com"));
}

#[tokio::test]
async fn routes_by_reversed_host_then_path_and_query_without_combining_distinct_addresses() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open_store(dir.path());
    let mut expected = Vec::new();
    for url in [
        "https://z.a.example.com/wiki/A",
        "http://z.a.example.com/wiki/A?a",
        "https://z.a.example.com/wiki/A?a",
        "http://z.a.example.com/wiki/A?b",
        "https://z.a.example.com/wiki/B",
        "https://a.z.example.com/wiki/A",
    ] {
        let mut record = CaptureRecord::new(url, 1, "crawl-1");
        record.http_status = Some(200);
        record.format = Some("unparsed".into());
        let capture = store
            .record_response(&segment(), record, Some(b"x"), Some(b"x"))
            .unwrap();
        expected.push(vec![owc_store::hex(&capture.capture_id)]);
    }
    let builder = RowsBuilder::start_with(
        dir.path().to_owned(),
        Readers::new(),
        RowsPolicy {
            split_bytes: 1,
            ..Default::default()
        },
        |e| panic!("{e}"),
    );
    wait_until("the ranges are ready", || builder.is_waiting()).await;
    let ranges = snapshot(dir.path()).unwrap().remove(0).ranges;
    assert_eq!(
        ranges.iter().map(|range| ids(range)).collect::<Vec<_>>(),
        expected
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_hundred_live_captures_publish_every_heading_without_a_file_per_arrival() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let readers = Readers::new();
    let mut store = open_store(dir);
    let running = builder(dir, &readers);
    store.tell_when_changed(running.waker());
    let page = saved_responses::saved_responses()
        .iter()
        .find(|page| page.id == "batch-001/r049")
        .unwrap();
    let mut expected = Vec::new();
    let started = Instant::now();
    for capture in 1..=100 {
        let mut record = CaptureRecord::new("https://example.com/wiki", capture, "crawl-1");
        record.http_status = page.status;
        record.format = Some("html".into());
        let kept = store
            .record_response(&segment(), record, Some(&page.body), Some(&page.body))
            .unwrap();
        let id = Value::Text(owc_store::hex(&kept.capture_id));
        for heading in [
            "Contents",
            "Standard codes",
            "Nonstandard codes",
            "See also",
            "References",
            "External links",
        ] {
            expected.push((id.clone(), Value::Text(heading.into())));
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        while indexed_through(dir) != capture as u64 {
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let rows = headings(dir, &readers).await;
        assert_eq!(
            rows.into_iter()
                .map(|r| (r[0].clone(), r[3].clone()))
                .collect::<Vec<_>>(),
            expected
        );
        if [1, 10, 20, 50, 100].contains(&capture) {
            let elapsed = started.elapsed();
            let files = snapshot(dir).unwrap().remove(0).ranges.remove(0);
            let sizes: Vec<_> = files.iter().map(|f| (f.table, f.bytes)).collect();
            println!(
                "{capture} captures, {} headings, {elapsed:?}, stream bytes: {sizes:?}",
                expected.len()
            );
            assert_eq!(files.len(), 5);
            assert!(
                files
                    .iter()
                    .all(|f| matches!(f.format, RowsFormat::Open(_)))
            );
            let folder = files[0].path.parent().unwrap();
            assert_eq!(fs::read_dir(folder).unwrap().count(), 6);
            assert_eq!(fs::read_dir(folder.parent().unwrap()).unwrap().count(), 1);
        }
    }
    for capture in 101..=120 {
        keep(
            &mut store,
            capture,
            (
                "/wiki",
                "html",
                Some(std::str::from_utf8(&page.body).unwrap()),
            ),
        );
        wait_until("the capture has its rows", || {
            indexed_through(dir) == capture as u64
        })
        .await;
    }
    wait_until("the DOM passes 32 MiB", || {
        indexed_through(dir) == 120 && running.is_waiting()
    })
    .await;
    let files = snapshot(dir).unwrap().remove(0).ranges.remove(0);
    for file in &files {
        println!(
            "120 captures: {:?} {:?} {} bytes",
            file.table, file.format, file.bytes
        );
        if file.table == RowsTable::Dom {
            assert_eq!(file.format, RowsFormat::Parquet);
        } else {
            assert!(matches!(file.format, RowsFormat::Open(_)));
        }
    }
    assert_eq!(files.len(), 5);
    assert_eq!(headings(dir, &readers).await.len(), 720);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_join_keeps_its_stream_ends_through_append_compaction_and_split() {
    use std::time::UNIX_EPOCH;
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let mut store = open_store(dir);
    let readers = Readers::new();
    let pages = [
        ("/a", "html", Some("<h2>A</h2><a href='/'>home</a>")),
        ("/b", "html", Some("<h2>B</h2>")),
        ("/c", "html", Some("<h2>C</h2>")),
    ];
    let expected = sealed_and_parsed(&pages).await;
    let start = |second, stream_bytes, split_bytes, parse_limits| {
        RowsBuilder::start_with(
            dir.to_owned(),
            readers.clone(),
            RowsPolicy {
                now: Box::new(move || UNIX_EPOCH + Duration::from_secs(second)),
                max_age: Duration::from_secs(60),
                stream_bytes,
                split_bytes,
                parse_limits,
                ..Default::default()
            },
            |error| panic!("{error}"),
        )
    };
    let running = start(0, u64::MAX, u64::MAX, ParseLimits::default());
    store.tell_when_changed(running.waker());
    keep(&mut store, 0, pages[0]);
    wait_until("first capture", || indexed_through(dir) == 1).await;
    let original = snapshot(dir).unwrap().remove(0);
    let first = dom(&original.ranges[0]);
    let question = "SELECT c.capture_id, d.text, docs.text FROM captures c JOIN dom d USING (capture_id) JOIN documents docs USING (capture_id) WHERE d.name = 'h2'";
    let before = rows_of(ask(dir, question, limits(), &readers).await.unwrap()).await;
    assert_eq!(before.len(), 1);
    let pause = readers.pause();
    let old = ask(dir, question, limits(), &readers).await.unwrap();
    let guard = readers.enter();
    let (version, pinned) = owc_store::snapshot_segment(dir, segment()).unwrap();
    assert_eq!(version.ready, 1);
    store.finish_index(&segment()).unwrap();
    keep(&mut store, 1, pages[1]);
    wait_until("second capture", || indexed_through(dir) == 2).await;
    drop(running);
    let second = snapshot(dir).unwrap().remove(0);
    assert_eq!(dom(&second.ranges[0]), first);
    let threshold = fs::metadata(first).unwrap().len() + 1;
    let running = start(60, threshold, u64::MAX, ParseLimits::default());
    wait_until("small files sealed", || running.is_waiting()).await;
    assert!(
        snapshot(dir).unwrap()[0].ranges[0]
            .iter()
            .filter(|f| f.table != RowsTable::Captures)
            .all(|f| f.format == RowsFormat::Arrow)
    );
    store.tell_when_changed(running.waker());
    keep(&mut store, 2, pages[2]);
    wait_until("third capture", || indexed_through(dir) == 3).await;
    drop(running);
    let compact = start(120, threshold, u64::MAX, zero_limits());
    wait_until("two small streams combined", || compact.is_waiting()).await;
    drop(compact);
    let mixed = snapshot(dir).unwrap().remove(0);
    let files = &mixed.ranges[0];
    assert_eq!(
        files.iter().filter(|f| f.table == RowsTable::Dom).count(),
        1
    );
    assert!(
        files
            .iter()
            .any(|f| f.table == RowsTable::Dom && f.format == RowsFormat::Parquet)
    );
    assert!(
        files
            .iter()
            .any(|f| f.table == RowsTable::Links && f.format == RowsFormat::Arrow)
    );
    assert_eq!(
        mixed.parsed_bytes,
        files.iter().map(|f| f.bytes).sum::<u64>()
    );
    let split = start(120, threshold, mixed.parsed_bytes, zero_limits());
    wait_until("the mixed segment splits", || split.is_waiting()).await;
    assert!(snapshot(dir).unwrap()[0].ranges.len() > 1);
    assert!(first.exists());
    drop(pause);
    assert_eq!(rows_of(old).await, before);
    assert!(first.exists());
    let deadline = tokio::time::Instant::now() + limits().time;
    let assigned = owc_query::ask_snapshot(vec![pinned], question, limits(), deadline, guard)
        .await
        .unwrap();
    assert_eq!(rows_of(assigned).await, before);
    wait_until("the old stream is released", || !first.exists()).await;
    assert_eq!(answers(dir, &readers).await, expected);
}

#[tokio::test]
async fn failed_append_publication_withholds_all_tables_and_retries_once() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let mut store = open_store(dir);
    let readers = Readers::new();
    keep(&mut store, 0, ("/one", "html", Some("<h2>One</h2>")));
    build_missing_rows(dir, &AtomicBool::new(false)).unwrap();
    let before = headings(dir, &readers).await;
    let files = snapshot(dir).unwrap().remove(0).ranges;
    let blocked = dir
        .join("parts")
        .join(segment().dir())
        .join(format!("parsed-v{}.tmp", owc_parse::PARSER_VERSION));
    fs::create_dir(&blocked).unwrap();
    keep(
        &mut store,
        1,
        ("/two", "html", Some("<h2>Two</h2><a href='/'>home</a>")),
    );
    assert!(build_missing_rows(dir, &AtomicBool::new(false)).is_err());
    assert_eq!(indexed_through(dir), 1);
    assert_eq!(headings(dir, &readers).await, before);
    assert_eq!(snapshot(dir).unwrap()[0].ranges, files);
    fs::remove_dir(blocked).unwrap();
    assert_eq!(build_missing_rows(dir, &AtomicBool::new(false)).unwrap(), 1);
    assert_eq!(build_missing_rows(dir, &AtomicBool::new(false)).unwrap(), 0);
    let after = headings(dir, &readers).await;
    assert_eq!(after.len(), 2);
    assert_eq!(after[0], before[0]);
    assert_eq!(after[1][3], Value::Text("Two".into()));
    assert_eq!(
        rows_of(
            ask(dir, "SELECT count(*) FROM links", limits(), &readers)
                .await
                .unwrap()
        )
        .await,
        [vec![Value::Integer(1)]]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_target_answers_the_same_site_question_on_writer_and_holder() {
    let pattern = owc_crawl::Pattern::parse("*.test/*").unwrap();
    let source = "https://first.test/";
    let target = "https://second.test/page";
    for address in [source, target] {
        assert!(pattern.matches(&url::Url::parse(address).unwrap()));
    }
    let start = Segment::of(&url::Url::parse(source).unwrap()).unwrap();
    let destination = Segment::of(&url::Url::parse(target).unwrap()).unwrap();
    let segment = Segment::from_key("second.test");
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let mut writer = open_store(a.path());
    owc_keys::create(b.path(), &fixture::fleet()).unwrap();
    let mut holder = Store::open(b.path()).unwrap();
    let mut first = CaptureRecord::new(source, 1, "crawl-1");
    first.http_status = Some(302);
    first.redirect_url = Some(target.into());
    let mut redirect = writer.prepare(first, None, None).unwrap();
    writer.original(&start, &mut redirect).unwrap();
    writer.keep_rows(&start, &redirect).unwrap();
    let mut second = CaptureRecord::new(target, 2, "crawl-1");
    second.http_status = Some(200);
    second.format = Some("html".into());
    second.follows = Some(redirect.id().into());
    let body = Some(b"<p>Target</p>".as_slice());
    let mut capture = writer.prepare(second, body, body).unwrap();
    writer.original(&destination, &mut capture).unwrap();
    writer.keep_rows(&destination, &capture).unwrap();
    writer.seal().unwrap().unwrap();
    let bytes = fs::read(writer.seal().unwrap().unwrap()).unwrap();
    let followed = owc_store::signed_capture(&bytes, capture.id()).unwrap();
    holder.keep_rows(&segment, &followed).unwrap();
    let mut answers = Vec::new();
    for (store, segment, dir) in [
        (&mut writer, &destination, a.path()),
        (&mut holder, &segment, b.path()),
    ] {
        store.finish_index(segment).unwrap();
        build_missing_rows(dir, &AtomicBool::new(false)).unwrap();
        let sql = "SELECT url, capture_id, follows FROM captures WHERE site = 'second.test'";
        answers.push(rows_of(ask(dir, sql, limits(), &Readers::new()).await.unwrap()).await);
    }
    assert_eq!(answers[1].len(), 1);
    assert_eq!(answers[0], answers[1]);
    let parent: String = redirect.id().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(answers[0][0][2], Value::Text(parent));
}

#[tokio::test]
async fn a_site_collected_again_has_the_same_rows_in_either_arrival_order() -> std::io::Result<()> {
    for same_writer in [true, false] {
        let mut files = Vec::new();
        let mut writers = Vec::new();
        let first = tempfile::tempdir()?;
        let second = tempfile::tempdir()?;
        fixture::keys(first.path());
        owc_keys::create(second.path(), &fixture::fleet())?;
        for (n, dir) in [&first, if same_writer { &first } else { &second }]
            .into_iter()
            .enumerate()
        {
            let mut writer = Store::open(dir.path())?;
            writers.push(writer.peer());
            keep(&mut writer, n, PAGES[n]);
            assert_eq!(writer.captures(&segment())?[0].sequence, 1);
            let path = writer.seal()?.unwrap();
            files.push((
                writer.sealed_chunks("example.com")?[0],
                path.file_name().unwrap().to_owned(),
                fs::read(path)?,
            ));
            build_missing_rows(dir.path(), &AtomicBool::new(false))?;
            assert!(writer.let_go("example.com", &[files[n].0])? > 0);
            assert!(snapshot(dir.path())?.is_empty());
            assert_eq!(writer.verify()?, 0);
        }
        assert_eq!(writers[0] == writers[1], same_writer);
        let mut results = Vec::new();
        for order in [[0, 1], [1, 0]] {
            let dir = tempfile::tempdir()?;
            owc_keys::create(dir.path(), &fixture::fleet())?;
            for i in order {
                let mut holder = Store::open(dir.path())?;
                let (file, name, bytes) = &files[i];
                holder.follow("example.com", *file, 0, bytes)?;
                let path = holder.seal_followed("example.com", *file)?;
                assert_eq!(path.file_name().unwrap(), name);
                assert_eq!(&fs::read(path)?, bytes);
            }
            let holder = Store::open(dir.path())?;
            assert_eq!(holder.verify()?, 2);
            build_missing_rows(dir.path(), &AtomicBool::new(false))?;
            results.push(answers(dir.path(), &Readers::new()).await);
        }
        assert_eq!(results[0], results[1]);
    }
    Ok(())
}
