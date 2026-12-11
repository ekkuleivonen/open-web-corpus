use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use owc_store::{CaptureRecord, OpenRecords, Part, Store};
use parquet::file::reader::{FileReader, SerializedFileReader};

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

fn damage_documents(segment: &Path) {
    let (start, length) = SerializedFileReader::new(fs::File::open(segment).unwrap())
        .unwrap()
        .metadata()
        .row_group(0)
        .column(5)
        .byte_range();
    let mut sealed = fs::read(segment).unwrap();
    sealed[(start + length / 2) as usize] ^= 0xff;
    fs::write(segment, sealed).unwrap();
}

fn record_pages(store: &mut Store, pages: &[(&str, usize)]) {
    for (path, size) in pages {
        let record = CaptureRecord::new(&format!("https://example.com{path}"), 1, "r1");
        let document = format!("<p>{path}</p>").repeat(*size);
        store
            .record(&part(), record, Some(document.as_bytes()))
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
    let before_last = fs::metadata(&open).unwrap().len() as usize;
    record_pages(&mut store, &[("/c", 5)]);
    drop(store);
    let whole = fs::read(&open).unwrap();
    for cut in before_last..whole.len() {
        let copy = tempfile::tempdir().unwrap();
        fs::create_dir_all(part_dir(copy.path())).unwrap();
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
fn a_stop_between_writing_a_segment_and_removing_its_open_file_keeps_each_capture_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2), ("/b", 2)]);
    let open = files(dir.path(), "open-").pop().unwrap();
    let left_behind = fs::read(&open).unwrap();
    store.seal(&part()).unwrap();
    drop(store);
    fs::write(&open, left_behind).unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/c", 2)]);
    assert_eq!(
        urls(&store),
        [
            "https://example.com/a",
            "https://example.com/b",
            "https://example.com/c"
        ]
    );
    let records = store.records(&part()).unwrap();
    let captures = store.captures(&part()).unwrap();
    assert!(records.iter().all(|stored| stored.document.is_none()));
    let ids = |stored: &[owc_store::Stored]| {
        stored
            .iter()
            .map(|stored| (stored.sequence, stored.capture_id))
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&records), ids(&captures));
}

#[test]
fn a_segment_whose_name_does_not_match_its_captures_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    let name = store.seal(&part()).unwrap().unwrap();
    let renamed = format!("{}{}.parquet", &name[..50], "0".repeat(64));
    fs::rename(
        part_dir(dir.path()).join(&name),
        part_dir(dir.path()).join(renamed),
    )
    .unwrap();
    assert!(store.verify().is_err());
}

#[test]
fn a_damaged_segment_is_not_trusted_over_the_open_file_it_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 40), ("/b", 40)]);
    let open = files(dir.path(), "open-").pop().unwrap();
    let left_behind = fs::read(&open).unwrap();
    store.seal(&part()).unwrap();
    drop(store);
    let segment = files(dir.path(), "segment-").pop().unwrap();
    damage_documents(&segment);
    fs::write(&open, &left_behind).unwrap();
    assert!(Store::open(dir.path()).is_err());
    assert_eq!(fs::read(&open).unwrap(), left_behind);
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
fn verify_finds_damaged_documents_in_a_segment() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 40), ("/b", 40)]);
    store.seal(&part()).unwrap();
    damage_documents(&files(dir.path(), "segment-").pop().unwrap());
    assert!(store.verify().is_err());
}

#[test]
fn verify_finds_captures_missing_from_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 2)]);
    store.seal(&part()).unwrap();
    record_pages(&mut store, &[("/b", 2)]);
    store.seal(&part()).unwrap();
    for sealed in files(dir.path(), "open-") {
        fs::remove_file(sealed).unwrap();
    }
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
fn a_damaged_first_capture_in_a_carried_batch_stops_the_store_from_opening() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/first", 3), ("/second", 3), ("/third", 3)]);
    drop(store);
    drop(Store::open(dir.path()).unwrap());
    let open = files(dir.path(), "open-").pop().unwrap();
    let mut bytes = fs::read(&open).unwrap();
    let at = bytes
        .windows(10)
        .position(|window| window == b"<p>/first<")
        .unwrap();
    bytes[at + 4] = b'F';
    fs::write(&open, &bytes).unwrap();
    assert!(Store::open(dir.path()).is_err());
    assert_eq!(fs::read(&open).unwrap(), bytes);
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
    let mut open = files(dir.path(), "open-");
    open.pop();
    for sealed in open {
        fs::remove_file(sealed).unwrap();
    }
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
    assert!(store.record(&part(), record, None).is_err());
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

fn body_length_field(bytes: &[u8], message_starts: usize) -> usize {
    let read_u32 = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let metadata = message_starts + 8;
    let table = metadata + read_u32(metadata);
    let vtable = table - i32::from_le_bytes(bytes[table..table + 4].try_into().unwrap()) as usize;
    table + u16::from_le_bytes(bytes[vtable + 10..vtable + 12].try_into().unwrap()) as usize
}

#[test]
fn a_length_stretched_over_the_next_capture_does_not_hide_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1)]);
    let open = files(dir.path(), "open-").pop().unwrap();
    let second_starts = fs::metadata(&open).unwrap().len() as usize;
    record_pages(&mut store, &[("/b", 1)]);
    let third_starts = fs::metadata(&open).unwrap().len() as usize;
    record_pages(&mut store, &[("/c", 1)]);
    drop(store);
    let mut bytes = fs::read(&open).unwrap();
    let field = body_length_field(&bytes, second_starts);
    let length = i64::from_le_bytes(bytes[field..field + 8].try_into().unwrap());
    let stretched = length + (bytes.len() - third_starts) as i64;
    bytes[field..field + 8].copy_from_slice(&stretched.to_le_bytes());
    fs::write(&open, &bytes).unwrap();
    assert!(Store::open(dir.path()).is_err());
    assert_eq!(fs::read(&open).unwrap(), bytes);
}

#[test]
fn a_first_length_stretched_over_the_whole_file_does_not_hide_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1), ("/b", 1)]);
    drop(store);
    let open = files(dir.path(), "open-").pop().unwrap();
    let mut bytes = fs::read(&open).unwrap();
    let stretched = (bytes.len() - 8) as u32;
    bytes[4..8].copy_from_slice(&stretched.to_le_bytes());
    fs::write(&open, &bytes).unwrap();
    assert!(Store::open(dir.path()).is_err());
    assert_eq!(fs::read(&open).unwrap(), bytes);
}

#[test]
fn a_carried_batch_whose_length_now_runs_past_the_end_is_damage_not_a_cut() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1), ("/b", 1), ("/c", 1)]);
    drop(store);
    drop(Store::open(dir.path()).unwrap());
    let open = files(dir.path(), "open-").pop().unwrap();
    let mut bytes = fs::read(&open).unwrap();
    let schema_length = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let carried_starts = 8 + schema_length;
    let past_the_end = (bytes.len() * 2) as u32;
    bytes[carried_starts + 4..carried_starts + 8].copy_from_slice(&past_the_end.to_le_bytes());
    fs::write(&open, &bytes).unwrap();
    assert!(Store::open(dir.path()).is_err());
    assert_eq!(fs::read(&open).unwrap(), bytes);
}

const END_OF_STREAM: [u8; 8] = [0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0];

#[test]
fn a_finished_open_file_is_never_taken_for_a_cut_off_write() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/first", 3), ("/last", 3)]);
    drop(store);
    let open = files(dir.path(), "open-").pop().unwrap();
    let mut finished = fs::read(&open).unwrap();
    finished.extend_from_slice(&END_OF_STREAM);
    let mut damaged_last = finished.clone();
    let at = damaged_last
        .windows(9)
        .position(|window| window == b"<p>/last<")
        .unwrap();
    damaged_last[at + 4] = b'L';
    let mut trailing = finished.clone();
    trailing.extend_from_slice(b"more");
    for bytes in [damaged_last, trailing] {
        fs::write(&open, &bytes).unwrap();
        assert!(Store::open(dir.path()).is_err());
        assert_eq!(fs::read(&open).unwrap(), bytes);
    }
}

#[test]
fn a_changed_sequence_number_never_makes_one_capture_two() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1), ("/b", 1)]);
    let open = files(dir.path(), "open-").pop().unwrap();
    let left_behind = fs::read(&open).unwrap();
    store.seal(&part()).unwrap();
    drop(store);
    let two = 2u64.to_le_bytes();
    let mut tried = 0;
    for at in (0..left_behind.len() - 8).filter(|&at| left_behind[at..at + 8] == two) {
        let mut changed = left_behind.clone();
        changed[at] = 3;
        fs::write(&open, &changed).unwrap();
        if let Ok(store) = Store::open(dir.path()) {
            let ids: Vec<[u8; 32]> = store
                .records(&part())
                .unwrap()
                .iter()
                .map(|stored| stored.capture_id)
                .collect();
            let mut unique = ids.clone();
            unique.dedup();
            assert_eq!(ids.len(), unique.len(), "byte {at}");
        }
        for leftover in files(dir.path(), "open-") {
            fs::remove_file(leftover).unwrap();
        }
        tried += 1;
    }
    assert!(tried > 0);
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

#[test]
fn a_finished_file_whose_last_length_runs_past_its_end_is_damage() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1), ("/b", 1)]);
    let open = files(dir.path(), "open-").pop().unwrap();
    let last_starts = fs::metadata(&open).unwrap().len() as usize;
    record_pages(&mut store, &[("/c", 1)]);
    drop(store);
    let mut bytes = fs::read(&open).unwrap();
    bytes.extend_from_slice(&END_OF_STREAM);
    let past_the_end = (bytes.len() * 2) as u32;
    bytes[last_starts + 4..last_starts + 8].copy_from_slice(&past_the_end.to_le_bytes());
    fs::write(&open, &bytes).unwrap();
    assert!(Store::open(dir.path()).is_err());
    assert_eq!(fs::read(&open).unwrap(), bytes);
}

#[test]
fn a_file_being_written_reads_to_its_last_whole_capture_and_on_from_there_later() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1), ("/b", 1)]);
    let open = files(dir.path(), "open-").pop().unwrap();
    let two = fs::metadata(&open).unwrap().len() as usize;
    record_pages(&mut store, &[("/c", 1)]);
    drop(store);
    let whole = fs::read(&open).unwrap();
    let copy = tempfile::tempdir().unwrap();
    let live = copy.path().join(open.file_name().unwrap());
    fs::write(&live, &whole[..two + (whole.len() - two) / 2]).unwrap();
    let mut records = OpenRecords::open(&part(), &live, None, true).unwrap();
    let mut seen = Vec::new();
    while let Some(message) = records.next_message().unwrap() {
        seen.extend(message.into_iter().map(|stored| stored.sequence));
    }
    assert_eq!(seen, [1, 2]);
    let offset = records.offset();
    fs::write(&live, &whole).unwrap();
    let mut records = OpenRecords::open(&part(), &live, None, true).unwrap();
    records.resume_at(offset, 3);
    let rest = records.next_message().unwrap().unwrap();
    assert_eq!(rest[0].record.url, "https://example.com/c");
    assert!(records.next_message().unwrap().is_none());
    let misnamed = copy
        .path()
        .join(open.file_name().unwrap().to_string_lossy().replacen(
            "open-00000000000000000001",
            "open-00000000000000000005",
            1,
        ));
    fs::write(&misnamed, &whole).unwrap();
    let mut records = OpenRecords::open(&part(), &misnamed, None, true).unwrap();
    assert!(records.next_message().is_err());
}

#[test]
fn a_kept_open_file_is_counted_once_and_a_newer_one_still_counted() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1), ("/b", 1)]);
    store.seal(&part()).unwrap();
    record_pages(&mut store, &[("/c", 1)]);
    assert_eq!(files(dir.path(), "open-").len(), 2);
    assert_eq!(
        urls(&store),
        [
            "https://example.com/a",
            "https://example.com/b",
            "https://example.com/c"
        ]
    );
    assert_eq!(store.verify().unwrap(), 3);
}

#[test]
fn carried_captures_are_written_one_to_a_message() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1), ("/b", 1), ("/c", 1)]);
    drop(store);
    drop(Store::open(dir.path()).unwrap());
    let open = files(dir.path(), "open-").pop().unwrap();
    let mut records = OpenRecords::open(&part(), &open, None, false).unwrap();
    let mut sizes = Vec::new();
    while let Some(message) = records.next_message().unwrap() {
        sizes.push(message.len());
    }
    assert_eq!(sizes, [1, 1, 1]);
}

fn read_through(path: &Path) -> std::io::Result<Vec<u64>> {
    let mut records = OpenRecords::open(&part(), path, None, false)?;
    let mut seen = Vec::new();
    while let Some(message) = records.next_message()? {
        seen.extend(message.into_iter().map(|stored| stored.sequence));
    }
    Ok(seen)
}

#[test]
fn open_records_refuses_what_a_write_in_progress_cannot_leave() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/a", 1)]);
    let open = files(dir.path(), "open-").pop().unwrap();
    let second_starts = fs::metadata(&open).unwrap().len() as usize;
    record_pages(&mut store, &[("/b", 1)]);
    let third_starts = fs::metadata(&open).unwrap().len() as usize;
    record_pages(&mut store, &[("/c", 1)]);
    drop(store);
    let whole = fs::read(&open).unwrap();
    let copies = tempfile::tempdir().unwrap();
    let copy = |bytes: &[u8]| {
        let path = copies.path().join(open.file_name().unwrap());
        fs::write(&path, bytes).unwrap();
        path
    };
    assert_eq!(read_through(&copy(&whole)).unwrap(), [1, 2, 3]);
    let mut stretched = whole.clone();
    let field = body_length_field(&stretched, second_starts);
    let length = i64::from_le_bytes(stretched[field..field + 8].try_into().unwrap());
    let longer = length + (whole.len() - third_starts) as i64;
    stretched[field..field + 8].copy_from_slice(&longer.to_le_bytes());
    assert!(read_through(&copy(&stretched)).is_err());
    let mut broken = whole.clone();
    broken[second_starts] = 0;
    assert!(read_through(&copy(&broken)).is_err());
    drop(Store::open(dir.path()).unwrap());
    let carried = files(dir.path(), "open-").pop().unwrap();
    let bytes = fs::read(&carried).unwrap();
    let cut = copies.path().join(carried.file_name().unwrap());
    fs::write(&cut, &bytes[..bytes.len() - 4]).unwrap();
    assert!(read_through(&cut).is_err());
    let mut header = whole[..8].to_vec();
    header[4] ^= 1;
    assert!(read_through(&copy(&header)).is_err());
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
