use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use arrow_array::builder::{Int64Builder, ListBuilder, MapBuilder, StringBuilder};
use arrow_array::{Array, ArrayRef, Int64Array, RecordBatch, RecordBatchReader, StringArray};
use arrow_ipc::reader::StreamReader;
use arrow_schema::{DataType, Field, Fields, Schema, SchemaRef};
use arrow_select::concat::concat_batches;
use minicbor::{Decode, Encode};
use owc_parse::{
    CsvRow, Dom, Format, JsonRow, LinkRow, PARSER_VERSION, ParseError, ParseProgram, Rows,
};
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use url::Url;

use crate::archive::{Bodies, Cursor, Records};
use crate::parsed::Index;
use crate::part::Part;
use crate::readers::Readers;
use crate::record::CaptureRecord;
use crate::segment::{Archive, archives_in, hex, segment_name};
use crate::store::{Stored, parts_on_disk};
use crate::{RowsFile, RowsFormat, RowsPolicy};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum RowsTable {
    #[n(0)]
    Documents,
    #[n(1)]
    Dom,
    #[n(2)]
    Links,
    #[n(3)]
    Json,
    #[n(4)]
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

pub(crate) fn parse_capture(
    row: Stored,
    program: &ParseProgram,
    stop: &AtomicBool,
    mut write: impl FnMut(RowsTable, RecordBatch) -> io::Result<()>,
) -> io::Result<()> {
    let Some(document) = row.document else {
        return Ok(());
    };
    let (rows, parse_error) = match parsed(program, &row.record, &document, stop)? {
        Ok(rows) => (rows, None),
        Err(error) => (Rows::default(), Some(error.as_str())),
    };
    let id = hex(&row.capture_id);
    write(
        RowsTable::Documents,
        batch(
            &DOCUMENTS,
            vec![ids(&id, 1), texts(std::iter::once(parse_error))],
        )?,
    )?;
    if let Some(dom) = &rows.dom
        && !dom.nodes.is_empty()
    {
        write(RowsTable::Dom, dom_batch(&id, dom)?)?;
    }
    if !rows.links.is_empty() {
        write(RowsTable::Links, links_batch(&id, &rows.links)?)?;
    }
    if !rows.json.is_empty() {
        write(RowsTable::Json, json_batch(&id, &rows.json)?)?;
    }
    if !rows.csv.is_empty() {
        write(RowsTable::Csv, csv_batch(&id, &rows.csv)?)?;
    }
    Ok(())
}

const STOP_CHECK: Duration = Duration::from_millis(20);
pub(crate) fn damage(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

pub(crate) fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "the peer is stopping")
}

pub(crate) fn legacy_folder(segment: &Path) -> io::Result<Option<PathBuf>> {
    let folder = segment.with_file_name(format!(
        "rows-v{PARSER_VERSION}-{}",
        segment_name(segment)?.stem()
    ));
    if !folder.try_exists()? {
        return Ok(None);
    }
    Ok(Some(folder))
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

pub(crate) fn ids_of(batch: &RecordBatch) -> io::Result<&StringArray> {
    batch
        .column(0)
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| damage("the parsed capture IDs are malformed".to_owned()))
}

impl crate::PartFiles {
    pub fn each_meta(&self, mut take: impl FnMut(&str, i64) -> io::Result<()>) -> io::Result<()> {
        self.each_node(RowsTable::Dom, 7, |capture, node, name| {
            if name == "meta" {
                take(capture, node)?;
            }
            Ok(())
        })
    }

    pub fn each_link(&self, take: impl FnMut(&str, i64, &str) -> io::Result<()>) -> io::Result<()> {
        self.each_node(RowsTable::Links, 4, take)
    }

    fn each_node(
        &self,
        table: RowsTable,
        column: usize,
        mut take: impl FnMut(&str, i64, &str) -> io::Result<()>,
    ) -> io::Result<()> {
        for file in self.ranges.iter().flatten().filter(|f| f.table == table) {
            for batch in read_rows_batches(file, Some(&[0, 1, column]), 4096)? {
                let batch = batch?;
                let ids = ids_of(&batch)?;
                let nodes = batch
                    .column(1)
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .ok_or_else(|| damage("malformed node indices".into()))?;
                let values = batch
                    .column(2)
                    .as_any()
                    .downcast_ref::<StringArray>()
                    .ok_or_else(|| damage("malformed node names or link targets".into()))?;
                for i in 0..batch.num_rows() {
                    if values.is_valid(i) {
                        take(ids.value(i), nodes.value(i), values.value(i))?;
                    }
                }
            }
        }
        Ok(())
    }
}

pub fn build_missing_rows(
    dir: &Path,
    program: &ParseProgram,
    stop: &AtomicBool,
) -> io::Result<u64> {
    let mut builder = Builder::new(
        dir.to_owned(),
        program.clone(),
        Readers::new(),
        RowsPolicy::default(),
    );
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
    policy: RowsPolicy,
    deadline: Option<Duration>,
    cursors: HashMap<Part, (u64, Cursor)>,
    failed: HashSet<PathBuf>,
    superseded: HashMap<PathBuf, u64>,
    checked: HashSet<PathBuf>,
    upgraded: HashSet<PathBuf>,
    built: u64,
}

impl Builder {
    fn new(dir: PathBuf, program: ParseProgram, readers: Arc<Readers>, policy: RowsPolicy) -> Self {
        Self {
            dir,
            program,
            readers,
            policy,
            deadline: None,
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
        self.deadline = None;
        let mut worked = false;
        let guard = self.readers.enter();
        for part in parts_on_disk(&self.dir)? {
            if !(self.policy.index_site)(&part.site) {
                continue;
            }
            let root = self.dir.join("parts").join(part.dir());
            if self.failed.contains(&root) {
                continue;
            }
            match self.advance(&part, &root, stop, report) {
                Ok(made) => {
                    if made {
                        self.readers.published();
                        (self.policy.published)(&part.site);
                    }
                    worked |= made;
                }
                Err(error) if stop.load(Ordering::Relaxed) => return Err(error),
                Err(error) => {
                    self.checked.remove(&root);
                    self.failed.insert(root);
                    self.readers.set_build_error(Some(error.to_string()));
                    report(error);
                }
            }
        }
        drop(guard);
        self.collect(report);
        Ok(worked | self.readers.wait_for(&self.superseded))
    }

    fn collect(&mut self, report: &mut dyn FnMut(io::Error)) {
        self.superseded.retain(|path, cutoff| {
            if !self.readers.unused(path, *cutoff) {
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

    fn maintain(&mut self, index: &mut Index, stop: &AtomicBool) -> io::Result<()> {
        if let Some(retired) = index.seal(&self.policy, stop)? {
            self.retire(retired);
        }
        let retired = index.split(&self.policy, stop)?;
        if !retired.is_empty() {
            self.retire(retired);
        }
        Ok(())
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
            self.retire(index.recover()?);
            self.collect(report);
        }
        index.describe(&self.dir, part, stop)?;
        self.maintain(&mut index, stop)?;
        if let Some(deadline) = index.deadline(&self.policy) {
            self.deadline = Some(
                self.deadline
                    .map_or(deadline, |earlier| earlier.min(deadline)),
            );
        }
        let ready = &index.through;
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
            if let Err(error) = self.build(part, &mut index, archive, through, stop) {
                if stop.load(Ordering::Relaxed) {
                    return Err(error);
                }
                self.checked.remove(root);
                self.failed.insert(archive.path.clone());
                self.readers.set_build_error(Some(error.to_string()));
                report(error);
            }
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

    fn build(
        &mut self,
        part: &Part,
        index: &mut Index,
        archive: &Archive,
        through: u64,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        let first = archive.name.first;
        let legacy = if through < first && archive.length.is_none() {
            legacy_folder(&archive.path)?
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
                    "missing captures in {}",
                    archive.path.display()
                )));
            }
        }
        if let Some(folder) = &legacy {
            let mut rows = Vec::new();
            while let Some(row) = records.read()? {
                if stop.load(Ordering::Relaxed) {
                    return Err(stopped());
                }
                rows.push(row);
            }
            index.import(part, first, &rows, folder, stop)?;
            self.built += 1;
        } else {
            let started = Instant::now();
            loop {
                if stop.load(Ordering::Relaxed) {
                    return Err(stopped());
                }
                let row = records.read()?.ok_or_else(|| {
                    damage(format!("missing capture in {}", archive.path.display()))
                })?;
                index.append(part, first, row, &self.program, &self.policy, stop)?;
                self.built += 1;
                if records.cursor.next > archive.name.last
                    || started.elapsed() >= Duration::from_millis(100)
                {
                    break;
                }
                self.maintain(index, stop)?;
            }
        }
        if records.cursor.next <= archive.name.last || archive.length.is_some() {
            self.cursors.insert(part.clone(), (first, records.cursor));
        }
        self.retire(legacy);
        Ok(())
    }
}

pub struct RowsBuilder {
    readers: Arc<Readers>,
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
        Self::start_with(dir, program, readers, RowsPolicy::default(), report)
    }

    pub fn start_with(
        dir: PathBuf,
        program: ParseProgram,
        readers: Arc<Readers>,
        policy: RowsPolicy,
        mut report: impl FnMut(io::Error) + Send + 'static,
    ) -> RowsBuilder {
        let stop = Arc::new(AtomicBool::new(false));
        let (wake, woken) = mpsc::channel();
        readers.wake_on_leave(wake.clone());
        let stopping = Arc::clone(&stop);
        let waiting = Arc::new(AtomicBool::new(false));
        let idle = Arc::clone(&waiting);
        let building = readers.clone();
        let thread = thread::spawn(move || {
            let mut builder = Builder::new(dir, program, building, policy);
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
                let woke = match builder.deadline {
                    Some(deadline) => {
                        woken.recv_timeout(deadline.saturating_sub(builder.policy.time()))
                            != Err(RecvTimeoutError::Disconnected)
                    }
                    None => woken.recv().is_ok(),
                };
                idle.store(false, Ordering::SeqCst);
                if !woke {
                    return;
                }
                while woken.try_recv().is_ok() {}
                builder.failed.clear();
            }
        });
        RowsBuilder {
            readers,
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
            self.readers.builder_stopped();
        }
    }
}

pub struct RowsBatches {
    path: PathBuf,
    reader: Box<dyn RecordBatchReader + Send>,
    order: Option<Vec<usize>>,
    batch_size: usize,
    pending: Option<RecordBatch>,
    skip: usize,
    remaining: Option<usize>,
    sliced: bool,
}

impl RowsBatches {
    fn next_batch(&mut self) -> io::Result<Option<RecordBatch>> {
        const MAX_COALESCE_BYTES: usize = 4 << 20;
        let Some(first) = self.chunk(self.batch_size)? else {
            return Ok(None);
        };
        if first.num_rows() >= self.batch_size / 2 || self.remaining == Some(0) {
            return Ok(Some(first));
        }
        let mut left = self.batch_size - first.num_rows();
        let mut bytes = first.get_array_memory_size();
        let mut chunks = vec![first];
        while left > 0 && bytes < MAX_COALESCE_BYTES {
            let Some(batch) = self.chunk(left)? else {
                break;
            };
            left -= batch.num_rows();
            bytes += batch.get_array_memory_size();
            chunks.push(batch);
        }
        if chunks.len() == 1 {
            return Ok(chunks.pop());
        }
        concat_batches(&chunks[0].schema(), &chunks)
            .map(Some)
            .map_err(io::Error::other)
    }

    fn chunk(&mut self, limit: usize) -> io::Result<Option<RecordBatch>> {
        if self.sliced && self.remaining == Some(0) {
            return Ok(None);
        }
        loop {
            let mut batch = match self.pending.take() {
                Some(batch) => batch,
                None => {
                    let Some(batch) = self.reader.next() else {
                        if self.remaining.is_some_and(|n| n != 0) {
                            return Err(damage(format!("missing rows in {}", self.path.display())));
                        }
                        return Ok(None);
                    };
                    let batch = batch.map_err(io::Error::other)?;
                    match &self.order {
                        None => batch,
                        Some(order) => batch.project(order).map_err(io::Error::other)?,
                    }
                }
            };
            if self.skip >= batch.num_rows() {
                self.skip -= batch.num_rows();
                continue;
            }
            if self.skip != 0 {
                batch = batch.slice(self.skip, batch.num_rows() - self.skip);
                self.skip = 0;
            }
            let mut n = batch.num_rows().min(limit);
            if let Some(left) = &mut self.remaining {
                if !self.sliced && *left < n {
                    return Err(damage(format!("extra rows in {}", self.path.display())));
                }
                n = n.min(*left);
                *left -= n;
            }
            if n < batch.num_rows() {
                self.pending = Some(batch.slice(n, batch.num_rows() - n));
                batch = batch.slice(0, n);
            }
            return Ok(Some(batch));
        }
    }
}

impl Iterator for RowsBatches {
    type Item = io::Result<RecordBatch>;

    fn next(&mut self) -> Option<Self::Item> {
        catch_unwind(AssertUnwindSafe(|| self.next_batch()))
            .unwrap_or_else(|_| {
                Err(damage(format!(
                    "{} is too damaged to read",
                    self.path.display()
                )))
            })
            .transpose()
    }
}

pub fn read_rows_batches(
    source: &RowsFile,
    projection: Option<&[usize]>,
    batch_size: usize,
) -> io::Result<RowsBatches> {
    catch_unwind(AssertUnwindSafe(|| {
        open_rows_batches(source, projection, batch_size.max(1))
    }))
    .unwrap_or_else(|_| {
        Err(damage(format!(
            "{} is too damaged to read",
            source.path.display()
        )))
    })
}

fn open_rows_batches(
    source: &RowsFile,
    projection: Option<&[usize]>,
    batch_size: usize,
) -> io::Result<RowsBatches> {
    let file = File::open(&source.path)?;
    let expected = source.table.schema();
    let mut order: Option<Vec<usize>> = None;
    let mut skip = source.slice.map_or(0, |(offset, _)| offset);
    let remaining = source.slice.map(|(_, n)| n).or(source.rows);
    let reader: Box<dyn RecordBatchReader + Send> = match source.format {
        RowsFormat::Parquet => {
            let mut builder =
                ParquetRecordBatchReaderBuilder::try_new(file).map_err(io::Error::other)?;
            if let Some(indices) = projection {
                let mut sorted = indices.to_vec();
                sorted.sort_unstable();
                sorted.dedup();
                if sorted != indices {
                    order = Some(
                        indices
                            .iter()
                            .map(|index| sorted.binary_search(index).unwrap())
                            .collect(),
                    );
                }
                let mask = ProjectionMask::roots(builder.parquet_schema(), sorted);
                builder = builder.with_projection(mask);
            }
            if let Some((offset, count)) = source.slice {
                builder = builder.with_offset(offset).with_limit(count);
                skip = 0;
            }
            Box::new(
                builder
                    .with_batch_size(batch_size)
                    .build()
                    .map_err(io::Error::other)?,
            )
        }
        RowsFormat::Open(_) | RowsFormat::Arrow => Box::new(
            StreamReader::try_new_buffered(
                file.take(source.bytes),
                projection.map(<[usize]>::to_vec),
            )
            .map_err(io::Error::other)?,
        ),
    };
    let schema = match projection {
        Some(indices) => Arc::new(expected.project(indices).map_err(io::Error::other)?),
        None => expected,
    };
    let actual = match &order {
        Some(order) => Arc::new(reader.schema().project(order).map_err(io::Error::other)?),
        None => reader.schema(),
    };
    if actual.fields() != schema.fields() {
        return Err(damage(format!("{} is malformed", source.path.display())));
    }
    Ok(RowsBatches {
        path: source.path.clone(),
        reader,
        order,
        batch_size,
        pending: None,
        skip,
        remaining,
        sliced: source.slice.is_some(),
    })
}
