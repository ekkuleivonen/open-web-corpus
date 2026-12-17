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
    ARCHIVE, INDEX, Replication, Reply, Request, Reservation, Session,
    live::{Delivery, Source},
    maintain::willing,
    protocol::{HANDSHAKE, blocking, send},
};
use crate::discovery::Discovery;

pub(super) const CAPTURE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(super) struct Live {
    pub parser: u32,
    pub id: [u8; 32],
    pub document: usize,
    pub indexes: [Option<EndpointId>; super::INDEX_COPIES],
}

impl Live {
    pub fn new(capture: &SignedCapture) -> Self {
        Self {
            parser: owc_parse::PARSER_VERSION,
            id: capture.id(),
            document: capture.document_size(),
            indexes: [None; super::INDEX_COPIES],
        }
    }

    pub fn with_indexes(mut self, indexes: &[EndpointAddr]) -> Self {
        self.indexes = std::array::from_fn(|i| indexes.get(i).map(|addr| addr.id));
        self
    }

    pub fn space(&self, record: usize, body: usize) -> io::Result<u64> {
        if self.parser != owc_parse::PARSER_VERSION {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(owc_store::fingerprint::INPUT_BYTES
            + SignedCapture::space_for(record, body)?
            + 2 * SignedCapture::space_for(record, self.document)?)
    }
}

impl Archival for Discovery {
    fn register<'a>(
        &'a self,
        request: &'a owc_crawl::CrawlRequest,
        progress: tokio::sync::mpsc::Sender<owc_crawl::work::CaptureReport>,
    ) -> Pending<'a, Result<owc_crawl::Report>> {
        Box::pin(self.replication.register(request, progress))
    }
    fn collecting(&self, site: &str) -> io::Result<Option<Arc<EndpointId>>> {
        let peer = &self.replication;
        peer.keep
            .as_ref()
            .map(|keep| keep.may_write(peer, site, peer.endpoint.id(), None))
            .transpose()
    }

    fn follows_pieces(&self) -> bool {
        self.replication.keep.is_some()
    }

    fn fetchers(
        &self,
        site: &str,
        pulls: tokio::sync::mpsc::Sender<owc_crawl::work::Pull>,
    ) -> Box<dyn owc_crawl::archival::Fetchers> {
        self.replication.fetchers(site, pulls)
    }

    fn indexing(self: Arc<Self>) -> Box<dyn owc_crawl::archival::Indexing> {
        Box::new(super::live::Crawl::new(self))
    }

    fn country(&self) -> Option<(String, String)> {
        self.country()
            .map(|code| (code, "dbip-country-lite".into()))
    }

    fn local<'a>(
        &'a self,
        part: &'a Part,
        capture: &'a mut SignedCapture,
    ) -> Pending<'a, io::Result<bool>> {
        Box::pin(async move {
            let service = &self.replication;
            let bytes = SignedCapture::space_for(capture.encoded().len(), capture.body().len())?;
            if let Some(keep) = &service.keep {
                return keep.write(service, capture, bytes).await;
            }
            let Some((_permit, writer, space)) = service.admit(ARCHIVE, bytes).await else {
                return Ok(false);
            };
            writer.with_store(|store| {
                if !space.fits_capture(&service.dir, ARCHIVE) {
                    return Ok(false);
                }
                let kept = store.original(part, capture)?;
                space.commit(kept.warc_bytes);
                Ok(true)
            })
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
        capture: &'a SignedCapture,
    ) -> Pending<'a, WriteResult> {
        Box::pin(self.replication.send_capture(peer, capture))
    }

    fn check<'a>(
        &'a self,
        peer: EndpointAddr,
        site: &'a str,
        permission: Option<(EndpointId, iroh::Signature)>,
        id: [u8; 32],
    ) -> Pending<'a, WriteResult> {
        Box::pin(async move {
            let service = &self.replication;
            let reply = match permission {
                Some((fetcher, permission)) if peer.id == service.endpoint.id() => {
                    service
                        .check_for(peer.id, site.into(), id, fetcher, permission)
                        .await
                }
                Some((fetcher, permission)) => {
                    service
                        .ask(
                            peer,
                            Request::ConfirmForV1(site.into(), id, fetcher, permission),
                        )
                        .await
                }
                None => service.ask(peer, Request::Confirm(site.into(), id)).await,
            };
            match reply {
                Ok(Reply::Saved(saved)) if saved == id => WriteResult::Confirmed,
                Ok(Reply::Missing) => WriteResult::Failed("the receiver did not save this capture"),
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
        let contributions = self.neighbours.lock().unwrap().contributions();
        let reliable = self.reliable.lock().unwrap();
        let unreachable = self.unreachable.lock().unwrap();
        contributions
            .into_iter()
            .filter(|(id, contribution)| {
                *id != exclude
                    && !unreachable.contains(id)
                    && willing(contribution, ARCHIVE, bytes)
                    && contribution.memory_bytes.is_none_or(|n| n >= bytes)
            })
            .min_by_key(|(id, contribution)| {
                (!reliable.contains(id), Reverse(contribution.disk_bytes))
            })
            .map(|(id, _)| id)
    }

    pub(super) fn admits(&self, role: &str, bytes: u64) -> bool {
        super::Limits::read(&self.dir).is_ok_and(|limits| {
            limits.allows_capture(role, bytes)
                && limits
                    .after_storing(self.used())
                    .space(&self.dir)
                    .is_some_and(|n| n >= bytes)
        })
    }

    pub(crate) async fn admit(
        &self,
        role: &str,
        bytes: u64,
    ) -> Option<(MutexGuard<'_, ()>, Arc<CrawlStore>, Reservation)> {
        self.admit_transfer(role, bytes, false).await
    }

    pub(super) async fn admit_transfer(
        &self,
        role: &str,
        bytes: u64,
        repair: bool,
    ) -> Option<(MutexGuard<'_, ()>, Arc<CrawlStore>, Reservation)> {
        let lock = if repair {
            &self.repair_write
        } else if role == INDEX {
            &self.live_write
        } else {
            &self.write
        };
        let permit = timeout(HANDSHAKE, lock.lock()).await.ok()?;
        let writer = self.writer.get()?.upgrade()?;
        if writer.is_broken() || !self.admits(role, bytes) {
            return None;
        }
        Some((permit, writer, self.reserve(bytes).ok()?))
    }

    pub(super) async fn send_capture(
        &self,
        peer: EndpointAddr,
        capture: &SignedCapture,
    ) -> WriteResult {
        self.deliver(peer, capture, None).await
    }

    pub(super) async fn deliver(
        &self,
        peer: EndpointAddr,
        capture: &SignedCapture,
        live: Option<Delivery<'_>>,
    ) -> WriteResult {
        let (record, body) = (capture.encoded().len(), capture.body().len());
        let request = match live {
            Some(Delivery {
                job,
                source: Source::Sealed,
                ..
            }) => {
                let Ok(signer) = EndpointId::from_bytes(&capture.record().peer) else {
                    return WriteResult::Failed("invalid fetching peer");
                };
                Session::ForwardV1(record, body, job, signer)
            }
            Some(delivery) => Session::LiveV2(record, body, delivery.job),
            None => Session::Capture(record, body),
        };
        let id = peer.id;
        let start = async {
            let (conn, mut reply) = self.begin(peer, &request).await?;
            let reply = serde_json::from_slice(&reply.read_to_end(256).await?)?;
            ensure!(matches!(reply, Reply::Ready));
            Ok::<_, anyhow::Error>(conn)
        };
        self.reliable.lock().unwrap().remove(&id);
        let Ok(Ok(conn)) = timeout(HANDSHAKE * 2, start).await else {
            return WriteResult::Failed(if live.is_some() {
                "index peer unavailable or refused this capture"
            } else {
                "archive peer unavailable or refused this capture"
            });
        };
        let Ok(Ok((mut tx, mut rx))) = timeout(HANDSHAKE, conn.open_bi()).await else {
            return WriteResult::Failed("peer unavailable before transfer");
        };
        let transfer = async {
            tx.write_all(capture.signature()).await?;
            tx.write_all(capture.encoded()).await?;
            tx.write_all(capture.body()).await?;
            tx.finish()?;
            #[cfg(test)]
            self.payloads
                .lock()
                .unwrap()
                .push((id, capture.signature().len() + record + body));
            Ok::<_, anyhow::Error>(serde_json::from_slice(&rx.read_to_end(256).await?)?)
        };
        let result = super::live::awaiting_receipt(
            live.and_then(|delivery| delivery.source.logs()),
            capture,
            id,
            timeout(CAPTURE, transfer),
        )
        .await;
        match (live, result) {
            (None, Ok(Ok(Reply::Saved(saved)))) | (Some(_), Ok(Ok(Reply::Accepted(saved))))
                if saved == capture.id() =>
            {
                self.reliable.lock().unwrap().insert(id);
                WriteResult::Confirmed
            }
            (
                Some(Delivery {
                    source: Source::Sealed,
                    ..
                }),
                Ok(Ok(Reply::Busy)),
            ) => WriteResult::Busy,
            (_, Ok(Ok(Reply::Refused))) => WriteResult::Failed("receiver rejected the capture"),
            _ => WriteResult::Unconfirmed,
        }
    }

    pub(super) async fn confirm(
        &self,
        peer: EndpointId,
        site: String,
        id: [u8; 32],
    ) -> Result<Reply> {
        let permit = timeout(HANDSHAKE, self.write.clone().lock_owned()).await?;
        let writer = self
            .writer
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| anyhow::anyhow!("archive closed"))?;
        let found = blocking(move || {
            let _permit = permit;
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
        live: Option<Live>,
        original: Option<EndpointId>,
    ) -> Result<Reply> {
        let (role, bytes) = match live {
            Some(job) => (INDEX, job.space(record, body)),
            None => (ARCHIVE, SignedCapture::space_for(record, body)),
        };
        let Ok(bytes) = bytes else {
            return Ok(Reply::Refused);
        };
        let Some((_permit, writer, reservation)) =
            self.admit_transfer(role, bytes, original.is_some()).await
        else {
            return Ok(Reply::Refused);
        };

        send(tx, &Reply::Ready).await?;
        let (reply, mut rx) = timeout(HANDSHAKE, conn.accept_bi()).await??;
        *tx = reply;
        let peer = original.unwrap_or_else(|| conn.remote_id());
        let bytes = timeout(CAPTURE, rx.read_to_end(64 + record + body)).await??;
        if bytes.len() != 64 + record + body {
            return Ok(Reply::Refused);
        }
        let verified = tokio::task::spawn_blocking(move || {
            let bytes = bytes::Bytes::from(bytes);
            let (signature, rest) = bytes.split_first_chunk::<64>().unwrap();
            let Ok(capture) = SignedCapture::from_peer(
                peer,
                rest[..record].into(),
                *signature,
                bytes.slice(64 + record..),
                live.map(|job| (job.id, job.document)),
            ) else {
                return None;
            };
            let site = site(&Url::parse(&capture.record().url).ok()?)?;
            Some((capture, site))
        })
        .await?;
        let Some((capture, site)) = verified else {
            return Ok(Reply::Refused);
        };
        if *capture.record().network_id != self.fleets.own.binding.network_id
            || (original.is_none()
                && self.fleets.fleet_id(peer) != Some(capture.record().fleet_binding()?.fleet_id))
        {
            return Ok(Reply::Refused);
        }
        if let Some(job) = live
            && (!reservation.fits_capture(&self.dir, INDEX)
                || self.assign(job, &capture).await.is_err())
        {
            return Ok(Reply::Refused);
        }
        let dir = self.dir.clone();
        let yield_to = original.is_some().then(|| self.live_write.clone());
        tokio::task::spawn_blocking(move || {
            if live.is_some() {
                return super::live::accept(
                    &dir,
                    &writer,
                    &site,
                    &capture,
                    reservation,
                    yield_to.as_deref(),
                );
            }
            writer.with_store(|store| {
                if !reservation.fits_capture(&dir, ARCHIVE) {
                    return Ok(Reply::Refused);
                }
                match store.receive(&site, &capture) {
                    Ok(written) => {
                        reservation.commit(written);
                        Ok(Reply::Saved(capture.id()))
                    }
                    Err(error) if store.unconfirmed() => Err(anyhow::Error::from(error)),
                    Err(_) => Ok(Reply::Refused),
                }
            })
        })
        .await?
    }
}
