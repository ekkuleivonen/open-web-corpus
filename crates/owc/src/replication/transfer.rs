use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, bail, ensure};
use bao_tree::io::BaoContentItem;
use futures::StreamExt;
use iroh::endpoint::Connection;
use iroh_blobs::{
    BlobFormat, Hash,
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

enum Upload<'a> {
    Archive(Segment),
    Collection(&'a BTreeMap<Hash, PathBuf>),
}

impl Replication {
    pub(super) async fn provide_part(
        &self,
        connection: &Connection,
        key: super::parsed::PartKey,
    ) -> Result<()> {
        let _guard = self.readers().map(|r| r.enter());
        let (folder, entry) = self.local_part(key).await?;
        let manifest = minicbor::to_vec(&entry)?;
        let mut files = entry
            .view
            .blobs
            .iter()
            .map(|b| (Hash::from_bytes(*b.hash), b.path(&folder)))
            .collect::<BTreeMap<_, _>>();
        ensure!(self.shares_parts() && Hash::new(&manifest) == key.hash);
        let mut out = connection.open_uni().await?;
        out.write_all(&manifest).await?;
        out.finish()?;
        while !files.is_empty() {
            let hash = self.serve(connection, Upload::Collection(&files)).await?;
            files.remove(&hash);
        }
        Ok(())
    }

    pub(super) async fn provide(&self, connection: &Connection, segment: Segment) -> Result<()> {
        ensure!(self.allows(ARCHIVE, 0));
        self.serve(connection, Upload::Archive(segment)).await?;
        Ok(())
    }

    async fn serve(&self, connection: &Connection, upload: Upload<'_>) -> Result<Hash> {
        let (mut writer, reader) = connection.accept_bi().await?;
        let mut pair = StreamPair::new(
            connection.stable_id() as u64,
            reader,
            &mut writer,
            EventSender::DEFAULT,
        );
        let Request::Get(request) = pair.read_request().await? else {
            bail!("expected a blob request")
        };
        let hash = request.hash;
        let (path, size) = match upload {
            Upload::Archive(segment) => {
                ensure!(request == GetRequest::blob(segment.hash));
                let (path, size) = self.local(segment).await?;
                ensure!(self.allows(ARCHIVE, 0));
                (path, size)
            }
            Upload::Collection(files) => {
                ensure!(request == GetRequest::blob(hash) && self.shares_parts());
                let path = files
                    .get(&hash)
                    .ok_or_else(|| anyhow::anyhow!("not in this collection"))?;
                (path.clone(), path.metadata()?.len())
            }
        };
        let cache = self
            .cache
            .get_or_try_init(|| cache(&self.dir, Duration::from_secs(3600)))
            .await?;
        let pin = cache.tags().temp_tag(hash).await?;
        if !cache.has(hash).await? {
            let tag = cache
                .add_path_with_opts(AddPathOptions {
                    path: std::path::absolute(path)?,
                    format: BlobFormat::Raw,
                    mode: ImportMode::TryReference,
                })
                .temp_tag()
                .await?;
            ensure!(tag.hash() == hash);
        }
        let started = std::time::Instant::now();
        handle_get(pair, cache.as_ref().clone(), request).await?;
        writer.finish()?;
        writer.stopped().await?;
        drop(pin);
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
        Ok(hash)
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
            "not enough archive space in this peer’s contribution"
        );
        let reservation = self.reserve(size)?;
        let path = segment.path(&self.dir, "replicas");
        let dir = path.parent().unwrap();
        disk::make_dir(dir)?;
        let temp = tempfile::Builder::new()
            .prefix(".partial-")
            .tempfile_in(dir)?;
        receive_blob(connection, segment.hash, size, &temp).await?;
        ensure!(reservation.fits_segment(&self.dir));
        let network_id = self.fleets.own.binding.network_id;
        let staged = temp.path().to_owned();
        tokio::task::spawn_blocking(move || segment.check(&staged, network_id)).await??;
        self.remember(segment, statements, servers)?;
        temp.persist_noclobber(&path)?;
        reservation.commit(size);
        File::open(dir)?.sync_all()?;
        self.new_segment();
        Ok(())
    }
}

pub(super) async fn receive_blob(
    connection: Connection,
    hash: Hash,
    size: u64,
    temp: &tempfile::NamedTempFile,
) -> Result<()> {
    let mut file = tokio::fs::File::from_std(temp.reopen()?);
    let mut stream = get_blob(connection, hash);
    let mut written = 0;
    loop {
        match timeout(Duration::from_secs(60), stream.next()).await? {
            Some(GetBlobItem::Item(BaoContentItem::Leaf(leaf))) => {
                ensure!(leaf.offset == written && leaf.data.len() as u64 <= size - written);
                file.write_all(&leaf.data).await?;
                written += leaf.data.len() as u64;
            }
            Some(GetBlobItem::Item(_)) => {}
            Some(GetBlobItem::Done(stats)) => {
                ensure!(stats.payload_bytes_read == size);
                break;
            }
            Some(GetBlobItem::Error(error)) => return Err(error.into()),
            None => bail!("incomplete blob transfer"),
        }
    }
    ensure!(written == size);
    file.flush().await?;
    file.sync_all().await?;
    Ok(())
}
