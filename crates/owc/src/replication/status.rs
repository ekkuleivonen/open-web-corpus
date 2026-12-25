use super::{
    Replication,
    protocol::{HANDSHAKE, MAX_METADATA, blocking},
};
use anyhow::{Context, Result, ensure};
use iroh::{
    EndpointId,
    endpoint::{RecvStream, SendStream},
};
use owc_store::{ReadView, Segment};
use std::{collections::HashSet, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::OwnedSemaphorePermit,
    time::timeout,
};

pub(super) const PROGRESS: u8 = 3;
const ID: usize = 32;
pub(super) const BATCH: usize = 1 << 16;
#[cfg(not(test))]
const RECEIVE: Duration = Duration::from_secs(60);
#[cfg(test)]
const RECEIVE: Duration = Duration::from_secs(2);

impl Replication {
    fn inspection(&self) -> Result<OwnedSemaphorePermit> {
        self.settings.read()?;
        Ok(self.inspections.clone().try_acquire_owned()?)
    }

    async fn progress(
        &self,
        key: &str,
        ids: Vec<[u8; ID]>,
        permit: OwnedSemaphorePermit,
    ) -> Result<u64> {
        ensure!(owc_ranking::split_segment_key(key).is_some());
        ensure!(
            matches!(self.can_answer(vec![key.into()]), super::Reply::Available(names) if !names.is_empty())
        );
        let writer = self.archive_writer()?;
        let dir = self.dir.clone();
        let segment = Segment::from_key(key);
        blocking(move || {
            let _permit = permit;
            let guard = writer.readers().enter();
            writer.readers().check_rows().map_err(anyhow::Error::msg)?;
            let snapshot = writer
                .with_store(|s| s.segment_snapshot(&segment))?
                .context("missing segment")?;
            let (_, read) = ReadView::open(&dir, segment, Some(&guard))?;
            read.check()?;
            let ready = read.ready_prefix();
            let mut asked: HashSet<_> = ids.into_iter().collect();
            let mut count = 0;
            snapshot.each_record(|row| {
                if row.sequence <= ready && asked.remove(&row.capture_id) {
                    count += 1;
                }
                Ok(())
            })?;
            Ok(count)
        })
        .await?
    }

    pub(super) async fn serve_progress(
        &self,
        rx: &mut RecvStream,
        tx: &mut SendStream,
    ) -> Result<()> {
        let key = timeout(HANDSHAKE, async {
            let version = self.requests.version();
            let mut prefix = vec![0; version.len()];
            rx.read_exact(&mut prefix).await?;
            ensure!(prefix == version, "peer on another version");
            let length = rx.read_u32_le().await? as usize;
            ensure!(length <= MAX_METADATA);
            let mut key = vec![0; length];
            rx.read_exact(&mut key).await?;
            anyhow::Ok(String::from_utf8(key)?)
        })
        .await??;
        let permit = self.inspection()?;
        let bytes = timeout(RECEIVE, rx.read_to_end(BATCH * ID)).await??;
        let (ids, rest) = bytes.as_chunks::<ID>();
        ensure!(rest.is_empty());
        let reply = self.progress(&key, ids.to_vec(), permit).await?;
        timeout(RECEIVE, tx.write_u64_le(reply)).await??;
        tx.finish()?;
        timeout(HANDSHAKE, tx.stopped()).await??;
        Ok(())
    }

    async fn ask_progress(&self, id: EndpointId, key: &str, ids: &[[u8; ID]]) -> Result<u64> {
        if id == self.endpoint.id() {
            return self.progress(key, ids.to_vec(), self.inspection()?).await;
        }
        let (_conn, mut tx, mut rx) =
            timeout(HANDSHAKE, self.frontier_stream(self.address(id).await)).await??;
        timeout(RECEIVE, async {
            tx.write_all(&[PROGRESS]).await?;
            tx.write_all(self.requests.version()).await?;
            tx.write_u32_le(key.len() as u32).await?;
            tx.write_all(key.as_bytes()).await?;
            tx.write_all(ids.as_flattened()).await?;
            tx.finish()?;
            let count = rx.read_u64_le().await?;
            ensure!(
                count <= ids.len() as u64 && rx.read_to_end(0).await?.is_empty(),
                "malformed crawl status reply"
            );
            Ok(count)
        })
        .await?
    }

    pub(super) async fn index_progress(
        &self,
        id: EndpointId,
        key: &str,
        ids: &[[u8; ID]],
    ) -> Result<u64> {
        let mut total = 0;
        for batch in ids.chunks(BATCH) {
            total += self.ask_progress(id, key, batch).await?;
        }
        Ok(total)
    }
}
