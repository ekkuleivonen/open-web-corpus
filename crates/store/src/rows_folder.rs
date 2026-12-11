use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use arrow_array::builder::{Int64Builder, ListBuilder, MapBuilder, StringBuilder};
use arrow_array::{Array, ArrayRef, Int64Array, RecordBatch, RecordBatchOptions, StringArray};
use arrow_schema::{DataType, Field, Fields, Schema, SchemaRef};
use owc_parse::{
    CsvRow, Dom, Format, JsonRow, LinkRow, PARSER_VERSION, ParseError, ParseProgram, Rows,
};
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::{ParquetRecordBatchReader, ParquetRecordBatchReaderBuilder};
use parquet::arrow::arrow_writer::ArrowWriter;
use parquet::file::properties::WriterProperties;
use url::Url;

use crate::disk::sync_dir;
use crate::part::Part;
use crate::readers::Readers;
use crate::record::CaptureRecord;
use crate::segment::{SegmentName, default_compression, hex, read_segment, segments_in};
use crate::snapshot::{OpenRecords, Piece, piece_name, pieces_in, run_from};
use crate::store::{
    check_row, live_open_files, open_file_first, open_files_in, parts_on_disk, sealed_segments,
};

pub(crate) const FORMATS: [Format; 5] = [
    Format::Html,
    Format::Xml,
    Format::Json,
    Format::Csv,
    Format::Tsv,
];

pub struct Readable<'a> {
    pub document: &'a [u8],
    pub format: Format,
    pub content_type: Option<String>,
}

pub fn first_header<'a>(record: &'a CaptureRecord, name: &[u8]) -> Option<&'a [u8]> {
    record
        .response_headers
        .iter()
        .find(|(header, _)| header.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_slice())
}

pub fn readable<'a>(record: &CaptureRecord, document: Option<&'a [u8]>) -> Option<Readable<'a>> {
    let named = record.format.as_deref()?;
    let format = FORMATS
        .into_iter()
        .find(|format| format.as_str() == named)?;
    Some(Readable {
        document: document?,
        format,
        content_type: first_header(record, b"content-type")
            .map(|value| String::from_utf8_lossy(value).into_owned()),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowsTable {
    Documents,
    Dom,
    Links,
    Json,
    Csv,
}

impl RowsTable {
    pub fn name(self) -> &'static str {
        match self {
            RowsTable::Documents => "documents",
            RowsTable::Dom => "dom",
            RowsTable::Links => "links",
            RowsTable::Json => "json",
            RowsTable::Csv => "csv",
        }
    }

    pub fn schema(self) -> SchemaRef {
        match self {
            RowsTable::Documents => Arc::clone(&DOCUMENTS),
            RowsTable::Dom => Arc::clone(&DOM),
            RowsTable::Links => Arc::clone(&LINKS),
            RowsTable::Json => Arc::clone(&JSON),
            RowsTable::Csv => Arc::clone(&CSV),
        }
    }
}

fn capture_id_field() -> Field {
    Field::new("capture_id", DataType::Utf8, false)
}

fn list_of(data_type: DataType) -> DataType {
    DataType::List(Arc::new(Field::new("item", data_type, true)))
}

static DOCUMENTS: LazyLock<SchemaRef> = LazyLock::new(|| {
    Arc::new(Schema::new(vec![
        capture_id_field(),
        Field::new("parse_error", DataType::Utf8, true),
    ]))
});

static FULL_DOCUMENTS: LazyLock<SchemaRef> = LazyLock::new(|| {
    Arc::new(Schema::new(vec![
        capture_id_field(),
        Field::new("text", DataType::Utf8, false),
        Field::new("parse_error", DataType::Utf8, true),
    ]))
});

pub fn documents_schema() -> SchemaRef {
    Arc::clone(&FULL_DOCUMENTS)
}

fn attributes_type() -> DataType {
    let entries = Fields::from(vec![
        Field::new("key", DataType::Utf8, false),
        Field::new("value", DataType::Utf8, true),
    ]);
    DataType::Map(
        Arc::new(Field::new("entries", DataType::Struct(entries), false)),
        false,
    )
}

static DOM: LazyLock<SchemaRef> = LazyLock::new(|| {
    Arc::new(Schema::new(vec![
        capture_id_field(),
        Field::new("node_index", DataType::Int64, false),
        Field::new("parent_index", DataType::Int64, true),
        Field::new("subtree_end_index", DataType::Int64, false),
        Field::new("sibling_index", DataType::Int64, false),
        Field::new("depth", DataType::Int64, false),
        Field::new("kind", DataType::Utf8, false),
        Field::new("name", DataType::Utf8, true),
        Field::new("namespace", DataType::Utf8, true),
        Field::new("value", DataType::Utf8, true),
        Field::new("attributes", attributes_type(), true),
        Field::new("text_direct", DataType::Utf8, true),
        Field::new("text", DataType::Utf8, true),
        Field::new("text_start", DataType::Int64, false),
        Field::new("text_end", DataType::Int64, false),
    ]))
});

static LINKS: LazyLock<SchemaRef> = LazyLock::new(|| {
    Arc::new(Schema::new(vec![
        capture_id_field(),
        Field::new("node_index", DataType::Int64, false),
        Field::new("raw_href", DataType::Utf8, false),
        Field::new("anchor_text", DataType::Utf8, true),
        Field::new("target_url", DataType::Utf8, false),
        Field::new("target_host", DataType::Utf8, false),
        Field::new("fragment", DataType::Utf8, true),
    ]))
});

static JSON: LazyLock<SchemaRef> = LazyLock::new(|| {
    Arc::new(Schema::new(vec![
        capture_id_field(),
        Field::new("node_index", DataType::Int64, true),
        Field::new("value_index", DataType::Int64, false),
        Field::new("parent_index", DataType::Int64, true),
        Field::new("path", DataType::Utf8, false),
        Field::new("array_indices", list_of(DataType::Int64), false),
        Field::new("kind", DataType::Utf8, false),
        Field::new("raw", DataType::Utf8, true),
        Field::new("string_value", DataType::Utf8, true),
    ]))
});

static CSV: LazyLock<SchemaRef> = LazyLock::new(|| {
    Arc::new(Schema::new(vec![
        capture_id_field(),
        Field::new("row_index", DataType::Int64, false),
        Field::new("cells", list_of(DataType::Utf8), false),
        Field::new("raw", DataType::Utf8, false),
    ]))
});

fn index(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn ids(capture_id: &str, count: usize) -> ArrayRef {
    let mut ids = StringBuilder::with_capacity(count, count * capture_id.len());
    for _ in 0..count {
        ids.append_value(capture_id);
    }
    Arc::new(ids.finish())
}

fn integers(values: impl Iterator<Item = usize>) -> ArrayRef {
    Arc::new(values.map(index).collect::<Int64Array>())
}

fn maybe_integers(values: impl Iterator<Item = Option<usize>>) -> ArrayRef {
    Arc::new(values.map(|value| value.map(index)).collect::<Int64Array>())
}

fn texts<'a>(values: impl Iterator<Item = Option<&'a str>>) -> ArrayRef {
    Arc::new(values.collect::<StringArray>())
}

fn batch(schema: &SchemaRef, columns: Vec<ArrayRef>) -> io::Result<RecordBatch> {
    RecordBatch::try_new(schema.clone(), columns).map_err(io::Error::other)
}

fn dom_batch(capture_id: &str, dom: &Dom) -> io::Result<RecordBatch> {
    let nodes = &dom.nodes;
    let mut attributes = MapBuilder::new(None, StringBuilder::new(), StringBuilder::new());
    for node in nodes {
        match &node.attributes {
            Some(pairs) => {
                for (name, value) in pairs {
                    attributes.keys().append_value(name);
                    attributes.values().append_value(value);
                }
                attributes.append(true).map_err(io::Error::other)?;
            }
            None => attributes.append(false).map_err(io::Error::other)?,
        }
    }
    batch(
        &DOM,
        vec![
            ids(capture_id, nodes.len()),
            integers(nodes.iter().map(|node| node.node_index)),
            maybe_integers(nodes.iter().map(|node| node.parent_index)),
            integers(nodes.iter().map(|node| node.subtree_end_index)),
            integers(nodes.iter().map(|node| node.sibling_index)),
            integers(nodes.iter().map(|node| node.depth)),
            texts(nodes.iter().map(|node| Some(node.kind.as_str()))),
            texts(nodes.iter().map(|node| node.name.as_deref())),
            texts(nodes.iter().map(|node| node.namespace.as_deref())),
            texts(nodes.iter().map(|node| node.value.as_deref())),
            Arc::new(attributes.finish()),
            texts(nodes.iter().map(|node| node.text_direct.as_deref())),
            texts(
                nodes
                    .iter()
                    .map(|node| (node.node_index == 0).then_some(dom.text.as_str())),
            ),
            integers(nodes.iter().map(|node| node.text_start)),
            integers(nodes.iter().map(|node| node.text_end)),
        ],
    )
}

fn links_batch(capture_id: &str, links: &[LinkRow]) -> io::Result<RecordBatch> {
    batch(
        &LINKS,
        vec![
            ids(capture_id, links.len()),
            integers(links.iter().map(|link| link.node_index)),
            texts(links.iter().map(|link| Some(link.raw_href.as_str()))),
            texts(links.iter().map(|link| link.anchor_text.as_deref())),
            texts(links.iter().map(|link| Some(link.target_url.as_str()))),
            texts(links.iter().map(|link| Some(link.target_host.as_str()))),
            texts(links.iter().map(|link| link.fragment.as_deref())),
        ],
    )
}

fn json_batch(capture_id: &str, json: &[JsonRow]) -> io::Result<RecordBatch> {
    let mut array_indices = ListBuilder::new(Int64Builder::new());
    for row in json {
        array_indices
            .values()
            .extend(row.array_indices.iter().map(|&at| Some(index(at))));
        array_indices.append(true);
    }
    batch(
        &JSON,
        vec![
            ids(capture_id, json.len()),
            maybe_integers(json.iter().map(|row| row.node_index)),
            integers(json.iter().map(|row| row.value_index)),
            maybe_integers(json.iter().map(|row| row.parent_index)),
            texts(json.iter().map(|row| Some(row.path.as_str()))),
            Arc::new(array_indices.finish()),
            texts(json.iter().map(|row| Some(row.kind.as_str()))),
            texts(json.iter().map(|row| row.raw.as_deref())),
            texts(json.iter().map(|row| row.string_value.as_deref())),
        ],
    )
}

fn csv_batch(capture_id: &str, csv: &[CsvRow]) -> io::Result<RecordBatch> {
    let mut cells = ListBuilder::new(StringBuilder::new());
    for row in csv {
        for cell in &row.cells {
            cells.values().append_value(cell);
        }
        cells.append(true);
    }
    batch(
        &CSV,
        vec![
            ids(capture_id, csv.len()),
            integers(csv.iter().map(|row| row.row_index)),
            Arc::new(cells.finish()),
            texts(csv.iter().map(|row| Some(row.raw.as_str()))),
        ],
    )
}

struct Tables {
    documents: ArrowWriter<File>,
    dom: ArrowWriter<File>,
    links: ArrowWriter<File>,
    json: ArrowWriter<File>,
    csv: ArrowWriter<File>,
}

fn writer(folder: &Path, table: &str, schema: &SchemaRef) -> io::Result<ArrowWriter<File>> {
    let properties = WriterProperties::builder()
        .set_compression(default_compression())
        .set_max_row_group_row_count(Some(ROW_GROUP_ROWS))
        .build();
    let file = File::create(folder.join(format!("{table}.parquet")))?;
    ArrowWriter::try_new(file, schema.clone(), Some(properties)).map_err(io::Error::other)
}

fn write(writer: &mut ArrowWriter<File>, batch: io::Result<RecordBatch>) -> io::Result<()> {
    let batch = batch?;
    if batch.num_rows() == 0 {
        return Ok(());
    }
    writer.write(&batch).map_err(io::Error::other)
}

impl Tables {
    fn start(folder: &Path) -> io::Result<Tables> {
        Ok(Tables {
            documents: writer(folder, "documents", &DOCUMENTS)?,
            dom: writer(folder, "dom", &DOM)?,
            links: writer(folder, "links", &LINKS)?,
            json: writer(folder, "json", &JSON)?,
            csv: writer(folder, "csv", &CSV)?,
        })
    }

    fn add(&mut self, capture_id: [u8; 32], parsed: Result<Rows, ParseError>) -> io::Result<()> {
        let id = hex(&capture_id);
        let (rows, parse_error) = match parsed {
            Ok(rows) => (rows, None),
            Err(error) => (Rows::default(), Some(error.as_str())),
        };
        write(
            &mut self.documents,
            batch(
                &DOCUMENTS,
                vec![ids(&id, 1), texts(std::iter::once(parse_error))],
            ),
        )?;
        if let Some(dom) = &rows.dom {
            write(&mut self.dom, dom_batch(&id, dom))?;
        }
        write(&mut self.links, links_batch(&id, &rows.links))?;
        write(&mut self.json, json_batch(&id, &rows.json))?;
        write(&mut self.csv, csv_batch(&id, &rows.csv))
    }

    fn write_table(&mut self, table: RowsTable, batch: &RecordBatch) -> io::Result<()> {
        let writer = match table {
            RowsTable::Documents => &mut self.documents,
            RowsTable::Dom => &mut self.dom,
            RowsTable::Links => &mut self.links,
            RowsTable::Json => &mut self.json,
            RowsTable::Csv => &mut self.csv,
        };
        write(writer, Ok(batch.clone()))
    }

    fn finish(self, durable: bool) -> io::Result<()> {
        for writer in [self.documents, self.dom, self.links, self.json, self.csv] {
            let file = writer.into_inner().map_err(io::Error::other)?;
            if durable {
                file.sync_all()?;
            }
        }
        Ok(())
    }
}

const TABLES: [&str; 5] = ["documents", "dom", "links", "json", "csv"];

const STOP_CHECK: Duration = Duration::from_millis(20);
const PIECE_CAPTURES: usize = 64;
const BUILD_BATCH: usize = 1024;
const ROW_GROUP_ROWS: usize = 64 * 1024;

fn stem(segment: &SegmentName) -> String {
    let name = segment.file_name();
    name["segment-".len()..name.len() - ".parquet".len()].to_owned()
}

fn rows_folder_name(segment: &SegmentName) -> String {
    format!("rows-v{PARSER_VERSION}-{}", stem(segment))
}

pub(crate) fn damage(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "the peer is stopping")
}

pub(crate) fn segment_name(segment: &Path) -> io::Result<SegmentName> {
    segment
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(SegmentName::parse)
        .ok_or_else(|| damage(format!("{} is not a segment", segment.display())))
}

pub(crate) fn is_complete(folder: &Path) -> bool {
    TABLES
        .iter()
        .all(|table| folder.join(format!("{table}.parquet")).is_file())
}

pub fn rows_folder(segment: &Path) -> Option<PathBuf> {
    let name = segment_name(segment).ok()?;
    let folder = segment.with_file_name(rows_folder_name(&name));
    is_complete(&folder).then_some(folder)
}

fn parsed(
    program: &ParseProgram,
    record: &CaptureRecord,
    document: &[u8],
    stop: &AtomicBool,
) -> io::Result<Result<Rows, ParseError>> {
    let Some(readable) = readable(record, Some(document)) else {
        return Ok(Ok(Rows::default()));
    };
    let page =
        Url::parse(&record.url).map_err(|_| damage(format!("{} is not an address", record.url)))?;
    let (sender, ended) = mpsc::channel();
    let _running = program.start(
        readable.document,
        readable.format,
        readable.content_type.as_deref(),
        &page,
        move |parsed| {
            let _ = sender.send(parsed);
        },
    );
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        match ended.recv_timeout(STOP_CHECK) {
            Ok(parsed) => return parsed,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("the parse ended without an answer"));
            }
        }
    }
}

const ALL_TABLES: [RowsTable; 5] = [
    RowsTable::Documents,
    RowsTable::Dom,
    RowsTable::Links,
    RowsTable::Json,
    RowsTable::Csv,
];

fn ids_of(batch: &RecordBatch) -> io::Result<&StringArray> {
    batch
        .column(0)
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| damage("a piece's capture ids are malformed".to_owned()))
}

fn piece_holds(piece: &Piece, documented: &[String]) -> io::Result<bool> {
    let wanted: HashSet<&str> = documented.iter().map(String::as_str).collect();
    for table in ALL_TABLES {
        let mut in_order = documented.iter();
        for batch in read_rows_batches(&piece.folder, table, Some(&[0]), BUILD_BATCH)? {
            let batch = batch?;
            let ids = ids_of(&batch)?;
            for at in 0..ids.len() {
                let id = ids.value(at);
                let fits = match table {
                    RowsTable::Documents => in_order.next().is_some_and(|next| next == id),
                    _ => wanted.contains(id),
                };
                if !fits {
                    return Ok(false);
                }
            }
        }
        if table == RowsTable::Documents && in_order.next().is_some() {
            return Ok(false);
        }
    }
    Ok(true)
}

fn copy_piece(tables: &mut Tables, piece: &Piece) -> io::Result<()> {
    for table in ALL_TABLES {
        for batch in read_rows_batches(&piece.folder, table, None, BUILD_BATCH)? {
            tables.write_table(table, &batch?)?;
        }
    }
    Ok(())
}

fn parse_into(
    tables: &mut Tables,
    program: &ParseProgram,
    stop: &AtomicBool,
    capture_id: [u8; 32],
    record: &CaptureRecord,
    document: Option<&[u8]>,
) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Err(stopped());
    }
    let Some(document) = document else {
        return Ok(());
    };
    let parsed = parsed(program, record, document, stop)?;
    tables.add(capture_id, parsed)
}

pub fn build_rows_folder(
    part: &Part,
    segment: &Path,
    program: &ParseProgram,
    stop: &AtomicBool,
) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Err(stopped());
    }
    let name = segment_name(segment)?;
    let dir = segment
        .parent()
        .ok_or_else(|| io::Error::other("a segment is in a folder"))?;
    let folder_name = rows_folder_name(&name);
    let unfinished = dir.join(format!("{folder_name}.tmp"));
    if unfinished.exists() {
        fs::remove_dir_all(&unfinished)?;
    }
    let rows = read_segment(segment, true)?;
    if SegmentName::of(&rows).as_ref() != Some(&name) {
        return Err(damage(format!(
            "{} does not hold the captures its name says",
            segment.display()
        )));
    }
    let mut records = Vec::with_capacity(rows.len());
    for (row, sequence) in rows.iter().zip(name.first..) {
        records.push(check_row(row, part, sequence, true).map_err(damage)?);
    }
    let index = |sequence: u64| (sequence - name.first) as usize;
    let run = run_from(&pieces_in(dir)?, name.first, name.last + 1);
    let mut usable = run
        .iter()
        .take_while(|piece| {
            let documented: Vec<String> = rows[index(piece.first)..=index(piece.last)]
                .iter()
                .filter(|row| row.document.is_some())
                .map(|row| hex(&row.capture_id))
                .collect();
            piece_holds(piece, &documented).unwrap_or(false)
        })
        .count();
    let mut tables = loop {
        fs::create_dir(&unfinished)?;
        let mut tables = Tables::start(&unfinished)?;
        match run[..usable]
            .iter()
            .position(|piece| copy_piece(&mut tables, piece).is_err())
        {
            None => break tables,
            Some(failed) => {
                drop(tables);
                fs::remove_dir_all(&unfinished)?;
                usable = failed;
            }
        }
    };
    let parsed_from = run[..usable]
        .last()
        .map_or(0, |piece| index(piece.last) + 1);
    for (row, record) in rows.iter().zip(&records).skip(parsed_from) {
        parse_into(
            &mut tables,
            program,
            stop,
            row.capture_id,
            record,
            row.document.as_deref(),
        )?;
    }
    tables.finish(true)?;
    sync_dir(&unfinished)?;
    let folder = dir.join(&folder_name);
    if folder.exists() {
        fs::remove_dir_all(&folder)?;
    }
    fs::rename(&unfinished, &folder)?;
    sync_dir(dir)
}

fn remove_other_versions(segment: &Path) -> io::Result<()> {
    let name = segment_name(segment)?;
    let current = rows_folder_name(&name);
    let ending = format!("-{}", stem(&name));
    let dir = segment
        .parent()
        .ok_or_else(|| io::Error::other("a segment is in a folder"))?;
    let mut removed = false;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(other) = path.file_name().and_then(|other| other.to_str()) else {
            continue;
        };
        if other != current && other.starts_with("rows-v") && other.ends_with(&ending) {
            fs::remove_dir_all(&path)?;
            removed = true;
        }
    }
    if removed {
        sync_dir(dir)?;
    }
    Ok(())
}

pub fn build_missing_rows(
    dir: &Path,
    program: &ParseProgram,
    stop: &AtomicBool,
) -> io::Result<u64> {
    let mut built = 0;
    let mut failed = None;
    for (part, segment) in sealed_segments(dir)? {
        let done = if rows_folder(&segment).is_none() {
            build_rows_folder(&part, &segment, program, stop).map(|()| built += 1)
        } else {
            Ok(())
        };
        if let Err(error) = done.and_then(|()| remove_other_versions(&segment)) {
            if stop.load(Ordering::Relaxed) {
                return Err(error);
            }
            failed.get_or_insert(error);
        }
    }
    failed.map_or(Ok(built), Err)
}

struct Cursor {
    offset: u64,
    next: u64,
}

struct Builder {
    dir: PathBuf,
    program: ParseProgram,
    readers: Arc<Readers>,
    cursors: HashMap<PathBuf, Cursor>,
    failed: HashSet<PathBuf>,
    superseded: HashMap<PathBuf, u64>,
    versions_checked: bool,
}

impl Builder {
    fn pass(&mut self, stop: &AtomicBool, report: &dyn Fn(io::Error)) -> io::Result<bool> {
        let mut worked = false;
        let mut live = HashSet::new();
        for part in parts_on_disk(&self.dir)? {
            let part_dir = self.dir.join("parts").join(part.dir());
            let sealed_through = segments_in(&part_dir)?
                .last()
                .map_or(0, |(name, _)| name.last);
            for open in live_open_files(&part_dir, sealed_through)? {
                live.insert(open.clone());
                if self.failed.contains(&open) {
                    continue;
                }
                match self.piece(&part, &part_dir, &open, stop) {
                    Ok(made) => worked |= made,
                    Err(error) if stop.load(Ordering::Relaxed) => return Err(error),
                    Err(error) => {
                        self.failed.insert(open);
                        report(error);
                    }
                }
            }
        }
        self.cursors.retain(|path, _| live.contains(path));
        let segments = sealed_segments(&self.dir)?;
        for (part, segment) in &segments {
            if rows_folder(segment).is_some() || self.failed.contains(segment) {
                continue;
            }
            match build_rows_folder(part, segment, &self.program, stop)
                .and_then(|()| remove_other_versions(segment))
            {
                Ok(()) => {
                    worked = true;
                    break;
                }
                Err(error) if stop.load(Ordering::Relaxed) => return Err(error),
                Err(error) => {
                    self.failed.insert(segment.clone());
                    report(error);
                }
            }
        }
        if !self.versions_checked {
            self.versions_checked = true;
            for (_, segment) in &segments {
                if rows_folder(segment).is_some()
                    && let Err(error) = remove_other_versions(segment)
                {
                    report(error);
                }
            }
        }
        worked |= self.delete_superseded(report)?;
        worked |= self
            .readers
            .wait_for(self.superseded.values().min().copied());
        Ok(worked)
    }

    fn piece(
        &mut self,
        part: &Part,
        part_dir: &Path,
        open: &Path,
        stop: &AtomicBool,
    ) -> io::Result<bool> {
        let mut records = OpenRecords::open(part, open, None, true)?;
        let cursor = match self.cursors.get(open) {
            Some(cursor) => Cursor {
                offset: cursor.offset,
                next: cursor.next,
            },
            None => {
                let first = open_file_first(open).unwrap_or(1);
                let next = run_from(&pieces_in(part_dir)?, first, u64::MAX)
                    .last()
                    .map_or(first, |piece| piece.last + 1);
                Cursor { offset: 0, next }
            }
        };
        if cursor.offset > 0 {
            records.resume_at(cursor.offset, cursor.next);
        }
        let mut taken = Vec::new();
        while taken.len() < PIECE_CAPTURES {
            let Some(message) = records.next_message()? else {
                break;
            };
            taken.extend(
                message
                    .into_iter()
                    .filter(|stored| stored.sequence >= cursor.next),
            );
        }
        let (Some(first), Some(last)) = (taken.first(), taken.last()) else {
            return Ok(false);
        };
        let folder = part_dir.join(piece_name(first.sequence, last.sequence));
        let unfinished = folder.with_extension("tmp");
        let written = (|| {
            if unfinished.exists() {
                fs::remove_dir_all(&unfinished)?;
            }
            fs::create_dir(&unfinished)?;
            let mut tables = Tables::start(&unfinished)?;
            for stored in &taken {
                parse_into(
                    &mut tables,
                    &self.program,
                    stop,
                    stored.capture_id,
                    &stored.record,
                    stored.document.as_deref(),
                )?;
            }
            tables.finish(false)?;
            fs::rename(&unfinished, &folder)
        })();
        if let Err(error) = written {
            let _ = fs::remove_dir_all(&unfinished);
            return Err(error);
        }
        self.cursors.insert(
            open.to_owned(),
            Cursor {
                offset: records.offset(),
                next: last.sequence + 1,
            },
        );
        Ok(true)
    }

    fn delete_superseded(&mut self, report: &dyn Fn(io::Error)) -> io::Result<bool> {
        for part in parts_on_disk(&self.dir)? {
            let part_dir = self.dir.join("parts").join(part.dir());
            let pieces = pieces_in(&part_dir)?;
            let open_files = open_files_in(&part_dir)?;
            for (name, segment) in segments_in(&part_dir)? {
                if rows_folder(&segment).is_none() {
                    continue;
                }
                let within = |first: u64| first >= name.first && first <= name.last;
                let covered = pieces
                    .iter()
                    .filter(|piece| within(piece.first))
                    .map(|piece| piece.folder.clone())
                    .chain(
                        open_files
                            .iter()
                            .filter(|path| open_file_first(path).is_some_and(within))
                            .cloned(),
                    );
                for path in covered {
                    let entered = self.readers.last_entered();
                    self.superseded.entry(path).or_insert(entered);
                }
            }
        }
        let mut deleted = false;
        let ready: Vec<PathBuf> = self
            .superseded
            .iter()
            .filter(|(_, cutoff)| self.readers.clear_of(**cutoff))
            .map(|(path, _)| path.clone())
            .collect();
        for path in ready {
            let removed = if path.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            match removed {
                Ok(()) => {
                    deleted = true;
                    self.superseded.remove(&path);
                    self.cursors.remove(&path);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    self.superseded.remove(&path);
                }
                Err(error) => report(error),
            }
        }
        Ok(deleted)
    }
}

pub struct RowsBuilder {
    stop: Arc<AtomicBool>,
    waiting: Arc<AtomicBool>,
    wake: Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl RowsBuilder {
    pub fn start(
        dir: PathBuf,
        program: ParseProgram,
        readers: Arc<Readers>,
        report: impl Fn(io::Error) + Send + 'static,
    ) -> RowsBuilder {
        let stop = Arc::new(AtomicBool::new(false));
        let (wake, woken) = mpsc::channel();
        readers.wake_on_leave(wake.clone());
        let stopping = Arc::clone(&stop);
        let waiting = Arc::new(AtomicBool::new(false));
        let idle = Arc::clone(&waiting);
        let thread = thread::spawn(move || {
            let mut builder = Builder {
                dir,
                program,
                readers,
                cursors: HashMap::new(),
                failed: HashSet::new(),
                superseded: HashMap::new(),
                versions_checked: false,
            };
            loop {
                if stopping.load(Ordering::Relaxed) {
                    return;
                }
                match builder.pass(&stopping, &report) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(error) => {
                        if stopping.load(Ordering::Relaxed) {
                            return;
                        }
                        report(error);
                    }
                }
                idle.store(true, Ordering::SeqCst);
                let woke = woken.recv();
                idle.store(false, Ordering::SeqCst);
                if woke.is_err() {
                    return;
                }
                while woken.try_recv().is_ok() {}
                builder.failed.clear();
            }
        });
        RowsBuilder {
            stop,
            waiting,
            wake,
            thread: Some(thread),
        }
    }

    pub fn waker(&self) -> Sender<()> {
        self.wake.clone()
    }

    pub fn is_waiting(&self) -> bool {
        self.waiting.load(Ordering::SeqCst)
    }
}

impl Drop for RowsBuilder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.wake.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub struct RowsBatches {
    path: PathBuf,
    kind: BatchesKind,
}

enum BatchesKind {
    EmptyColumns {
        schema: SchemaRef,
        remaining: usize,
        batch_size: usize,
    },
    Parquet {
        reader: ParquetRecordBatchReader,
        schema: SchemaRef,
        order: Option<Vec<usize>>,
    },
}

impl Iterator for RowsBatches {
    type Item = io::Result<RecordBatch>;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.kind {
            BatchesKind::EmptyColumns {
                schema,
                remaining,
                batch_size,
            } => {
                if *remaining == 0 {
                    return None;
                }
                let take = (*remaining).min(*batch_size);
                *remaining -= take;
                let options = RecordBatchOptions::new().with_row_count(Some(take));
                Some(
                    RecordBatch::try_new_with_options(Arc::clone(schema), Vec::new(), &options)
                        .map_err(io::Error::other),
                )
            }
            BatchesKind::Parquet {
                reader,
                schema,
                order,
            } => {
                let next = match catch_unwind(AssertUnwindSafe(|| reader.next())) {
                    Ok(Some(Ok(batch))) => batch,
                    Ok(Some(Err(error))) => return Some(Err(io::Error::other(error))),
                    Ok(None) => return None,
                    Err(_) => {
                        return Some(Err(damage(format!(
                            "{} is too damaged to read",
                            self.path.display()
                        ))));
                    }
                };
                match order {
                    None => Some(Ok(next)),
                    Some(order) => {
                        let columns = order
                            .iter()
                            .map(|&at| Arc::clone(next.column(at)))
                            .collect();
                        Some(
                            RecordBatch::try_new(Arc::clone(schema), columns)
                                .map_err(io::Error::other),
                        )
                    }
                }
            }
        }
    }
}

fn schema_matches(actual: &Schema, expected: &Schema) -> bool {
    actual.fields().len() == expected.fields().len()
        && actual
            .fields()
            .iter()
            .zip(expected.fields().iter())
            .all(|(a, b)| {
                a.name() == b.name()
                    && a.data_type() == b.data_type()
                    && a.is_nullable() == b.is_nullable()
            })
}

pub fn read_rows_batches(
    folder: &Path,
    table: RowsTable,
    projection: Option<&[usize]>,
    batch_size: usize,
) -> io::Result<RowsBatches> {
    let path = folder.join(format!("{}.parquet", table.name()));
    catch_unwind(AssertUnwindSafe(|| {
        open_rows_batches(&path, table, projection, batch_size)
    }))
    .unwrap_or_else(|_| Err(damage(format!("{} is too damaged to read", path.display()))))
}

fn open_rows_batches(
    path: &Path,
    table: RowsTable,
    projection: Option<&[usize]>,
    batch_size: usize,
) -> io::Result<RowsBatches> {
    let batch_size = batch_size.max(1);
    let expected = table.schema();
    let builder =
        ParquetRecordBatchReaderBuilder::try_new(File::open(path)?).map_err(io::Error::other)?;
    if !schema_matches(builder.schema(), &expected) {
        return Err(damage(format!("{} is malformed", path.display())));
    }
    let Some(indices) = projection else {
        let reader = builder
            .with_batch_size(batch_size)
            .build()
            .map_err(io::Error::other)?;
        return Ok(RowsBatches {
            path: path.to_path_buf(),
            kind: BatchesKind::Parquet {
                reader,
                schema: expected,
                order: None,
            },
        });
    };
    let projected = Arc::new(expected.project(indices).map_err(io::Error::other)?);
    if indices.is_empty() {
        let rows = usize::try_from(builder.metadata().file_metadata().num_rows())
            .map_err(|_| damage(format!("{} is malformed", path.display())))?;
        return Ok(RowsBatches {
            path: path.to_path_buf(),
            kind: BatchesKind::EmptyColumns {
                schema: projected,
                remaining: rows,
                batch_size,
            },
        });
    }
    let mut sorted = indices.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let order = if sorted == indices {
        None
    } else {
        Some(
            indices
                .iter()
                .map(|index| {
                    sorted
                        .binary_search(index)
                        .expect("every projected index is in the deduplicated list")
                })
                .collect(),
        )
    };
    let mask = ProjectionMask::roots(builder.parquet_schema(), sorted);
    let reader = builder
        .with_projection(mask)
        .with_batch_size(batch_size)
        .build()
        .map_err(io::Error::other)?;
    Ok(RowsBatches {
        path: path.to_path_buf(),
        kind: BatchesKind::Parquet {
            reader,
            schema: projected,
            order,
        },
    })
}
