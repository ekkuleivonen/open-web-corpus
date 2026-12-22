use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use arrow_array::RecordBatch;
use arrow_ipc::CompressionType;
use arrow_ipc::writer::{IpcWriteOptions, StreamWriter};
use minicbor::{Decode, Encode};
use owc_parse::ParseLimits;
use parquet::arrow::arrow_writer::ArrowWriter;
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::WriterProperties;
use parquet::schema::types::ColumnPath;

use crate::disk::sync_dir;
use crate::rows_folder::{ALL_TABLES, stopped};
use crate::store::corrupt;
use crate::{ArchivePolicy, RowsTable, read_rows_batches};

pub(crate) const CAPTURE_FILE: &str = "visits";

const SMALL_FILES: usize = 8;
const SMALL_TABLE_BYTES: u64 = 64 << 10;
const SMALL_TABLE_ROWS: usize = 16;
const DOM_PARQUET_ROWS: usize = 1024;
const PARQUET_ROW_GROUP_ROWS: usize = 64 * 1024;
const BLOOM_FILTER_FPP: f64 = 0.01;

fn should_seal_parquet(
    table: RowsTable,
    arrow_bytes: u64,
    arrow_rows: usize,
    policy: &RowsPolicy,
) -> bool {
    if arrow_bytes == 0 {
        return false;
    }
    if arrow_bytes >= policy.stream_bytes {
        return true;
    }
    match table {
        RowsTable::Dom => arrow_rows >= DOM_PARQUET_ROWS,
        RowsTable::Captures
        | RowsTable::Documents
        | RowsTable::Links
        | RowsTable::Json
        | RowsTable::Csv => arrow_bytes >= SMALL_TABLE_BYTES || arrow_rows >= SMALL_TABLE_ROWS,
    }
}

fn bloom_filter_max_ndv(table: RowsTable, rows: usize) -> u64 {
    let cap = match table {
        RowsTable::Dom => 2_048,
        RowsTable::Links | RowsTable::Json | RowsTable::Csv => 8_192,
        RowsTable::Captures | RowsTable::Documents => PARQUET_ROW_GROUP_ROWS as u64,
    };
    (rows.max(1) as u64).min(cap)
}

pub struct RowsPolicy {
    pub published: Box<dyn Fn(&str) + Send>,
    pub index_site: Box<dyn Fn(&str) -> bool + Send>,
    pub max_age: Duration,
    pub now: Box<dyn Fn() -> SystemTime + Send>,
    pub stream_bytes: u64,
    pub split_bytes: u64,
    pub parse_limits: ParseLimits,
    pub pause_indexing: Option<Arc<AtomicBool>>,
}

impl Default for RowsPolicy {
    fn default() -> Self {
        Self {
            published: Box::new(|_| ()),
            index_site: Box::new(|_| true),
            max_age: ArchivePolicy::default().max_age,
            now: Box::new(SystemTime::now),
            stream_bytes: 32 << 20,
            split_bytes: 256 << 20,
            parse_limits: ParseLimits::default(),
            pause_indexing: None,
        }
    }
}

impl RowsPolicy {
    pub(crate) fn time(&self) -> Duration {
        (self.now)().duration_since(UNIX_EPOCH).unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum RowsFormat {
    #[n(0)]
    Open(#[n(0)] Duration),
    #[n(1)]
    Arrow,
    #[n(2)]
    Parquet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowsFile {
    pub path: PathBuf,
    pub table: RowsTable,
    pub format: RowsFormat,
    pub bytes: u64,
    pub rows: Option<usize>,
    pub bounds: Option<Box<(crate::ParsedKey, crate::ParsedKey)>>,
    pub(crate) slice: Option<(usize, usize)>,
}

fn length(path: &Path) -> io::Result<u64> {
    fs::metadata(path)
        .map(|m| m.len())
        .map_err(|e| corrupt(format!("{}: {e}", path.display())))
}

#[derive(Encode, Decode)]
pub(crate) struct TableFile {
    #[n(0)]
    number: u64,
    #[n(1)]
    table: RowsTable,
    #[n(2)]
    pub format: RowsFormat,
    #[n(3)]
    bytes: u64,
    #[n(4)]
    rows: usize,
    #[n(5)]
    pub documents: Vec<(u64, usize)>,
    #[cbor(skip)]
    pending: Option<File>,
}

impl TableFile {
    pub fn path(&self, folder: &Path) -> PathBuf {
        let suffix = if self.format == RowsFormat::Parquet {
            "parquet"
        } else {
            "arrows"
        };
        folder.join(format!("{}-{}.{suffix}", self.number, self.table.name()))
    }

    pub fn snapshot(&self, folder: &Path) -> io::Result<RowsFile> {
        let path = self.path(folder);
        let actual = length(&path)?;
        if actual < self.bytes
            || (actual > self.bytes && !matches!(self.format, RowsFormat::Open(_)))
        {
            return Err(corrupt(format!("{} has changed size", path.display())));
        }
        Ok(RowsFile {
            path,
            table: self.table,
            format: self.format,
            bytes: self.bytes,
            rows: Some(self.rows),
            bounds: None,
            slice: None,
        })
    }

    fn add_documents(&mut self, archive: u64, count: usize) {
        if let Some((last, rows)) = self.documents.last_mut()
            && *last == archive
        {
            *rows += count;
        } else {
            self.documents.push((archive, count));
        }
    }
}

#[derive(Default, Encode, Decode)]
pub(crate) struct Streams {
    #[n(0)]
    pub id: u64,
    #[n(1)]
    pub count: usize,
    #[n(2)]
    pub capture_bytes: u64,
    #[n(3)]
    pub files: Vec<TableFile>,
    #[n(4)]
    next: u64,
    #[n(5)]
    pub summary: Option<crate::parsed::Summary>,
}

pub(crate) fn resume(path: &Path, end: u64) -> io::Result<File> {
    let file = File::options()
        .append(true)
        .open(path)
        .map_err(|e| corrupt(format!("{}: {e}", path.display())))?;
    match file.metadata()?.len().cmp(&end) {
        std::cmp::Ordering::Less => {
            return Err(corrupt(format!("{} is too short", path.display())));
        }
        std::cmp::Ordering::Greater => file.set_len(end)?,
        std::cmp::Ordering::Equal => {}
    }
    Ok(file)
}

impl Streams {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            ..Default::default()
        }
    }

    pub fn sync(&mut self, folder: &Path) -> io::Result<()> {
        for file in &mut self.files {
            if let Some(out) = file.pending.take() {
                out.sync_all()?;
            }
        }
        sync_dir(folder)
    }

    pub fn recover(&self, root: &Path, unused: &mut Vec<PathBuf>) -> io::Result<()> {
        let folder = self.folder(root);
        resume(&folder.join(CAPTURE_FILE), self.capture_bytes)?;
        for file in &self.files {
            let source = file.snapshot(&folder)?;
            if matches!(source.format, RowsFormat::Open(_)) {
                resume(&source.path, source.bytes)?;
            }
        }
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_file()
                && let Some((number, name)) = entry.file_name().to_string_lossy().split_once('-')
                && number.parse::<u64>().is_ok()
                && ALL_TABLES.iter().any(|t| {
                    name == format!("{}.parquet", t.name())
                        || name == format!("{}.arrows", t.name())
                })
                && !self.files.iter().any(|f| f.path(&folder) == path)
            {
                unused.push(path);
            }
        }
        Ok(())
    }

    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|file| file.bytes).sum()
    }

    pub fn folder(&self, root: &Path) -> PathBuf {
        root.join(self.id.to_string())
    }

    fn create(
        &mut self,
        folder: &Path,
        table: RowsTable,
        format: RowsFormat,
    ) -> io::Result<(TableFile, File)> {
        loop {
            let file = TableFile {
                number: self.next,
                table,
                format,
                bytes: 0,
                rows: 0,
                documents: Vec::new(),
                pending: None,
            };
            self.next += 1;
            match File::create_new(file.path(folder)) {
                Ok(writer) => return Ok((file, writer)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    pub fn append(
        &mut self,
        folder: &Path,
        table: RowsTable,
        batch: &RecordBatch,
        archive: u64,
        source: RowsFormat,
    ) -> io::Result<u64> {
        self.append_checked(folder, table, batch, archive, source, |_| Ok(()))
    }

    pub fn append_checked(
        &mut self,
        folder: &Path,
        table: RowsTable,
        batch: &RecordBatch,
        archive: u64,
        source: RowsFormat,
        reserve: impl FnOnce(u64) -> io::Result<()>,
    ) -> io::Result<u64> {
        let options = IpcWriteOptions::default()
            .try_with_compression(Some(CompressionType::ZSTD))
            .map_err(io::Error::other)?;
        let mut writer = StreamWriter::try_new_with_options(Vec::new(), &table.schema(), options)
            .map_err(io::Error::other)?;
        let target = self.files.iter_mut().rev().find(|f| {
            f.table == table
                && match source {
                    RowsFormat::Open(_) => matches!(f.format, RowsFormat::Open(_)),
                    _ => f.format == RowsFormat::Arrow && f.pending.is_some(),
                }
        });
        let (file, mut out) = match target {
            Some(file) => {
                let out = match file.pending.take() {
                    Some(out) => out,
                    None => resume(&file.path(folder), file.bytes)?,
                };
                writer.get_mut().clear();
                (file, out)
            }
            None => {
                let format = match source {
                    RowsFormat::Open(_) => source,
                    _ => RowsFormat::Arrow,
                };
                let (file, out) = self.create(folder, table, format)?;
                (self.files.push_mut(file), out)
            }
        };
        writer.write(batch).map_err(io::Error::other)?;
        let added = writer.get_ref().len() as u64;
        reserve(added)?;
        out.write_all(writer.get_ref())?;
        file.pending = Some(out);
        file.bytes += added;
        file.rows += batch.num_rows();
        if table == RowsTable::Documents {
            file.add_documents(archive, batch.num_rows());
        }
        Ok(added)
    }

    pub fn deadline(&self, policy: &RowsPolicy) -> Option<Duration> {
        self.files
            .iter()
            .filter_map(|f| match f.format {
                RowsFormat::Open(start) => Some(start.saturating_add(policy.max_age)),
                _ => None,
            })
            .min()
    }

    pub fn seal(
        &mut self,
        root: &Path,
        policy: &RowsPolicy,
        stop: &AtomicBool,
        retired: &mut Vec<PathBuf>,
    ) -> io::Result<bool> {
        let folder = self.folder(root);
        let now = policy.time();
        let mut changed = false;
        for file in &mut self.files {
            if let RowsFormat::Open(start) = file.format
                && (start > now
                    || start.saturating_add(policy.max_age) <= now
                    || file.bytes >= policy.stream_bytes)
            {
                resume(&file.path(&folder), file.bytes)?.sync_all()?;
                file.format = RowsFormat::Arrow;
                changed = true;
            }
        }
        for table in ALL_TABLES {
            let mut inputs: Vec<_> = self
                .files
                .iter()
                .filter(|f| {
                    f.table == table
                        && (f.format == RowsFormat::Arrow
                            || (f.format == RowsFormat::Parquet
                                && f.bytes < policy.stream_bytes / SMALL_FILES as u64))
                })
                .collect();
            let bytes = inputs
                .iter()
                .filter(|f| f.format == RowsFormat::Arrow)
                .map(|f| f.bytes)
                .sum::<u64>();
            let arrow_rows = inputs
                .iter()
                .filter(|f| f.format == RowsFormat::Arrow)
                .map(|f| f.rows)
                .sum::<usize>();
            if should_seal_parquet(table, bytes, arrow_rows, policy) {
                inputs.retain(|f| f.format == RowsFormat::Arrow);
            } else if inputs.len() >= SMALL_FILES {
                inputs.sort_by_key(|f| f.bytes);
                inputs.truncate(SMALL_FILES / 2);
            } else {
                continue;
            }
            let total_rows: usize = inputs.iter().map(|f| f.rows).sum();
            let selected: BTreeSet<_> = inputs.into_iter().map(|f| f.number).collect();
            let (mut combined, out) = self.create(&folder, table, RowsFormat::Parquet)?;
            let capture_id_col = ColumnPath::from("capture_id");
            let properties = WriterProperties::builder()
                .set_compression(Compression::ZSTD(ZstdLevel::default()))
                .set_max_row_group_row_count(Some(PARQUET_ROW_GROUP_ROWS))
                .set_column_bloom_filter_enabled(capture_id_col.clone(), true)
                .set_column_bloom_filter_fpp(capture_id_col.clone(), BLOOM_FILTER_FPP)
                .set_column_bloom_filter_max_ndv(
                    capture_id_col,
                    bloom_filter_max_ndv(table, total_rows),
                )
                .build();
            let mut writer = ArrowWriter::try_new(out, table.schema(), Some(properties))
                .map_err(io::Error::other)?;
            for file in self.files.iter().filter(|f| selected.contains(&f.number)) {
                let source = file.snapshot(&folder)?;
                for batch in read_rows_batches(&source, None, 8192)? {
                    if stop.load(Ordering::Relaxed) {
                        return Err(stopped());
                    }
                    writer.write(&batch?).map_err(io::Error::other)?;
                }
                for &(archive, count) in &file.documents {
                    combined.add_documents(archive, count);
                }
                combined.rows += file.rows;
                retired.push(source.path);
            }
            let out = writer.into_inner().map_err(io::Error::other)?;
            out.sync_all()?;
            combined.bytes = out.metadata()?.len();
            sync_dir(&folder)?;
            self.files.retain(|f| !selected.contains(&f.number));
            self.files.push(combined);
            changed = true;
        }
        Ok(changed)
    }
}
