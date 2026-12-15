#[path = "../../test_peer.rs"]
mod test_peer;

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
    CaptureRecord, Part, Readers, RowsBuilder, RowsFile, RowsTable, Store, build_missing_rows,
    read_document_batches, read_rows_batches, snapshot,
};
use parquet::arrow::ArrowWriter;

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

fn file_for(dir: &Path, segment: &Path, table: RowsTable) -> Option<RowsFile> {
    let snapshot = snapshot(dir).unwrap().remove(0);
    snapshot
        .archives
        .iter()
        .find(|of| of.archive.path == segment && of.ready())?;
    snapshot
        .ranges
        .into_iter()
        .flatten()
        .find(|file| file.table == table)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn table(file: &RowsFile, sequences: &HashMap<String, u64>) -> Vec<String> {
    let reader = read_rows_batches(file, None, 1024).unwrap();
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
            rows.push((sequences[ids.value(at)], cells.join(" | ")));
        }
    }
    rows.sort_by_key(|(sequence, _)| *sequence);
    rows.into_iter().map(|(_, row)| row).collect()
}

fn link_count(file: &RowsFile) -> usize {
    read_rows_batches(file, Some(&[]), 1024)
        .unwrap()
        .map(|batch| batch.unwrap().num_rows())
        .sum()
}

#[test]
fn each_table_keeps_the_rows_of_a_capture_in_index_order() {
    let dir = test_peer::folder().unwrap();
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
    assert_eq!(build(dir.path(), &program()).unwrap(), 6);
    let tables: Vec<_> = [
        RowsTable::Documents,
        RowsTable::Dom,
        RowsTable::Links,
        RowsTable::Json,
        RowsTable::Csv,
    ]
    .into_iter()
    .map(|kind| {
        (
            kind.name(),
            table(&file_for(dir.path(), &segment, kind).unwrap(), &sequences),
        )
    })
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
    let dir = test_peer::folder().unwrap();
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
    let segment = snapshot(dir.path()).unwrap()[0].archives[0]
        .archive
        .path
        .clone();
    let started = Instant::now();
    while !builder.is_waiting()
        || snapshot(dir.path()).unwrap()[0]
            .archives
            .iter()
            .any(|of| !of.ready())
    {
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        link_count(&file_for(dir.path(), &segment, RowsTable::Links).unwrap()),
        10
    );
}

#[test]
fn a_parse_program_that_cannot_start_publishes_nothing_and_a_later_pass_retries() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    keep(&mut store, "/a", "html", Some("<a href=/b>b</a>"));
    let segment = seal(dir.path(), &mut store);
    let missing = ParseProgram::new(dir.path().join("missing"), ParseLimits::default());
    assert!(build(dir.path(), &missing).is_err());
    assert_eq!(file_for(dir.path(), &segment, RowsTable::Links), None);
    assert_eq!(build(dir.path(), &program()).unwrap(), 1);
    assert_eq!(
        link_count(&file_for(dir.path(), &segment, RowsTable::Links).unwrap()),
        1
    );
}

fn write_old_tables(dir: &Path, segment: &Path, old: &Path) {
    fs::create_dir(old).unwrap();
    for table in [
        RowsTable::Documents,
        RowsTable::Dom,
        RowsTable::Links,
        RowsTable::Json,
        RowsTable::Csv,
    ] {
        let out = File::create(old.join(format!("{}.parquet", table.name()))).unwrap();
        let mut writer = ArrowWriter::try_new(out, table.schema(), None).unwrap();
        if let Some(file) = file_for(dir, segment, table) {
            for batch in read_rows_batches(&file, None, 1024).unwrap() {
                writer.write(&batch.unwrap()).unwrap();
            }
        }
        writer.close().unwrap();
    }
}

#[test]
fn committed_streams_cannot_advance_coverage_until_the_parsed_head_is_published() {
    let dir = test_peer::folder().unwrap();
    let dir = dir.path();
    let mut store = Store::open(dir).unwrap();
    let head = part_dir(dir).join(format!("parsed-v{PARSER_VERSION}"));
    let inputs = || {
        owc_store::published_part(dir, &part(), |_| true)
            .unwrap()
            .unwrap()
            .inputs
            .unwrap()
    };
    keep(&mut store, "/a", "html", Some("<h1>One</h1>"));
    assert_eq!(build(dir, &program()).unwrap(), 1);
    let previous = fs::read(&head).unwrap();
    let first = inputs().1;
    keep(&mut store, "/b", "html", Some("<h1>Two</h1>"));
    assert_eq!(build(dir, &program()).unwrap(), 1);
    let both = inputs().1;
    assert_eq!(both.count, 2);
    fs::write(&head, previous).unwrap();
    assert_eq!(inputs(), (both.clone(), first));
    assert_eq!(build(dir, &program()).unwrap(), 1);
    assert_eq!(inputs(), (both.clone(), both));
}

#[test]
fn existing_parquet_pieces_and_new_streams_share_one_part_without_a_reparse() {
    use owc_store::record::sha256;
    let dir = test_peer::folder().unwrap();
    let dir = dir.path();
    let mut store = Store::open(dir).unwrap();
    keep(&mut store, "/a", "html", Some("<a href=/b>b</a>"));
    let segment = seal(dir, &mut store);
    build(dir, &program()).unwrap();
    let current = file_for(dir, &segment, RowsTable::Links).unwrap();
    let folder = current.path.parent().unwrap();
    let old = folder.with_file_name("1");
    write_old_tables(dir, &segment, &old);
    let bytes = fs::read_dir(&old)
        .unwrap()
        .map(|f| f.unwrap().metadata().unwrap().len())
        .sum::<u64>();
    let id = store.records(&part()).unwrap()[0].capture_id;
    let key = owc_store::ParsedKey::new("https://example.com/a", Some((1, id))).unwrap();
    let mut captures = minicbor::to_vec([(key, bytes, true)]).unwrap();
    captures.extend(sha256(&captures));
    fs::write(old.join("visits"), captures).unwrap();
    let mut head = minicbor::to_vec((2, vec![(None::<u8>, vec![(1, 1, 1, 1, bytes)])])).unwrap();
    head.extend(sha256(&head));
    fs::write(
        part_dir(dir).join(format!("parsed-v{PARSER_VERSION}")),
        head,
    )
    .unwrap();
    let missing = ParseProgram::new(dir.join("missing"), ParseLimits::default());
    assert_eq!(build(dir, &missing).unwrap(), 0);
    assert_eq!(
        link_count(&file_for(dir, &segment, RowsTable::Links).unwrap()),
        1
    );
    let before = owc_store::published_part(dir, &part(), |_| true)
        .unwrap()
        .unwrap();
    fs::remove_file(old.join("visits")).unwrap();
    let after = owc_store::published_part(dir, &part(), |_| false)
        .unwrap()
        .unwrap();
    assert_eq!(after.source, before.source);
    assert_eq!(after.ranges[0].version, before.ranges[0].version);
    assert_eq!(after.ranges[0].first.capture, Some((1, id.into())));
    keep(&mut store, "/b", "html", Some("<a href=/a>a</a>"));
    assert_eq!(build(dir, &program()).unwrap(), 1);
    assert_eq!(build(dir, &missing).unwrap(), 0);
    let files = snapshot(dir).unwrap().remove(0).ranges.remove(0);
    assert_eq!(
        files
            .iter()
            .filter(|f| f.table == RowsTable::Links)
            .map(link_count)
            .sum::<usize>(),
        2
    );
    assert_eq!(store.verify().unwrap(), 2);
}

#[test]
fn a_previous_versions_sealed_rows_are_moved_without_parsing_again() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    keep(&mut store, "/a", "html", Some("<a href=/b>b</a>"));
    let segment = seal(dir.path(), &mut store);
    build(dir.path(), &program()).unwrap();
    let name = segment
        .file_stem()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("segment-")
        .unwrap();
    let old = segment.with_file_name(format!("rows-v{PARSER_VERSION}-{name}"));
    write_old_tables(dir.path(), &segment, &old);
    fs::remove_dir_all(dir.path().join("index/parsed")).unwrap();
    fs::remove_file(part_dir(dir.path()).join(format!("parsed-v{PARSER_VERSION}"))).unwrap();
    assert_eq!(
        link_count(&file_for(dir.path(), &segment, RowsTable::Links).unwrap()),
        1
    );
    let missing = ParseProgram::new(dir.path().join("missing"), ParseLimits::default());
    assert_eq!(build(dir.path(), &missing).unwrap(), 1);
    assert!(!old.exists());
    assert_eq!(
        link_count(&file_for(dir.path(), &segment, RowsTable::Links).unwrap()),
        1
    );
}

#[test]
fn restart_reclaims_superseded_versions_and_an_already_imported_folder_only() {
    let dir = test_peer::folder().unwrap();
    let dir = dir.path();
    let mut store = Store::open(dir).unwrap();
    keep(&mut store, "/a", "html", Some("<a href=/b>b</a>"));
    let segment = seal(dir, &mut store);
    build(dir, &program()).unwrap();
    let current = file_for(dir, &segment, RowsTable::Links).unwrap();
    let versions = current
        .path
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let name = segment
        .file_stem()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("segment-")
        .unwrap();
    let old = PARSER_VERSION - 1;
    let obsolete = [
        versions.join(format!("v{old}")),
        part_dir(dir).join(format!("rows-v{old}-{name}")),
        part_dir(dir).join(format!("rows-v{PARSER_VERSION}-{name}")),
    ];
    let keep = [
        versions.join(format!("v{}", PARSER_VERSION + 1)),
        part_dir(dir).join(format!("rows-v{old}-backup")),
    ];
    let head = part_dir(dir).join(format!("parsed-v{old}"));
    fs::write(&head, b"old").unwrap();
    for path in obsolete.iter().chain(&keep) {
        fs::create_dir(path).unwrap();
    }
    assert_eq!(build(dir, &program()).unwrap(), 0);
    for path in obsolete.iter().chain([&head]) {
        assert!(!path.exists(), "{} was left behind", path.display());
    }
    assert!(keep.iter().all(|p| p.exists()));
    assert_eq!(link_count(&current), 1);
    assert_eq!(store.verify().unwrap(), 1);
}

#[test]
fn a_damaged_segment_does_not_keep_the_later_ones_from_their_rows() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    keep(&mut store, "/a", "html", Some("<a href=/b>b</a>"));
    let damaged = seal(dir.path(), &mut store);
    keep(&mut store, "/b", "html", Some("<a href=/a>a</a>"));
    let healthy = seal(dir.path(), &mut store);
    fs::write(&damaged, b"not a segment").unwrap();
    assert!(build(dir.path(), &program()).is_err());
    assert_eq!(file_for(dir.path(), &damaged, RowsTable::Links), None);
    assert_eq!(
        link_count(&file_for(dir.path(), &healthy, RowsTable::Links).unwrap()),
        1
    );
}

#[test]
fn a_stop_is_heard_between_captures_that_need_no_parse() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    keep(&mut store, "/plain", "unparsed", Some("plain"));
    let segment = seal(dir.path(), &mut store);
    assert!(build_missing_rows(dir.path(), &program(), &AtomicBool::new(true)).is_err());
    assert_eq!(file_for(dir.path(), &segment, RowsTable::Links), None);
}

#[test]
fn read_rows_batches_preserves_unsorted_and_repeated_projections() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    keep(
        &mut store,
        "/a",
        "html",
        Some("<a href='https://other.org/p'>go</a>"),
    );
    let segment = seal(dir.path(), &mut store);
    assert_eq!(build(dir.path(), &program()).unwrap(), 1);
    let file = file_for(dir.path(), &segment, RowsTable::Links).unwrap();
    assert!(matches!(file.format, owc_store::RowsFormat::Open(_)));
    check_projection(&file);
    let builder = RowsBuilder::start_with(
        dir.path().to_owned(),
        program(),
        Readers::new(),
        owc_store::RowsPolicy {
            stream_bytes: 1,
            ..Default::default()
        },
        |e| panic!("{e}"),
    );
    let started = Instant::now();
    while !builder.is_waiting() {
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    let file = file_for(dir.path(), &segment, RowsTable::Links).unwrap();
    assert_eq!(file.format, owc_store::RowsFormat::Parquet);
    check_projection(&file);
}

fn check_projection(file: &RowsFile) {
    let batches: Vec<_> = read_rows_batches(file, Some(&[5, 1, 5]), 16)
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
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let body = "a".repeat(2 * 1024 * 1024);
    for n in 0..3 {
        keep(&mut store, &format!("/{n}.txt"), "unparsed", Some(&body));
    }
    seal(dir.path(), &mut store);
    assert_eq!(build(dir.path(), &program()).unwrap(), 3);
    let batches: Vec<_> = read_document_batches(
        &part(),
        &snapshot(dir.path()).unwrap()[0].archives[0],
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
