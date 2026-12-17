use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use iroh::{
    EndpointAddr, EndpointId, Signature,
    endpoint::{Connection, SendStream},
};
use owc_control::Contribution;
use owc_crawl::{
    CrawlStore,
    archival::{Fetchers, Indexing, Invitation, Pending},
    work::{Archive, Job, MAX_LINKS, MAX_REPORT, Pull, ResultPage, SILENCE},
};
use owc_fetcher::{AddressCheck, Fetcher, Lookup, site};
use owc_logs::Logs;
use rand::seq::IteratorRandom;
use tokio::{
    sync::{OwnedSemaphorePermit, mpsc, oneshot},
    time::{Instant, timeout, timeout_at},
};

use super::{
    ARCHIVE, Limits, Replication, Reply, Session,
    protocol::{HANDSHAKE, MAX_METADATA, send},
    recommend::Search,
};

pub(super) const ROLE: &str = "compute:crawl";
const FETCH_MEMORY: u64 = (1 << 30) + (128 << 20);

pub(super) trait Helper: Send + Sync {
    fn logs(&self) -> &Logs;
    fn ready(&self, site: &str) -> bool;
    fn borrow<'a>(
        &'a self,
        store: &'a CrawlStore,
        job: Job,
    ) -> Pending<'a, Result<super::keeper::Visit>>;
    fn fetch<'a>(
        &'a self,
        store: &'a CrawlStore,
        job: Job,
        indexing: &'a dyn Indexing,
    ) -> Pending<'a, Result<ResultPage>>;
}

struct Local<L, C> {
    fetcher: Arc<Fetcher<L, C>>,
    logs: Logs,
}

impl<L: Lookup, C: AddressCheck> Helper for Local<L, C> {
    fn logs(&self) -> &Logs {
        &self.logs
    }
    fn ready(&self, site: &str) -> bool {
        self.fetcher.ready(site)
    }
    fn borrow<'a>(
        &'a self,
        store: &'a CrawlStore,
        job: Job,
    ) -> Pending<'a, Result<super::keeper::Visit>> {
        Box::pin(store.borrow(&self.fetcher, job, &self.logs))
    }
    fn fetch<'a>(
        &'a self,
        store: &'a CrawlStore,
        job: Job,
        indexing: &'a dyn Indexing,
    ) -> Pending<'a, Result<ResultPage>> {
        Box::pin(store.help(&self.fetcher, job, &self.logs, indexing))
    }
}

pub(super) fn willing(contribution: &Contribution) -> bool {
    contribution.roles.iter().any(|s| s == ROLE)
        && contribution.cpu_millicores.is_some_and(|n| n > 0)
        && contribution.memory_bytes.is_some_and(|n| n >= FETCH_MEMORY)
}

fn receipt(starter: EndpointId, receiver: EndpointId, id: [u8; 32]) -> Vec<u8> {
    serde_json::to_vec(&("owc:check-crawl-write:v1", starter, receiver, id)).unwrap()
}

const REPORT_MEMORY: u64 = (3 * MAX_REPORT + MAX_LINKS) as u64;

#[derive(Default)]
pub(super) struct Load {
    pub(super) active: BTreeMap<EndpointId, u64>,
    next_team: u64,
    waiting: BTreeSet<u64>,
    pub(super) processing: Option<Duration>,
    sample: Option<(Instant, Contribution)>,
    #[cfg(test)]
    pub(super) invitations: Vec<EndpointId>,
    #[cfg(test)]
    pub(super) peak: usize,
    #[cfg(test)]
    pub(super) next_decode: Option<Duration>,
}

impl Load {
    fn allowance(&mut self, service: &Replication) -> usize {
        let now = Instant::now();
        if self.sample.as_ref().is_none_or(|(at, _)| *at <= now) {
            self.sample = Some((now + Duration::from_millis(250), service.capacity()));
        }
        let capacity = self.capacity(&self.sample.as_ref().unwrap().1);
        if self.waiting.is_empty() || capacity <= self.active.len() {
            return capacity;
        }
        let free = service
            .neighbours
            .lock()
            .unwrap()
            .candidates(ROLE)
            .filter(|c| willing(&c.contribution) && !self.active.contains_key(&c.addr.id))
            .count();
        capacity.min(self.active.len() + free)
    }

    fn capacity(&self, contribution: &Contribution) -> usize {
        let (Some(cpu), Some(memory)) = (contribution.cpu_millicores, contribution.memory_bytes)
        else {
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
    id: u64,
    service: Arc<Replication>,
    site: String,
    pulls: mpsc::Sender<Pull>,
    search: Search,
    short: bool,
    paused: bool,
}

impl Drop for Team {
    fn drop(&mut self) {
        self.service
            .load
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .waiting
            .remove(&self.id);
    }
}

impl Fetchers for Team {
    fn recruit(
        &mut self,
        wanted: usize,
        eligible: &mut dyn FnMut(&EndpointId) -> bool,
    ) -> Vec<Invitation> {
        let service = &self.service;
        self.short = false;
        self.paused = false;
        let mut load = service.load.lock().unwrap();
        load.waiting.remove(&self.id);
        if service.keep.is_some()
            || wanted == 0
            || service
                .neighbours
                .lock()
                .unwrap()
                .contacts()
                .next()
                .is_none()
        {
            return Vec::new();
        }
        let capacity = load.allowance(service);
        let has_help = load.active.values().any(|&team| team == self.id);
        let reserved = if has_help { load.waiting.len() } else { 0 };
        let mut left = wanted.min(capacity.saturating_sub(load.active.len() + reserved));
        if left == 0 {
            if !has_help
                && capacity > 0
                && service
                    .neighbours
                    .lock()
                    .unwrap()
                    .candidates(ROLE)
                    .any(|c| willing(&c.contribution) && eligible(&c.addr.id))
            {
                load.waiting.insert(self.id);
            }
            self.paused = true;
            return Vec::new();
        }
        let mut invites: Vec<Invitation> = Vec::new();
        let mut busy = false;
        let candidates = service
            .neighbours
            .lock()
            .unwrap()
            .candidates(ROLE)
            .filter(|c| {
                c.addr.id != service.endpoint.id()
                    && willing(&c.contribution)
                    && eligible(&c.addr.id)
            })
            .filter(|c| {
                let occupied = load.active.contains_key(&c.addr.id);
                busy |= occupied;
                !occupied
            })
            .sample(
                &mut rand::rng(),
                left.min(service.dials.available_permits()),
            );
        for candidate in candidates {
            let peer = candidate.addr.id;
            let Ok(dial) = service.dials.clone().try_acquire_owned() else {
                break;
            };
            load.active.insert(peer, self.id);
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
        if !has_help && busy && invites.is_empty() {
            load.waiting.insert(self.id);
        }
        self.short = left > 0;
        self.paused =
            invites.len() < wanted && (busy || left == 0 || service.dials.available_permits() == 0);
        invites
    }

    fn discovery(&mut self) -> Pending<'_, ()> {
        Box::pin(async {
            if self.search.step(&self.service, ROLE, self.short).await {
                return;
            }
            if self.paused {
                tokio::time::sleep(Duration::from_secs(1)).await;
            } else {
                std::future::pending().await
            }
        })
    }

    fn can_assign(&self, processing: Option<Duration>) -> bool {
        let mut load = self.service.load.lock().unwrap();
        if let Some(elapsed) = processing {
            load.processed(elapsed);
        }
        let capacity = load.allowance(&self.service);
        load.active.len() <= capacity
            && (processing.is_none()
                || load.active.len() + load.waiting.len() <= capacity
                || load
                    .active
                    .values()
                    .filter(|&&team| team == self.id)
                    .count()
                    <= 1)
    }
}

impl Replication {
    pub(crate) fn enable_crawling<L: Lookup, C: AddressCheck>(
        &self,
        fetcher: Arc<Fetcher<L, C>>,
        logs: Logs,
    ) {
        assert!(self.helper.set(Box::new(Local { fetcher, logs })).is_ok());
    }

    pub(super) fn fetchers(
        self: &Arc<Self>,
        site: &str,
        pulls: mpsc::Sender<Pull>,
    ) -> Box<dyn Fetchers> {
        let mut load = self.load.lock().unwrap();
        load.next_team += 1;
        Box::new(Team {
            id: load.next_team,
            service: self.clone(),
            site: site.into(),
            pulls,
            search: Search::default(),
            short: false,
            paused: false,
        })
    }

    pub(super) fn capacity(&self) -> Contribution {
        self.local_contribution(&Limits::read(&self.dir), None)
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
        let (conn, mut rx) = self.begin(addr, &Session::CrawlV1(site)).await?;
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
                if let Archive::Unconfirmed(receiver) = &page.capture.archive {
                    peer.verify(
                        &receipt(
                            self.endpoint.id(),
                            receiver.id,
                            page.capture.id.context("no capture ID")?,
                        ),
                        &page
                            .capture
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
            let decode = received.map(|at| at.elapsed());
            #[cfg(test)]
            let decode =
                decode.map(|time| self.load.lock().unwrap().next_decode.take().unwrap_or(time));
            let (reply, job) = oneshot::channel();
            pulls
                .send(Pull {
                    peer,
                    page,
                    ready: ready == 1,
                    decode,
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
            if let Archive::Unconfirmed(receiver) = &page.capture.archive {
                page.capture.permission = Some(self.endpoint.secret_key().sign(&receipt(
                    conn.remote_id(),
                    receiver.id,
                    page.capture.id.unwrap(),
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
        let mut resources = Contribution::default();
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
