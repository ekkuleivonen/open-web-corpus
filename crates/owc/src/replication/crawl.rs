use std::{collections::BTreeSet, sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use iroh::{
    EndpointAddr, EndpointId, Signature,
    endpoint::{Connection, SendStream},
};
use owc_control::Offer;
use owc_crawl::{
    CrawlStore,
    archival::{Fetchers, Indexing, Invitation, Pending},
    work::{Archive, Job, MAX_LINKS, MAX_REPORT, Pull, ResultPage, SILENCE},
};
use owc_diary::Diary;
use owc_fetcher::{AddressCheck, Fetcher, Lookup, site};
use tokio::{
    sync::{OwnedSemaphorePermit, mpsc, oneshot},
    time::{Instant, timeout, timeout_at},
};

use super::{
    ARCHIVE, Limits, Replication, Reply, Request,
    protocol::{HANDSHAKE, MAX_METADATA, send},
    recommend::Search,
};

const ROLE: &str = "compute:crawl";
const FETCH_MEMORY: u64 = (1 << 30) + (128 << 20);

pub(super) trait Helper: Send + Sync {
    fn ready(&self, site: &str) -> bool;
    fn fetch<'a>(
        &'a self,
        store: &'a CrawlStore,
        job: Job,
        indexing: &'a dyn Indexing,
    ) -> Pending<'a, Result<ResultPage>>;
}

struct Local<L, C> {
    fetcher: Arc<Fetcher<L, C>>,
    diary: Diary,
}

impl<L: Lookup, C: AddressCheck> Helper for Local<L, C> {
    fn ready(&self, site: &str) -> bool {
        self.fetcher.ready(site)
    }
    fn fetch<'a>(
        &'a self,
        store: &'a CrawlStore,
        job: Job,
        indexing: &'a dyn Indexing,
    ) -> Pending<'a, Result<ResultPage>> {
        Box::pin(store.help(&self.fetcher, job, &self.diary, indexing))
    }
}

fn willing(offer: &Offer) -> bool {
    offer.offered_roles.iter().any(|s| s == ROLE)
        && offer.cpu_millicores.is_some_and(|n| n > 0)
        && offer.memory_bytes.is_some_and(|n| n >= FETCH_MEMORY)
}

fn receipt(starter: EndpointId, receiver: EndpointId, id: [u8; 32]) -> Vec<u8> {
    serde_json::to_vec(&("owc:check-crawl-write:v1", starter, receiver, id)).unwrap()
}

const REPORT_MEMORY: u64 = (3 * MAX_REPORT + MAX_LINKS) as u64;

#[derive(Default)]
pub(super) struct Load {
    pub(super) active: BTreeSet<EndpointId>,
    processing: Option<Duration>,
    #[cfg(test)]
    pub(super) invitations: Vec<EndpointId>,
    #[cfg(test)]
    pub(super) peak: usize,
}

impl Load {
    fn capacity(&self, offered: &Offer) -> usize {
        let (Some(cpu), Some(memory)) = (offered.cpu_millicores, offered.memory_bytes) else {
            return 0;
        };
        let cost = self.processing.unwrap_or(Duration::from_millis(50));
        let per_second = Duration::from_millis(cpu).as_nanos() / cost.as_nanos().max(1);
        let reports = (memory / REPORT_MEMORY) as u128;
        reports.min(per_second.max(u128::from(cpu > 0))) as usize
    }

    fn processed(&mut self, elapsed: Duration) {
        self.processing = Some(
            self.processing
                .map_or(elapsed, |old| (old * 3 + elapsed) / 4),
        );
    }
}

struct Slot {
    service: Arc<Replication>,
    peer: EndpointId,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.service
            .load
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .remove(&self.peer);
    }
}

struct Team {
    service: Arc<Replication>,
    site: String,
    pulls: mpsc::Sender<Pull>,
    search: Search,
    query: Option<Pending<'static, ()>>,
    paused: bool,
}

impl Fetchers for Team {
    fn recruit(
        &mut self,
        wanted: usize,
        eligible: &mut dyn FnMut(&EndpointId) -> bool,
    ) -> Vec<Invitation> {
        let service = &self.service;
        self.paused = false;
        if wanted == 0
            || service
                .neighbours
                .lock()
                .unwrap()
                .contacts()
                .next()
                .is_none()
        {
            self.query = None;
            return Vec::new();
        }
        let capacity = service.capacity();
        let mut load = service.load.lock().unwrap();
        let mut left = wanted.min(load.capacity(&capacity).saturating_sub(load.active.len()));
        let mut invites: Vec<Invitation> = Vec::new();
        for candidate in service.neighbours.lock().unwrap().candidates(ROLE) {
            if left == 0 {
                break;
            }
            let peer = candidate.addr.id;
            if peer == service.endpoint.id()
                || !willing(&candidate.offer)
                || !eligible(&peer)
                || load.active.contains(&peer)
            {
                continue;
            }
            let Ok(dial) = service.dials.clone().try_acquire_owned() else {
                break;
            };
            load.active.insert(peer);
            #[cfg(test)]
            {
                load.invitations.push(peer);
                load.peak = load.peak.max(load.active.len());
            }
            let slot = Slot {
                service: service.clone(),
                peer,
            };
            let site = self.site.clone();
            let pulls = self.pulls.clone();
            invites.push((
                peer,
                Box::pin(
                    async move { slot.service.share(candidate.addr, site, pulls, dial).await },
                ),
            ));
            left -= 1;
        }
        drop(load);
        if left == 0 {
            self.query = None;
            self.paused = invites.len() < wanted;
        } else if self.query.is_none() {
            self.query = self.search.next(service, ROLE);
            self.paused = self.query.is_none() && service.dials.available_permits() == 0;
        }
        invites
    }

    fn discovery(&mut self) -> Pending<'_, ()> {
        Box::pin(async {
            match &mut self.query {
                Some(query) => query.await,
                None if self.paused => tokio::time::sleep(Duration::from_secs(1)).await,
                None => std::future::pending().await,
            }
            self.query = None;
        })
    }

    fn can_assign(&self, peer: EndpointId, received: Option<Instant>) -> bool {
        let capacity = self.service.capacity();
        let mut load = self.service.load.lock().unwrap();
        if let Some(received) = received {
            load.processed(received.elapsed());
        }
        if load.active.len() > load.capacity(&capacity) {
            return false;
        }
        drop(load);
        self.service
            .neighbours
            .lock()
            .unwrap()
            .known_offer(&peer)
            .is_some_and(willing)
    }
}

impl Replication {
    pub(crate) fn enable_crawling<L: Lookup, C: AddressCheck>(
        &self,
        fetcher: Arc<Fetcher<L, C>>,
        diary: Diary,
    ) {
        assert!(self.helper.set(Box::new(Local { fetcher, diary })).is_ok());
    }

    pub(super) fn fetchers(
        self: &Arc<Self>,
        site: &str,
        pulls: mpsc::Sender<Pull>,
    ) -> Box<dyn Fetchers> {
        Box::new(Team {
            service: self.clone(),
            site: site.into(),
            pulls,
            search: Search::default(),
            query: None,
            paused: false,
        })
    }

    fn capacity(&self) -> Offer {
        self.local_offer(&Limits::read(&self.dir), None)
    }

    fn can_help(&self) -> bool {
        let minimum = owc_store::SignedCapture::space_for(1, 0).unwrap();
        willing(&self.capacity())
            && (self.admits(ARCHIVE, minimum)
                || self.preferred(self.endpoint.id(), minimum).is_some())
    }

    async fn share(
        &self,
        addr: EndpointAddr,
        site: String,
        pulls: mpsc::Sender<Pull>,
        dial: OwnedSemaphorePermit,
    ) -> Result<()> {
        let peer = addr.id;
        let (conn, mut rx) = self.begin(addr, &Request::CrawlV1(site)).await?;
        ensure!(matches!(
            serde_json::from_slice(&timeout(HANDSHAKE, rx.read_to_end(256)).await??)?,
            Reply::Ready
        ));
        drop(dial);
        let mut first = true;
        loop {
            let wait = if first { HANDSHAKE } else { SILENCE };
            let deadline = Instant::now() + wait;
            let (mut tx, mut rx) = timeout_at(deadline, conn.accept_bi()).await??;
            let bytes = timeout_at(deadline, rx.read_to_end(MAX_REPORT + 1)).await??;
            let (&ready, bytes) = bytes.split_first().context("incomplete pull")?;
            ensure!(ready <= 1 && bytes.is_empty() == first);
            let received = (!first).then(Instant::now);
            let page = if first {
                None
            } else {
                let page = ResultPage::from_helper(bytes).context("invalid crawl report")?;
                if let Archive::Unconfirmed(receiver) = &page.visit.archive {
                    peer.verify(
                        &receipt(
                            self.endpoint.id(),
                            receiver.id,
                            page.visit.id.context("no visit ID")?,
                        ),
                        &page
                            .visit
                            .permission
                            .context("missing receipt permission")?,
                    )?;
                }
                #[cfg(test)]
                self.reports.lock().unwrap().push((
                    peer,
                    bytes.len() + 1,
                    bytes.len() - bytes.iter().position(|&b| b == b'\n').unwrap() - 1,
                ));
                Some(page)
            };
            let (reply, job) = oneshot::channel();
            pulls
                .send(Pull {
                    peer,
                    page,
                    ready: ready == 1,
                    received,
                    reply,
                })
                .await
                .map_err(|_| anyhow::anyhow!("crawl over"))?;
            let next = job.await?;
            timeout(HANDSHAKE, send(&mut tx, &next)).await??;
            if next.is_none() {
                break;
            }
            first = false;
        }
        Ok(())
    }

    pub(super) async fn help(
        &self,
        conn: &Connection,
        tx: &mut SendStream,
        host: String,
    ) -> Result<()> {
        let permit = self.fetching.try_lock();
        let helper = self.helper.get().context("fetcher not running")?;
        let store = self
            .writer
            .get()
            .and_then(std::sync::Weak::upgrade)
            .context("store closed")?;
        let ready = || self.can_help() && !store.is_broken() && helper.ready(&host);
        if permit.is_err() || !ready() {
            #[cfg(test)]
            self.reached_gate.notify_one();
            send(tx, &Reply::Refused).await?;
            timeout(HANDSHAKE, tx.stopped()).await??;
            return Ok(());
        }
        let indexing = store.indexing().context("peer not running")?;
        send(tx, &Reply::Ready).await?;
        let mut previous = Vec::new();
        loop {
            let willing = ready();
            let wait = if previous.is_empty() {
                HANDSHAKE
            } else {
                SILENCE
            };
            let next = timeout(wait, async {
                let (mut tx, mut rx) = conn.open_bi().await?;
                tx.write_all(&[u8::from(willing)]).await?;
                tx.write_all(&previous).await?;
                tx.finish()?;
                Ok::<Option<Job>, anyhow::Error>(serde_json::from_slice(
                    &rx.read_to_end(MAX_METADATA).await?,
                )?)
            })
            .await??;
            let Some(job) = next else { break };
            let actual = site(&job.address).context("no site")?;
            ensure!(willing && ready() && helper.ready(&actual));
            let mut page = helper.fetch(&store, job, indexing.as_ref()).await?;
            if let Archive::Unconfirmed(receiver) = &page.visit.archive {
                page.visit.permission = Some(self.endpoint.secret_key().sign(&receipt(
                    conn.remote_id(),
                    receiver.id,
                    page.visit.id.unwrap(),
                )));
            }
            previous = page.encode()?;
            #[cfg(test)]
            {
                if let Some(edit) = self.edit_report.get() {
                    edit(&mut previous);
                }
                self.reached_gate.notify_one();
                drop(self.reply_gate.lock().await);
            }
        }
        Ok(())
    }

    pub(super) async fn check_for(
        &self,
        starter: EndpointId,
        site: String,
        id: [u8; 32],
        fetcher: EndpointId,
        permission: Signature,
    ) -> Result<Reply> {
        fetcher.verify(&receipt(starter, self.endpoint.id(), id), &permission)?;
        self.confirm(fetcher, site, id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_processing_reduces_admission_even_with_spare_memory() {
        let mut load = Load::default();
        let mut resources = Offer::default();
        assert_eq!(load.capacity(&resources), 0);
        resources.memory_bytes = Some(30 * REPORT_MEMORY);
        assert_eq!(load.capacity(&resources), 0);
        resources.cpu_millicores = Some(500);
        load.processed(Duration::from_millis(10));
        assert_eq!(load.capacity(&resources), 30);
        load.processed(Duration::from_millis(500));
        assert!(load.capacity(&resources) < 5);
        for _ in 0..15 {
            load.processed(Duration::from_millis(10));
        }
        assert_eq!(load.capacity(&resources), 30);
        resources.memory_bytes = None;
        assert_eq!(load.capacity(&resources), 0);
    }
}
