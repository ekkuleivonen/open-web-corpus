#[cfg(test)]
#[path = "../../test_peer.rs"]
mod test_peer;

mod archive;
mod capture;
pub use capture::{FormerPeer, SignedCapture};
mod chunk;
mod disk;
pub use disk::{Stamp, sync_dir};
mod documents;
pub mod fingerprint;
mod parsed;
mod readers;
pub mod record;
mod rows_folder;
mod search;
pub mod segment;
mod snapshot;
mod store;
mod streams;
mod text;
mod words;
pub use streams::{RowsFile, RowsFormat, RowsPolicy};
pub use text::{TextBuilder, build_missing_text};
mod writer;
pub use writer::ArchivePolicy;

pub use archive::{
    Bodies, CaptureRange, EndNote, MAX_CAPTURE, Records, SavedCrawl, read_warc,
    scan_capture_ranges, scan_warc, signed_capture,
};
pub use chunk::{IndexChunk, hex};
pub use documents::{DocumentBatches, read_document_batches, read_document_batches_filtered};
pub use parquet::file::metadata::ParquetMetaData;
pub use parquet::file::statistics::Statistics as ParquetStatistics;
pub use parsed::{Key as ParsedKey, ParsedRange, Published, parsed_source};
pub use readers::{FilePin, Pause, ReaderGuard, Readers};
pub use record::{CaptureRecord, header};
pub use rows_folder::{
    CachedParquetMeta, Readable, RowsBatches, RowsBuilder, RowsTable, build_missing_rows,
    build_missing_rows_with, documents_schema, first_header, parquet_metadata, read_rows_batches,
    read_rows_batches_in_groups, readable,
};
pub use search::{FoundPage, Match, Search, SearchedPages, Snippets, WordCounts};
pub use segment::Segment;
pub use snapshot::{
    DocumentsOf, ReadView, SegmentFiles, published_segment, snapshot, snapshot_segment,
};
pub use store::{
    Kept, KeptFile, PreparedRows, RowPlan, SegmentCheck, SegmentSnapshot, Store, Stored,
    discovery_segments, is_unchecked, kept_file,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ArchiveChunk {
    pub id: u64,
    pub end: u64,
    pub hash: [u8; 32],
}
