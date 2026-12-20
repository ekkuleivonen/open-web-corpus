#[path = "../../test_peer.rs"]
mod test_peer;

#[path = "../../parse_program.rs"]
mod parse_program;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use owc_parse::{PARSER_VERSION, ParseLimits, ParseProgram};
use owc_store::{
    CaptureRecord, Readers, RowsBuilder, RowsFile, RowsTable, Segment, Store, build_missing_rows,
    read_rows_batches, snapshot,
};

fn program() -> ParseProgram {
    parse_program::parse_program(ParseLimits::default())
}

fn segment() -> Segment {
    Segment::from_key("example.com")
}

fn segment_dir(dir: &Path) -> PathBuf {
    dir.join("parts/-example.com/-")
}

fn keep(store: &mut Store, path: &str, document: Option<&str>) {
    let mut record = CaptureRecord::new(&format!("https://example.com{path}"), 1, "r1");
    record.format = Some("html".to_owned());
    record.http_status = document.map(|_| 200);
    let body = document.map(str::as_bytes);
    store
        .record_response(&segment(), record, body, body)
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

fn indexed_through(dir: &Path) -> u64 {
    snapshot(dir)
        .unwrap()
        .into_iter()
        .flat_map(|files| files.archives)
        .map(|of| of.through)
        .max()
        .unwrap_or(0)
}

fn links_in(files: &[RowsFile]) -> usize {
    files
        .iter()
        .filter(|file| file.table == RowsTable::Links)
        .map(|file| {
            read_rows_batches(file, Some(&[]), 1024)
                .unwrap()
                .map(|batch| batch.unwrap().num_rows())
                .sum::<usize>()
        })
        .sum()
}

fn files(dir: &Path) -> Vec<RowsFile> {
    snapshot(dir).unwrap()[0].ranges[0].clone()
}

#[test]
fn a_published_batch_cannot_silently_disappear_at_restart() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    keep(&mut store, "/a", Some(&page("/a")));
    build_missing_rows(dir.path(), &program(), &AtomicBool::new(false)).unwrap();
    drop(store);
    let links = files(dir.path())
        .into_iter()
        .find(|f| f.table == RowsTable::Links)
        .unwrap();
    fs::remove_file(&links.path).unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.verify().unwrap(), 1);
    assert!(
        snapshot(dir.path())
            .unwrap_err()
            .to_string()
            .contains("links.arrows")
    );
    drop(store);
    let backup = tempfile::tempdir().unwrap();
    fs::rename(
        links.path.parent().unwrap().parent().unwrap(),
        backup.path().join("tables"),
    )
    .unwrap();
    fs::rename(
        segment_dir(dir.path()).join(format!("parsed-v{PARSER_VERSION}")),
        backup.path().join("manifest"),
    )
    .unwrap();
    let store = Store::open(dir.path()).unwrap();
    build_missing_rows(dir.path(), &program(), &AtomicBool::new(false)).unwrap();
    assert_eq!(links_in(&files(dir.path())), 1);
    assert_eq!(store.verify().unwrap(), 1);
}

#[test]
fn a_damaged_chunk_does_not_hold_up_a_healthy_one_when_nothing_new_arrives() {
    let dir = test_peer::folder().unwrap();
    let reports = Arc::new(AtomicUsize::new(0));
    let mut store = Store::open(dir.path()).unwrap();
    keep(&mut store, "/damaged", Some(&page("/damaged")));
    let damaged = segment_dir(dir.path()).join(store.finish_index(&segment()).unwrap().unwrap());
    keep(&mut store, "/healthy", Some(&page("/healthy")));
    let healthy = segment_dir(dir.path()).join(store.finish_index(&segment()).unwrap().unwrap());
    fs::write(&damaged, b"not a chunk").unwrap();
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
    assert!(
        snapshot(dir.path()).unwrap()[0]
            .archives
            .iter()
            .any(|of| of.archive.path == healthy && of.ready())
    );
    assert_eq!(reports.load(Ordering::SeqCst), 1);
    drop(readers.enter());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(reports.load(Ordering::SeqCst), 1);
}

#[test]
fn a_growing_open_file_with_a_documentless_tail_leaves_the_builder_waiting() {
    let dir = test_peer::folder().unwrap();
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
    wait_until("batches through the tail", || {
        indexed_through(dir.path()) == 22
    });
    wait_until("the builder waits", || builder.is_waiting());
    assert_eq!(reports.load(Ordering::SeqCst), 0);
}

#[test]
fn a_parse_failure_keeps_completed_captures_and_retries_only_the_missing_one() {
    let dir = test_peer::folder().unwrap();
    let reports = Arc::new(AtomicUsize::new(0));
    let mut store = Store::open(dir.path()).unwrap();
    for path in ["/one", "/two"] {
        let mut record = CaptureRecord::new(&format!("https://example.com{path}"), 1, "r1");
        record.format = Some("unparsed".to_owned());
        record.http_status = Some(200);
        store
            .record_response(&segment(), record, Some(b"plain"), Some(b"plain"))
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
    assert_eq!(indexed_through(dir.path()), 2);
    fs::hard_link(parse_program::parse_program_path(), &late).unwrap();
    builder.waker().send(()).unwrap();
    wait_until("the batch is written", || indexed_through(dir.path()) == 3);
    drop(builder);
    let batch = files(dir.path());
    let file = batch
        .iter()
        .find(|file| file.table == RowsTable::Documents)
        .unwrap();
    let documents: usize = read_rows_batches(file, Some(&[]), 1024)
        .unwrap()
        .map(|batch| batch.unwrap().num_rows())
        .sum();
    assert_eq!(documents, 3);
    assert_eq!(links_in(&batch), 1);
}

#[test]
fn restarting_only_the_builder_does_not_duplicate_an_open_captures_rows() {
    let dir = test_peer::folder().unwrap();
    let reports = Arc::new(AtomicUsize::new(0));
    let mut store = Store::open(dir.path()).unwrap();
    keep(&mut store, "/a", Some(&page("/a")));
    let builder = start(dir.path(), &reports);
    wait_until("the first batch", || indexed_through(dir.path()) == 1);
    drop(builder);
    keep(&mut store, "/b", Some(&page("/b")));
    let builder = start(dir.path(), &reports);
    wait_until("the second batch", || builder.is_waiting());
    drop(builder);
    assert_eq!(reports.load(Ordering::SeqCst), 0);
    assert_eq!(indexed_through(dir.path()), 2);
    assert_eq!(links_in(&files(dir.path())), 2);
}

#[test]
fn the_first_write_sets_each_deadline_even_across_restart_and_split() {
    use owc_store::{RowsFormat, RowsPolicy};
    use std::time::UNIX_EPOCH;
    let dir = test_peer::folder().unwrap();
    let dir = dir.path();
    let mut store = Store::open(dir).unwrap();
    let minute = Arc::new(AtomicUsize::new(0));
    let start = |split_bytes| {
        let time = minute.clone();
        RowsBuilder::start_with(
            dir.to_owned(),
            program(),
            Readers::new(),
            RowsPolicy {
                split_bytes,
                now: Box::new(move || {
                    UNIX_EPOCH + Duration::from_secs(60 * time.load(Ordering::SeqCst) as u64)
                }),
                ..Default::default()
            },
            |e| panic!("{e}"),
        )
    };
    keep(&mut store, "/a", Some("<h2>A</h2>"));
    let first = start(u64::MAX);
    wait_until("the first two tables", || first.is_waiting());
    let before = files(dir);
    assert_eq!(before.len(), 2);
    drop(first);
    minute.store(14, Ordering::SeqCst);
    keep(&mut store, "/b", Some(&page("/b")));
    let next = start(u64::MAX);
    wait_until("the second capture", || next.is_waiting());
    let after = files(dir);
    assert_eq!(after.len(), 3);
    for file in &before {
        assert!(after.iter().any(|f| f.path == file.path
            && f.bytes > file.bytes
            && f.format == RowsFormat::Open(Duration::ZERO)));
    }
    minute.store(15, Ordering::SeqCst);
    next.waker().send(()).unwrap();
    wait_until("only the older streams seal", || {
        files(dir)
            .iter()
            .filter(|f| f.format == RowsFormat::Arrow)
            .count()
            == 2
    });
    let links = files(dir)
        .into_iter()
        .find(|f| f.table == RowsTable::Links)
        .unwrap();
    assert_eq!(links.format, RowsFormat::Open(Duration::from_secs(14 * 60)));
    drop(next);
    let split = start(1);
    wait_until("the two addresses split", || split.is_waiting());
    let ranges = snapshot(dir).unwrap().remove(0).ranges;
    assert_eq!(ranges.len(), 2);
    for file in ranges.iter().flatten() {
        if file.table == RowsTable::Links {
            assert_eq!(file.format, links.format);
        } else {
            assert_eq!(file.format, RowsFormat::Arrow);
        }
    }
    assert_eq!(links_in(&ranges[1]), 1);
    assert_eq!(indexed_through(dir), 2);
    drop(split);
    minute.store(13, Ordering::SeqCst);
    let earlier = start(1);
    wait_until("restart after a backwards clock change", || {
        earlier.is_waiting()
    });
    assert!(
        snapshot(dir).unwrap()[0]
            .ranges
            .iter()
            .flatten()
            .all(|f| f.format == RowsFormat::Arrow)
    );
}

#[test]
fn catching_up_one_sealed_chunk_preserves_idle_segments_and_groups_small_reads() {
    let dir = test_peer::folder().unwrap();
    let dir = dir.path();
    let mut store = Store::open(dir).unwrap();
    let stop = AtomicBool::new(false);
    let program = program();
    for n in 0..40 {
        let host = format!("idle{n}.test");
        let segment = Segment::from_key(&host);
        let record = CaptureRecord::new(&format!("https://{host}/"), 1, "r1");
        store.record_response(&segment, record, None, None).unwrap();
        store.finish_index(&segment).unwrap();
    }
    assert_eq!(build_missing_rows(dir, &program, &stop).unwrap(), 40);
    for n in 0..256 {
        let mut record = CaptureRecord::new("https://example.com/plain", n, "r1");
        record.http_status = Some(200);
        record.format = Some("unparsed".into());
        store
            .record_response(&segment(), record, Some(b"x"), Some(b"x"))
            .unwrap();
    }
    store.finish_index(&segment()).unwrap();
    let started = Instant::now();
    assert_eq!(build_missing_rows(dir, &program, &stop).unwrap(), 256);
    println!("256 captures, 40 idle segments: {:?}", started.elapsed());
    let segments = snapshot(dir).unwrap();
    assert_eq!(segments.len(), 41);
    assert!(segments.iter().flat_map(|p| &p.archives).all(|a| a.ready()));
    let target = segments.iter().find(|p| p.segment == segment()).unwrap();
    let documents = &target.ranges[0][0];
    let sizes: Vec<_> = read_rows_batches(documents, Some(&[0]), 100)
        .unwrap()
        .map(|b| b.unwrap().num_rows())
        .collect();
    assert_eq!(sizes, [100, 100, 56]);
}

#[test]
fn hourly_captures_do_not_leave_a_file_per_table_per_hour() {
    use owc_store::{RowsFormat, RowsPolicy};
    use std::time::UNIX_EPOCH;
    let dir = test_peer::folder().unwrap();
    let dir = dir.path();
    let mut store = Store::open(dir).unwrap();
    let readers = Readers::new();
    for hour in 0..=32 {
        if hour < 32 {
            keep(&mut store, &format!("/{hour}"), Some(&page("/home")));
        }
        let builder = RowsBuilder::start_with(
            dir.to_owned(),
            program(),
            readers.clone(),
            RowsPolicy {
                now: Box::new(move || UNIX_EPOCH + Duration::from_secs(hour * 3600)),
                ..Default::default()
            },
            |e| panic!("{e}"),
        );
        wait_until("the hour's rows are ready", || builder.is_waiting());
        let tables = files(dir);
        for table in [RowsTable::Documents, RowsTable::Dom, RowsTable::Links] {
            assert!(tables.iter().filter(|file| file.table == table).count() <= 8);
        }
        assert_eq!(links_in(&tables), (hour as usize + 1).min(32));
    }
    let tables = files(dir);
    assert!(tables.iter().any(|f| f.format == RowsFormat::Parquet));
    assert!(
        tables
            .iter()
            .all(|f| !matches!(f.format, RowsFormat::Open(_)))
    );
    let view = snapshot(dir).unwrap().remove(0);
    let documents =
        owc_store::read_document_batches(&segment(), &view.archives[0], None, 64).unwrap();
    assert_eq!(documents.map(|b| b.unwrap().num_rows()).sum::<usize>(), 32);
}

#[test]
fn splitting_keeps_signed_bodies_and_new_arrivals_and_replaces_published_rows()
-> std::io::Result<()> {
    let dir = test_peer::folder()?;
    let scratch = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let site = "example.com";
    let address = |number| {
        (0..)
            .map(|i| format!("https://example.com/{i}"))
            .find(|url| owc_ranking::segment_of_address(url, 4) == number)
            .unwrap()
    };
    let mut captures = Vec::new();
    for p in 0..4 {
        let mut record = CaptureRecord::new(&address(p), 1, "crawl");
        record.http_status = Some(200);
        record.format = Some("html".into());
        let body = page("/a");
        let signed = store.prepare(record, Some(body.as_bytes()), Some(body.as_bytes()))?;
        store.archive(&segment(), &signed)?;
        captures.push(signed);
    }
    let one = Segment::from_key("example.com/1");
    assert!(store.archive(&one, &captures[0]).is_err());
    assert!(
        store
            .archive(&Segment::from_key("other.net/1"), &captures[1])
            .is_err()
    );
    build_missing_rows(dir.path(), &program(), &AtomicBool::new(false))?;
    assert_eq!(links_in(&files(dir.path())), 4);
    let split = store.prepare_split(site, 2, scratch.path())?;
    assert_eq!(store.records(&segment())?.len(), 4);
    assert!(split.divides());
    let original = store.sealed_chunks(site)?[0];
    let pre_split = fs::read(&store.sealed_files(site)?[0])?;
    assert_eq!(store.sealed_chunk_bytes(site)?, pre_split.len() as u64);
    let (file, path) = &split.moving[&one.site][0];
    let bytes = fs::read(path)?;
    assert!(store.receive_split(&one.site, 4, *file, &bytes).is_err());
    store.receive_split(&one.site, 2, *file, &bytes)?;
    assert_eq!(store.receive_split(&one.site, 2, *file, &bytes)?, 0);
    store.record_response(
        &segment(),
        CaptureRecord::new(&address(0), 2, "new"),
        None,
        None,
    )?;
    store.compact_split(&split)?;
    assert!(store.receive_sealed(site, original, &pre_split).is_err());
    assert_eq!(store.records(&segment())?.len(), 3);
    assert!(!store.indexed(site));
    build_missing_rows(dir.path(), &program(), &AtomicBool::new(false))?;
    assert_eq!(links_in(&files(dir.path())), 2);
    for source in [site, &one.site] {
        let split = store.prepare_split(source, 4, scratch.path())?;
        for (key, files) in &split.moving {
            for (file, path) in files {
                store.receive_split(key, 4, *file, &fs::read(path)?)?;
            }
        }
        store.compact_split(&split)?;
    }
    drop(store);
    let store = Store::open(dir.path())?;
    assert_eq!(store.verify()?, 5);
    assert_eq!(store.compacted_count(site)?, 4);
    for (p, signed) in captures.iter().enumerate() {
        let rows = store.captures(&Segment::from_key(&owc_ranking::segment_key(
            site, p as u32,
        )))?;
        assert_eq!(rows[0].signature, *signed.signature());
        assert_eq!(rows[0].capture_id, signed.id());
        assert_eq!(rows[0].document.as_deref(), Some(signed.body()));
    }
    Ok(())
}

#[test]
fn missing_staying_capture_discards_uncommitted_replacement() -> std::io::Result<()> {
    let dir = test_peer::folder()?;
    let mut store = Store::open(dir.path())?;
    let site = "example.com";
    let url = (0..)
        .map(|i| format!("https://example.com/{i}"))
        .find(|url| owc_ranking::segment_of_address(url, 2) == 0)
        .unwrap();
    store.record_response(&segment(), CaptureRecord::new(&url, 1, "crawl"), None, None)?;
    store.seal_site(site)?;
    let incoming = [(
        store.sealed_chunks(site)?[0],
        store.sealed_files(site)?.remove(0),
    )];
    store.record_response(&segment(), CaptureRecord::new(&url, 2, "crawl"), None, None)?;
    store.seal_site(site)?;
    let original = store.sealed_chunks(site)?;
    let error = store
        .replace_segment(site, 2, &original, &incoming, false)
        .unwrap_err();
    assert!(
        error.to_string().contains("missing staying capture"),
        "{error}"
    );
    assert!(!dir.path().join("compacting.tmp").exists());
    assert!(!dir.path().join("compacting").exists());
    assert_eq!(store.sealed_chunks(site)?, original);
    assert_eq!(store.verify()?, 2);
    Ok(())
}
