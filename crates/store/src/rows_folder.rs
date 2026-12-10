use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use arrow_array::builder::{
    FixedSizeBinaryBuilder, Int64Builder, ListBuilder, MapBuilder, StringBuilder,
};
use arrow_array::{Array, ArrayRef, FixedSizeBinaryArray, Int64Array, RecordBatch, StringArray};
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
use crate::record::CaptureRecord;
use crate::segment::{SegmentName, default_compression, read_segment};
use crate::store::{check_row, sealed_segments};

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub capture_id: [u8; 32],
    pub node_index: i64,
    pub raw_href: String,
    pub anchor_text: Option<String>,
    pub target_url: String,
    pub target_host: String,
    pub fragment: Option<String>,
}

fn capture_id_field() -> Field {
    Field::new("capture_id", DataType::FixedSizeBinary(32), false)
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

fn ids(capture_id: [u8; 32], count: usize) -> ArrayRef {
    let mut ids = FixedSizeBinaryBuilder::with_capacity(count, 32);
    for _ in 0..count {
        ids.append_value(capture_id)
            .expect("a capture id is 32 bytes");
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

fn dom_batch(capture_id: [u8; 32], dom: &Dom) -> io::Result<RecordBatch> {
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

fn links_batch(capture_id: [u8; 32], links: &[LinkRow]) -> io::Result<RecordBatch> {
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

fn json_batch(capture_id: [u8; 32], json: &[JsonRow]) -> io::Result<RecordBatch> {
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

fn csv_batch(capture_id: [u8; 32], csv: &[CsvRow]) -> io::Result<RecordBatch> {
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
        let (rows, parse_error) = match parsed {
            Ok(rows) => (rows, None),
            Err(error) => (Rows::default(), Some(error.as_str())),
        };
        write(
            &mut self.documents,
            batch(
                &DOCUMENTS,
                vec![ids(capture_id, 1), texts(std::iter::once(parse_error))],
            ),
        )?;
        if let Some(dom) = &rows.dom {
            write(&mut self.dom, dom_batch(capture_id, dom))?;
        }
        write(&mut self.links, links_batch(capture_id, &rows.links))?;
        write(&mut self.json, json_batch(capture_id, &rows.json))?;
        write(&mut self.csv, csv_batch(capture_id, &rows.csv))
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

pub fn sealed_links(folder: &Path) -> io::Result<Vec<Link>> {
    let path = folder.join("links.parquet");
    std::panic::catch_unwind(|| read_links(&path))
        .unwrap_or_else(|_| Err(damage(format!("{} is too damaged to read", path.display()))))
}

fn read_links(path: &Path) -> io::Result<Vec<Link>> {
    let reader = ParquetRecordBatchReaderBuilder::try_new(File::open(path)?)
        .map_err(io::Error::other)?
        .build()
        .map_err(io::Error::other)?;
    let malformed = || damage(format!("{} is malformed", path.display()));
    let mut links = Vec::new();
    for batch in reader {
        let batch = batch.map_err(io::Error::other)?;
        let column = |name: &str| batch.column_by_name(name).ok_or_else(malformed);
        let text = |name: &str| {
            column(name)?
                .as_any()
                .downcast_ref::<StringArray>()
                .cloned()
                .ok_or_else(malformed)
        };
        let capture_id = column("capture_id")?
            .as_any()
            .downcast_ref::<FixedSizeBinaryArray>()
            .cloned()
            .ok_or_else(malformed)?;
        let node_index = column("node_index")?
            .as_any()
            .downcast_ref::<Int64Array>()
            .cloned()
            .ok_or_else(malformed)?;
        let raw_href = text("raw_href")?;
        let anchor_text = text("anchor_text")?;
        let target_url = text("target_url")?;
        let target_host = text("target_host")?;
        let fragment = text("fragment")?;
        let maybe =
            |array: &StringArray, at: usize| array.is_valid(at).then(|| array.value(at).to_owned());
        let required =
            |array: &dyn Array, at: usize| array.is_valid(at).then_some(()).ok_or_else(malformed);
        for at in 0..batch.num_rows() {
            for array in [
                &capture_id as &dyn Array,
                &node_index,
                &raw_href,
                &target_url,
                &target_host,
            ] {
                required(array, at)?;
            }
            links.push(Link {
                capture_id: capture_id.value(at).try_into().map_err(|_| malformed())?,
                node_index: node_index.value(at),
                raw_href: raw_href.value(at).to_owned(),
                anchor_text: maybe(&anchor_text, at),
                target_url: target_url.value(at).to_owned(),
                target_host: target_host.value(at).to_owned(),
                fragment: maybe(&fragment, at),
            });
        }
    }
    Ok(links)
}

pub fn dom_columns() -> SchemaRef {
    DOM.clone()
}

pub struct SealedDom {
    path: PathBuf,
    reader: ParquetRecordBatchReader,
}

pub fn sealed_dom(folder: &Path, columns: &[usize], batch_size: usize) -> io::Result<SealedDom> {
    let path = folder.join("dom.parquet");
    let open = || -> io::Result<ParquetRecordBatchReader> {
        let builder = ParquetRecordBatchReaderBuilder::try_new(File::open(&path)?)
            .map_err(io::Error::other)?;
        let mask = ProjectionMask::roots(builder.parquet_schema(), columns.iter().copied());
        builder
            .with_projection(mask)
            .with_batch_size(batch_size)
            .build()
            .map_err(io::Error::other)
    };
    let reader = std::panic::catch_unwind(std::panic::AssertUnwindSafe(open))
        .unwrap_or_else(|_| Err(damage(format!("{} is too damaged to read", path.display()))))?;
    Ok(SealedDom { path, reader })
}

impl Iterator for SealedDom {
    type Item = io::Result<RecordBatch>;

    fn next(&mut self) -> Option<io::Result<RecordBatch>> {
        let reader = &mut self.reader;
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| reader.next())) {
            Ok(batch) => batch.map(|batch| batch.map_err(io::Error::other)),
            Err(_) => Some(Err(damage(format!(
                "{} is too damaged to read",
                self.path.display()
            )))),
        }
    }
}
