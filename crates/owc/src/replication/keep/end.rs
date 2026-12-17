use super::*;
use crate::replication::{Reply, Request};
use futures::TryStreamExt;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

impl Replication {
    fn check_holders(&self, peer: EndpointId, site: &str) -> Result<()> {
        let holders = self.keep.as_ref().context("not following")?.holders(site);
        ensure!(holders.contains(&peer) && holders.contains(&self.endpoint.id()));
        Ok(())
    }

    pub(in crate::replication) fn archive_length(
        &self,
        peer: EndpointId,
        site: &str,
        id: u64,
    ) -> Result<Reply> {
        self.check_holders(peer, site)?;
        self.archive_writer()?.with_store(|s| {
            if let Some(file) = s.open_archive(site).filter(|f| f.id == id) {
                return Ok(Reply::Length(file.end));
            }
            Ok(s.sealed_archives(site)?
                .into_iter()
                .find(|f| f.id == id)
                .map_or(Reply::Missing, |f| Reply::Length(f.end)))
        })
    }

    pub(crate) async fn seal_followed_due(&self) -> io::Result<()> {
        let Some(keep) = &self.keep else {
            return Ok(());
        };
        let store = self.archive_writer().map_err(io::Error::other)?;
        let due = store.with_store(|s| s.followed_due());
        stream::iter(due)
            .map(Ok)
            .try_for_each_concurrent(8, |(site, file)| async move {
                for id in keep.holders(&site) {
                    if id == self.endpoint.id() {
                        break;
                    }
                    if self.take_end(id, &site, file, true).await.is_ok() {
                        return Ok(());
                    }
                }
                self.longest(&site, file).await
            })
            .await
    }

    async fn longest(&self, site: &str, file: ArchiveFile) -> io::Result<()> {
        let keep = self.keep.as_ref().unwrap();
        let others = keep
            .holders(site)
            .into_iter()
            .filter(|p| *p != self.endpoint.id());
        let lengths = stream::iter(others)
            .map(|id| async move {
                let reply = self
                    .ask(
                        self.address(id).await,
                        Request::Length(site.into(), file.id),
                    )
                    .await;
                match reply {
                    Ok(Reply::Length(end)) if end > file.end => Some((end, id)),
                    _ => None,
                }
            })
            .buffered(8)
            .collect::<Vec<_>>()
            .await;
        let mut longer: Vec<_> = lengths.into_iter().flatten().collect();
        longer.sort_by_key(|(end, _)| std::cmp::Reverse(*end));
        for (_, id) in longer {
            if self.take_end(id, site, file, false).await.is_ok() {
                return Ok(());
            }
        }
        self.finish_end(site, file, file, Vec::new())
            .await
            .map(|_| ())
    }

    async fn finish_end(
        &self,
        site: &str,
        from: ArchiveFile,
        to: ArchiveFile,
        bytes: Vec<u8>,
    ) -> io::Result<bool> {
        let store = self.archive_writer().map_err(io::Error::other)?;
        let name = site.to_owned();
        let sealed = blocking(move || {
            store.with_store(|s| {
                if s.open_archive(&name) != Some(from) || !s.following(&name) {
                    return Ok::<_, io::Error>(false);
                }
                if !bytes.is_empty() {
                    s.follow(&name, to, from.end, &bytes)?;
                }
                s.seal_followed(&name, to)?;
                Ok(true)
            })
        })
        .await
        .map_err(io::Error::other)??;
        if sealed {
            self.keep.as_ref().unwrap().changed(site);
        }
        Ok(sealed)
    }

    async fn take_end(
        &self,
        id: EndpointId,
        site: &str,
        from: ArchiveFile,
        decide: bool,
    ) -> Result<()> {
        let request = Session::End(site.into(), from.id, from.end, decide);
        let (_conn, mut rx) = self.begin(self.address(id).await, &request).await?;
        let mut header = [0; 40];
        timeout(HANDSHAKE, rx.read_exact(&mut header)).await??;
        let end = u64::from_le_bytes(header[..8].try_into()?);
        ensure!((from.end..=MAX_FILE).contains(&end));
        let n = end - from.end;
        let _permit = self
            .live_bytes
            .acquire_many(n.min(super::super::LIVE_BYTES as u64) as u32)
            .await?;
        ensure!(self.admits(ARCHIVE, n) && self.admits(INDEX, n));
        let space = self.reserve(n)?;
        let bytes = timeout(TRANSFER, rx.read_to_end(n as usize)).await??;
        ensure!(bytes.len() as u64 == n);
        let file = ArchiveFile {
            id: from.id,
            end,
            hash: header[8..].try_into()?,
        };
        ensure!(space.fits_capture(&self.dir, ARCHIVE) && space.fits_capture(&self.dir, INDEX));
        if self.finish_end(site, from, file, bytes).await? {
            space.commit(n);
        }
        Ok(())
    }

    pub(in crate::replication) async fn serve_end(
        &self,
        conn: Connection,
        mut tx: SendStream,
        site: String,
        id: u64,
        offset: u64,
        decide: bool,
    ) -> Result<()> {
        self.check_holders(conn.remote_id(), &site)?;
        let store = self.archive_writer()?;
        if decide
            && let Some((_, file)) = store
                .with_store(|s| s.followed_due())
                .into_iter()
                .find(|(name, f)| name == &site && f.id == id)
        {
            self.longest(&site, file).await?;
        }
        let (file, input) = store.with_store(|s| {
            if !decide && let Some(pair) = s.open_bytes(&site)?.filter(|(f, _)| f.id == id) {
                return Ok::<_, anyhow::Error>(pair);
            }
            let file = s
                .sealed_archives(&site)?
                .into_iter()
                .find(|f| f.id == id)
                .context("no matching archive")?;
            Ok((
                file,
                std::fs::File::open(segment(file).path(&self.dir, "archive"))?,
            ))
        })?;
        ensure!(offset <= file.end);
        let mut input = tokio::fs::File::from_std(input);
        input.seek(io::SeekFrom::Start(offset)).await?;
        tx.write_all(&file.end.to_le_bytes()).await?;
        tx.write_all(&file.hash).await?;
        let mut tail = input.take(file.end - offset);
        timeout(TRANSFER, tokio::io::copy(&mut tail, &mut tx)).await??;
        tx.finish()?;
        timeout(HANDSHAKE, tx.stopped()).await??;
        Ok(())
    }
}
