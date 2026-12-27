use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use arrow_array::builder::{Int64Builder, ListBuilder, MapBuilder, StringBuilder};
use arrow_array::{
    Array, ArrayRef, BooleanArray, Int64Array, RecordBatch, RecordBatchReader, StringArray,
    TimestampNanosecondArray,
};
use arrow_ipc::reader::StreamReader;
use arrow_schema::{DataType, Field, Fields, Schema, SchemaRef, TimeUnit};
use arrow_select::concat::concat_batches;
use minicbor::{Decode, Encode};
use owc_parse::{
    CsvRow, Dom, Format, JsonRow, LinkRow, ParseError, ParseLimits, Rows, parse_until,
};
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::{
    ArrowReaderMetadata, ArrowReaderOptions, ParquetRecordBatchReaderBuilder,
};
use parquet::bloom_filter::Sbbf;
use parquet::file::metadata::ParquetMetaData;
use url::Url;

use crate::archive::{Bodies, Cursor, Records};
use crate::chunk::{IndexChunk, index_chunks_in};
use crate::parsed::Index;
use crate::readers::{BuildError, Readers};
use crate::record::CaptureRecord;
use crate::segment::Segment;
use crate::store::{Stored, segments_to_build};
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

pub(crate) fn document_content_type(record: &CaptureRecord) -> Option<String> {
    if record.fetch_method == "browser" {
        return Some("text/html; charset=utf-8".to_owned());
    }
    first_header(record, b"content-type").map(|value| String::from_utf8_lossy(value).into_owned())
}

pub fn readable<'a>(record: &CaptureRecord, document: Option<&'a [u8]>) -> Option<Readable<'a>> {
    let named = record.format.as_deref()?;
    let format = FORMATS
        .into_iter()
        .find(|format| format.as_str() == named)?;
    Some(Readable {
        document: document?,
        format,
        content_type: document_content_type(record),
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
    #[n(5)]
    Captures,
}

impl RowsTable {
    pub fn name(self) -> &'static str {
        match self {
            RowsTable::Documents => "documents",
            RowsTable::Dom => "dom",
            RowsTable::Links => "links",
            RowsTable::Json => "json",
            RowsTable::Csv => "csv",
            RowsTable::Captures => "captures",
        }
    }

    pub fn schema(self) -> SchemaRef {
        match self {
            RowsTable::Documents => Arc::clone(&DOCUMENTS),
            RowsTable::Dom => Arc::clone(&DOM),
            RowsTable::Links => Arc::clone(&LINKS),
            RowsTable::Json => Arc::clone(&JSON),
            RowsTable::Csv => Arc::clone(&CSV),
            RowsTable::Captures => Arc::clone(&CAPTURES),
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
        Field::new("text", DataType::Utf8, true),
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

static CAPTURES: LazyLock<SchemaRef> = LazyLock::new(|| {
    Arc::new(Schema::new(vec![
        capture_id_field(),
        Field::new("url", DataType::Utf8, true),
        Field::new("host", DataType::Utf8, true),
        Field::new("site", DataType::Utf8, true),
        Field::new("path", DataType::Utf8, true),
        Field::new("query", DataType::Utf8, true),
        Field::new("requested_url", DataType::Utf8, true),
        Field::new("redirect_url", DataType::Utf8, true),
        Field::new("follows", DataType::Utf8, true),
        Field::new(
            "observed_at",
            DataType::Timestamp(TimeUnit::Nanosecond, Some("UTC".into())),
            true,
        ),
        Field::new("response_time", DataType::Int64, true),
        Field::new("http_status", DataType::Int64, true),
        Field::new("flagged", DataType::Boolean, true),
        Field::new("flags", list_of(DataType::Utf8), true),
        Field::new("has_body", DataType::Boolean, true),
        Field::new("media_type", DataType::Utf8, true),
        Field::new("format", DataType::Utf8, true),
        Field::new("byte_length", DataType::Int64, true),
        Field::new("content_sha256", DataType::Utf8, true),
        Field::new("fetch_method", DataType::Utf8, true),
        Field::new("fetch_browser", DataType::Utf8, true),
        Field::new("fetch_country", DataType::Utf8, true),
        Field::new("crawl", DataType::Utf8, true),
        Field::new("fleet_id", DataType::Utf8, true),
        Field::new("peer", DataType::Utf8, true),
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

type ParsedOutcome = io::Result<Option<Result<Rows, ParseError>>>;

pub(crate) fn parse_stored(row: &Stored, limits: ParseLimits, stop: &AtomicBool) -> ParsedOutcome {
    let Some(document) = row.document.as_deref() else {
        return Ok(None);
    };
    let Some(readable) = readable(&row.record, Some(document)) else {
        return Ok(Some(Ok(Rows::default())));
    };
    let page = Url::parse(&row.record.url)
        .map_err(|_| damage(format!("{} is not an address", row.record.url)))?;
    let parsed = parse_until(
        readable.document,
        readable.format,
        readable.content_type.as_deref(),
        &page,
        limits,
        stop,
    )
    .ok_or_else(stopped)?;
    Ok(Some(parsed))
}

pub(crate) const MAX_BATCH_OUTPUT_BYTES: usize = 32 << 20;

pub(crate) struct BuiltCapture {
    pub batches: Vec<(RowsTable, RecordBatch)>,
    pub weight: u64,
}

pub(crate) fn build_stored(
    row: &Stored,
    limits: ParseLimits,
    stop: &AtomicBool,
) -> io::Result<Option<BuiltCapture>> {
    let Some(parsed) = parse_stored(row, limits, stop)? else {
        return Ok(None);
    };
    let id = crate::hex(&row.capture_id);
    let batches = parsed_batches(&id, parsed)?;
    let weight = batches
        .iter()
        .map(|(_, batch)| batch.get_array_memory_size() as u64)
        .sum();
    Ok(Some(BuiltCapture { batches, weight }))
}

pub(crate) fn parse_batch(
    rows: &[Stored],
    limits: ParseLimits,
    max_output_bytes: usize,
    stop: &AtomicBool,
) -> io::Result<Vec<Option<BuiltCapture>>> {
    if rows.len() <= 1 {
        return rows
            .iter()
            .map(|row| build_stored(row, limits, stop))
            .collect();
    }
    let workers = rows.len().min(
        thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1)
            .clamp(1, 4),
    );
    let next = AtomicUsize::new(0);
    let output_bytes = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let mut results: Vec<Mutex<Option<io::Result<Option<BuiltCapture>>>>> =
        (0..rows.len()).map(|_| Mutex::new(None)).collect();
    thread::scope(|scope| {
        for _ in 0..workers {
            let next = &next;
            let output_bytes = &output_bytes;
            let failed = &failed;
            let results = &results;
            scope.spawn(move || {
                loop {
                    if stop.load(Ordering::Relaxed) || failed.load(Ordering::Relaxed) {
                        return;
                    }
                    let used = output_bytes.load(Ordering::Relaxed);
                    if used > 0 && used >= max_output_bytes {
                        return;
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= rows.len() {
                        return;
                    }
                    let outcome = build_stored(&rows[index], limits, stop);
                    match &outcome {
                        Ok(Some(built)) => {
                            let added = usize::try_from(built.weight).unwrap_or(usize::MAX);
                            output_bytes.fetch_add(added, Ordering::Relaxed);
                        }
                        Err(_) => failed.store(true, Ordering::Relaxed),
                        Ok(None) => {}
                    }
                    *results[index].lock().unwrap() = Some(outcome);
                }
            });
        }
    });
    if stop.load(Ordering::Relaxed) {
        return Err(stopped());
    }
    let taken = next.load(Ordering::Relaxed).min(rows.len());
    let mut built = Vec::with_capacity(taken);
    for slot in &mut results[..taken] {
        let Some(outcome) = slot.get_mut().unwrap().take() else {
            return Err(stopped());
        };
        built.push(outcome?);
    }
    Ok(built)
}

pub(crate) fn parsed_batches(
    capture_id: &str,
    parsed: Result<Rows, ParseError>,
) -> io::Result<Vec<(RowsTable, RecordBatch)>> {
    let (rows, parse_error) = match parsed {
        Ok(rows) => (rows, None),
        Err(error) => (Rows::default(), Some(error.as_str())),
    };
    let mut out = Vec::with_capacity(5);
    out.push((
        RowsTable::Documents,
        batch(
            &DOCUMENTS,
            vec![ids(capture_id, 1), texts(std::iter::once(parse_error))],
        )?,
    ));
    if let Some(dom) = &rows.dom
        && !dom.nodes.is_empty()
    {
        out.push((RowsTable::Dom, dom_batch(capture_id, dom)?));
    }
    if !rows.links.is_empty() {
        out.push((RowsTable::Links, links_batch(capture_id, &rows.links)?));
    }
    if !rows.json.is_empty() {
        out.push((RowsTable::Json, json_batch(capture_id, &rows.json)?));
    }
    if !rows.csv.is_empty() {
        out.push((RowsTable::Csv, csv_batch(capture_id, &rows.csv)?));
    }
    Ok(out)
}

pub(crate) fn damage(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

pub(crate) fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "the peer is stopping")
}

pub(crate) fn captures_batch(segment: &Segment, rows: &[&Stored]) -> io::Result<RecordBatch> {
    let site = segment.site.split('/').next();
    let urls: Vec<Option<Url>> = rows
        .iter()
        .map(|s| Url::parse(&s.record.url).ok())
        .collect();
    let all_flags: Vec<Vec<String>> = rows.iter().map(|s| s.record.flags()).collect();
    let mut flags_list = ListBuilder::new(StringBuilder::new());
    for flags in &all_flags {
        for flag in flags {
            flags_list.values().append_value(flag);
        }
        flags_list.append(true);
    }
    let observed_at: TimestampNanosecondArray = rows
        .iter()
        .map(|s| Some(s.record.observed_at))
        .collect::<TimestampNanosecondArray>()
        .with_timezone("UTC");
    batch(
        &CAPTURES,
        vec![
            Arc::new(
                rows.iter()
                    .map(|s| Some(crate::hex(&s.capture_id)))
                    .collect::<StringArray>(),
            ),
            texts(rows.iter().map(|s| Some(s.record.url.as_str()))),
            texts(urls.iter().map(|u| u.as_ref().and_then(Url::host_str))),
            texts(rows.iter().map(|_| site)),
            texts(urls.iter().map(|u| u.as_ref().map(Url::path))),
            texts(urls.iter().map(|u| u.as_ref().and_then(Url::query))),
            texts(rows.iter().map(|s| Some(s.record.requested_url.as_str()))),
            texts(rows.iter().map(|s| s.record.redirect_url.as_deref())),
            Arc::new(
                rows.iter()
                    .map(|s| s.record.follows.map(|id| crate::hex(&*id)))
                    .collect::<StringArray>(),
            ),
            Arc::new(observed_at),
            Arc::new(
                rows.iter()
                    .map(|s| {
                        s.record
                            .response_time
                            .and_then(|millis| i64::try_from(millis).ok())
                    })
                    .collect::<Int64Array>(),
            ),
            Arc::new(
                rows.iter()
                    .map(|s| s.record.http_status.map(i64::from))
                    .collect::<Int64Array>(),
            ),
            Arc::new(
                all_flags
                    .iter()
                    .map(|f| Some(!f.is_empty()))
                    .collect::<BooleanArray>(),
            ),
            Arc::new(flags_list.finish()),
            Arc::new(
                rows.iter()
                    .map(|s| Some(s.record.fingerprint.is_some()))
                    .collect::<BooleanArray>(),
            ),
            texts(rows.iter().map(|s| s.record.media_type.as_deref())),
            texts(rows.iter().map(|s| s.record.format.as_deref())),
            Arc::new(
                rows.iter()
                    .map(|s| {
                        s.record
                            .byte_length
                            .and_then(|length| i64::try_from(length).ok())
                    })
                    .collect::<Int64Array>(),
            ),
            Arc::new(
                rows.iter()
                    .map(|s| s.record.fingerprint.as_ref().map(|fp| crate::hex(&fp[..])))
                    .collect::<StringArray>(),
            ),
            texts(rows.iter().map(|s| Some(s.record.fetch_method.as_str()))),
            texts(rows.iter().map(|s| s.record.fetch_browser.as_deref())),
            texts(rows.iter().map(|s| {
                let (country, _) = s.record.fetch_country.as_ref()?;
                Some(country.as_str())
            })),
            texts(rows.iter().map(|s| Some(s.record.crawl.as_str()))),
            Arc::new(
                rows.iter()
                    .map(|s| Some(crate::hex(&s.record.fleet_id[..])))
                    .collect::<StringArray>(),
            ),
            Arc::new(
                rows.iter()
                    .map(|s| Some(crate::hex(&s.record.peer[..])))
                    .collect::<StringArray>(),
            ),
        ],
    )
}

pub(crate) const ALL_TABLES: [RowsTable; 6] = [
    RowsTable::Documents,
    RowsTable::Dom,
    RowsTable::Links,
    RowsTable::Json,
    RowsTable::Csv,
    RowsTable::Captures,
];

pub(crate) fn ids_of(batch: &RecordBatch) -> io::Result<&StringArray> {
    batch
        .column(0)
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| damage("the parsed capture IDs are malformed".to_owned()))
}

impl crate::SegmentFiles {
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

const MAX_BATCH_CAPTURES: usize = 64;
const MAX_BATCH_DOCUMENT_BYTES: usize = 4 << 20;

pub fn build_missing_rows(dir: &Path, stop: &AtomicBool) -> io::Result<u64> {
    build_missing_rows_with(dir, RowsPolicy::default(), stop)
}

pub fn build_missing_rows_with(
    dir: &Path,
    policy: RowsPolicy,
    stop: &AtomicBool,
) -> io::Result<u64> {
    let mut builder = Builder::new(dir.to_owned(), Readers::new(), policy);
    let mut failed = None;
    while builder.pass(stop, &mut |error| {
        failed.get_or_insert(error);
    })? {}
    failed.map_or(Ok(builder.built), Err)
}

struct Builder {
    dir: PathBuf,
    readers: Arc<Readers>,
    policy: RowsPolicy,
    deadline: Option<Duration>,
    cursors: HashMap<Segment, (u64, Cursor)>,
    failed: HashSet<PathBuf>,
    superseded: HashMap<PathBuf, u64>,
    checked: HashSet<PathBuf>,
    upgraded: HashSet<PathBuf>,
    built: u64,
}

impl Builder {
    fn new(dir: PathBuf, readers: Arc<Readers>, policy: RowsPolicy) -> Self {
        Self {
            dir,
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
        let (segments, _) = segments_to_build(&self.dir, &self.readers, report)?;
        for segment in segments {
            if !(self.policy.index_site)(&segment.site) {
                continue;
            }
            let root = self.dir.join("parts").join(segment.dir());
            if self.failed.contains(&root) {
                continue;
            }
            match self.advance(&segment, &root, stop, report) {
                Ok(made) => {
                    self.readers.damage.clear(&root);
                    if made {
                        self.readers.published();
                        (self.policy.published)(&segment.site);
                    }
                    worked |= made;
                }
                Err(error) if stop.load(Ordering::Relaxed) => return Err(error),
                Err(error) => {
                    self.checked.remove(&root);
                    if crate::store::damaged_file(&error)
                        && let Ok(stamp) = crate::Stamp::read(&root)
                    {
                        self.readers.damage.record(&segment.site, &root, stamp);
                    }
                    self.failed.insert(root);
                    self.readers
                        .set_build_error(Some(BuildError::Segment(error.to_string())));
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
        segment: &Segment,
        root: &Path,
        stop: &AtomicBool,
        report: &mut dyn FnMut(io::Error),
    ) -> io::Result<bool> {
        let mut index = Index::load(&self.dir, segment)?;
        if self.checked.insert(root.to_owned()) {
            self.retire(index.recover()?);
            self.collect(report);
        }
        index.describe(&self.dir, segment, stop)?;
        self.maintain(&mut index, stop)?;
        if let Some(deadline) = index.deadline(&self.policy) {
            self.deadline = Some(
                self.deadline
                    .map_or(deadline, |earlier| earlier.min(deadline)),
            );
        }
        let ready = &index.through;
        let mut archives = index_chunks_in(root)?;
        for archive in &mut archives {
            archive.damage = Some(self.readers.damage.clone());
            let first = archive.name.first;
            let through = ready.get(&first).copied().unwrap_or(first - 1);
            if through == archive.name.last || self.failed.contains(&archive.path) {
                continue;
            }
            if stop.load(Ordering::Relaxed) {
                return Err(stopped());
            }
            if let Err(error) = self.build(segment, &mut index, archive, through, stop) {
                if stop.load(Ordering::Relaxed) {
                    return Err(error);
                }
                self.checked.remove(root);
                if !crate::store::damaged_file(&error) {
                    return Err(error);
                }
                self.failed.insert(archive.path.clone());
                if !self.readers.damage.at(&segment.site)
                    && let Ok(stamp) = crate::Stamp::read(&archive.path)
                {
                    self.readers
                        .damage
                        .record(&segment.site, &archive.path, stamp);
                }
                self.readers
                    .set_build_error(Some(BuildError::Segment(error.to_string())));
                report(error);
            } else {
                self.readers.damage.clear(&archive.path);
            }
            return Ok(true);
        }
        if !self.upgraded.contains(root)
            && !ready.is_empty()
            && archives
                .iter()
                .all(|a| ready.get(&a.name.first) == Some(&a.name.last))
        {
            self.retire(index.previous_versions()?);
            self.upgraded.insert(root.to_owned());
        }
        Ok(false)
    }

    fn build(
        &mut self,
        segment: &Segment,
        index: &mut Index,
        archive: &IndexChunk,
        through: u64,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        let first = archive.name.first;
        let mut records = Records::open(segment, archive, Bodies::All)?;
        if let Some((start, cursor)) = self.cursors.remove(segment)
            && start == first
            && cursor.next == through + 1
            && cursor.file == records.cursor.file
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
        let started = Instant::now();
        let byte_cap = MAX_BATCH_DOCUMENT_BYTES.min(
            usize::try_from(self.policy.stream_bytes.min(self.policy.split_bytes) / 4)
                .unwrap_or(MAX_BATCH_DOCUMENT_BYTES),
        );
        loop {
            if stop.load(Ordering::Relaxed) {
                return Err(stopped());
            }
            let mut batch = Vec::new();
            let mut batch_bytes = 0usize;
            loop {
                let row = records.read()?.ok_or_else(|| {
                    damage(format!("missing capture in {}", archive.path.display()))
                })?;
                batch_bytes = batch_bytes.saturating_add(row.document.as_ref().map_or(0, Vec::len));
                batch.push(row);
                if records.cursor.next > archive.name.last
                    || batch.len() >= MAX_BATCH_CAPTURES
                    || batch_bytes >= byte_cap
                    || stop.load(Ordering::Relaxed)
                {
                    break;
                }
            }
            while !batch.is_empty() {
                let before = batch.len();
                batch = index.append_batch(segment, first, batch, &self.policy, stop)?;
                self.built += (before - batch.len()) as u64;
                if !batch.is_empty() {
                    self.maintain(index, stop)?;
                }
            }
            if records.cursor.next > archive.name.last
                || started.elapsed() >= Duration::from_millis(100)
            {
                break;
            }
            self.maintain(index, stop)?;
        }
        if records.cursor.next <= archive.name.last || archive.length.is_some() {
            self.cursors
                .insert(segment.clone(), (first, records.cursor));
        }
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
        readers: Arc<Readers>,
        report: impl Fn(io::Error) + Send + 'static,
    ) -> RowsBuilder {
        Self::start_with(dir, readers, RowsPolicy::default(), report)
    }

    pub fn start_with(
        dir: PathBuf,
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
            let mut builder = Builder::new(dir, building, policy);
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
                        builder
                            .readers
                            .set_build_error(Some(BuildError::Store(error.to_string())));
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

const MAX_CACHED_PARQUET_FILES: usize = 2_048;
const MAX_CACHED_PARQUET_BYTES: usize = 64 << 20;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ParquetCacheKey {
    path: PathBuf,
    len: u64,
    mtime: Option<SystemTime>,
    #[cfg(unix)]
    ino: u64,
}

impl ParquetCacheKey {
    fn from_metadata(path: &Path, stat: &fs::Metadata) -> Self {
        Self {
            path: path.to_path_buf(),
            len: stat.len(),
            mtime: stat.modified().ok(),
            #[cfg(unix)]
            ino: stat.ino(),
        }
    }
}

type BloomMap = HashMap<(usize, usize), Option<Arc<Sbbf>>>;

struct CachedParquet {
    key: ParquetCacheKey,
    reader: ArrowReaderMetadata,
    blooms: Mutex<BloomMap>,
}

#[derive(Clone)]
pub struct CachedParquetMeta {
    inner: Arc<CachedParquet>,
}

impl CachedParquetMeta {
    pub fn metadata(&self) -> &ParquetMetaData {
        self.inner.reader.metadata()
    }

    pub fn bloom_filters(&self, column_idx: usize) -> io::Result<Vec<Option<Arc<Sbbf>>>> {
        let meta = self.inner.reader.metadata();
        let num_groups = meta.num_row_groups();
        let any_present = meta
            .row_groups()
            .iter()
            .any(|rg| rg.column(column_idx).bloom_filter_offset().is_some());
        if !any_present {
            return Ok(vec![None; num_groups]);
        }
        let mut missing = Vec::new();
        let mut results = Vec::with_capacity(num_groups);
        {
            let guard = self
                .inner
                .blooms
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for rg in 0..num_groups {
                if meta
                    .row_group(rg)
                    .column(column_idx)
                    .bloom_filter_offset()
                    .is_none()
                {
                    results.push(None);
                } else if let Some(cached) = guard.get(&(rg, column_idx)) {
                    results.push(cached.clone());
                } else {
                    missing.push(rg);
                    results.push(None);
                }
            }
        }
        if missing.is_empty() {
            return Ok(results);
        }
        let loaded = catch_unwind(AssertUnwindSafe(|| {
            let file = File::open(&self.inner.key.path)?;
            let stat = file.metadata()?;
            if ParquetCacheKey::from_metadata(&self.inner.key.path, &stat) != self.inner.key {
                return Err(damage(format!(
                    "{} changed while reading",
                    self.inner.key.path.display()
                )));
            }
            let builder =
                ParquetRecordBatchReaderBuilder::new_with_metadata(file, self.inner.reader.clone());
            let mut loaded = Vec::with_capacity(missing.len());
            for &rg in &missing {
                let filter = builder
                    .get_row_group_column_bloom_filter(rg, column_idx)
                    .map_err(io::Error::other)?
                    .map(Arc::new);
                loaded.push((rg, filter));
            }
            Ok::<_, io::Error>(loaded)
        }))
        .unwrap_or_else(|_| {
            Err(damage(format!(
                "{} is too damaged to read",
                self.inner.key.path.display()
            )))
        })?;
        let mut added_bytes = 0usize;
        {
            let mut guard = self
                .inner
                .blooms
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (rg, filter) in loaded {
                if guard.insert((rg, column_idx), filter.clone()).is_none() && filter.is_some() {
                    let size = meta
                        .row_group(rg)
                        .column(column_idx)
                        .bloom_filter_length()
                        .and_then(|len| usize::try_from(len).ok())
                        .unwrap_or(1024);
                    added_bytes = added_bytes.saturating_add(size);
                }
                results[rg] = filter;
            }
        }
        if added_bytes > 0 {
            PARQUET_CACHE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .add_bytes(&self.inner.key, added_bytes);
        }
        Ok(results)
    }
}

struct ParquetCacheEntry {
    value: Arc<CachedParquet>,
    bytes: usize,
    used: u64,
}

#[derive(Default)]
struct ParquetCache {
    entries: HashMap<ParquetCacheKey, ParquetCacheEntry>,
    total_bytes: usize,
    clock: u64,
}

impl ParquetCache {
    fn get(&mut self, key: &ParquetCacheKey) -> Option<Arc<CachedParquet>> {
        let entry = self.entries.get_mut(key)?;
        self.clock = self.clock.wrapping_add(1);
        entry.used = self.clock;
        Some(Arc::clone(&entry.value))
    }

    fn insert(&mut self, key: ParquetCacheKey, value: Arc<CachedParquet>, bytes: usize) {
        self.clock = self.clock.wrapping_add(1);
        let used = self.clock;
        if let Some(old) = self
            .entries
            .insert(key, ParquetCacheEntry { value, bytes, used })
        {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.evict_if_needed();
    }

    fn add_bytes(&mut self, key: &ParquetCacheKey, extra: usize) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.bytes = entry.bytes.saturating_add(extra);
            self.total_bytes = self.total_bytes.saturating_add(extra);
            self.evict_if_needed();
        }
    }

    fn evict_if_needed(&mut self) {
        if self.entries.len() > MAX_CACHED_PARQUET_FILES
            || self.total_bytes > MAX_CACHED_PARQUET_BYTES
        {
            let target_entries = MAX_CACHED_PARQUET_FILES * 3 / 4;
            let target_bytes = MAX_CACHED_PARQUET_BYTES * 3 / 4;
            let mut order: Vec<(u64, ParquetCacheKey)> = self
                .entries
                .iter()
                .map(|(k, v)| (v.used, k.clone()))
                .collect();
            order.sort_unstable_by_key(|(used, _)| *used);
            for (_, victim) in order {
                if self.entries.len() <= target_entries && self.total_bytes <= target_bytes {
                    break;
                }
                if let Some(removed) = self.entries.remove(&victim) {
                    self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
                }
            }
        }
    }
}

static PARQUET_CACHE: LazyLock<Mutex<ParquetCache>> =
    LazyLock::new(|| Mutex::new(ParquetCache::default()));

fn load_parquet_metadata(
    path: &Path,
    open: Option<&File>,
    expected_bytes: Option<u64>,
) -> io::Result<CachedParquetMeta> {
    let stat = match open {
        Some(file) => file.metadata()?,
        None => fs::metadata(path)?,
    };
    if let Some(expected) = expected_bytes
        && stat.len() != expected
    {
        return Err(damage(format!("{} has changed size", path.display())));
    }
    let key = ParquetCacheKey::from_metadata(path, &stat);
    if let Some(inner) = PARQUET_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&key)
    {
        return Ok(CachedParquetMeta { inner });
    }
    let owned_file;
    let (file, key) = match open {
        Some(file) => (file, key),
        None => {
            owned_file = File::open(path)?;
            let stat = owned_file.metadata()?;
            if let Some(expected) = expected_bytes
                && stat.len() != expected
            {
                return Err(damage(format!("{} has changed size", path.display())));
            }
            let key = ParquetCacheKey::from_metadata(path, &stat);
            (&owned_file, key)
        }
    };
    let reader = catch_unwind(AssertUnwindSafe(|| {
        ArrowReaderMetadata::load(file, ArrowReaderOptions::default()).map_err(io::Error::other)
    }))
    .unwrap_or_else(|_| Err(damage(format!("{} is too damaged to read", path.display()))))?;
    let bytes = reader
        .metadata()
        .memory_size()
        .saturating_add(path.as_os_str().len())
        .saturating_add(256);
    let inner = Arc::new(CachedParquet {
        key: key.clone(),
        reader,
        blooms: Mutex::new(HashMap::new()),
    });
    PARQUET_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(key, Arc::clone(&inner), bytes);
    Ok(CachedParquetMeta { inner })
}

pub fn parquet_metadata(source: &RowsFile) -> io::Result<Option<CachedParquetMeta>> {
    if source.format != RowsFormat::Parquet {
        return Ok(None);
    }
    load_parquet_metadata(&source.path, None, Some(source.bytes)).map(Some)
}

pub fn read_rows_batches(
    source: &RowsFile,
    projection: Option<&[usize]>,
    batch_size: usize,
) -> io::Result<RowsBatches> {
    read_rows_batches_in_groups(source, projection, None, batch_size)
}

pub fn read_rows_batches_in_groups(
    source: &RowsFile,
    projection: Option<&[usize]>,
    row_groups: Option<Vec<usize>>,
    batch_size: usize,
) -> io::Result<RowsBatches> {
    catch_unwind(AssertUnwindSafe(|| {
        open_rows_batches(source, projection, row_groups, batch_size.max(1))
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
    row_groups: Option<Vec<usize>>,
    batch_size: usize,
) -> io::Result<RowsBatches> {
    let file = File::open(&source.path)?;
    let expected = source.table.schema();
    let mut order: Option<Vec<usize>> = None;
    let mut skip = source.slice.map_or(0, |(offset, _)| offset);
    let mut remaining = source.slice.map(|(_, n)| n).or(source.rows);
    let reader: Box<dyn RecordBatchReader + Send> = match source.format {
        RowsFormat::Parquet => {
            let cached = load_parquet_metadata(&source.path, Some(&file), Some(source.bytes))?;
            let mut builder = ParquetRecordBatchReaderBuilder::new_with_metadata(
                file,
                cached.inner.reader.clone(),
            );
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
            if let Some(groups) = row_groups
                && source.slice.is_none()
            {
                let total: usize = groups
                    .iter()
                    .filter_map(|&g| builder.metadata().row_groups().get(g))
                    .map(|rg| rg.num_rows() as usize)
                    .sum();
                remaining = Some(total);
                builder = builder.with_row_groups(groups);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(sequence: u64, url: &str, body: &str) -> Stored {
        let mut record = CaptureRecord::new(url, 1, "r1");
        record.format = Some("html".to_owned());
        record.http_status = Some(200);
        let mut capture_id = [0u8; 32];
        capture_id[..8].copy_from_slice(&sequence.to_be_bytes());
        Stored {
            sequence,
            capture_id,
            signature: [0u8; 64],
            record,
            document: Some(body.as_bytes().to_vec()),
            archived: true,
        }
    }

    #[test]
    fn parse_batch_preserves_order_and_propagates_errors_and_output_cap() {
        let stop = AtomicBool::new(false);
        let rows: Vec<Stored> = (0..16)
            .map(|i| {
                stored(
                    i + 1,
                    &format!("https://example.com/{i}"),
                    &format!("<a href='/target/{i}'>link {i}</a>"),
                )
            })
            .collect();
        let built =
            parse_batch(&rows, ParseLimits::default(), MAX_BATCH_OUTPUT_BYTES, &stop).unwrap();
        assert_eq!(built.len(), rows.len());
        for (index, item) in built.iter().enumerate() {
            let built = item.as_ref().unwrap();
            let (_, docs) = built
                .batches
                .iter()
                .find(|(table, _)| *table == RowsTable::Documents)
                .unwrap();
            let ids = ids_of(docs).unwrap();
            assert_eq!(ids.value(0), crate::hex(&rows[index].capture_id));
        }

        let capped = parse_batch(&rows, ParseLimits::default(), 1, &stop).unwrap();
        assert!(!capped.is_empty() && capped.len() < rows.len());

        let with_bad = vec![
            stored(1, "https://example.com/1", "<p>ok</p>"),
            stored(2, "not a url", "<p>bad</p>"),
            stored(3, "https://example.com/3", "<p>ok</p>"),
        ];
        let error = parse_batch(
            &with_bad,
            ParseLimits::default(),
            MAX_BATCH_OUTPUT_BYTES,
            &stop,
        )
        .err()
        .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
