#[path = "../../parse_program.rs"]
mod parse_program;

use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use flate2::read::MultiGzDecoder;
use owc_keys::PeerKey;
use owc_parse::{ParseLimits, ParseProgram};
use owc_store::{Part, Store, convert, record::signed_message, rows_folder, sealed_segments};
use warc::{WarcHeader, WarcReader};

fn old_collection(dir: &Path) -> PathBuf {
    let part = dir.join("parts/-example.com/-");
    fs::create_dir_all(&part).unwrap();
    fs::write(dir.join("peer.key"), [7; 32]).unwrap();
    fs::write(dir.join("lock"), []).unwrap();
    let mut open = None;
    for entry in fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/legacy")).unwrap() {
        let entry = entry.unwrap();
        let file = part.join(entry.file_name());
        fs::copy(entry.path(), &file).unwrap();
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("open-00000000000000000002-")
        {
            open = Some(file);
        }
    }
    open.unwrap()
}

#[test]
fn an_old_gzip_visit_keeps_its_id_and_signature_without_inventing_a_gzip_response() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old");
    let copy = dir.path().join("new");
    let open = old_collection(&old);
    let before = fs::read(&open).unwrap();
    let unfinished = [
        open.with_extension("arrows.tmp"),
        open.with_file_name("segment-1.parquet.tmp"),
    ];
    for path in &unfinished {
        fs::write(path, b"partial").unwrap();
    }
    assert!(
        Store::open(&old)
            .err()
            .unwrap()
            .to_string()
            .contains("peer convert")
    );
    let program = parse_program::parse_program(ParseLimits::default());
    assert_eq!(convert(&old, &copy, &program).unwrap(), 2);
    assert_eq!(fs::read(open).unwrap(), before);
    for path in &unfinished {
        assert_eq!(fs::read(path).unwrap(), b"partial");
    }
    let key = PeerKey::load(&old).unwrap();
    let store = Store::open(&copy).unwrap();
    assert_eq!(store.peer(), key.public());
    let visits = store.captures(&Part::whole_site("example.com")).unwrap();
    assert_eq!(visits.len(), 2);
    for (visit, id) in visits.iter().zip([
        "408f39cdacca17b0757c381db08151624b5297d808c0f73565e559f8c703c4fc",
        "c736c385e926e790baa5a2bafa1a9991441d6eb6aff2c60d842ca859045e8f9b",
    ]) {
        let hex: String = visit
            .capture_id
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(hex, id);
        assert_eq!(
            visit.signature,
            key.sign(&signed_message(&visit.record.encode()))
        );
        assert_eq!(visit.record.body_sha256, None);
        assert_eq!(
            visit.document.as_deref(),
            Some(b"<h2>Cancellation</h2>".as_slice())
        );
    }
    for (_, path) in sealed_segments(&copy).unwrap() {
        let file = BufReader::new(MultiGzDecoder::new(fs::File::open(path).unwrap()));
        let mut members = WarcReader::new(file).iter_raw_records();
        let (meta, _) = members.next().unwrap().unwrap();
        let (resource, bytes) = members.next().unwrap().unwrap();
        assert_eq!(
            meta.headers[&WarcHeader::RefersTo],
            resource.headers[&WarcHeader::RecordID]
        );
        assert_eq!(resource.headers[&WarcHeader::WarcType], b"resource");
        assert_eq!(
            resource.headers[&WarcHeader::from("OWC-Content-Decoded")],
            b"true"
        );
        assert_eq!(bytes, b"<h2>Cancellation</h2>");
        assert!(members.next().is_none());
    }
}

#[test]
fn a_damaged_legacy_tail_never_publishes_the_prefix_or_alters_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old");
    let copy = dir.path().join("new");
    let open = old_collection(&old);
    let program = parse_program::parse_program(ParseLimits::default());
    let bytes = fs::read(&open).unwrap();
    let mut changed = bytes.clone();
    let at = changed
        .windows(6)
        .position(|bytes| bytes == b"Cancel")
        .unwrap();
    changed[at] ^= 1;
    let mut stretched = bytes.clone();
    assert_eq!(&stretched[480..488], &768u64.to_le_bytes());
    stretched[480..488].copy_from_slice(&832u64.to_le_bytes());
    stretched.extend_from_slice(&[0; 64]);
    for damaged in [changed, bytes[..bytes.len() - 1].to_vec(), stretched] {
        fs::write(&open, &damaged).unwrap();
        let error = convert(&old, &copy, &program).unwrap_err().to_string();
        if damaged.len() < bytes.len() {
            assert!(error.contains("old build"), "{error}");
            assert!(error.contains("copy"), "{error}");
        }
        assert!(!copy.exists());
        assert_eq!(fs::read(&open).unwrap(), damaged);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn conversion_keeps_existing_query_rows_even_if_the_parser_is_no_longer_available() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old");
    let open = old_collection(&old);
    let first = dir.path().join("first");
    let program = parse_program::parse_program(ParseLimits::default());
    convert(&old, &first, &program).unwrap();
    for (index, (_, segment)) in sealed_segments(&first).unwrap().iter().enumerate() {
        let folder = rows_folder(segment).unwrap();
        let name = if index == 0 {
            folder.file_name().unwrap().to_owned()
        } else {
            format!(
                "rows-v{}-piece-{:020}-{:020}",
                owc_parse::PARSER_VERSION,
                2,
                2
            )
            .into()
        };
        fs::rename(&folder, open.with_file_name(name)).unwrap();
    }
    let next = dir.path().join("next");
    let unavailable = ParseProgram::new(dir.path().join("missing"), ParseLimits::default());
    assert_eq!(convert(&old, &next, &unavailable).unwrap(), 2);
    for (_, path) in sealed_segments(&next).unwrap() {
        let rows = owc_store::read_rows_batches(
            &rows_folder(&path).unwrap(),
            owc_store::RowsTable::Dom,
            None,
            1024,
        )
        .unwrap();
        assert!(rows.map(|batch| batch.unwrap().num_rows()).sum::<usize>() > 0);
    }
}
