#[path = "../../parse_program.rs"]
mod parse_program;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use owc_parse::{ParseLimits, ParseProgram};
use owc_query::{Answer, QueryLimits, Value, ask};
use owc_store::{CaptureRecord, Part, Readers, RowsBuilder, Store, build_missing_rows, snapshot};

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

fn program() -> ParseProgram {
    parse_program::parse_program(ParseLimits::default())
}

fn part() -> Part {
    Part::whole_site("example.com")
}

fn open_store(dir: &Path) -> Store {
    fs::write(dir.join("peer.key"), [7u8; 32]).unwrap();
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
    store.record_response(&part(), record, body, body).unwrap();
}

async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn pieced_through(dir: &Path) -> u64 {
    snapshot(dir)
        .unwrap()
        .into_iter()
        .flat_map(|files| files.open)
        .flat_map(|open| open.pieces)
        .map(|piece| piece.last)
        .max()
        .unwrap_or(0)
}

fn builder(dir: &Path, readers: &Arc<Readers>) -> RowsBuilder {
    RowsBuilder::start(dir.to_owned(), program(), Arc::clone(readers), |error| {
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
    store.finish_index(&part()).unwrap();
    build_missing_rows(dir.path(), &program(), &AtomicBool::new(false)).unwrap();
    answers(dir.path(), &Readers::new()).await
}

fn missing_program(dir: &Path) -> ParseProgram {
    ParseProgram::new(dir.join("no-such-program"), ParseLimits::default())
}

fn files_named(dir: &Path, part: &str) -> Vec<PathBuf> {
    fs::read_dir(dir.join("parts/-example.com/-"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains(part))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn rows_come_from_pieces_while_open_and_from_their_merge_once_sealed_without_a_second_parse()
{
    let dir = tempfile::tempdir().unwrap();
    let readers = Readers::new();
    let mut store = open_store(dir.path());
    let running = builder(dir.path(), &readers);
    store.tell_when_changed(running.waker());
    for (at, page) in PAGES.iter().enumerate() {
        keep(&mut store, at, *page);
        wait_until("a piece through each capture", || {
            pieced_through(dir.path()) == at as u64 + 1
        })
        .await;
    }
    drop(running);
    let expected = sealed_and_parsed(PAGES).await;
    assert_eq!(answers(dir.path(), &readers).await, expected);
    store.finish_index(&part()).unwrap();
    assert_eq!(
        build_missing_rows(
            dir.path(),
            &missing_program(dir.path()),
            &AtomicBool::new(false)
        )
        .unwrap(),
        1
    );
    assert_eq!(answers(dir.path(), &readers).await, expected);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_seal_while_the_builder_is_behind_keeps_the_pieced_rows_and_parses_only_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let readers = Readers::new();
    let mut store = open_store(dir.path());
    let (pieced, rest) = PAGES.split_at(4);
    {
        let running = builder(dir.path(), &readers);
        store.tell_when_changed(running.waker());
        for (at, page) in pieced.iter().enumerate() {
            keep(&mut store, at, *page);
        }
        wait_until("pieces through the first captures", || {
            pieced_through(dir.path()) == pieced.len() as u64
        })
        .await;
    }
    for (at, page) in rest.iter().enumerate() {
        keep(&mut store, pieced.len() + at, *page);
    }
    store.finish_index(&part()).unwrap();
    let expected = sealed_and_parsed(PAGES).await;
    let question = "SELECT capture_id, text, parse_error FROM documents ORDER BY capture_id";
    let before = rows_of(ask(dir.path(), question, limits(), &readers).await.unwrap()).await;
    let pieced_documents = pieced
        .iter()
        .filter(|(_, _, document)| document.is_some())
        .count();
    assert_eq!(before.len(), pieced_documents);
    let crashing = ParseProgram::new("/usr/bin/false", ParseLimits::default());
    build_missing_rows(dir.path(), &crashing, &AtomicBool::new(false)).unwrap();
    let after = rows_of(ask(dir.path(), question, limits(), &readers).await.unwrap()).await;
    let crashed: Vec<&Vec<Value>> = after
        .iter()
        .filter(|row| row[2] == Value::Text("parse_crashed".to_owned()))
        .collect();
    let rest_documented = rest
        .iter()
        .filter(|(_, format, document)| document.is_some() && *format != "unparsed")
        .count();
    assert_eq!(crashed.len(), rest_documented);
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
    store.finish_index(&part()).unwrap();
    drop(paused);
    let counted = PAGES.len() as i64;
    assert_eq!(
        rows_of(answer).await,
        [vec![Value::Integer(counted), Value::Integer(counted)]]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sealed_archive_and_its_open_successor_are_each_read_once() {
    let dir = tempfile::tempdir().unwrap();
    let readers = Readers::new();
    let mut store = open_store(dir.path());
    let (sealed, newer) = PAGES.split_at(6);
    for (at, page) in sealed.iter().enumerate() {
        keep(&mut store, at, *page);
    }
    store.seal().unwrap();
    store.finish_index(&part()).unwrap();
    build_missing_rows(dir.path(), &program(), &AtomicBool::new(false)).unwrap();
    for (at, page) in newer.iter().enumerate() {
        keep(&mut store, sealed.len() + at, *page);
    }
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
    let documented = sealed
        .iter()
        .filter(|(_, _, document)| document.is_some())
        .count() as i64;
    assert_eq!(
        count("SELECT count(*) FROM documents WHERE length(text) > 0").await,
        [vec![Value::Integer(documented)]]
    );
}

async fn pieced_and_sealed(
    dir: &Path,
    readers: &Arc<Readers>,
    before_seal: impl AsyncFnOnce(),
) -> (Store, RowsBuilder) {
    let mut store = open_store(dir);
    let running = builder(dir, readers);
    store.tell_when_changed(running.waker());
    for (at, page) in PAGES.iter().enumerate() {
        keep(&mut store, at, *page);
    }
    wait_until("pieces through every capture", || {
        pieced_through(dir) == PAGES.len() as u64
    })
    .await;
    before_seal().await;
    let segment = dir
        .join("parts/-example.com/-")
        .join(store.finish_index(&part()).unwrap().unwrap());
    wait_until("the segment's rows", || {
        owc_store::rows_folder(&segment).is_some()
    })
    .await;
    wait_until(
        "the builder waits for the queries that saw the pieces",
        || running.is_waiting(),
    )
    .await;
    (store, running)
}

fn superseded_left(dir: &Path) -> bool {
    !files_named(dir, "-piece-").is_empty()
}

fn superseded_gone(dir: &Path) -> bool {
    files_named(dir, "-piece-").is_empty()
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_a_query_can_read_is_deleted_until_every_query_that_saw_it_ends() {
    let dir = tempfile::tempdir().unwrap();
    let readers = Readers::new();
    let mut first = None;
    let (_store, _running) = pieced_and_sealed(dir.path(), &readers, async || {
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
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(superseded_left(dir.path()));
    assert!(!rows_of(first.unwrap()).await.is_empty());
    wait_until("the superseded files are deleted", || {
        superseded_gone(dir.path())
    })
    .await;
    assert!(!rows_of(second).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_query_still_keeps_what_its_workers_have_yet_to_read() {
    let dir = tempfile::tempdir().unwrap();
    let readers = Readers::new();
    let mut paused = None;
    let (_store, _running) = pieced_and_sealed(dir.path(), &readers, async || {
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
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(superseded_left(dir.path()));
    drop(paused);
    wait_until("the superseded files are deleted", || {
        superseded_gone(dir.path())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_terms_heading_has_one_signed_visit_while_open_after_sealing_and_offline() {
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
        store.archive(&part(), &signed).unwrap()
    } else {
        let kept = store.keep_rows(&part(), &signed).unwrap();
        assert!(!dir.path().join("archive").exists());
        assert_eq!(store.verify().unwrap(), 0);
        kept
    };
    keep(&mut store, 1, ("/other", "html", Some("<p>other</p>")));
    wait_until("the terms rows", || pieced_through(dir.path()) == 2).await;
    let original = store.captures(&part()).unwrap();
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
        let query = "SELECT c.capture_id, d.text, docs.text FROM captures c JOIN dom d USING (capture_id) JOIN documents docs USING (capture_id) WHERE c.url = 'https://example.com/terms' AND d.name = 'h2'";
        let answer = ask(dir.path(), query, limits(), &readers).await.unwrap();
        assert_eq!(
            rows_of(answer).await,
            [vec![
                Value::Text(id.clone()),
                Value::Text("Cancellation".into()),
                Value::Text("<h2>Cancellation</h2>".into())
            ]]
        );
    };
    check().await;
    drop(running);
    store.finish_index(&part()).unwrap();
    check().await;
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    build_missing_rows(dir.path(), &program(), &AtomicBool::new(false)).unwrap();
    assert_eq!(store.captures(&part()).unwrap(), original);
    check().await;
}
