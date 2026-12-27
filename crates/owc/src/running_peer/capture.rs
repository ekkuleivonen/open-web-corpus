use super::{
    Ordering, RunningPeer,
    protocol::{HANDSHAKE, blocking},
    segments::{Action, SegmentRecord},
};
use crate::discovery::Discovery;
use anyhow::{Context, Result, ensure};
use iroh::{EndpointAddr, EndpointId};
use owc_crawl::archival::{Archival, Pending};
use owc_store::SignedCapture;
use tokio::time::{Duration, Instant, timeout};

pub(super) const CAPTURE: u8 = 0;
const DAMAGED: &[u8] = b"Damaged";
const SAVED: &[u8] = b"Saved";

pub(super) enum Receipt<T = u8> {
    Saved(T),
    DamagedFile,
}

impl Archival for Discovery {
    fn register<'a>(
        &'a self,
        request: &'a owc_crawl::CrawlRequest,
        progress: tokio::sync::mpsc::Sender<owc_crawl::Update>,
    ) -> Pending<'a, Result<owc_crawl::Report>> {
        Box::pin(self.running_peer.register(request, progress))
    }
    fn country(&self) -> Option<(String, String)> {
        self.country()
            .map(|code| (code, "dbip-country-lite".into()))
    }
}
impl RunningPeer {
    pub(super) async fn address(&self, id: EndpointId) -> EndpointAddr {
        match self.endpoint.remote_info(id).await {
            Some(info) => {
                EndpointAddr::from_parts(id, info.into_addrs().map(|addr| addr.into_addr()))
            }
            None => id.into(),
        }
    }

    pub(super) fn admits(&self, bytes: u64) -> bool {
        let fits = self.space().is_some_and(|space| space >= bytes);
        if !fits {
            self.keep.refused.fetch_max(bytes, Ordering::Relaxed);
            if crate::contribution::disk(&self.dir).is_some_and(|free| free < bytes) {
                self.keep.refused_by_disk.store(bytes, Ordering::Relaxed);
            }
        }
        fits && self
            .settings
            .write_limits()
            .is_ok_and(|limits| limits.fits_in_memory(bytes))
    }

    pub(crate) fn disk_full(&self) -> bool {
        let needed = self.keep.refused_by_disk.load(Ordering::Relaxed);
        crate::contribution::disk(&self.dir).is_some_and(|free| free < needed.max(1 << 20))
    }

    pub(super) fn space(&self) -> Option<u64> {
        let limits = self.settings.write_limits().ok()?;
        limits.after_storing(self.used()).space(&self.dir)
    }

    fn remember_count(&self, site: &str, record: SegmentRecord) -> u32 {
        let mut counts = self.keep.delivery_counts.lock().unwrap();
        if counts.len() >= 1024 && !counts.contains_key(site) {
            counts.pop_first();
        }
        let count = record.count;
        counts.insert(site.into(), (record, Instant::now()));
        count
    }

    pub(super) async fn count_segment(&self, key: &str) -> Result<()> {
        let (site, number) = owc_ranking::split_segment_key(key).context("invalid segment")?;
        if number > 0 && self.delivery_count(site).await? <= number {
            let raised = self.route_segments(key, Action::Raise(number + 1));
            self.remember_count(site, raised.await?);
        }
        Ok(())
    }

    pub(super) async fn delivery_count(&self, site: &str) -> Result<u32> {
        if let Some((record, at)) = self.keep.delivery_counts.lock().unwrap().get(site)
            && at.elapsed() < Duration::from_secs(30)
            && self.is_usable(site, record)
        {
            return Ok(record.count);
        }
        Ok(self.remember_count(site, self.route_segments(site, Action::Read).await?))
    }

    pub(crate) async fn adopt_sealed_chunk(
        &self,
        site: &str,
        file: owc_store::ArchiveChunk,
        bytes: Vec<u8>,
    ) -> Result<()> {
        ensure!(
            bytes.len() as u64 == file.end && blake3::hash(&bytes).as_bytes() == &file.hash,
            "sealed chunk bytes do not match expected hash"
        );
        let writer = self.archive_writer()?;
        let name = site.to_owned();
        let dir = self.dir.clone();
        let used = self.used.clone();
        let length = bytes.len() as u64;
        let (sealed_here, kept) = blocking(move || {
            let mut replaced = 0;
            let result = writer.with_store(|s| -> Result<(bool, bool)> {
                s.select_storage(&name, true)?;
                let mut sealed_here = false;
                let existing = match s
                    .sealed_chunks(&name)?
                    .into_iter()
                    .find(|f| f.hash == file.hash)
                {
                    Some(found) => Some(found),
                    None => {
                        sealed_here = s.open_chunk(&name).is_some();
                        s.seal_open(&name)?;
                        s.sealed_chunks(&name)?
                            .into_iter()
                            .find(|f| f.hash == file.hash)
                    }
                };
                if let Some(found) = existing {
                    let path = super::keep::chunk(found).path(&dir);
                    if std::fs::read(&path).is_ok_and(|raw| {
                        raw.len() as u64 == file.end && blake3::hash(&raw).as_bytes() == &file.hash
                    }) {
                        return Ok((sealed_here, false));
                    }
                    replaced = path.metadata().map_or(0, |m| m.len());
                    let copy = dir.join("mending.tmp");
                    std::fs::write(&copy, &bytes)?;
                    s.mend(&path, &copy)?;
                    s.wake_rows();
                    return Ok((sealed_here, true));
                }
                replaced = s.receive_sealed(&name, file, &bytes)?;
                s.wake_rows();
                Ok((sealed_here, true))
            })?;
            if result.1 {
                super::keep::account(&used, (replaced, length));
            }
            Ok::<_, anyhow::Error>(result)
        })
        .await??;
        if kept || sealed_here {
            let _ = self.count_segment(site).await;
            self.keep.changed(site);
            self.keep.reconnected();
            self.report_changed.notify_one();
        }
        Ok(())
    }

    pub(crate) async fn deliver_capture(
        &self,
        capture: &SignedCapture,
    ) -> Result<(EndpointId, u8)> {
        let key = capture.segment()?.site;
        let mut damaged = false;
        for id in self
            .keep
            .ask_first(owc_ranking::Job::Archive, key.as_bytes())
        {
            match self.send_capture(id, capture).await {
                Ok(Receipt::Saved(copies)) => return Ok((id, copies)),
                Ok(Receipt::DamagedFile) => damaged = true,
                Err(_) => (),
            }
        }
        if damaged {
            return Err(owc_crawl::Waiting::DamagedFile.into());
        }
        anyhow::bail!("no archiver confirmed saving the capture for {key}")
    }

    async fn send_capture(&self, id: EndpointId, capture: &SignedCapture) -> Result<Receipt> {
        let record = capture.encoded();
        let body = capture.body();
        let bytes = SignedCapture::space_for(record.len(), body.len())?;
        if id == self.endpoint.id() {
            ensure!(self.admits(bytes));
            let permit = self
                .live_bytes
                .clone()
                .acquire_many_owned(bytes.try_into()?)
                .await?;
            let capture = capture.clone();
            let author = EndpointId::from_bytes(&capture.record().peer)?;
            let checked = blocking(move || {
                SignedCapture::from_peer(
                    author,
                    capture.encoded().to_vec(),
                    *capture.signature(),
                    capture.body().to_vec().into(),
                    None,
                )
            })
            .await??;
            return timeout(HANDSHAKE * 5, self.keep.archive(self, checked, permit)).await?;
        }
        let (_conn, mut tx, mut rx) = self.frontier_stream(self.address(id).await).await?;
        let reply = timeout(HANDSHAKE * 5, async {
            tx.write_all(&[CAPTURE]).await?;
            tx.write_all(self.requests.version()).await?;
            tx.write_all(&(record.len() as u32).to_le_bytes()).await?;
            tx.write_all(&(body.len() as u32).to_le_bytes()).await?;
            tx.write_all(capture.signature()).await?;
            tx.write_all(record).await?;
            tx.write_all(body).await?;
            tx.finish()?;
            Ok::<_, anyhow::Error>(rx.read_to_end(SAVED.len() + DAMAGED.len()).await?)
        })
        .await??;
        if reply == DAMAGED {
            return Ok(Receipt::DamagedFile);
        }
        if let Some(&[copies]) = reply.strip_prefix(SAVED) {
            ensure!(copies > 0);
            return Ok(Receipt::Saved(copies));
        }
        anyhow::bail!("unexpected capture reply")
    }

    pub(super) async fn receive_capture(
        &self,
        peer: EndpointId,
        rx: &mut iroh::endpoint::RecvStream,
        tx: &mut iroh::endpoint::SendStream,
    ) -> Result<()> {
        let (record, bytes, permit) = timeout(HANDSHAKE * 2, async {
            let version = self.requests.version();
            let mut header = vec![0; version.len() + 8];
            rx.read_exact(&mut header).await?;
            let lengths = header
                .strip_prefix(version)
                .ok_or_else(|| anyhow::anyhow!("peer on another version"))?;
            let record = u32::from_le_bytes(lengths[..4].try_into()?) as usize;
            let body = u32::from_le_bytes(lengths[4..].try_into()?) as usize;
            let space = SignedCapture::space_for(record, body)?;
            ensure!(self.admits(space));
            let permit = self
                .live_bytes
                .clone()
                .acquire_many_owned(space.try_into()?)
                .await?;
            let size = 64 + record + body;
            let bytes = bytes::Bytes::from(rx.read_to_end(size).await?);
            ensure!(bytes.len() == size);
            Ok::<_, anyhow::Error>((record, bytes, permit))
        })
        .await??;
        let fleet = self.fleets.fleet_id(peer);
        let capture = blocking(move || {
            let (author, author_fleet) = SignedCapture::author(&bytes[64..64 + record])?;
            ensure!(author == peer || fleet == Some(author_fleet));
            Ok::<_, anyhow::Error>(SignedCapture::from_peer(
                author,
                bytes[64..64 + record].to_vec(),
                bytes[..64].try_into().unwrap(),
                bytes.slice(64 + record..),
                None,
            )?)
        })
        .await??;
        ensure!(!self.fleets.removed(peer));
        match self.keep.archive(self, capture, permit).await? {
            Receipt::Saved(copies) => {
                tx.write_all(SAVED).await?;
                tx.write_all(&[copies]).await?;
            }
            Receipt::DamagedFile => tx.write_all(DAMAGED).await?,
        }
        tx.finish()?;
        Ok(())
    }
}
