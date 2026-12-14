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
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::WriterProperties;
use url::Url;

use crate::archive::{Bodies, Cursor, Records};
use crate::parsed::{self, Index, SPLIT_BYTES};
use crate::part::Part;
use crate::readers::Readers;
use crate::record::CaptureRecord;
use crate::segment::{Archive, archives_in, hex, segment_name};
use crate::store::{Stored, parts_on_disk};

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

pub(crate) struct Tables {
    documents: ArrowWriter<File>,
    dom: ArrowWriter<File>,
    links: ArrowWriter<File>,
    json: ArrowWriter<File>,
    csv: ArrowWriter<File>,
}

fn writer(folder: &Path, table: &str, schema: &SchemaRef) -> io::Result<ArrowWriter<File>> {
    let properties = WriterProperties::builder()
        .set_compression(Compression::ZSTD(
            ZstdLevel::try_new(3).expect("3 is a valid zstd level"),
        ))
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
    pub fn start(folder: &Path) -> io::Result<Tables> {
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

    fn writer(&mut self, table: RowsTable) -> &mut ArrowWriter<File> {
        match table {
            RowsTable::Documents => &mut self.documents,
            RowsTable::Dom => &mut self.dom,
            RowsTable::Links => &mut self.links,
            RowsTable::Json => &mut self.json,
            RowsTable::Csv => &mut self.csv,
        }
    }

    pub fn parse(
        &mut self,
        row: Stored,
        program: &ParseProgram,
        stop: &AtomicBool,
    ) -> io::Result<u64> {
        if stop.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        let Some(document) = row.document else {
            return Ok(0);
        };
        let parsed = parsed(program, &row.record, &document, stop)?;
        let before = self.bytes();
        self.add(row.capture_id, parsed)?;
        for table in ALL_TABLES {
            self.writer(table).flush().map_err(io::Error::other)?;
        }
        Ok(self.bytes() - before)
    }

    fn bytes(&mut self) -> u64 {
        ALL_TABLES
            .iter()
            .map(|&table| self.writer(table).bytes_written() as u64)
            .sum()
    }

    pub fn copy(
        &mut self,
        from: &Path,
        wanted: &mut HashMap<String, &mut u64>,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        for table in ALL_TABLES {
            let writer = self.writer(table);
            let mut current = String::new();
            let mut before = writer.bytes_written();
            for batch in read_rows_batches(from, table, None, BUILD_BATCH)? {
                if stop.load(Ordering::Relaxed) {
                    return Err(stopped());
                }
                let batch = batch?;
                let ids = ids_of(&batch)?;
                let mut first = 0;
                while first < ids.len() {
                    let id = ids.value(first);
                    let mut end = first + 1;
                    while end < ids.len() && ids.value(end) == id {
                        end += 1;
                    }
                    if wanted.contains_key(id) {
                        if current != id {
                            if let Some(bytes) = wanted.get_mut(&current) {
                                writer.flush().map_err(io::Error::other)?;
                                **bytes += (writer.bytes_written() - before) as u64;
                            }
                            before = writer.bytes_written();
                            current = id.to_owned();
                        }
                        writer
                            .write(&batch.slice(first, end - first))
                            .map_err(io::Error::other)?;
                    }
                    first = end;
                }
            }
            if let Some(bytes) = wanted.get_mut(&current) {
                writer.flush().map_err(io::Error::other)?;
                **bytes += (writer.bytes_written() - before) as u64;
            }
        }
        Ok(())
    }

    pub fn finish(self) -> io::Result<()> {
        for writer in [self.documents, self.dom, self.links, self.json, self.csv] {
            writer.into_inner().map_err(io::Error::other)?.sync_all()?;
        }
        Ok(())
    }
}

const STOP_CHECK: Duration = Duration::from_millis(20);
const PIECE_CAPTURES: usize = 64;
const PIECE_INPUT_BYTES: usize = 16 << 20;
const BUILD_BATCH: usize = 1024;
const ROW_GROUP_ROWS: usize = 64 * 1024;

pub(crate) fn damage(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

pub(crate) fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "the peer is stopping")
}

pub(crate) fn legacy_folder(segment: &Path) -> io::Result<Option<(PathBuf, u64)>> {
    let folder = segment.with_file_name(format!(
        "rows-v{PARSER_VERSION}-{}",
        segment_name(segment)?.stem()
    ));
    if !folder.try_exists()? {
        return Ok(None);
    }
    let bytes = parsed::size(&folder)?;
    Ok(Some((folder, bytes)))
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

pub(crate) const ALL_TABLES: [RowsTable; 5] = [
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

pub(crate) fn check_ids(
    folder: &Path,
    documents: HashSet<String>,
    stop: &AtomicBool,
) -> io::Result<()> {
    let mut seen = HashSet::new();
    for table in ALL_TABLES {
        for batch in read_rows_batches(folder, table, Some(&[0]), BUILD_BATCH)? {
            if stop.load(Ordering::Relaxed) {
                return Err(stopped());
            }
            let batch = batch?;
            let ids = ids_of(&batch)?;
            for at in 0..ids.len() {
                let id = ids.value(at);
                if !documents.contains(id)
                    || (table == RowsTable::Documents && !seen.insert(id.to_owned()))
                {
                    return Err(damage(format!(
                        "unexpected {} capture in {}",
                        table.name(),
                        folder.display()
                    )));
                }
            }
        }
    }
    if seen != documents {
        return Err(damage(format!("missing documents in {}", folder.display())));
    }
    Ok(())
}

pub fn build_missing_rows(
    dir: &Path,
    program: &ParseProgram,
    stop: &AtomicBool,
) -> io::Result<u64> {
    let mut builder = Builder::new(dir.to_owned(), program.clone(), Readers::new(), SPLIT_BYTES);
    let mut failed = None;
    while builder.pass(stop, &mut |error| {
        failed.get_or_insert(error);
    })? {}
    failed.map_or(Ok(builder.built), Err)
}

struct Builder {
    dir: PathBuf,
    program: ParseProgram,
    readers: Arc<Readers>,
    threshold: u64,
    cursors: HashMap<Part, (u64, Cursor)>,
    failed: HashSet<PathBuf>,
    superseded: HashMap<PathBuf, u64>,
    checked: HashSet<PathBuf>,
    upgraded: HashSet<PathBuf>,
    built: u64,
}

impl Builder {
    fn new(dir: PathBuf, program: ParseProgram, readers: Arc<Readers>, threshold: u64) -> Self {
        Self {
            dir,
            program,
            readers,
            threshold,
            cursors: HashMap::new(),
            failed: HashSet::new(),
            superseded: HashMap::new(),
            checked: HashSet::new(),
            upgraded: HashSet::new(),
            built: 0,
        }
    }

    fn retire(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        let cutoff = self.readers.last_entered();
        for path in paths {
            self.superseded.entry(path).or_insert(cutoff);
        }
    }

    fn pass(&mut self, stop: &AtomicBool, report: &mut dyn FnMut(io::Error)) -> io::Result<bool> {
        let mut worked = false;
        for part in parts_on_disk(&self.dir)? {
            let root = self.dir.join("parts").join(part.dir());
            if self.failed.contains(&root) {
                continue;
            }
            match self.advance(&part, &root, stop, report) {
                Ok(made) => worked |= made,
                Err(error) if stop.load(Ordering::Relaxed) => return Err(error),
                Err(error) => {
                    self.checked.remove(&root);
                    self.failed.insert(root);
                    self.readers.set_build_error(Some(error.to_string()));
                    report(error);
                }
            }
        }
        self.collect(report);
        Ok(worked
            | self
                .readers
                .wait_for(self.superseded.values().min().copied()))
    }

    fn collect(&mut self, report: &mut dyn FnMut(io::Error)) {
        self.superseded.retain(|path, cutoff| {
            if !self.readers.clear_of(*cutoff) {
                return true;
            }
            let removed = if path.is_file() {
                fs::remove_file(path)
            } else {
                fs::remove_dir_all(path)
            };
            if let Err(error) = removed
                && error.kind() != io::ErrorKind::NotFound
            {
                report(error);
            }
            false
        });
    }

    fn advance(
        &mut self,
        part: &Part,
        root: &Path,
        stop: &AtomicBool,
        report: &mut dyn FnMut(io::Error),
    ) -> io::Result<bool> {
        let mut index = Index::load(&self.dir, part)?;
        if self.checked.insert(root.to_owned()) {
            self.retire(index.unused()?);
            self.collect(report);
        }
        let upgraded = index.describe(&self.dir)?;
        let before = index.ranges.len();
        self.retire(index.split(self.threshold, stop)?);
        if upgraded || before != index.ranges.len() {
            self.readers.changed(part);
        }
        let ready = index.coverage();
        let archives = archives_in(root)?;
        for archive in &archives {
            let first = archive.name.first;
            let through = ready.get(&first).copied().unwrap_or(first - 1);
            if through == archive.name.last || self.failed.contains(&archive.path) {
                continue;
            }
            if stop.load(Ordering::Relaxed) {
                return Err(stopped());
            }
            if let Err(error) = self.piece(part, &mut index, archive, through, stop) {
                if stop.load(Ordering::Relaxed) {
                    return Err(error);
                }
                self.checked.remove(root);
                self.failed.insert(archive.path.clone());
                self.readers.set_build_error(Some(error.to_string()));
                report(error);
            }
            self.readers.changed(part);
            return Ok(true);
        }
        if !self.upgraded.contains(root)
            && !ready.is_empty()
            && archives
                .iter()
                .all(|a| ready.get(&a.name.first) == Some(&a.name.last))
        {
            self.retire(index.previous_versions(&archives)?);
            self.upgraded.insert(root.to_owned());
        }
        Ok(false)
    }

    fn piece(
        &mut self,
        part: &Part,
        index: &mut Index,
        archive: &Archive,
        through: u64,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        let first = archive.name.first;
        let legacy = if through < first && archive.length.is_none() {
            legacy_folder(&archive.path)?.map(|(folder, _)| folder)
        } else {
            None
        };
        let mut records = Records::open(
            part,
            archive,
            if legacy.is_none() {
                Bodies::All
            } else {
                Bodies::None
            },
        )?;
        if let Some((start, cursor)) = self.cursors.remove(part)
            && start == first
            && cursor.next == through + 1
        {
            records.resume(&cursor)?;
        }
        while records.cursor.next <= through {
            if stop.load(Ordering::Relaxed) {
                return Err(stopped());
            }
            if records.read()?.is_none() {
                return Err(damage(format!(
                    "missing visits in {}",
                    archive.path.display()
                )));
            }
        }
        let mut rows = Vec::new();
        let mut bytes = 0;
        while legacy.is_some() || (rows.len() < PIECE_CAPTURES && bytes < PIECE_INPUT_BYTES) {
            if stop.load(Ordering::Relaxed) {
                return Err(stopped());
            }
            let Some(row) = records.read()? else { break };
            bytes += row.document.as_ref().map_or(0, Vec::len);
            rows.push(row);
        }
        index.append(first, rows, legacy.as_deref(), &self.program, stop)?;
        if records.cursor.next <= archive.name.last || archive.length.is_some() {
            self.cursors.insert(part.clone(), (first, records.cursor));
        }
        self.retire(legacy);
        self.built += 1;
        Ok(())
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
        Self::start_with(dir, program, readers, SPLIT_BYTES, report)
    }

    pub fn start_with(
        dir: PathBuf,
        program: ParseProgram,
        readers: Arc<Readers>,
        threshold: u64,
        mut report: impl FnMut(io::Error) + Send + 'static,
    ) -> RowsBuilder {
        let stop = Arc::new(AtomicBool::new(false));
        let (wake, woken) = mpsc::channel();
        readers.wake_on_leave(wake.clone());
        let stopping = Arc::clone(&stop);
        let waiting = Arc::new(AtomicBool::new(false));
        let idle = Arc::clone(&waiting);
        let thread = thread::spawn(move || {
            let mut builder = Builder::new(dir, program, readers, threshold);
            loop {
                if stopping.load(Ordering::Relaxed) {
                    return;
                }
                match builder.pass(&stopping, &mut report) {
                    Ok(true) => continue,
                    Ok(false) => {
                        if builder.failed.is_empty() {
                            builder.readers.set_build_error(None);
                        }
                    }
                    Err(error) => {
                        if stopping.load(Ordering::Relaxed) {
                            return;
                        }
                        builder.readers.set_build_error(Some(error.to_string()));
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
