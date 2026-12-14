use std::fs::File;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail, ensure};
use bao_tree::io::BaoContentItem;
use futures::StreamExt;
use iroh::endpoint::Connection;
use iroh_blobs::{
    BlobFormat,
    api::blobs::{AddPathOptions, ImportMode},
    get::request::{GetBlobItem, get_blob},
    protocol::{GetRequest, Request},
    provider::{StreamPair, events::EventSender, handle_get},
    store::{
        GcConfig,
        fs::{FsStore, options::Options},
    },
};
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

use super::{ARCHIVE, Replication, Segment, Servers, Statements, disk};

pub(super) async fn cache(dir: &Path, interval: Duration) -> Result<FsStore> {
    let root = dir.join("blob-cache");
    let mut options = Options::new(&root);
    options.inline.max_data_inlined = 0;
    options.gc = Some(GcConfig {
        interval,
        add_protected: None,
    });
    Ok(FsStore::load_with_opts(root.join("blobs.db"), options).await?)
}

impl Replication {
    pub(super) async fn provide(&self, connection: &Connection, segment: Segment) -> Result<()> {
        let mut pair = StreamPair::accept(connection, EventSender::DEFAULT).await?;
        let Request::Get(request) = pair.read_request().await? else {
            bail!("expected a blob request")
        };
        ensure!(request == GetRequest::blob(segment.hash));
        let (path, size) = self.local(segment).await?;
        ensure!(self.allows(ARCHIVE, 0));
        let cache = self
            .cache
            .get_or_try_init(|| cache(&self.dir, Duration::from_secs(3600)))
            .await?;
        let tag = cache
            .add_path_with_opts(AddPathOptions {
                path: std::path::absolute(path)?,
                format: BlobFormat::Raw,
                mode: ImportMode::TryReference,
            })
            .temp_tag()
            .await?;
        ensure!(tag.hash() == segment.hash);
        let started = std::time::Instant::now();
        handle_get(pair, cache.as_ref().clone(), request).await?;
        let elapsed = started.elapsed();
        if elapsed >= Duration::from_secs(1) {
            let sample = (size as f64 / elapsed.as_secs_f64()) as u64;
            let previous = self.uploaded.load(super::Ordering::Relaxed);
            self.uploaded.store(
                if previous == 0 {
                    sample
                } else {
                    (3 * previous + sample) / 4
                },
                super::Ordering::Relaxed,
            );
        }
        Ok(())
    }

    pub(super) async fn receive(
        &self,
        connection: Connection,
        segment: Segment,
        size: u64,
        statements: Statements,
        servers: Servers,
    ) -> Result<()> {
        let _permit = self.write.try_lock()?;
        ensure!(
            size > 0 && self.allows(ARCHIVE, size),
            "not offering enough archive space"
        );
        let path = segment.path(&self.dir, "replicas");
        let dir = path.parent().unwrap();
        disk::make_dir(dir)?;
        let temp = tempfile::Builder::new()
            .prefix(".partial-")
            .tempfile_in(dir)?;
        let mut file = tokio::fs::File::from_std(temp.reopen()?);
        let mut stream = get_blob(connection, segment.hash);
        let mut written = 0;
        loop {
            match timeout(Duration::from_secs(60), stream.next()).await? {
                Some(GetBlobItem::Item(BaoContentItem::Leaf(leaf))) => {
                    ensure!(leaf.offset == written && leaf.data.len() as u64 <= size - written);
                    file.write_all(&leaf.data).await?;
                    written += leaf.data.len() as u64;
                }
                Some(GetBlobItem::Item(_)) => {}
                Some(GetBlobItem::Done(_)) => break,
                Some(GetBlobItem::Error(error)) => return Err(error.into()),
                None => bail!("incomplete WARC transfer"),
            }
        }
        ensure!(written == size && self.allows(ARCHIVE, size));
        file.flush().await?;
        file.sync_all().await?;
        let staged = temp.path().to_owned();
        tokio::task::spawn_blocking(move || segment.check(&staged)).await??;
        self.remember(segment, statements, servers)?;
        temp.persist_noclobber(&path)?;
        self.charge(size);
        File::open(dir)?.sync_all()?;
        self.new_segment();
        Ok(())
    }
}
