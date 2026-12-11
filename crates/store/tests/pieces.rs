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
    store
        .record(&part(), record, document.map(str::as_bytes))
        .unwrap();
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
fn a_damaged_segment_neither_spins_nor_holds_up_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let reports = Arc::new(AtomicUsize::new(0));
    let mut store = Store::open(dir.path()).unwrap();
    keep(&mut store, "/damaged", Some(&page("/damaged")));
    let damaged = part_dir(dir.path()).join(store.seal(&part()).unwrap().unwrap());
    keep(&mut store, "/healthy", Some(&page("/healthy")));
    let healthy = part_dir(dir.path()).join(store.seal(&part()).unwrap().unwrap());
    fs::write(&damaged, b"not a segment").unwrap();
    let builder = start(dir.path(), &reports);
    store.tell_when_changed(builder.waker());
    for at in 0..20 {
        let path = format!("/live{at}");
        keep(&mut store, &path, Some(&page(&path)));
    }
    keep(&mut store, "/gone", None);
    wait_until("rows for the healthy segment", || {
        rows_folder(&healthy).is_some()
    });
    wait_until("pieces for the live file", || {
        pieced_through(dir.path()) == 23
    });
    std::thread::sleep(Duration::from_millis(300));
    let settled = reports.load(Ordering::SeqCst);
    assert!(settled >= 1);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(reports.load(Ordering::SeqCst), settled);
    assert_eq!(rows_folder(&damaged), None);
    drop(builder);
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
    let segment = part_dir(dir.path()).join(store.seal(&part()).unwrap().unwrap());
    build_missing_rows(dir.path(), &program(), &AtomicBool::new(false)).unwrap();
    assert_eq!(links_in(&[rows_folder(&segment).unwrap()]), 2);
}

#[test]
fn a_piece_that_fails_to_be_written_leaves_nothing_and_is_written_whole_later() {
    let dir = tempfile::tempdir().unwrap();
    let reports = Arc::new(AtomicUsize::new(0));
    let mut store = Store::open(dir.path()).unwrap();
    for path in ["/a", "/b", "/c"] {
        keep(&mut store, path, Some(&page(path)));
    }
    let obstacle =
        part_dir(dir.path()).join(format!("rows-v{PARSER_VERSION}-piece-{:020}-{:020}", 1, 3));
    fs::write(&obstacle, b"in the way").unwrap();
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
    wait_until("the failure is reported", || {
        reports.load(Ordering::SeqCst) == 1
    });
    let left: Vec<PathBuf> = fs::read_dir(part_dir(dir.path()))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "tmp"))
        .collect();
    assert_eq!(left, Vec::<PathBuf>::new());
    fs::remove_file(&obstacle).unwrap();
    drop(readers.enter());
    wait_until("the piece is written", || pieced_through(dir.path()) == 3);
    drop(builder);
    assert_eq!(links_in(&piece_folders(dir.path())), 3);
}
