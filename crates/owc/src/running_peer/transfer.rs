use std::time::Duration;
use std::{io, path::Path};

use anyhow::{Result, bail, ensure};
use bao_tree::io::BaoContentItem;
use futures::StreamExt;
use iroh::endpoint::{Connection, RecvStream, SendStream, VarInt};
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
    util::SendStream as BlobStream,
};
use owc_store::ArchiveChunk;
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

use super::{RunningPeer, keep::chunk, proofs::Pauses};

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

impl RunningPeer {
    pub(super) async fn provide(&self, connection: &Connection, file: ArchiveChunk) -> Result<()> {
        self.settings.read()?;
        let streams = connection.accept_bi().await?;
        let whole = |request: &GetRequest| {
            ensure!(*request == GetRequest::blob(Hash::from_bytes(file.hash)));
            Ok(file)
        };
        let (size, elapsed) = self.send_blob(connection, streams, whole).await?;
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

    pub(super) async fn send_blob(
        &self,
        connection: &Connection,
        (mut writer, mut reader): (SendStream, RecvStream),
        find: impl FnOnce(&GetRequest) -> Result<ArchiveChunk>,
    ) -> Result<(u64, Duration)> {
        let (Request::Get(request), _) = Request::read_async(&mut reader).await? else {
            bail!("expected a blob request")
        };
        let hash = request.hash;
        let file = find(&request)?;
        let (path, size) = self.local(chunk(file)).await?;
        self.settings.read()?;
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
        let pausing = Pausing {
            stream: &mut writer,
            pauses: &self.pauses,
            id: file.id,
        };
        let pair = StreamPair::new(
            connection.stable_id() as u64,
            reader,
            pausing,
            EventSender::DEFAULT,
        );
        let started = std::time::Instant::now();
        handle_get(pair, cache.as_ref().clone(), request).await?;
        writer.finish()?;
        writer.stopped().await?;
        drop(pin);
        Ok((size, started.elapsed()))
    }
}

struct Pausing<'a> {
    stream: &'a mut SendStream,
    pauses: &'a Pauses,
    id: u64,
}

impl BlobStream for Pausing<'_> {
    async fn send_bytes(&mut self, bytes: bytes::Bytes) -> io::Result<()> {
        self.pauses.wait(self.id).await;
        BlobStream::send_bytes(self.stream, bytes).await
    }

    async fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.pauses.wait(self.id).await;
        BlobStream::send(self.stream, bytes).await
    }

    async fn sync(&mut self) -> io::Result<()> {
        BlobStream::sync(self.stream).await
    }

    fn reset(&mut self, code: VarInt) -> io::Result<()> {
        BlobStream::reset(self.stream, code)
    }

    async fn stopped(&mut self) -> io::Result<Option<VarInt>> {
        BlobStream::stopped(self.stream).await
    }

    fn id(&self) -> u64 {
        BlobStream::id(self.stream)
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
