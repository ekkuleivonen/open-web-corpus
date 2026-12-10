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
    characters,
};
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::{ParquetRecordBatchReader, ParquetRecordBatchReaderBuilder};
use parquet::arrow::arrow_writer::ArrowWriter;
use parquet::file::properties::WriterProperties;
use sha2::{Digest, Sha256};
use url::Url;

use crate::disk::sync_dir;
use crate::part::Part;
use crate::record::CaptureRecord;
use crate::rows::row_at;
use crate::segment::{SegmentName, default_compression, hex, read_segment};
use crate::store::{check_row, check_row_ref, sealed_segments};

const FORMATS: [Format; 5] = [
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

    fn finish(self) -> io::Result<()> {
        for writer in [self.documents, self.dom, self.links, self.json, self.csv] {
            writer.into_inner().map_err(io::Error::other)?.sync_all()?;
        }
        Ok(())
    }
}

const TABLES: [&str; 5] = ["documents", "dom", "links", "json", "csv"];

const STOP_CHECK: Duration = Duration::from_millis(20);

fn stem(segment: &SegmentName) -> String {
    let name = segment.file_name();
    name["segment-".len()..name.len() - ".parquet".len()].to_owned()
}

fn rows_folder_name(segment: &SegmentName) -> String {
    format!("rows-v{PARSER_VERSION}-{}", stem(segment))
}

fn damage(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "the peer is stopping")
}

fn segment_name(segment: &Path) -> io::Result<SegmentName> {
    segment
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(SegmentName::parse)
        .ok_or_else(|| damage(format!("{} is not a segment", segment.display())))
}

fn is_complete(folder: &Path) -> bool {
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
    fs::create_dir(&unfinished)?;
    let mut tables = Tables::start(&unfinished)?;
    for (row, sequence) in rows.into_iter().zip(name.first..) {
        if stop.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        let record = check_row(&row, part, sequence, true).map_err(damage)?;
        let Some(document) = row.document else {
            continue;
        };
        let parsed = parsed(program, &record, &document, stop)?;
        tables.add(row.capture_id, parsed)?;
    }
    tables.finish()?;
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

pub struct RowsBuilder {
    stop: Arc<AtomicBool>,
    wake: Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl RowsBuilder {
    pub fn start(
        dir: PathBuf,
        program: ParseProgram,
        report: impl Fn(io::Error) + Send + 'static,
    ) -> RowsBuilder {
        let stop = Arc::new(AtomicBool::new(false));
        let (wake, woken) = mpsc::channel();
        let stopping = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            loop {
                if stopping.load(Ordering::Relaxed) {
                    return;
                }
                if let Err(error) = build_missing_rows(&dir, &program, &stopping)
                    && !stopping.load(Ordering::Relaxed)
                {
                    report(error);
                }
                if woken.recv().is_err() {
                    return;
                }
                while woken.try_recv().is_ok() {}
            }
        });
        RowsBuilder {
            stop,
            wake,
            thread: Some(thread),
        }
    }

    pub fn waker(&self) -> Sender<()> {
        self.wake.clone()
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

const SEGMENT_READ_BATCH: usize = 4;
const MAX_DOCUMENT_BATCH_BYTES: usize = 4 * 1024 * 1024;

pub struct DocumentBatches {
    kind: DocumentBatchesKind,
}

enum DocumentBatchesKind {
    MetadataOnly(RowsBatches),
    WithText(Box<SegmentDocumentBatches>),
}

struct DocumentCursor {
    batches: RowsBatches,
    current: Option<(RecordBatch, usize)>,
}

impl DocumentCursor {
    fn next_row(&mut self) -> io::Result<Option<(String, Option<String>)>> {
        loop {
            if let Some((batch, at)) = &mut self.current {
                if *at < batch.num_rows() {
                    let ids = batch
                        .column(0)
                        .as_any()
                        .downcast_ref::<StringArray>()
                        .ok_or_else(|| damage("documents.parquet is malformed".to_owned()))?;
                    let errors = batch
                        .column(1)
                        .as_any()
                        .downcast_ref::<StringArray>()
                        .ok_or_else(|| damage("documents.parquet is malformed".to_owned()))?;
                    if !ids.is_valid(*at) {
                        return Err(damage("documents.parquet is malformed".to_owned()));
                    }
                    let id = ids.value(*at).to_owned();
                    let error = errors.is_valid(*at).then(|| errors.value(*at).to_owned());
                    *at += 1;
                    return Ok(Some((id, error)));
                }
                self.current = None;
            }
            match self.batches.next() {
                Some(Ok(batch)) => self.current = Some((batch, 0)),
                Some(Err(error)) => return Err(error),
                None => return Ok(None),
            }
        }
    }
}

struct SegmentDocumentBatches {
    part: Part,
    segment_path: PathBuf,
    name: SegmentName,
    schema: SchemaRef,
    projection: Vec<usize>,
    batch_size: usize,
    segment_reader: ParquetRecordBatchReader,
    current_segment: Option<(RecordBatch, usize)>,
    doc_rows: DocumentCursor,
    next_sequence: u64,
    last_sequence: Option<u64>,
    hasher: Sha256,
    done: bool,
}

fn document_format(name: Option<&str>) -> Format {
    FORMATS
        .into_iter()
        .find(|format| Some(format.as_str()) == name)
        .unwrap_or(Format::Unparsed)
}

impl SegmentDocumentBatches {
    fn ensure_segment_row(&mut self) -> io::Result<bool> {
        loop {
            if let Some((batch, at)) = &self.current_segment {
                if *at < batch.num_rows() {
                    return Ok(true);
                }
                self.current_segment = None;
            }
            let next = match catch_unwind(AssertUnwindSafe(|| self.segment_reader.next())) {
                Ok(Some(Ok(batch))) => batch,
                Ok(Some(Err(error))) => return Err(io::Error::other(error)),
                Ok(None) => return Ok(false),
                Err(_) => {
                    return Err(damage(format!(
                        "{} is too damaged to read",
                        self.segment_path.display()
                    )));
                }
            };
            self.current_segment = Some((next, 0));
        }
    }

    fn finish_segment(&mut self) -> io::Result<()> {
        let matched = self.last_sequence == Some(self.name.last)
            && self.hasher.clone().finalize().as_slice() == self.name.id.as_slice();
        if !matched {
            return Err(damage(format!(
                "{} does not hold the captures its name says",
                self.segment_path.display()
            )));
        }
        if self.doc_rows.next_row()?.is_some() {
            return Err(damage(format!(
                "documents.parquet has more rows than {}",
                self.segment_path.display()
            )));
        }
        Ok(())
    }

    fn next_batch(&mut self) -> io::Result<Option<RecordBatch>> {
        if self.done {
            return Ok(None);
        }
        let need_id = self.projection.contains(&0);
        let need_error = self.projection.contains(&2);
        let mut ids = Vec::new();
        let mut texts = Vec::new();
        let mut errors = Vec::new();
        let mut text_bytes = 0usize;
        while texts.len() < self.batch_size && text_bytes < MAX_DOCUMENT_BATCH_BYTES {
            if !self.ensure_segment_row()? {
                self.done = true;
                self.finish_segment()?;
                break;
            }
            let (decoded, expected_id, sequence) = {
                let (batch, at) = self
                    .current_segment
                    .as_mut()
                    .expect("current segment batch present");
                let index = *at;
                *at += 1;
                let row = row_at(batch, index).ok_or_else(|| {
                    damage(format!("{} is malformed", self.segment_path.display()))
                })?;
                let record =
                    check_row_ref(row, &self.part, self.next_sequence, true).map_err(damage)?;
                self.last_sequence = Some(row.sequence);
                self.next_sequence += 1;
                self.hasher.update(row.capture_id);
                let Some(document) = row.document else {
                    continue;
                };
                let format = document_format(record.format.as_deref());
                let content_type = first_header(&record, b"content-type")
                    .map(|value| String::from_utf8_lossy(value).into_owned());
                let decoded = characters(document, format, content_type.as_deref()).text;
                (decoded, hex(row.capture_id), row.sequence)
            };
            let Some((doc_id, parse_error)) = self.doc_rows.next_row()? else {
                return Err(damage(format!(
                    "documents.parquet has fewer rows than {}",
                    self.segment_path.display()
                )));
            };
            if doc_id != expected_id {
                return Err(damage(format!(
                    "documents.parquet does not match {} at capture {}",
                    self.segment_path.display(),
                    sequence
                )));
            }
            text_bytes += decoded.len();
            if need_id {
                ids.push(doc_id);
            }
            texts.push(decoded);
            if need_error {
                errors.push(parse_error);
            }
        }
        if texts.is_empty() {
            return Ok(None);
        }
        let id_array: Option<ArrayRef> = need_id.then(|| Arc::new(StringArray::from(ids)) as _);
        let text_array: ArrayRef = Arc::new(StringArray::from(texts));
        let error_array: Option<ArrayRef> =
            need_error.then(|| Arc::new(StringArray::from(errors)) as _);
        let columns = self
            .projection
            .iter()
            .map(|&index| match index {
                0 => Arc::clone(id_array.as_ref().expect("id column built")),
                1 => Arc::clone(&text_array),
                2 => Arc::clone(error_array.as_ref().expect("parse_error column built")),
                _ => unreachable!("projected column index validated against documents schema"),
            })
            .collect();
        RecordBatch::try_new(Arc::clone(&self.schema), columns)
            .map(Some)
            .map_err(io::Error::other)
    }
}

impl Iterator for DocumentBatches {
    type Item = io::Result<RecordBatch>;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.kind {
            DocumentBatchesKind::MetadataOnly(batches) => batches.next(),
            DocumentBatchesKind::WithText(batches) => match batches.next_batch() {
                Ok(Some(batch)) => Some(Ok(batch)),
                Ok(None) => None,
                Err(error) => {
                    batches.done = true;
                    Some(Err(error))
                }
            },
        }
    }
}

pub fn read_document_batches(
    part: &Part,
    segment: &Path,
    folder: &Path,
    projection: Option<&[usize]>,
    batch_size: usize,
) -> io::Result<DocumentBatches> {
    let batch_size = batch_size.max(1);
    let indices: Vec<usize> = match projection {
        Some(indices) => indices.to_vec(),
        None => vec![0, 1, 2],
    };
    let projected = Arc::new(FULL_DOCUMENTS.project(&indices).map_err(io::Error::other)?);
    if !indices.contains(&1) {
        let mapped: Vec<usize> = indices
            .iter()
            .map(|&index| match index {
                0 => 0,
                2 => 1,
                _ => unreachable!("index 1 excluded and schema validated"),
            })
            .collect();
        let batches = read_rows_batches(folder, RowsTable::Documents, Some(&mapped), batch_size)?;
        return Ok(DocumentBatches {
            kind: DocumentBatchesKind::MetadataOnly(batches),
        });
    }
    let name = segment_name(segment)?;
    let doc_batches = read_rows_batches(folder, RowsTable::Documents, None, batch_size)?;
    let segment_reader = catch_unwind(AssertUnwindSafe(|| {
        ParquetRecordBatchReaderBuilder::try_new(File::open(segment)?)
            .map_err(io::Error::other)?
            .with_batch_size(SEGMENT_READ_BATCH)
            .build()
            .map_err(io::Error::other)
    }))
    .unwrap_or_else(|_| {
        Err(damage(format!(
            "{} is too damaged to read",
            segment.display()
        )))
    })?;
    Ok(DocumentBatches {
        kind: DocumentBatchesKind::WithText(Box::new(SegmentDocumentBatches {
            part: part.clone(),
            segment_path: segment.to_path_buf(),
            name: name.clone(),
            schema: projected,
            projection: indices,
            batch_size,
            segment_reader,
            current_segment: None,
            doc_rows: DocumentCursor {
                batches: doc_batches,
                current: None,
            },
            next_sequence: name.first,
            last_sequence: None,
            hasher: Sha256::new(),
            done: false,
        })),
    })
}
