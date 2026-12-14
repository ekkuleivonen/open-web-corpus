#[path = "../../parse_program.rs"]
mod parse_program;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use owc_parse::{PARSER_VERSION, ParseLimits, ParseProgram};
use owc_store::{
    CaptureRecord, Part, Readers, RowsBuilder, RowsTable, Store, build_missing_rows,
    read_rows_batches, rows_folder, snapshot,
};

fn program() -> ParseProgram {
    parse_program::parse_program(ParseLimits::default())
}

fn part() -> Part {
    Part::whole_site("example.com")
}

fn part_dir(dir: &Path) -> PathBuf {
    dir.join("parts/-example.com/-")
}

fn keep(store: &mut Store, path: &str, document: Option<&str>) {
    let mut record = CaptureRecord::new(&format!("https://example.com{path}"), 1, "r1");
    record.format = Some("html".to_owned());
    record.http_status = document.map(|_| 200);
    let body = document.map(str::as_bytes);
    store.record_response(&part(), record, body, body).unwrap();
}

fn page(path: &str) -> String {
    format!("<a href='{path}/next'>next</a>")
}

fn start(dir: &Path, reports: &Arc<AtomicUsize>) -> RowsBuilder {
    let reports = Arc::clone(reports);
    RowsBuilder::start(dir.to_owned(), program(), Readers::new(), move |_| {
        reports.fetch_add(1, Ordering::SeqCst);
    })
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(10));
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

fn links_in(folders: &[PathBuf]) -> usize {
    folders
        .iter()
        .map(|folder| {
            read_rows_batches(folder, RowsTable::Links, Some(&[]), 1024)
                .unwrap()
                .map(|batch| batch.unwrap().num_rows())
                .sum::<usize>()
        })
        .sum()
}

fn piece_folders(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(part_dir(dir))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("-piece-"))
        .collect();
    found.sort();
    found
}

#[test]
fn after_a_stop_no_piece_is_trusted_and_every_carried_capture_gets_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let reports = Arc::new(AtomicUsize::new(0));
    let mut store = Store::open(dir.path()).unwrap();
    {
        let builder = start(dir.path(), &reports);
        store.tell_when_changed(builder.waker());
        for path in ["/a", "/b", "/c"] {
            keep(&mut store, path, Some(&page(path)));
        }
        wait_until("pieces before the stop", || pieced_through(dir.path()) == 3);
    }
    drop(store);
    let corrupt = piece_folders(dir.path()).remove(0);
    fs::write(corrupt.join("links.parquet"), b"damaged").unwrap();
    let older = part_dir(dir.path()).join(format!(
        "rows-v{}-piece-{:020}-{:020}",
        PARSER_VERSION - 1,
        1,
        3
    ));
    fs::create_dir(&older).unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(piece_folders(dir.path()), Vec::<PathBuf>::new());
    assert_eq!(store.verify().unwrap(), 3);
    let builder = start(dir.path(), &reports);
    wait_until("pieces after the stop", || pieced_through(dir.path()) == 3);
    drop(builder);
    assert_eq!(links_in(&piece_folders(dir.path())), 3);
    assert_eq!(reports.load(Ordering::SeqCst), 0);
}

#[test]
fn a_damaged_segment_does_not_hold_up_a_healthy_one_when_nothing_new_arrives() {
    let dir = tempfile::tempdir().unwrap();
    let reports = Arc::new(AtomicUsize::new(0));
    let mut store = Store::open(dir.path()).unwrap();
    keep(&mut store, "/damaged", Some(&page("/damaged")));
    let damaged = part_dir(dir.path()).join(store.finish_index(&part()).unwrap().unwrap());
    keep(&mut store, "/healthy", Some(&page("/healthy")));
    let healthy = part_dir(dir.path()).join(store.finish_index(&part()).unwrap().unwrap());
    fs::write(&damaged, b"not a segment").unwrap();
    let readers = Readers::new();
    let reported = Arc::clone(&reports);
    let builder = RowsBuilder::start(
        dir.path().to_owned(),
        program(),
        Arc::clone(&readers),
        move |_| {
            reported.fetch_add(1, Ordering::SeqCst);
        },
    );
    wait_until("the builder waits", || builder.is_waiting());
    assert!(rows_folder(&healthy).is_some());
    assert_eq!(reports.load(Ordering::SeqCst), 1);
    drop(readers.enter());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(reports.load(Ordering::SeqCst), 1);
}

#[test]
fn a_growing_open_file_with_a_documentless_tail_leaves_the_builder_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let reports = Arc::new(AtomicUsize::new(0));
    let mut store = Store::open(dir.path()).unwrap();
    let builder = start(dir.path(), &reports);
    store.tell_when_changed(builder.waker());
    for at in 0..20 {
        let path = format!("/live{at}");
        keep(&mut store, &path, Some(&page(&path)));
    }
    keep(&mut store, "/moved", None);
    keep(&mut store, "/gone", None);
    wait_until("pieces through the tail", || {
        pieced_through(dir.path()) == 22
    });
    wait_until("the builder waits", || builder.is_waiting());
    assert_eq!(reports.load(Ordering::SeqCst), 0);
}

#[test]
fn a_corrupt_piece_is_parsed_past_when_its_segment_is_built() {
    let dir = tempfile::tempdir().unwrap();
    let reports = Arc::new(AtomicUsize::new(0));
    let mut store = Store::open(dir.path()).unwrap();
    {
        let builder = start(dir.path(), &reports);
        store.tell_when_changed(builder.waker());
        for (at, path) in ["/a", "/b"].into_iter().enumerate() {
            keep(&mut store, path, Some(&page(path)));
            wait_until("a piece per capture", || {
                pieced_through(dir.path()) == at as u64 + 1
            });
        }
    }
    let first = piece_folders(dir.path()).remove(0);
    fs::write(first.join("documents.parquet"), b"damaged").unwrap();
    let segment = part_dir(dir.path()).join(store.finish_index(&part()).unwrap().unwrap());
    build_missing_rows(dir.path(), &program(), &AtomicBool::new(false)).unwrap();
    assert_eq!(links_in(&[rows_folder(&segment).unwrap()]), 2);
}

#[test]
fn a_piece_whose_write_fails_partway_leaves_nothing_and_is_written_once_later() {
    let dir = tempfile::tempdir().unwrap();
    let reports = Arc::new(AtomicUsize::new(0));
    let mut store = Store::open(dir.path()).unwrap();
    for path in ["/one", "/two"] {
        let mut record = CaptureRecord::new(&format!("https://example.com{path}"), 1, "r1");
        record.format = Some("unparsed".to_owned());
        record.http_status = Some(200);
        store
            .record_response(&part(), record, Some(b"plain"), Some(b"plain"))
            .unwrap();
    }
    keep(&mut store, "/three", Some(&page("/three")));
    let programs =
        tempfile::tempdir_in(parse_program::parse_program_path().parent().unwrap()).unwrap();
    let late = programs
        .path()
        .join(format!("owc-parse{}", std::env::consts::EXE_SUFFIX));
    let reported = Arc::clone(&reports);
    let builder = RowsBuilder::start(
        dir.path().to_owned(),
        ParseProgram::new(&late, ParseLimits::default()),
        Readers::new(),
        move |_| {
            reported.fetch_add(1, Ordering::SeqCst);
        },
    );
    wait_until("the failure is reported", || {
        reports.load(Ordering::SeqCst) == 1 && builder.is_waiting()
    });
    let left: Vec<PathBuf> = fs::read_dir(part_dir(dir.path()))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("rows-"))
        .collect();
    assert_eq!(left, Vec::<PathBuf>::new());
    fs::hard_link(parse_program::parse_program_path(), &late).unwrap();
    builder.waker().send(()).unwrap();
    wait_until("the piece is written", || pieced_through(dir.path()) == 3);
    drop(builder);
    let piece = piece_folders(dir.path());
    assert_eq!(piece.len(), 1);
    assert!(
        piece[0]
            .to_string_lossy()
            .ends_with(&format!("-{:020}-{:020}", 1, 3))
    );
    let documents: usize = read_rows_batches(&piece[0], RowsTable::Documents, Some(&[]), 1024)
        .unwrap()
        .map(|batch| batch.unwrap().num_rows())
        .sum();
    assert_eq!(documents, 3);
    assert_eq!(links_in(&piece), 1);
}

#[test]
fn restarting_only_the_builder_does_not_duplicate_an_open_visits_rows() {
    let dir = tempfile::tempdir().unwrap();
    let reports = Arc::new(AtomicUsize::new(0));
    let mut store = Store::open(dir.path()).unwrap();
    keep(&mut store, "/a", Some(&page("/a")));
    let builder = start(dir.path(), &reports);
    wait_until("the first piece", || pieced_through(dir.path()) == 1);
    drop(builder);
    keep(&mut store, "/b", Some(&page("/b")));
    let builder = start(dir.path(), &reports);
    wait_until("the second piece", || builder.is_waiting());
    drop(builder);
    assert_eq!(reports.load(Ordering::SeqCst), 0);
    assert_eq!(pieced_through(dir.path()), 2);
    assert_eq!(links_in(&piece_folders(dir.path())), 2);
}
