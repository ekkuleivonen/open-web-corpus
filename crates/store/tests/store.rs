use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use owc_store::{CaptureRecord, Part, Store};

fn part() -> Part {
    Part::whole_site("example.com")
}

fn part_dir(dir: &Path) -> PathBuf {
    dir.join("parts/-example.com/-")
}

fn files(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(part_dir(dir))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(prefix)
        })
        .collect();
    found.sort();
    found
}

fn record_pages(store: &mut Store, pages: &[(&str, usize)]) {
    for (path, size) in pages {
        let mut record = CaptureRecord::new(&format!("https://example.com{path}"), 1, "r1");
        record.http_status = Some(200);
        let document = format!("<p>{path}</p>").repeat(*size);
        store
            .record_response(
                &part(),
                record,
                Some(document.as_bytes()),
                Some(document.as_bytes()),
            )
            .unwrap();
    }
}

fn urls(store: &Store) -> Vec<String> {
    store
        .captures(&part())
        .unwrap()
        .into_iter()
        .map(|stored| stored.record.url)
        .collect()
}

#[test]
fn an_unrecoverable_document_is_rejected_before_confirming_any_bytes() {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/before", 1)]);
    let mut record = CaptureRecord::new("https://example.com/terms", 2, "r1");
    record.http_status = Some(200);
    record
        .response_headers
        .push(owc_store::header(b"content-encoding", b"gzip"));
    let text = b"<h2>Cancellation</h2>";
    let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
    gzip.write_all(text).unwrap();
    let mut body = gzip.finish().unwrap();
    body[3] |= 0x80;
    assert!(
        store
            .record_response(&part(), record.clone(), Some(&body), Some(text))
            .is_err()
    );
    body[3] = 0;
    assert!(
        store
            .record_response(&part(), record.clone(), Some(&body), Some(b"different"))
            .is_err()
    );
    record.response_headers.clear();
    assert!(
        store
            .record_response(&part(), record.clone(), None, Some(text))
            .is_err()
    );
    assert!(
        store
            .record_response(&part(), record, Some(b"raw"), Some(text))
            .is_err()
    );
    assert!(!store.is_broken());
    record_pages(&mut store, &[("/after", 1)]);
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.verify().unwrap(), 2);
    assert_eq!(
        urls(&store),
        ["https://example.com/before", "https://example.com/after"]
    );
}

#[test]
fn unsupported_archives_are_refused_before_recovery_touches_the_part() {
    for name in ["open-1.arrows", "segment-1.parquet"] {
        let dir = tempfile::tempdir().unwrap();
        drop(Store::open(dir.path()).unwrap());
        let part = part_dir(dir.path());
        fs::create_dir_all(&part).unwrap();
        fs::write(part.join(name), b"original").unwrap();
        fs::write(part.join("head.tmp"), b"unfinished").unwrap();
        let error = Store::open(dir.path()).err().unwrap().to_string();
        assert!(error.contains("unsupported archive"), "{error}");
        assert!(error.contains(name), "{error}");
        assert_eq!(fs::read(part.join(name)).unwrap(), b"original");
        assert_eq!(fs::read(part.join("head.tmp")).unwrap(), b"unfinished");
    }
}

#[test]
fn a_failed_first_open_can_be_retried_but_a_lost_key_is_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("peer.key");
    fs::create_dir(&key).unwrap();
    assert!(Store::open(dir.path()).is_err());
    fs::remove_dir(&key).unwrap();
    drop(Store::open(dir.path()).unwrap());
    fs::remove_file(&key).unwrap();
    assert!(Store::open(dir.path()).is_err());
    assert!(!key.exists());
}

#[test]
fn a_second_store_on_the_same_directory_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let _first = Store::open(dir.path()).unwrap();
    assert!(Store::open(dir.path()).is_err());
}

#[test]
fn a_closed_store_can_be_opened_again_while_other_programs_start() {
    let dir = tempfile::tempdir().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let starting = {
        let stop = stop.clone();
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                Command::new("true").status().unwrap();
            }
        })
    };
    let refused = (0..300)
        .filter(|_| Store::open(dir.path()).is_err())
        .count();
    stop.store(true, Ordering::Relaxed);
    starting.join().unwrap();
    assert_eq!(refused, 0);
}

#[test]
fn a_part_seals_before_a_document_would_take_it_past_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open_with(dir.path(), 1000).unwrap();
    record_pages(&mut store, &[("/a", 60), ("/b", 60), ("/c", 10)]);
    let segments = files(dir.path(), "segment-");
    assert_eq!(segments.len(), 1);
    assert!(
        segments[0]
            .to_string_lossy()
            .contains("segment-00000000000000000001-00000000000000000001-")
    );
    assert_eq!(
        store
            .seal(&part())
            .unwrap()
            .map(|name| name[..50].to_owned()),
        Some("segment-00000000000000000002-00000000000000000003-".to_owned())
    );
    assert_eq!(store.seal(&part()).unwrap(), None);
    assert_eq!(urls(&store).len(), 3);
}

#[test]
fn a_capture_cut_off_at_any_byte_is_dropped_and_the_rest_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 5), ("/b", 5)]);
    let open = files(dir.path(), "open-").pop().unwrap();
    let head = fs::read(part_dir(dir.path()).join("head")).unwrap();
    let before_last = fs::metadata(&open).unwrap().len() as usize;
    record_pages(&mut store, &[("/c", 5)]);
    drop(store);
    let whole = fs::read(&open).unwrap();
    for cut in before_last..=whole.len() {
        let copy = tempfile::tempdir().unwrap();
        fs::create_dir_all(part_dir(copy.path())).unwrap();
        fs::write(part_dir(copy.path()).join("head"), &head).unwrap();
        fs::copy(dir.path().join("peer.key"), copy.path().join("peer.key")).unwrap();
        fs::write(
            part_dir(copy.path()).join(open.file_name().unwrap()),
            &whole[..cut],
        )
        .unwrap();
        let mut store =
            Store::open(copy.path()).unwrap_or_else(|error| panic!("cut at {cut}: {error}"));
        assert_eq!(urls(&store).len(), 2, "cut at {cut}");
        record_pages(&mut store, &[("/d", 1)]);
        assert_eq!(urls(&store)[2], "https://example.com/d", "cut at {cut}");
    }
}

#[test]
fn sealing_renames_the_same_archive_and_does_not_change_a_snapshot() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2), ("/b", 2)]);
    let snapshot = store.part_snapshot(&part()).unwrap().unwrap();
    let before = store.captures(&part()).unwrap();
    record_pages(&mut store, &[("/c", 2)]);
    let open = files(dir.path(), "open-").pop().unwrap();
    let original = fs::metadata(&open).unwrap();
    let bytes = fs::read(&open).unwrap();
    let name = store.seal(&part()).unwrap().unwrap();
    let sealed = part_dir(dir.path()).join(name);
    assert!(!open.exists());
    assert_eq!(fs::metadata(&sealed).unwrap().ino(), original.ino());
    assert_eq!(fs::read(sealed).unwrap(), bytes);
    record_pages(&mut store, &[("/d", 2)]);
    let mut held = Vec::new();
    snapshot
        .each_capture(|capture| {
            held.push(capture);
            Ok(())
        })
        .unwrap();
    assert_eq!(held, before);
    assert_eq!(store.verify().unwrap(), 4);
}

#[test]
fn a_segment_whose_name_does_not_match_its_captures_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    let name = store.seal(&part()).unwrap().unwrap();
    let renamed = format!("{}{}.warc.gz", &name[..50], "0".repeat(64));
    fs::rename(
        part_dir(dir.path()).join(&name),
        part_dir(dir.path()).join(renamed),
    )
    .unwrap();
    assert!(store.verify().is_err());
}

#[test]
fn damage_to_any_byte_before_the_last_capture_loses_nothing_silently() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1), ("/b", 1)]);
    let open = files(dir.path(), "open-").pop().unwrap();
    let last_starts = fs::metadata(&open).unwrap().len() as usize;
    record_pages(&mut store, &[("/c", 1)]);
    let recorded = urls(&store);
    drop(store);
    let original = fs::read(&open).unwrap();
    let copy = tempfile::tempdir().unwrap();
    fs::create_dir_all(part_dir(copy.path())).unwrap();
    fs::copy(dir.path().join("peer.key"), copy.path().join("peer.key")).unwrap();
    let damaged_path = part_dir(copy.path()).join(open.file_name().unwrap());
    let mut refused = 0;
    for at in 0..last_starts {
        let mut damaged = original.clone();
        damaged[at] ^= 0x41;
        for leftover in fs::read_dir(part_dir(copy.path())).unwrap() {
            fs::remove_file(leftover.unwrap().path()).unwrap();
        }
        fs::copy(
            part_dir(dir.path()).join("head"),
            part_dir(copy.path()).join("head"),
        )
        .unwrap();
        fs::write(&damaged_path, &damaged).unwrap();
        match Store::open(copy.path()) {
            Err(_) => {
                refused += 1;
                assert_eq!(
                    fs::read(&damaged_path).unwrap(),
                    damaged,
                    "byte {at}: a refused file was changed"
                );
            }
            Ok(store) => {
                assert_eq!(urls(&store), recorded, "byte {at}: captures were lost");
                store.verify().unwrap();
            }
        }
    }
    assert!(refused > 0);
}

#[test]
fn metadata_skips_response_members_but_verification_checks_them() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 40)]);
    let open = files(dir.path(), "open-").pop().unwrap();
    let end = fs::metadata(&open).unwrap().len() as usize;
    record_pages(&mut store, &[("/b", 40)]);
    let expected = store.records(&part()).unwrap();
    for sealed in [false, true] {
        let path = if sealed {
            part_dir(dir.path()).join(store.seal(&part()).unwrap().unwrap())
        } else {
            open.clone()
        };
        let mut bytes = fs::read(&path).unwrap();
        bytes[end - 8] ^= 1;
        fs::write(&path, &bytes).unwrap();
        assert_eq!(store.records(&part()).unwrap(), expected);
        assert!(store.verify().is_err());
        bytes[end - 8] ^= 1;
        fs::write(&path, bytes).unwrap();
    }
}

#[test]
fn verify_finds_captures_missing_from_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    store.seal(&part()).unwrap();
    record_pages(&mut store, &[("/b", 2)]);
    store.seal(&part()).unwrap();
    fs::remove_file(files(dir.path(), "segment-").pop().unwrap()).unwrap();
    assert!(store.verify().is_err());
}

#[test]
fn two_different_captures_with_one_number_stop_the_store_from_opening() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    store.seal(&part()).unwrap();
    drop(store);
    let other = tempfile::tempdir().unwrap();
    fs::copy(dir.path().join("peer.key"), other.path().join("peer.key")).unwrap();
    let mut rival = Store::open(other.path()).unwrap();
    record_pages(&mut rival, &[("/x", 2)]);
    drop(rival);
    let rival_file = files(other.path(), "open-").pop().unwrap();
    fs::copy(
        &rival_file,
        part_dir(dir.path()).join(rival_file.file_name().unwrap()),
    )
    .unwrap();
    assert!(Store::open(dir.path()).is_err());
}

#[test]
fn a_stray_file_beside_the_parts_does_not_stop_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    drop(store);
    fs::write(dir.path().join("parts/.DS_Store"), b"x").unwrap();
    fs::write(dir.path().join("parts/-example.com/.DS_Store"), b"x").unwrap();
    assert_eq!(urls(&Store::open(dir.path()).unwrap()).len(), 1);
}

#[test]
fn truncating_a_confirmed_visit_or_corrupting_the_checkpoint_does_not_look_like_an_interruption() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2), ("/b", 2)]);
    drop(store);
    for file in [
        files(dir.path(), "open-").pop().unwrap(),
        part_dir(dir.path()).join("head"),
    ] {
        let bytes = fs::read(&file).unwrap();
        fs::write(&file, &bytes[..bytes.len() - 1]).unwrap();
        assert!(Store::open(dir.path()).is_err());
        assert_eq!(fs::read(&file).unwrap(), &bytes[..bytes.len() - 1]);
        fs::write(&file, bytes).unwrap();
    }
}

#[test]
fn a_missing_segment_before_an_open_file_stops_the_store_from_opening() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    store.seal(&part()).unwrap();
    record_pages(&mut store, &[("/b", 2)]);
    store.seal(&part()).unwrap();
    record_pages(&mut store, &[("/c", 2)]);
    drop(store);
    fs::remove_file(files(dir.path(), "segment-").pop().unwrap()).unwrap();
    assert!(Store::open(dir.path()).is_err());
    assert_eq!(files(dir.path(), "open-").len(), 1);
}

#[test]
fn after_a_failed_write_the_store_takes_nothing_more_until_reopened() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    let read_only = fs::Permissions::from_mode(0o500);
    fs::set_permissions(part_dir(dir.path()), read_only).unwrap();
    assert!(store.seal(&part()).is_err());
    fs::set_permissions(part_dir(dir.path()), fs::Permissions::from_mode(0o700)).unwrap();
    let record = CaptureRecord::new("https://example.com/b", 1, "r1");
    assert!(store.record_response(&part(), record, None, None).is_err());
    drop(store);
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/b", 2)]);
    assert_eq!(urls(&store).len(), 2);
}

#[test]
fn a_store_opens_at_a_bare_relative_path() {
    let name = format!("store-at-a-relative-path-{}", std::process::id());
    let opened = Store::open(Path::new(&name)).map(|_| ());
    fs::remove_dir_all(&name).ok();
    opened.unwrap();
}

#[test]
fn damage_to_any_byte_of_a_segment_is_reported_not_crashed_on() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1), ("/b", 1)]);
    store.seal(&part()).unwrap();
    let recorded = urls(&store);
    drop(store);
    let segment = files(dir.path(), "segment-").pop().unwrap();
    let original = fs::read(&segment).unwrap();
    let store = Store::open(dir.path()).unwrap();
    for at in 0..original.len() {
        let mut damaged = original.clone();
        damaged[at] ^= 0x41;
        fs::write(&segment, &damaged).unwrap();
        if store.verify().is_ok() {
            assert_eq!(urls(&store), recorded, "byte {at}");
        }
    }
}

fn renumbered(dir: &Path, first: &str) -> PathBuf {
    let open = files(dir, "open-").pop().unwrap();
    let moved = open.with_file_name(open.file_name().unwrap().to_string_lossy().replacen(
        "open-00000000000000000001",
        first,
        1,
    ));
    fs::rename(&open, &moved).unwrap();
    moved
}

#[test]
fn an_open_file_whose_captures_do_not_start_where_its_name_says_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1), ("/b", 1), ("/c", 1)]);
    drop(store);
    renumbered(dir.path(), "open-00000000000000000002");
    assert!(Store::open(dir.path()).is_err());
}

#[test]
fn an_open_file_numbered_from_zero_is_refused_not_crashed_on() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1)]);
    drop(store);
    renumbered(dir.path(), "open-00000000000000000000");
    assert!(Store::open(dir.path()).is_err());
}

#[test]
fn a_failed_checkpoint_never_publishes_a_complete_but_unconfirmed_visit() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    let confirmed = store.captures(&part()).unwrap();
    fs::write(part_dir(dir.path()).join("head.tmp"), b"occupied").unwrap();
    let mut record = CaptureRecord::new("https://example.com/b", 2, "r1");
    record.http_status = Some(200);
    let body = Some(b"unconfirmed".as_slice());
    assert!(store.record_response(&part(), record, body, body).is_err());
    assert!(store.is_broken());
    assert_eq!(store.captures(&part()).unwrap(), confirmed);
    drop(store);
    let mut store = Store::open(dir.path()).unwrap();
    assert_eq!(store.captures(&part()).unwrap(), confirmed);
    record_pages(&mut store, &[("/c", 2)]);
    assert_eq!(
        urls(&store),
        ["https://example.com/a", "https://example.com/c"]
    );
}

#[test]
fn a_restart_does_not_forget_the_size_of_an_undecoded_response() {
    let dir = tempfile::tempdir().unwrap();
    let keep = |store: &mut Store, at| {
        let mut record = CaptureRecord::new("https://example.com/binary", at, "r1");
        record.http_status = Some(200);
        record.flag = Some("not_text".into());
        record
            .response_headers
            .push(owc_store::header(b"content-encoding", b"br"));
        store
            .record_response(&part(), record, Some(&[0; 51]), None)
            .unwrap();
    };
    keep(&mut Store::open_with(dir.path(), 100).unwrap(), 1);
    let mut store = Store::open_with(dir.path(), 100).unwrap();
    keep(&mut store, 2);
    assert_eq!(files(dir.path(), "segment-").len(), 1);
    assert_eq!(store.verify().unwrap(), 2);
}
