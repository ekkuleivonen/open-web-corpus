use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use iroh::{
    EndpointId, Signature,
    endpoint::{Connection, SendStream},
};
use owc_control::Offer;
use owc_crawl::{
    CrawlStore,
    archival::{Indexing, Pending},
    work::{Archive, Job, MAX_HELPERS, MAX_LINKS, MAX_REPORT, Pull, ResultPage, SILENCE},
};
use owc_diary::Diary;
use owc_fetcher::{AddressCheck, Fetcher, Lookup, site};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Instant, timeout, timeout_at},
};

use super::{
    ARCHIVE, Limits, Replication, Reply, Request,
    protocol::{HANDSHAKE, MAX_METADATA, send},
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

impl Replication {
    pub(crate) fn enable_crawling<L: Lookup, C: AddressCheck>(
        &self,
        fetcher: Arc<Fetcher<L, C>>,
        diary: Diary,
    ) {
        assert!(self.helper.set(Box::new(Local { fetcher, diary })).is_ok());
    }

    pub(super) fn helpers(&self) -> Vec<EndpointId> {
        self.neighbours
            .lock()
            .unwrap()
            .offers()
            .into_iter()
            .filter_map(|(id, offer)| willing(&offer).then_some(id))
            .collect()
    }

    fn crawl_allowance(&self, limits: &Limits) -> u64 {
        #[cfg(test)]
        if let Some(memory) = self.crawl_memory.get() {
            return limits.share_of(Some(*memory));
        }
        limits.memory_allowance()
    }

    fn can_help(&self) -> bool {
        Limits::read(&self.dir).is_ok_and(|limits| {
            let minimum = owc_store::SignedCapture::space_for(1, 0).unwrap();
            limits.allows_fetch(FETCH_MEMORY)
                && self.crawl_allowance(&limits) >= FETCH_MEMORY
                && (self.admits(ARCHIVE, minimum)
                    || self.preferred(self.endpoint.id(), minimum).is_some())
        })
    }

    pub(super) async fn share(
        &self,
        peer: EndpointId,
        site: String,
        pulls: mpsc::Sender<Pull>,
    ) -> Result<()> {
        let _permit = self.replies.try_acquire()?;
        let allowance = self.crawl_allowance(&Limits::read(&self.dir).map_err(anyhow::Error::msg)?);
        let busy = MAX_HELPERS - self.replies.available_permits();
        ensure!(allowance >= (busy * (3 * MAX_REPORT + MAX_LINKS)) as u64);
        let (conn, mut rx) = self.begin(peer.into(), &Request::CrawlV1(site)).await?;
        ensure!(matches!(
            serde_json::from_slice(&timeout(HANDSHAKE, rx.read_to_end(256)).await??)?,
            Reply::Ready
        ));
        let mut first = true;
        loop {
            let wait = if first { HANDSHAKE } else { SILENCE };
            let deadline = Instant::now() + wait;
            let (mut tx, mut rx) = timeout_at(deadline, conn.accept_bi()).await??;
            let bytes = timeout_at(deadline, rx.read_to_end(MAX_REPORT + 1)).await??;
            let (&ready, bytes) = bytes.split_first().context("incomplete pull")?;
            ensure!(ready <= 1 && bytes.is_empty() == first);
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
