use std::{
    cmp::Reverse,
    io,
    sync::{Arc, Weak},
    time::Duration,
};

use anyhow::{Result, ensure};
use iroh::{
    EndpointAddr, EndpointId,
    endpoint::{Connection, SendStream},
};
use owc_crawl::{
    CrawlStore,
    archival::{Archival, Pending, WriteResult},
};
use owc_fetcher::site;
use owc_store::{Part, SignedCapture};
use tokio::{sync::MutexGuard, time::timeout};
use url::Url;

use super::{
    ARCHIVE, Replication, Reply, Request, Reservation,
    maintain::willing,
    protocol::{HANDSHAKE, send},
};
use crate::discovery::Discovery;

pub(super) const CAPTURE: Duration = Duration::from_secs(60);

impl Archival for Discovery {
    fn country(&self) -> Option<(String, String)> {
        self.country()
            .map(|code| (code, "dbip-country-lite".into()))
    }

    fn local<'a>(
        &'a self,
        part: &'a Part,
        capture: &'a SignedCapture<'a>,
    ) -> Pending<'a, io::Result<bool>> {
        Box::pin(async move {
            let service = &self.replication;
            let bytes = SignedCapture::space_for(capture.encoded().len(), capture.body().len())?;
            let Some((_permit, writer, space)) = service.admit(bytes).await else {
                return Ok(false);
            };
            let kept = writer.with_store(|store| store.archive(part, capture))?;
            space.commit(kept.warc_bytes);
            Ok(true)
        })
    }

    fn destination(&self, bytes: u64) -> Pending<'_, Option<EndpointAddr>> {
        Box::pin(async move {
            let service = &self.replication;
            let own = service.endpoint.id();
            if let Some(id) = service.preferred(own, bytes) {
                return Some(service.address(id).await);
            }
            let peer = self.neighbour(&service.unreachable.lock().unwrap())?;
            match service.ask(peer.into(), Request::FindArchive(bytes)).await {
                Ok(Reply::Candidate(addr)) if addr.id != own => Some(addr),
                _ => None,
            }
        })
    }

    fn send<'a>(
        &'a self,
        peer: EndpointAddr,
        capture: &'a SignedCapture<'a>,
    ) -> Pending<'a, WriteResult> {
        Box::pin(self.replication.send_capture(peer, capture))
    }

    fn check<'a>(
        &'a self,
        peer: EndpointAddr,
        site: &'a str,
        id: [u8; 32],
    ) -> Pending<'a, WriteResult> {
        Box::pin(async move {
            match self
                .replication
                .ask(peer, Request::Confirm(site.to_owned(), id))
                .await
            {
                Ok(Reply::Saved(saved)) if saved == id => WriteResult::Confirmed,
                Ok(Reply::Missing) => WriteResult::Failed("the receiver did not save this visit"),
                _ => WriteResult::Unconfirmed,
            }
        })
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

    pub(super) fn preferred(&self, exclude: EndpointId, bytes: u64) -> Option<EndpointId> {
        let offers = self.neighbours.lock().unwrap().offers();
        let reliable = self.reliable.lock().unwrap();
        let unreachable = self.unreachable.lock().unwrap();
        offers
            .into_iter()
            .filter(|(id, offer)| {
                *id != exclude
                    && !unreachable.contains(id)
                    && willing(offer, ARCHIVE, bytes)
                    && offer.memory_bytes.is_none_or(|n| n >= bytes)
            })
            .min_by_key(|(id, offer)| (!reliable.contains(id), Reverse(offer.disk_bytes)))
            .map(|(id, _)| id)
    }

    pub(super) fn admits(&self, bytes: u64) -> bool {
        super::Limits::read(&self.dir).is_ok_and(|limits| {
            limits.allows(ARCHIVE)
                && limits.fits_in_memory(bytes)
                && limits
                    .after_storing(self.used())
                    .space(&self.dir)
                    .is_some_and(|n| n >= bytes)
        })
    }

    pub(crate) async fn admit(
        &self,
        bytes: u64,
    ) -> Option<(MutexGuard<'_, ()>, Arc<CrawlStore>, Reservation)> {
        let permit = timeout(HANDSHAKE, self.write.lock()).await.ok()?;
        let writer = self.writer.get()?.upgrade()?;
        if writer.is_broken() || !self.admits(bytes) {
            return None;
        }
        Some((permit, writer, self.reserve(bytes).ok()?))
    }

    pub(super) async fn send_capture(
        &self,
        peer: EndpointAddr,
        capture: &SignedCapture<'_>,
    ) -> WriteResult {
        let request = Request::Capture(capture.encoded().len(), capture.body().len());
        let id = peer.id;
        let start = async {
            let (conn, mut reply) = self.begin(peer, &request).await?;
            let reply = serde_json::from_slice(&reply.read_to_end(256).await?)?;
            ensure!(matches!(reply, Reply::Ready));
            Ok::<_, anyhow::Error>(conn)
        };
        self.reliable.lock().unwrap().remove(&id);
        let Ok(Ok(conn)) = timeout(HANDSHAKE * 2, start).await else {
            return WriteResult::Failed("archive peer unavailable or refused this visit");
        };
        let transfer = async {
            let (mut tx, mut rx) = conn.open_bi().await?;
            tx.write_all(capture.signature()).await?;
            tx.write_all(capture.encoded()).await?;
            tx.write_all(capture.body()).await?;
            tx.finish()?;
            Ok::<_, anyhow::Error>(serde_json::from_slice(&rx.read_to_end(256).await?)?)
        };
        match timeout(CAPTURE, transfer).await {
            Ok(Ok(Reply::Saved(saved))) if saved == capture.id() => {
                self.reliable.lock().unwrap().insert(id);
                WriteResult::Confirmed
            }
            Ok(Ok(Reply::Refused)) => WriteResult::Failed("receiver rejected the visit"),
            _ => WriteResult::Unconfirmed,
        }
    }

    pub(super) async fn confirm(
        &self,
        peer: EndpointId,
        site: String,
        id: [u8; 32],
    ) -> Result<Reply> {
        let _permit = timeout(HANDSHAKE, self.write.lock()).await?;
        let writer = self
            .writer
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| anyhow::anyhow!("archive closed"))?;
        let found = tokio::task::spawn_blocking(move || {
            writer.with_store(|store| store.has_received(&site, peer, id))
        })
        .await??;
        Ok(if found {
            Reply::Saved(id)
        } else {
            Reply::Missing
        })
    }

    pub(super) async fn receive_capture(
        &self,
        conn: &Connection,
        tx: &mut SendStream,
        record: usize,
        body: usize,
    ) -> Result<Reply> {
        let Ok(space) = SignedCapture::space_for(record, body) else {
            return Ok(Reply::Refused);
        };
        let Some((_permit, writer, reservation)) = self.admit(space).await else {
            return Ok(Reply::Refused);
        };
        send(tx, &Reply::Ready).await?;
        let (reply, mut rx) = timeout(HANDSHAKE, conn.accept_bi()).await??;
        *tx = reply;
        let peer = conn.remote_id();
        let bytes = timeout(CAPTURE, rx.read_to_end(64 + record + body)).await??;
        if bytes.len() != 64 + record + body
            || !reservation.fits(&self.dir)
            || !super::Limits::read(&self.dir).is_ok_and(|l| l.fits_in_memory(space))
        {
            return Ok(Reply::Refused);
        }
        tokio::task::spawn_blocking(move || {
            let (signature, bytes) = bytes.split_first_chunk::<64>().unwrap();
            let (encoded, bytes) = bytes.split_at(record);
            let Ok(capture) = SignedCapture::from_peer(peer, encoded.into(), *signature, bytes)
            else {
                return Ok(Reply::Refused);
            };
            let Some(site) = site(&Url::parse(&capture.record().url)?) else {
                return Ok(Reply::Refused);
            };
            writer.with_store(|store| match store.receive(&site, &capture) {
                Ok(written) => {
                    reservation.commit(written);
                    Ok(Reply::Saved(capture.id()))
                }
                Err(error) if store.unconfirmed() => Err(anyhow::Error::from(error)),
                Err(_) => Ok(Reply::Refused),
            })
        })
        .await?
    }
}
