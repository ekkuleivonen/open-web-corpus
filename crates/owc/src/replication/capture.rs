use super::{
    Replication,
    protocol::{HANDSHAKE, blocking},
};
use crate::discovery::Discovery;
use anyhow::{Result, ensure};
use iroh::{EndpointAddr, EndpointId};
use owc_crawl::archival::{Archival, Pending};
use owc_store::SignedCapture;
use tokio::time::timeout;

pub(super) const CAPTURE: u8 = 0;
const SAVED: &[u8] = b"Saved";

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
        self.settings.read().is_ok_and(|limits| {
            limits.fits_in_memory(bytes)
                && limits
                    .after_storing(self.used())
                    .space(&self.dir)
                    .is_some_and(|n| n >= bytes)
        })
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(super) async fn deliver_capture(&self, capture: &SignedCapture) -> Result<EndpointId> {
        let site = capture.part()?.site;
        let record = capture.encoded();
        let body = capture.body();
        let bytes = SignedCapture::space_for(record.len(), body.len())?;
        for id in self.keep.archive_holders(&site) {
            let deliver = async {
                if id == self.endpoint.id() {
                    ensure!(self.admits(bytes));
                    let permit = self
                        .live_bytes
                        .clone()
                        .acquire_many_owned(bytes.try_into()?)
                        .await?;
                    let capture = capture.clone();
                    let checked = blocking(move || {
                        SignedCapture::from_peer(
                            id,
                            capture.encoded().to_vec(),
                            *capture.signature(),
                            capture.body().to_vec().into(),
                            None,
                        )
                    })
                    .await??;
                    return self.keep.archive(self, checked, permit).await;
                }
                let (_conn, mut tx, mut rx) = self.frontier_stream(self.address(id).await).await?;
                tx.write_all(&[CAPTURE]).await?;
                tx.write_all(self.requests.version()).await?;
                tx.write_all(&(record.len() as u32).to_le_bytes()).await?;
                tx.write_all(&(body.len() as u32).to_le_bytes()).await?;
                tx.write_all(capture.signature()).await?;
                tx.write_all(record).await?;
                tx.write_all(body).await?;
                tx.finish()?;
                ensure!(rx.read_to_end(SAVED.len()).await? == SAVED);
                Ok(())
            };
            if matches!(timeout(HANDSHAKE * 5, deliver).await, Ok(Ok(()))) {
                return Ok(id);
            }
        }
        anyhow::bail!("no archive holder confirmed saving the capture for {site}")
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
        let capture = blocking(move || {
            SignedCapture::from_peer(
                peer,
                bytes[64..64 + record].to_vec(),
                bytes[..64].try_into().unwrap(),
                bytes.slice(64 + record..),
                None,
            )
        })
        .await??;
        ensure!(!self.fleets.removed(peer));
        self.keep.archive(self, capture, permit).await?;
        tx.write_all(SAVED).await?;
        tx.finish()?;
        Ok(())
    }
}
