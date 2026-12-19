#[cfg(test)]
#[path = "../../test_peer.rs"]
mod test_peer;

mod archive;
mod capture;
pub use capture::SignedCapture;
mod disk;
mod documents;
pub mod fingerprint;
mod parsed;
pub mod part;
mod readers;
pub mod record;
mod rows_folder;
mod segment;
mod snapshot;
mod store;
mod streams;
pub use streams::{RowsFile, RowsFormat, RowsPolicy};
mod writer;
pub use writer::ArchivePolicy;

pub use archive::{
    Bodies, EndNote, MAX_CAPTURE, Records, SavedWant, WantRecord, read_warc, scan_warc,
    signed_capture,
};
pub use documents::{DocumentBatches, read_document_batches};
pub use parsed::{Key as ParsedKey, ParsedRange, Published, parsed_source};
pub use part::Part;
pub use readers::{FilePin, Pause, ReaderGuard, Readers};
pub use record::{CaptureRecord, header};
pub use rows_folder::{
    Readable, RowsBatches, RowsBuilder, RowsTable, build_missing_rows, documents_schema,
    first_header, read_rows_batches, readable,
};
pub use segment::{Archive, hex};
pub use snapshot::{DocumentsOf, PartFiles, ReadView, published_part, snapshot, snapshot_part};
pub use store::{
    Kept, PartCheck, PartSnapshot, PreparedRows, RowPlan, Store, Stored, discovery_parts,
    index_input_bytes,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ArchiveFile {
    pub id: u64,
    pub end: u64,
    pub hash: [u8; 32],
}
