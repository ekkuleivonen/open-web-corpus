use std::fs;
use std::path::{Path, PathBuf};

use owc_store::{CaptureRecord, Part, Store};
use parquet::file::reader::{FileReader, SerializedFileReader};

fn part() -> Part {
    Part::whole_site("example.com")
}

fn part_dir(dir: &Path) -> PathBuf {
    dir.join("parts/example.com/-")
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
fn damage_with_good_captures_after_it_stops_the_store_from_opening() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/first", 3), ("/second", 3), ("/third", 3)]);
    drop(store);
    let open = files(dir.path(), "open-").pop().unwrap();
    let mut bytes = fs::read(&open).unwrap();
    let at = bytes
        .windows(10)
        .position(|window| window == b"<p>/first<")
        .unwrap();
    bytes[at + 4] = b'F';
    fs::write(&open, bytes).unwrap();
    assert!(Store::open(dir.path()).is_err());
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
fn damaged_framing_with_a_capture_after_it_is_found_and_nothing_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    record_pages(&mut store, &[("/first", 3)]);
    let open = files(dir.path(), "open-").pop().unwrap();
    let second_starts = fs::metadata(&open).unwrap().len() as usize;
    record_pages(&mut store, &[("/second", 3), ("/third", 3)]);
    let mut bytes = fs::read(&open).unwrap();
    for byte in &mut bytes[second_starts + 12..second_starts + 16] {
        *byte ^= 0x5a;
    }
    fs::write(&open, &bytes).unwrap();
    assert!(store.verify().is_err());
    drop(store);
    assert!(Store::open(dir.path()).is_err());
    assert_eq!(fs::read(&open).unwrap(), bytes);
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
    let (documents_start, documents_length) =
        SerializedFileReader::new(fs::File::open(&segment).unwrap())
            .unwrap()
            .metadata()
            .row_group(0)
            .column(5)
            .byte_range();
    let mut sealed = fs::read(&segment).unwrap();
    sealed[(documents_start + documents_length / 2) as usize] ^= 0xff;
    fs::write(&segment, sealed).unwrap();
    fs::write(&open, &left_behind).unwrap();
    assert!(Store::open(dir.path()).is_err());
    assert_eq!(fs::read(&open).unwrap(), left_behind);
}
