use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use arrow_array::builder::{Int64Builder, ListBuilder, MapBuilder, StringBuilder};
use arrow_array::{
    ArrayRef, BooleanArray, Int64Array, RecordBatch, StringArray, TimestampNanosecondArray,
};
use arrow_schema::{DataType, Field, Schema, SchemaRef, TimeUnit};
use iroh_blobs::Hash;
use iroh_blobs::api::blobs::BlobStatus;
use iroh_blobs::store::fs::FsStore;
use owc_parse::{CsvRow, Dom, Format, JsonRow, LinkRow, PARSER_VERSION, ParseProgram, Rows};
use owc_store::{RowsTable, Stored, documents_schema, first_header, hex, read_warc, readable};
use parquet::arrow::arrow_writer::ArrowWriter;
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::WriterProperties;
use tokio::sync::{OwnedRwLockReadGuard, RwLock};
use url::Url;

use crate::manifest::{MAX_PACK_BLOB_BYTES, PackManifest, pack_tag};
use crate::writer::capture_site;

const CAPTURES_BATCH_SIZE: usize = 1024;
const PARSE_FORMATS: [Format; 5] = [
    Format::Html,
    Format::Xml,
    Format::Json,
    Format::Csv,
    Format::Tsv,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackTable {
    Captures = 0,
    Documents = 1,
    Dom = 2,
    Links = 3,
    Json = 4,
    Csv = 5,
}

impl PackTable {
    pub const ALL: [PackTable; 6] = [
        Self::Captures,
        Self::Documents,
        Self::Dom,
        Self::Links,
        Self::Json,
        Self::Csv,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Captures => "captures",
            Self::Documents => "documents",
            Self::Dom => "dom",
            Self::Links => "links",
            Self::Json => "json",
            Self::Csv => "csv",
        }
    }

    pub fn file_name(self) -> String {
        format!("{}.parquet", self.name())
    }

    pub fn schema(self) -> SchemaRef {
        match self {
            Self::Captures => captures_schema(),
            Self::Documents => documents_schema(),
            Self::Dom => RowsTable::Dom.schema(),
            Self::Links => RowsTable::Links.schema(),
            Self::Json => RowsTable::Json.schema(),
            Self::Csv => RowsTable::Csv.schema(),
        }
    }
}

static CAPTURES_SCHEMA: LazyLock<SchemaRef> = LazyLock::new(|| {
    let text_list = DataType::List(Arc::new(Field::new("item", DataType::Utf8, true)));
    let ts = DataType::Timestamp(TimeUnit::Nanosecond, Some("UTC".into()));
    let f = |name, dt| Field::new(name, dt, true);
    Arc::new(Schema::new(vec![
        f("capture_id", DataType::Utf8),
        f("url", DataType::Utf8),
        f("host", DataType::Utf8),
        f("site", DataType::Utf8),
        f("path", DataType::Utf8),
        f("query", DataType::Utf8),
        f("requested_url", DataType::Utf8),
        f("redirect_url", DataType::Utf8),
        f("observed_at", ts),
        f("response_time", DataType::Int64),
        f("http_status", DataType::Int64),
        f("flagged", DataType::Boolean),
        f("flags", text_list),
        f("has_body", DataType::Boolean),
        f("media_type", DataType::Utf8),
        f("format", DataType::Utf8),
        f("byte_length", DataType::Int64),
        f("content_sha256", DataType::Utf8),
        f("crawl", DataType::Utf8),
        f("fleet_id", DataType::Utf8),
        f("peer", DataType::Utf8),
    ]))
});

pub fn captures_schema() -> SchemaRef {
    Arc::clone(&CAPTURES_SCHEMA)
}

pub struct PackReadGuard(#[allow(dead_code)] OwnedRwLockReadGuard<()>);

#[derive(Clone, Debug)]
pub struct PackIndex {
    root: PathBuf,
    parser_version: u32,
    lock: Arc<RwLock<()>>,
}

impl PackIndex {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self::with_parser_version(data_dir, PARSER_VERSION)
    }

    pub fn with_parser_version(data_dir: impl Into<PathBuf>, parser_version: u32) -> Self {
        Self {
            root: data_dir.into(),
            parser_version,
            lock: Arc::new(RwLock::new(())),
        }
    }

    pub async fn read_guard(&self) -> PackReadGuard {
        PackReadGuard(Arc::clone(&self.lock).read_owned().await)
    }

    pub fn pack_dir(&self, pack_id: Hash) -> PathBuf {
        self.root
            .join("packs")
            .join(self.parser_version.to_string())
            .join(pack_id.to_hex().as_str())
    }

    pub fn table_path(&self, pack_id: Hash, table: PackTable) -> PathBuf {
        self.pack_dir(pack_id).join(table.file_name())
    }

    pub fn has_index(&self, pack_id: Hash) -> bool {
        let dir = self.pack_dir(pack_id);
        PackTable::ALL
            .iter()
            .all(|t| dir.join(t.file_name()).is_file())
    }

    pub async fn ensure_indexed(
        &self,
        manifest: &PackManifest,
        network_id: [u8; 32],
        fs_store: &FsStore,
        parse_program: &ParseProgram,
    ) -> io::Result<PathBuf> {
        let guard = self.read_guard().await;
        self.ensure_indexed_with_guard(manifest, network_id, fs_store, parse_program, &guard)
            .await
    }

    pub async fn ensure_indexed_with_guard(
        &self,
        manifest: &PackManifest,
        network_id: [u8; 32],
        fs_store: &FsStore,
        parse_program: &ParseProgram,
        _guard: &PackReadGuard,
    ) -> io::Result<PathBuf> {
        manifest.verify(network_id)?;
        if manifest.byte_size == 0 || manifest.byte_size > MAX_PACK_BLOB_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pack manifest byte size out of bounds",
            ));
        }
        let pack_id = manifest.pack_id;
        let final_dir = self.pack_dir(pack_id);
        if self.has_index(pack_id) {
            return Ok(final_dir);
        }
        match fs_store
            .blobs()
            .status(pack_id)
            .await
            .map_err(io::Error::other)?
        {
            BlobStatus::Complete { size }
                if size == manifest.byte_size && size <= MAX_PACK_BLOB_BYTES => {}
            BlobStatus::Complete { .. } => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "blob size does not match pack manifest",
                ));
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "pack blob not complete locally",
                ));
            }
        }
        let warc_bytes = fs_store
            .blobs()
            .get_bytes(pack_id)
            .await
            .map_err(io::Error::other)?;
        if warc_bytes.len() as u64 != manifest.byte_size
            || warc_bytes.len() as u64 > MAX_PACK_BLOB_BYTES
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "blob length does not match pack manifest",
            ));
        }
        if Hash::new(&warc_bytes) != pack_id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "blob bytes do not match pack_id",
            ));
        }
        let index = self.clone();
        let manifest = manifest.clone();
        let program = parse_program.clone();
        tokio::task::spawn_blocking(move || {
            index.build_from_bytes(&manifest, network_id, &warc_bytes, &program)
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn delete_pack(&self, pack_id: Hash, fs_store: &FsStore) -> io::Result<()> {
        let _guard = self.lock.write().await;
        match fs::remove_dir_all(self.pack_dir(pack_id)) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        fs_store
            .tags()
            .delete(pack_tag(pack_id))
            .await
            .map_err(io::Error::other)?;
        Ok(())
    }

    fn build_from_bytes(
        &self,
        manifest: &PackManifest,
        network_id: [u8; 32],
        warc_bytes: &[u8],
        parse_program: &ParseProgram,
    ) -> io::Result<PathBuf> {
        let pack_id = manifest.pack_id;
        let final_dir = self.pack_dir(pack_id);
        if self.has_index(pack_id) {
            return Ok(final_dir);
        }
        let parent = final_dir
            .parent()
            .ok_or_else(|| io::Error::other("pack directory has no parent"))?;
        fs::create_dir_all(parent)?;
        let mut warc_tmp = tempfile::Builder::new()
            .prefix(".warc-")
            .tempfile_in(parent)?;
        warc_tmp.write_all(warc_bytes)?;
        warc_tmp.flush()?;

        let staging = tempfile::Builder::new()
            .prefix(".tmp-")
            .tempdir_in(parent)?;
        let mut writers: Vec<ArrowWriter<File>> = PackTable::ALL
            .into_iter()
            .map(|t| open_writer(staging.path(), t))
            .collect::<io::Result<_>>()?;
        let mut captures = Vec::new();
        let mut total_captures = 0u32;
        read_warc(warc_tmp.path(), |stored, _range| {
            if stored.record.network_id.as_slice() != network_id {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "capture network_id does not match network",
                ));
            }
            if capture_site(&stored.record)? != manifest.site {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "capture site does not match pack manifest",
                ));
            }
            total_captures = total_captures.checked_add(1).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "pack capture count overflow")
            })?;
            let id = hex(&stored.capture_id);
            if let Some(doc) = stored.document.as_deref() {
                let ct = first_header(&stored.record, b"content-type")
                    .map(|v| String::from_utf8_lossy(v).into_owned());
                let fmt = PARSE_FORMATS
                    .into_iter()
                    .find(|f| Some(f.as_str()) == stored.record.format.as_deref())
                    .unwrap_or(Format::Unparsed);
                let text = owc_parse::characters(doc, fmt, ct.as_deref()).text;
                let (rows, err) = if let Some(input) = readable(&stored.record, Some(doc)) {
                    let page = Url::parse(&stored.record.url)
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                    match parse_program.parse(
                        input.document,
                        input.format,
                        input.content_type.as_deref(),
                        &page,
                    )? {
                        Ok(rows) => (rows, None),
                        Err(e) => (Rows::default(), Some(e.as_str().to_owned())),
                    }
                } else {
                    (Rows::default(), None)
                };
                write_batch(
                    &mut writers[PackTable::Documents as usize],
                    doc_batch(&id, &text, err.as_deref())?,
                )?;
                if let Some(dom) = &rows.dom
                    && !dom.nodes.is_empty()
                {
                    write_batch(&mut writers[PackTable::Dom as usize], dom_batch(&id, dom)?)?;
                }
                if !rows.links.is_empty() {
                    write_batch(
                        &mut writers[PackTable::Links as usize],
                        links_batch(&id, &rows.links)?,
                    )?;
                }
                if !rows.json.is_empty() {
                    write_batch(
                        &mut writers[PackTable::Json as usize],
                        json_batch(&id, &rows.json)?,
                    )?;
                }
                if !rows.csv.is_empty() {
                    write_batch(
                        &mut writers[PackTable::Csv as usize],
                        csv_batch(&id, &rows.csv)?,
                    )?;
                }
            }
            captures.push(stored);
            if captures.len() >= CAPTURES_BATCH_SIZE {
                write_batch(
                    &mut writers[PackTable::Captures as usize],
                    captures_batch(&captures)?,
                )?;
                captures.clear();
            }
            Ok(())
        })?;
        if !captures.is_empty() {
            write_batch(
                &mut writers[PackTable::Captures as usize],
                captures_batch(&captures)?,
            )?;
        }
        if total_captures != manifest.capture_count {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "capture count does not match pack manifest",
            ));
        }
        for w in writers {
            w.into_inner().map_err(io::Error::other)?.sync_all()?;
        }
        drop(warc_tmp);

        let staged = staging.keep();
        match fs::rename(&staged, &final_dir) {
            Ok(()) => Ok(final_dir),
            Err(_) if self.has_index(pack_id) => {
                let _ = fs::remove_dir_all(&staged);
                Ok(final_dir)
            }
            Err(err) => {
                let _ = fs::remove_dir_all(&staged);
                Err(err)
            }
        }
    }
}

fn open_writer(dir: &Path, table: PackTable) -> io::Result<ArrowWriter<File>> {
    let file = File::create_new(dir.join(table.file_name()))?;
    let props = WriterProperties::builder()
        .set_compression(Compression::ZSTD(ZstdLevel::default()))
        .set_max_row_group_row_count(Some(64 * 1024))
        .build();
    ArrowWriter::try_new(file, table.schema(), Some(props)).map_err(io::Error::other)
}

fn write_batch(writer: &mut ArrowWriter<File>, batch: RecordBatch) -> io::Result<()> {
    writer.write(&batch).map_err(io::Error::other)
}

fn idx(v: usize) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn batch(schema: &SchemaRef, columns: Vec<ArrayRef>) -> io::Result<RecordBatch> {
    RecordBatch::try_new(Arc::clone(schema), columns).map_err(io::Error::other)
}

fn ids_col(id: &str, count: usize) -> ArrayRef {
    let mut b = StringBuilder::with_capacity(count, count * id.len());
    for _ in 0..count {
        b.append_value(id);
    }
    Arc::new(b.finish())
}

fn strs<'a>(iter: impl Iterator<Item = Option<&'a str>>) -> ArrayRef {
    Arc::new(iter.collect::<StringArray>())
}

fn owned_strs(iter: impl Iterator<Item = Option<String>>) -> ArrayRef {
    Arc::new(iter.collect::<StringArray>())
}

fn ints(iter: impl Iterator<Item = Option<i64>>) -> ArrayRef {
    Arc::new(iter.collect::<Int64Array>())
}

fn bools(iter: impl Iterator<Item = Option<bool>>) -> ArrayRef {
    Arc::new(iter.collect::<BooleanArray>())
}

fn doc_batch(id: &str, text: &str, err: Option<&str>) -> io::Result<RecordBatch> {
    batch(
        &documents_schema(),
        vec![
            Arc::new(StringArray::from(vec![id])),
            Arc::new(StringArray::from(vec![text])),
            Arc::new(StringArray::from(vec![err])),
        ],
    )
}

fn captures_batch(rows: &[Stored]) -> io::Result<RecordBatch> {
    let urls: Vec<Option<Url>> = rows
        .iter()
        .map(|s| Url::parse(&s.record.url).ok())
        .collect();
    let flags_vec: Vec<Vec<String>> = rows.iter().map(|s| owc_flagger::flags(&s.record)).collect();
    let mut flags_list = ListBuilder::new(StringBuilder::new());
    for flags in &flags_vec {
        for flag in flags {
            flags_list.values().append_value(flag);
        }
        flags_list.append(true);
    }
    let ts: TimestampNanosecondArray = rows.iter().map(|s| Some(s.record.observed_at)).collect();
    batch(
        &captures_schema(),
        vec![
            owned_strs(rows.iter().map(|s| Some(hex(&s.capture_id)))),
            strs(rows.iter().map(|s| Some(s.record.url.as_str()))),
            strs(urls.iter().map(|u| u.as_ref().and_then(Url::host_str))),
            owned_strs(urls.iter().map(|u| {
                u.as_ref()
                    .and_then(Url::host_str)
                    .and_then(owc_address::site)
            })),
            strs(urls.iter().map(|u| u.as_ref().map(Url::path))),
            strs(urls.iter().map(|u| u.as_ref().and_then(Url::query))),
            strs(rows.iter().map(|s| Some(s.record.requested_url.as_str()))),
            strs(rows.iter().map(|s| s.record.redirect_url.as_deref())),
            Arc::new(ts.with_timezone("UTC")),
            ints(
                rows.iter()
                    .map(|s| s.record.response_time.and_then(|v| i64::try_from(v).ok())),
            ),
            ints(rows.iter().map(|s| s.record.http_status.map(i64::from))),
            bools(flags_vec.iter().map(|f| Some(!f.is_empty()))),
            Arc::new(flags_list.finish()),
            bools(rows.iter().map(|s| Some(s.record.fingerprint.is_some()))),
            strs(rows.iter().map(|s| s.record.media_type.as_deref())),
            strs(rows.iter().map(|s| s.record.format.as_deref())),
            ints(
                rows.iter()
                    .map(|s| s.record.byte_length.and_then(|v| i64::try_from(v).ok())),
            ),
            owned_strs(
                rows.iter()
                    .map(|s| s.record.fingerprint.as_ref().map(|f| hex(&f[..]))),
            ),
            strs(rows.iter().map(|s| Some(s.record.crawl.as_str()))),
            owned_strs(rows.iter().map(|s| Some(hex(&s.record.fleet_id[..])))),
            owned_strs(rows.iter().map(|s| Some(hex(&s.record.peer[..])))),
        ],
    )
}

fn dom_batch(id: &str, dom: &Dom) -> io::Result<RecordBatch> {
    let n = &dom.nodes;
    let mut attrs = MapBuilder::new(None, StringBuilder::new(), StringBuilder::new());
    for node in n {
        match &node.attributes {
            Some(pairs) => {
                for (k, v) in pairs {
                    attrs.keys().append_value(k);
                    attrs.values().append_value(v);
                }
                attrs.append(true).map_err(io::Error::other)?;
            }
            None => attrs.append(false).map_err(io::Error::other)?,
        }
    }
    batch(
        &RowsTable::Dom.schema(),
        vec![
            ids_col(id, n.len()),
            ints(n.iter().map(|x| Some(idx(x.node_index)))),
            ints(n.iter().map(|x| x.parent_index.map(idx))),
            ints(n.iter().map(|x| Some(idx(x.subtree_end_index)))),
            ints(n.iter().map(|x| Some(idx(x.sibling_index)))),
            ints(n.iter().map(|x| Some(idx(x.depth)))),
            strs(n.iter().map(|x| Some(x.kind.as_str()))),
            strs(n.iter().map(|x| x.name.as_deref())),
            strs(n.iter().map(|x| x.namespace.as_deref())),
            strs(n.iter().map(|x| x.value.as_deref())),
            Arc::new(attrs.finish()),
            strs(n.iter().map(|x| x.text_direct.as_deref())),
            strs(
                n.iter()
                    .map(|x| (x.node_index == 0).then_some(dom.text.as_str())),
            ),
            ints(n.iter().map(|x| Some(idx(x.text_start)))),
            ints(n.iter().map(|x| Some(idx(x.text_end)))),
        ],
    )
}

fn links_batch(id: &str, links: &[LinkRow]) -> io::Result<RecordBatch> {
    batch(
        &RowsTable::Links.schema(),
        vec![
            ids_col(id, links.len()),
            ints(links.iter().map(|l| Some(idx(l.node_index)))),
            strs(links.iter().map(|l| Some(l.raw_href.as_str()))),
            strs(links.iter().map(|l| l.anchor_text.as_deref())),
            strs(links.iter().map(|l| Some(l.target_url.as_str()))),
            strs(links.iter().map(|l| Some(l.target_host.as_str()))),
            strs(links.iter().map(|l| l.fragment.as_deref())),
        ],
    )
}

fn json_batch(id: &str, json: &[JsonRow]) -> io::Result<RecordBatch> {
    let mut array_indices = ListBuilder::new(Int64Builder::new());
    for row in json {
        array_indices
            .values()
            .extend(row.array_indices.iter().map(|&at| Some(idx(at))));
        array_indices.append(true);
    }
    batch(
        &RowsTable::Json.schema(),
        vec![
            ids_col(id, json.len()),
            ints(json.iter().map(|r| r.node_index.map(idx))),
            ints(json.iter().map(|r| Some(idx(r.value_index)))),
            ints(json.iter().map(|r| r.parent_index.map(idx))),
            strs(json.iter().map(|r| Some(r.path.as_str()))),
            Arc::new(array_indices.finish()),
            strs(json.iter().map(|r| Some(r.kind.as_str()))),
            strs(json.iter().map(|r| r.raw.as_deref())),
            strs(json.iter().map(|r| r.string_value.as_deref())),
        ],
    )
}

fn csv_batch(id: &str, csv: &[CsvRow]) -> io::Result<RecordBatch> {
    let mut cells = ListBuilder::new(StringBuilder::new());
    for row in csv {
        for cell in &row.cells {
            cells.values().append_value(cell);
        }
        cells.append(true);
    }
    batch(
        &RowsTable::Csv.schema(),
        vec![
            ids_col(id, csv.len()),
            ints(csv.iter().map(|r| Some(idx(r.row_index)))),
            Arc::new(cells.finish()),
            strs(csv.iter().map(|r| Some(r.raw.as_str()))),
        ],
    )
}
