use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::{ParquetRecordBatchReader, ParquetRecordBatchReaderBuilder};
use parquet::arrow::arrow_writer::ArrowWriter;
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::{EnabledStatistics, WriterProperties};
use parquet::schema::types::ColumnPath;

use crate::disk::sync_dir;
use crate::record::sha256;
use crate::rows::{Row, SCHEMA, WITHOUT_DOCUMENT, from_batch, to_batch};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentName {
    pub first: u64,
    pub last: u64,
    pub id: [u8; 32],
}

impl SegmentName {
    pub fn of(rows: &[Row]) -> Option<SegmentName> {
        let ids: Vec<u8> = rows.iter().flat_map(|row| row.capture_id).collect();
        Some(SegmentName {
            first: rows.first()?.sequence,
            last: rows.last()?.sequence,
            id: sha256(&ids),
        })
    }

    pub fn file_name(&self) -> String {
        format!(
            "segment-{:020}-{:020}-{}.parquet",
            self.first,
            self.last,
            hex(&self.id)
        )
    }

    pub fn parse(file_name: &str) -> Option<SegmentName> {
        let rest = file_name
            .strip_prefix("segment-")?
            .strip_suffix(".parquet")?;
        let mut pieces = rest.split('-');
        let first = pieces.next()?.parse().ok()?;
        let last = pieces.next()?.parse().ok()?;
        let id = unhex(pieces.next()?)?;
        pieces
            .next()
            .is_none()
            .then_some(SegmentName { first, last, id })
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<[u8; 32]> {
    let bytes: Option<Vec<u8>> = (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok())
        .collect();
    bytes?.try_into().ok()
}

pub fn write_segment(
    dir: &Path,
    rows: &[Row],
    compression: Compression,
) -> io::Result<SegmentName> {
    let name = SegmentName::of(rows).ok_or_else(|| io::Error::other("no rows to seal"))?;
    let unfinished = dir.join(format!("{}.tmp", name.file_name()));
    let properties = WriterProperties::builder()
        .set_compression(compression)
        .set_column_dictionary_enabled(ColumnPath::from("document"), false)
        .set_column_statistics_enabled(ColumnPath::from("document"), EnabledStatistics::None)
        .set_column_dictionary_enabled(ColumnPath::from("record"), false)
        .build();
    let mut writer =
        ArrowWriter::try_new(File::create(&unfinished)?, SCHEMA.clone(), Some(properties))
            .map_err(io::Error::other)?;
    writer
        .write(&to_batch(rows).map_err(io::Error::other)?)
        .map_err(io::Error::other)?;
    writer.into_inner().map_err(io::Error::other)?.sync_all()?;
    fs::rename(&unfinished, dir.join(name.file_name()))?;
    sync_dir(dir)?;
    Ok(name)
}

pub fn default_compression() -> Compression {
    Compression::ZSTD(ZstdLevel::try_new(3).expect("3 is a valid zstd level"))
}

pub fn segment_reader(
    path: &Path,
    with_documents: bool,
    batch_size: usize,
) -> io::Result<ParquetRecordBatchReader> {
    std::panic::catch_unwind(|| open_segment_reader(path, with_documents, batch_size))
        .unwrap_or_else(|_| {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is too damaged to read", path.display()),
            ))
        })
}

fn open_segment_reader(
    path: &Path,
    with_documents: bool,
    batch_size: usize,
) -> io::Result<ParquetRecordBatchReader> {
    let builder =
        ParquetRecordBatchReaderBuilder::try_new(File::open(path)?).map_err(io::Error::other)?;
    let builder = if with_documents {
        builder
    } else {
        let mask = ProjectionMask::roots(builder.parquet_schema(), WITHOUT_DOCUMENT);
        builder.with_projection(mask)
    };
    builder
        .with_batch_size(batch_size.max(1))
        .build()
        .map_err(io::Error::other)
}

pub fn read_segment(path: &Path, with_documents: bool) -> io::Result<Vec<Row>> {
    std::panic::catch_unwind(|| read_segment_rows(path, with_documents)).unwrap_or_else(|_| {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is too damaged to read", path.display()),
        ))
    })
}

fn read_segment_rows(path: &Path, with_documents: bool) -> io::Result<Vec<Row>> {
    let mut rows = Vec::new();
    for batch in open_segment_reader(path, with_documents, 1024)? {
        let batch = batch.map_err(io::Error::other)?;
        rows.extend(
            from_batch(&batch).ok_or_else(|| io::Error::other("a segment row is malformed"))?,
        );
    }
    Ok(rows)
}

pub fn segments_in(dir: &Path) -> io::Result<Vec<(SegmentName, PathBuf)>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if let Some(name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(SegmentName::parse)
        {
            found.push((name, path));
        }
    }
    found.sort_by_key(|(name, _)| name.first);
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Vec<Row> {
        (1..=3)
            .map(|sequence| Row {
                part: "example.com/".to_owned(),
                sequence,
                capture_id: [sequence as u8; 32],
                record: vec![sequence as u8; 20],
                signature: [7; 64],
                document: (sequence != 2).then(|| b"<p>hello</p>".repeat(50)),
            })
            .collect()
    }

    #[test]
    fn a_segment_is_named_by_its_captures_not_its_bytes() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let zstd = write_segment(first.path(), &rows(), default_compression()).unwrap();
        let plain = write_segment(second.path(), &rows(), Compression::UNCOMPRESSED).unwrap();
        assert_eq!(zstd, plain);
        let bytes = |dir: &Path| fs::read(dir.join(zstd.file_name())).unwrap();
        assert_ne!(bytes(first.path()), bytes(second.path()));
        assert_eq!(
            read_segment(&first.path().join(zstd.file_name()), true).unwrap(),
            rows()
        );
    }
}
