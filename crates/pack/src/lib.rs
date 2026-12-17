pub mod catalog;
pub mod index;
pub mod manifest;
pub mod rank;
pub mod writer;

use std::io;
use std::path::Path;
use std::time::Duration;

use iroh_blobs::store::GcConfig;
use iroh_blobs::store::fs::{FsStore, options::Options};

pub use catalog::Catalog;
pub use index::{PackIndex, PackReadGuard, PackTable, captures_schema};
pub use manifest::{MAX_PACK_BLOB_BYTES, PackManifest, PeerRecord, pack_tag};
pub use rank::holders;
pub use writer::{DEFAULT_MAX_AGE_SECS, DEFAULT_MAX_BYTES, PackWriter, PackWriterConfig};

pub async fn open_blob_store(dir: &Path, gc_interval: Duration) -> io::Result<FsStore> {
    std::fs::create_dir_all(dir)?;
    let mut options = Options::new(dir);
    options.inline.max_data_inlined = 0;
    options.gc = Some(GcConfig {
        interval: gc_interval,
        add_protected: None,
    });
    FsStore::load_with_opts(dir.join("blobs.db"), options)
        .await
        .map_err(io::Error::other)
}
