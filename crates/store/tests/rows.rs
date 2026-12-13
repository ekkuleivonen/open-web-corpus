#[path = "../../parse_program.rs"]
mod parse_program;

use std::collections::HashMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use arrow_cast::display::{ArrayFormatter, FormatOptions};
use owc_parse::{PARSER_VERSION, ParseLimits, ParseProgram};
use owc_store::{
    CaptureRecord, DocumentsOf, Part, Readers, RowsBuilder, RowsTable, Sealed, SealedRows, Store,
    build_missing_rows, build_rows_folder, read_document_batches, read_rows_batches, rows_folder,
};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;

fn program() -> ParseProgram {
    parse_program::parse_program(ParseLimits::default())
}

fn part() -> Part {
    Part::whole_site("example.com")
}

fn part_dir(dir: &Path) -> PathBuf {
    dir.join("parts/-example.com/-")
}

fn keep(store: &mut Store, path: &str, format: &str, document: Option<&str>) {
    let mut record = CaptureRecord::new(&format!("https://example.com{path}"), 1, "r1");
    record.format = Some(format.to_owned());
    record.http_status = document.map(|_| 200);
    let body = document.map(str::as_bytes);
    store.record_response(&part(), record, body, body).unwrap();
}

fn seal(dir: &Path, store: &mut Store) -> PathBuf {
    part_dir(dir).join(store.finish_index(&part()).unwrap().unwrap())
}

fn build(dir: &Path, program: &ParseProgram) -> std::io::Result<u64> {
    build_missing_rows(dir, program, &AtomicBool::new(false))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn table(folder: &Path, name: &str, sequences: &HashMap<String, u64>) -> Vec<String> {
    let file = File::open(folder.join(format!("{name}.parquet"))).unwrap();
    let reader = ParquetRecordBatchReaderBuilder::try_new(file)
        .unwrap()
        .build()
        .unwrap();
    let options = FormatOptions::default().with_null("NULL");
    let mut rows = Vec::new();
    for batch in reader {
        let batch = batch.unwrap();
        let ids = batch
            .column_by_name("capture_id")
            .unwrap()
            .as_any()
            .downcast_ref::<arrow_array::StringArray>()
            .unwrap()
            .clone();
        let formatters: Vec<_> = batch
            .columns()
            .iter()
            .skip(1)
            .map(|array| ArrayFormatter::try_new(array.as_ref(), &options).unwrap())
            .collect();
        for at in 0..batch.num_rows() {
            let mut cells = vec![format!("#{}", sequences[ids.value(at)])];
            cells.extend(formatters.iter().map(|cell| cell.value(at).to_string()));
            rows.push(cells.join(" | "));
        }
    }
    rows
}

fn link_count(folder: &Path) -> usize {
    read_rows_batches(folder, RowsTable::Links, Some(&[]), 1024)
        .unwrap()
        .map(|batch| batch.unwrap().num_rows())
        .sum()
}

#[test]
fn every_table_is_built_from_a_segment_in_capture_then_index_order() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    keep(
        &mut store,
        "/page",
        "html",
        Some("<p id=a class=b>Hi <a href='/x#f'>go</a></p><script>{\"k\":[1]}</script>"),
    );
    keep(&mut store, "/broken.xml", "xml", Some("<a><b>"));
    keep(&mut store, "/data.json", "json", Some("{\"a\":[[1,2]]}"));
    keep(&mut store, "/table.csv", "csv", Some("a,b\nc,\"d\"\n"));
    keep(&mut store, "/plain", "unparsed", Some("plain"));
    keep(&mut store, "/gone", "html", None);
    let segment = seal(dir.path(), &mut store);
    let sequences: HashMap<String, u64> = store
        .records(&part())
        .unwrap()
        .into_iter()
        .map(|stored| (hex(&stored.capture_id), stored.sequence))
        .collect();
    assert_eq!(build(dir.path(), &program()).unwrap(), 1);
    let folder = rows_folder(&segment).unwrap();
    let tables: Vec<(&str, Vec<String>)> = ["documents", "dom", "links", "json", "csv"]
        .into_iter()
        .map(|name| (name, table(&folder, name, &sequences)))
        .collect();
    let printed: String = tables
        .iter()
        .map(|(name, rows)| format!("{name}\n{}\n", rows.join("\n")))
        .collect();
    assert_eq!(printed, EXPECTED, "\n{printed}");
}

const EXPECTED: &str = r#"documents
#1 | NULL
#2 | document_malformed
#3 | NULL
#4 | NULL
#5 | NULL
dom
#1 | 0 | NULL | 9 | 0 | 0 | document | NULL | NULL | NULL | NULL |  | Hi  go {"k":[1]} | 0 | 16
#1 | 1 | 0 | 9 | 0 | 1 | element | html | http://www.w3.org/1999/xhtml | NULL | {} |  | NULL | 0 | 16
#1 | 2 | 1 | 2 | 0 | 2 | element | head | http://www.w3.org/1999/xhtml | NULL | {} |  | NULL | 0 | 0
#1 | 3 | 1 | 9 | 1 | 2 | element | body | http://www.w3.org/1999/xhtml | NULL | {} |  | NULL | 0 | 16
#1 | 4 | 3 | 7 | 0 | 3 | element | p | http://www.w3.org/1999/xhtml | NULL | {class: b, id: a} | Hi  | NULL | 0 | 6
#1 | 5 | 4 | 5 | 0 | 4 | text | NULL | NULL | Hi  | NULL | NULL | NULL | 0 | 3
#1 | 6 | 4 | 7 | 1 | 4 | element | a | http://www.w3.org/1999/xhtml | NULL | {href: /x#f} | go | NULL | 4 | 6
#1 | 7 | 6 | 7 | 0 | 5 | text | NULL | NULL | go | NULL | NULL | NULL | 4 | 6
#1 | 8 | 3 | 9 | 1 | 3 | element | script | http://www.w3.org/1999/xhtml | NULL | {} | {"k":[1]} | NULL | 7 | 16
#1 | 9 | 8 | 9 | 0 | 4 | text | NULL | NULL | {"k":[1]} | NULL | NULL | NULL | 7 | 16
links
#1 | 6 | /x#f | go | https://example.com/x | example.com | f
json
#1 | 8 | 0 | NULL | [] | [] | object | NULL | NULL
#1 | 8 | 1 | 0 | ["k"] | [] | array | NULL | NULL
#1 | 8 | 2 | 1 | ["k",null] | [0] | number | 1 | NULL
#3 | NULL | 0 | NULL | [] | [] | object | NULL | NULL
#3 | NULL | 1 | 0 | ["a"] | [] | array | NULL | NULL
#3 | NULL | 2 | 1 | ["a",null] | [0] | array | NULL | NULL
#3 | NULL | 3 | 2 | ["a",null,null] | [0, 0] | number | 1 | NULL
#3 | NULL | 4 | 2 | ["a",null,null] | [0, 1] | number | 2 | NULL
csv
#4 | 0 | [a, b] | a,b
#4 | 1 | [c, d] | c,"d"
"#;

#[test]
fn finishing_an_index_while_the_archive_is_open_builds_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let builder = RowsBuilder::start(dir.path().to_owned(), program(), Readers::new(), |error| {
        panic!("{error}")
    });
    store.tell_when_changed(builder.waker());
    keep(
        &mut store,
        "/a",
        "html",
        Some(&"<a href=/b>b</a>".repeat(5)),
    );
    store.finish_index(&part()).unwrap();
    keep(
        &mut store,
        "/b",
        "html",
        Some(&"<a href=/a>a</a>".repeat(5)),
    );
    let segment = fs::read_dir(part_dir(dir.path()))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.to_string_lossy().ends_with(".offsets")
                && path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("segment-")
        })
        .unwrap();
    let started = Instant::now();
    while rows_folder(&segment).is_none() {
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(link_count(&rows_folder(&segment).unwrap()), 5);
}

#[test]
fn a_parse_program_that_cannot_start_leaves_no_folder_and_a_later_pass_builds_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    keep(&mut store, "/a", "html", Some("<a href=/b>b</a>"));
    let segment = seal(dir.path(), &mut store);
    let missing = ParseProgram::new(dir.path().join("missing"), ParseLimits::default());
    assert!(build(dir.path(), &missing).is_err());
    assert_eq!(rows_folder(&segment), None);
    assert_eq!(build(dir.path(), &program()).unwrap(), 1);
    assert_eq!(link_count(&rows_folder(&segment).unwrap()), 1);
}

#[test]
fn incomplete_and_half_built_folders_are_built_again_and_other_versions_removed() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let mut segments = Vec::new();
    for page in ["/incomplete", "/older", "/current"] {
        keep(
            &mut store,
            page,
            "html",
            Some(&format!("<a href='{page}/next'>next</a>")),
        );
        segments.push(seal(dir.path(), &mut store));
    }
    assert_eq!(build(dir.path(), &program()).unwrap(), 3);
    let links = |segment: &Path| {
        let folder = rows_folder(segment).unwrap();
        read_rows_batches(&folder, RowsTable::Links, None, 1024)
            .unwrap()
            .map(|batch| batch.unwrap())
            .collect::<Vec<_>>()
    };
    let built: Vec<_> = segments.iter().map(|segment| links(segment)).collect();
    let folder = |segment: &Path| {
        let name = segment.file_name().unwrap().to_string_lossy();
        let stem = &name["segment-".len()..name.len() - ".offsets".len()];
        (
            segment.with_file_name(format!("rows-v{PARSER_VERSION}-{stem}")),
            segment.with_file_name(format!("rows-v{}-{stem}", PARSER_VERSION - 1)),
        )
    };
    let (incomplete, _) = folder(&segments[0]);
    fs::remove_file(incomplete.join("links.parquet")).unwrap();
    fs::create_dir(incomplete.with_extension("tmp")).unwrap();
    let (current, older) = folder(&segments[1]);
    fs::rename(&current, &older).unwrap();
    let (current, older) = folder(&segments[2]);
    fs::create_dir(&older).unwrap();
    fs::copy(current.join("links.parquet"), older.join("links.parquet")).unwrap();
    assert_eq!(rows_folder(&segments[0]), None);
    assert_eq!(build(dir.path(), &program()).unwrap(), 2);
    let rebuilt: Vec<_> = segments.iter().map(|segment| links(segment)).collect();
    assert_eq!(rebuilt, built);
    let mut left: Vec<String> = fs::read_dir(part_dir(dir.path()))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("rows-"))
        .collect();
    left.sort();
    let mut wanted: Vec<String> = segments
        .iter()
        .map(|segment| {
            folder(segment)
                .0
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    wanted.sort();
    assert_eq!(left, wanted);
}

#[test]
fn a_damaged_segment_does_not_keep_the_later_ones_from_their_rows() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    keep(&mut store, "/a", "html", Some("<a href=/b>b</a>"));
    let damaged = seal(dir.path(), &mut store);
    keep(&mut store, "/b", "html", Some("<a href=/a>a</a>"));
    let healthy = seal(dir.path(), &mut store);
    fs::write(&damaged, b"not a segment").unwrap();
    assert!(build(dir.path(), &program()).is_err());
    assert_eq!(rows_folder(&damaged), None);
    assert_eq!(link_count(&rows_folder(&healthy).unwrap()), 1);
}

#[test]
fn a_stop_is_heard_between_captures_that_need_no_parse() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    keep(&mut store, "/plain", "unparsed", Some("plain"));
    let segment = seal(dir.path(), &mut store);
    assert!(build_rows_folder(&part(), &segment, &program(), &AtomicBool::new(true)).is_err());
    assert_eq!(rows_folder(&segment), None);
}

#[test]
fn read_rows_batches_preserves_unsorted_and_repeated_projections() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    keep(
        &mut store,
        "/a",
        "html",
        Some("<a href='https://other.org/p'>go</a>"),
    );
    let segment = seal(dir.path(), &mut store);
    assert_eq!(build(dir.path(), &program()).unwrap(), 1);
    let folder = rows_folder(&segment).unwrap();
    let batches: Vec<_> = read_rows_batches(&folder, RowsTable::Links, Some(&[5, 1, 5]), 16)
        .unwrap()
        .map(|batch| batch.unwrap())
        .collect();
    assert_eq!(batches.len(), 1);
    let batch = &batches[0];
    let schema = batch.schema();
    let names: Vec<&str> = schema
        .fields()
        .iter()
        .map(|field| field.name().as_str())
        .collect();
    assert_eq!(names, vec!["target_host", "node_index", "target_host"]);
    let host0 = batch
        .column(0)
        .as_any()
        .downcast_ref::<arrow_array::StringArray>()
        .unwrap();
    let index = batch
        .column(1)
        .as_any()
        .downcast_ref::<arrow_array::Int64Array>()
        .unwrap();
    let host2 = batch
        .column(2)
        .as_any()
        .downcast_ref::<arrow_array::StringArray>()
        .unwrap();
    assert_eq!(host0.value(0), "other.org");
    assert_eq!(index.value(0), 4);
    assert_eq!(host2.value(0), "other.org");
}

#[test]
fn read_document_batches_splits_large_documents_by_byte_budget() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let body = "a".repeat(2 * 1024 * 1024);
    for n in 0..3 {
        keep(&mut store, &format!("/{n}.txt"), "unparsed", Some(&body));
    }
    let segment = seal(dir.path(), &mut store);
    assert_eq!(build(dir.path(), &program()).unwrap(), 1);
    let folder = rows_folder(&segment).unwrap();
    let batches: Vec<_> = read_document_batches(
        &part(),
        &DocumentsOf::Sealed(Sealed {
            segment: segment.clone(),
            rows: SealedRows::Folder(folder.clone()),
        }),
        None,
        256,
    )
    .unwrap()
    .map(|batch| batch.unwrap())
    .collect();
    assert!(
        batches.len() > 1,
        "expected byte-bounded batches, got {}",
        batches.len()
    );
    let rows: usize = batches.iter().map(|batch| batch.num_rows()).sum();
    assert_eq!(rows, 3);
}
