use super::{
    Ordering, Replication,
    protocol::{HANDSHAKE, blocking},
};
use crate::discovery::Discovery;
use anyhow::{Result, ensure};
use iroh::{EndpointAddr, EndpointId};
use owc_crawl::archival::{Archival, Pending};
use owc_ranking::{is_valid_segment_count, segment_key, segment_of_address};
use owc_store::SignedCapture;
use tokio::time::{Duration, Instant, timeout};

pub(super) const CAPTURE: u8 = 0;
const DAMAGED: &[u8] = b"Damaged";
const SAVED: &[u8] = b"Saved";
const WRONG_SEGMENT: &[u8] = b"Segment";

pub(super) enum Receipt<T = u8> {
    Saved(T),
    DamagedFile,
    WrongSegment(u32),
}

impl Archival for Discovery {
    fn register<'a>(
        &'a self,
        request: &'a owc_crawl::CrawlRequest,
        progress: tokio::sync::mpsc::Sender<owc_crawl::Update>,
    ) -> Pending<'a, Result<owc_crawl::Report>> {
        Box::pin(self.replication.register(request, progress))
    }
    fn country(&self) -> Option<(String, String)> {
        self.country()
            .map(|code| (code, "dbip-country-lite".into()))
    }
}
impl Replication {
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
        }
        fits && self
            .settings
            .write_limits()
            .is_ok_and(|limits| limits.fits_in_memory(bytes))
    }

    pub(super) fn space(&self) -> Option<u64> {
        let limits = self.settings.write_limits().ok()?;
        limits.after_storing(self.used()).space(&self.dir)
    }

    fn remember_count(&self, site: &str, count: u32) -> u32 {
        let mut counts = self.keep.delivery_counts.lock().unwrap();
        if counts.len() >= 1024 && !counts.contains_key(site) {
            counts.pop_first();
        }
        let entry = counts.entry(site.into()).or_insert((count, Instant::now()));
        *entry = (entry.0.max(count), Instant::now());
        entry.0
    }

    pub(super) async fn delivery_count(&self, site: &str) -> Result<u32> {
        if let Some(&(count, at)) = self.keep.delivery_counts.lock().unwrap().get(site)
            && at.elapsed() < Duration::from_secs(30)
        {
            return Ok(count);
        }
        Ok(self.remember_count(site, self.segment_count(site).await?))
    }

    pub(crate) async fn deliver_capture(
        &self,
        capture: &SignedCapture,
    ) -> Result<(EndpointId, u32, u8)> {
        let site = capture.segment()?.site;
        let mut count = self.delivery_count(&site).await?;
        'route: for _ in 0..=8 {
            let segment = segment_of_address(&capture.record().url, count);
            let key = segment_key(&site, segment);
            let archivers = self
                .keep
                .ask_first(owc_ranking::Job::Archive, key.as_bytes());
            let mut damaged = false;
            for id in archivers {
                match self.send_capture(id, capture, count).await {
                    Ok(Receipt::Saved(copies)) => return Ok((id, count, copies)),
                    Ok(Receipt::DamagedFile) => damaged = true,
                    Ok(Receipt::WrongSegment(actual))
                        if is_valid_segment_count(actual) && actual > count =>
                    {
                        count = self.remember_count(&site, actual);
                        continue 'route;
                    }
                    _ => (),
                }
            }
            if damaged {
                return Err(owc_crawl::Waiting::DamagedFile.into());
            }
            anyhow::bail!("no archiver confirmed saving the capture for {key}")
        }
        anyhow::bail!("too many segment redirects for {site}")
    }

    async fn send_capture(
        &self,
        id: EndpointId,
        capture: &SignedCapture,
        count: u32,
    ) -> Result<Receipt> {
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
            return timeout(
                HANDSHAKE * 5,
                self.keep.archive(self, checked, count, permit),
            )
            .await?;
        }
        let (_conn, mut tx, mut rx) = self.frontier_stream(self.address(id).await).await?;
        let reply = timeout(HANDSHAKE * 5, async {
            tx.write_all(&[CAPTURE]).await?;
            tx.write_all(self.requests.version()).await?;
            tx.write_all(&(record.len() as u32).to_le_bytes()).await?;
            tx.write_all(&(body.len() as u32).to_le_bytes()).await?;
            tx.write_all(&count.to_le_bytes()).await?;
            tx.write_all(capture.signature()).await?;
            tx.write_all(record).await?;
            tx.write_all(body).await?;
            tx.finish()?;
            Ok::<_, anyhow::Error>(rx.read_to_end(WRONG_SEGMENT.len() + 4).await?)
        })
        .await??;
        if reply == DAMAGED {
            return Ok(Receipt::DamagedFile);
        }
        if let Some(&[copies]) = reply.strip_prefix(SAVED) {
            ensure!(copies > 0);
            return Ok(Receipt::Saved(copies));
        }
        let count = reply
            .strip_prefix(WRONG_SEGMENT)
            .ok_or_else(|| anyhow::anyhow!("unexpected capture reply"))?;
        Ok(Receipt::WrongSegment(u32::from_le_bytes(count.try_into()?)))
    }

    pub(super) async fn receive_capture(
        &self,
        peer: EndpointId,
        rx: &mut iroh::endpoint::RecvStream,
        tx: &mut iroh::endpoint::SendStream,
    ) -> Result<()> {
        let (record, count, bytes, permit) = timeout(HANDSHAKE * 2, async {
            let version = self.requests.version();
            let mut header = vec![0; version.len() + 12];
            rx.read_exact(&mut header).await?;
            let lengths = header
                .strip_prefix(version)
                .ok_or_else(|| anyhow::anyhow!("peer on another version"))?;
            let record = u32::from_le_bytes(lengths[..4].try_into()?) as usize;
            let body = u32::from_le_bytes(lengths[4..8].try_into()?) as usize;
            let count = u32::from_le_bytes(lengths[8..].try_into()?);
            ensure!(is_valid_segment_count(count));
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
            Ok::<_, anyhow::Error>((record, count, bytes, permit))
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
        match self.keep.archive(self, capture, count, permit).await? {
            Receipt::Saved(copies) => {
                tx.write_all(SAVED).await?;
                tx.write_all(&[copies]).await?;
            }
            Receipt::DamagedFile => tx.write_all(DAMAGED).await?,
            Receipt::WrongSegment(actual) => {
                tx.write_all(WRONG_SEGMENT).await?;
                tx.write_all(&actual.to_le_bytes()).await?;
            }
        }
        tx.finish()?;
        Ok(())
    }
}
