use std::{
    cmp::Reverse,
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex, Weak},
    time::Instant,
};

use anyhow::{Result, ensure};
use iroh::{EndpointAddr, EndpointId};
use owc_crawl::archival::{Indexing, WriteResult};
use owc_logs::{Line, Logs};
use owc_store::{Part, SignedCapture, hex};
use tokio::{sync::OnceCell, time::timeout};
use url::Url;

use super::{
    INDEX, Replication, Reply, Reservation, Servers,
    capture::Live,
    maintain::{Offers, willing},
    parsed::{BranchChanged, Operation, WriterHeads},
    protocol::HANDSHAKE,
};
use crate::discovery::Discovery;

const ATTEMPTS: usize = 3;
const IN_FLIGHT: usize = 32;

pub(super) struct Crawl {
    peer: Arc<Discovery>,
    choices: Arc<Choices>,
}

impl Crawl {
    pub fn new(peer: Arc<Discovery>) -> Self {
        Self {
            peer,
            choices: Arc::default(),
        }
    }
}

type Lookup = OnceCell<WriterHeads>;

#[derive(Default)]
pub(super) struct Choices {
    ranges: Mutex<BTreeMap<String, EndpointId>>,
    looking: Mutex<BTreeMap<String, Weak<Lookup>>>,
}

impl Choices {
    fn discovery(&self, site: &str) -> Arc<Lookup> {
        let mut looking = self.looking.lock().unwrap();
        if let Some(cell) = looking.get(site).and_then(Weak::upgrade) {
            return cell;
        }
        looking.retain(|_, cell| cell.strong_count() != 0);
        let cell = Arc::default();
        looking.insert(site.into(), Arc::downgrade(&cell));
        cell
    }

    fn choose(&self, range: &str, candidates: &[EndpointAddr]) -> Option<EndpointAddr> {
        let mut choices = self.ranges.lock().unwrap();
        if let Some(id) = choices.get(range)
            && let Some(addr) = candidates.iter().find(|a| a.id == *id)
        {
            return Some(addr.clone());
        }
        let first = candidates.first()?;
        if choices.len() >= 1024 {
            choices.pop_first();
        }
        choices.insert(range.to_owned(), first.id);
        Some(first.clone())
    }

    fn refused(&self, range: &str, peer: EndpointId) {
        let mut choices = self.ranges.lock().unwrap();
        if choices.get(range) == Some(&peer) {
            choices.remove(range);
        }
    }
}

fn line(capture: &SignedCapture) -> Line {
    Line::new("index")
        .text("crawl", &capture.record().crawl)
        .text("capture_id", hex(&capture.id()))
        .number("parser", u64::from(owc_parse::PARSER_VERSION))
}

fn report(
    logs: &Logs,
    capture: &SignedCapture,
    peer: Option<EndpointId>,
    outcome: WriteResult,
    started: Instant,
) {
    let mut line = line(capture).took(started.elapsed());
    if let Some(peer) = peer {
        line = line.text("peer", peer);
    }
    logs.write(match outcome {
        WriteResult::Confirmed => line.text("outcome", "accepted"),
        WriteResult::Unconfirmed => line.text("outcome", "unconfirmed"),
        WriteResult::Failed(problem) => line.text("outcome", "pending").text("problem", problem),
    });
}

pub(super) async fn awaiting_receipt<T>(
    logs: Option<&Logs>,
    capture: &SignedCapture,
    peer: EndpointId,
    work: impl Future<Output = T>,
) -> T {
    struct Pending<'a> {
        logs: Option<&'a Logs>,
        capture: &'a SignedCapture,
        peer: EndpointId,
        started: Instant,
    }

    impl Drop for Pending<'_> {
        fn drop(&mut self) {
            if let Some(logs) = self.logs {
                report(
                    logs,
                    self.capture,
                    Some(self.peer),
                    WriteResult::Unconfirmed,
                    self.started,
                );
            }
        }
    }

    let mut pending = Pending {
        logs,
        capture,
        peer,
        started: Instant::now(),
    };
    let result = work.await;
    pending.logs = None;
    result
}

impl Indexing for Crawl {
    fn submit(&self, capture: SignedCapture, logs: &Logs) {
        let started = Instant::now();
        let service = self.peer.replication.clone();
        let live = Live::new(&capture);
        let Ok(space) = live.space(capture.encoded().len(), capture.body().len()) else {
            return report(
                logs,
                &capture,
                None,
                WriteResult::Failed("visit exceeds live transfer limit"),
                started,
            );
        };
        let mut jobs = self.peer.indexing.lock().unwrap();
        while jobs.try_join_next().is_some() {}
        let permit = service
            .live_bytes
            .clone()
            .try_acquire_many_owned(space as u32);
        let Some(permit) = permit.ok().filter(|_| jobs.len() < IN_FLIGHT) else {
            return report(
                logs,
                &capture,
                None,
                WriteResult::Failed("live queue full"),
                started,
            );
        };
        let choices = self.choices.clone();
        let logs = logs.clone();
        logs.write(line(&capture).text("outcome", "pending"));
        jobs.spawn(async move {
            let _permit = permit;
            let (peer, result) = service
                .index_visit(&choices, &capture, live, space, &logs)
                .await;
            report(&logs, &capture, peer, result, started);
        });
    }
}

pub(super) fn accept(
    dir: &Path,
    writer: &owc_crawl::CrawlStore,
    site: &str,
    capture: &SignedCapture,
    space: Reservation,
    yield_to: Option<&tokio::sync::Mutex<()>>,
) -> Result<Reply> {
    let plan = writer.with_store(|store| store.plan_rows(&Part::whole_site(site), capture));
    let Ok(rows) = plan.prepare() else {
        return Ok(Reply::Refused);
    };
    let _commit = yield_to.map(|live| live.try_lock()).transpose()?;
    writer.with_store(|store| {
        if !space.fits_capture(dir, INDEX) {
            return Ok(Reply::Refused);
        }
        match store.commit_rows(rows) {
            Ok(kept) => {
                space.commit(kept.input_bytes);
                Ok(Reply::Accepted(kept.capture_id))
            }
            Err(error) if store.unconfirmed() || error.kind() == std::io::ErrorKind::WouldBlock => {
                Err(error.into())
            }
            Err(_) => Ok(Reply::Refused),
        }
    })
}

#[derive(Clone, Copy)]
pub(super) enum Source<'a> {
    Fetcher(&'a Logs),
    Sealed,
}

impl<'a> Source<'a> {
    pub(super) fn logs(self) -> Option<&'a Logs> {
        match self {
            Self::Fetcher(logs) => Some(logs),
            Self::Sealed => None,
        }
    }
}

pub(super) struct Placement<'a> {
    pub site: &'a str,
    pub writers: Vec<(String, EndpointAddr)>,
    pub indexes: &'a [EndpointAddr],
    pub owner: Option<EndpointId>,
    pub source: Source<'a>,
}

#[derive(Clone, Copy)]
pub(super) struct Delivery<'a> {
    pub job: Live,
    pub source: Source<'a>,
}

impl Replication {
    pub(super) async fn assign(&self, job: Live, capture: &SignedCapture) -> Result<()> {
        let writer = self.endpoint.id();
        let slot = iroh_blobs::Hash::new(capture.encoded());
        let mut budget = super::protocol::MAX_METADATA;
        let mut stored = false;
        for id in job.indexes.into_iter().flatten() {
            let op = Operation::Assign(job.parser, slot);
            match self.exchange_parsed(id.into(), op, &mut budget).await? {
                Reply::Published => stored = true,
                Reply::Writers(prior) if prior.as_slice() == [None] => (),
                Reply::Writers(prior) if prior.as_slice() == [Some(writer)] => stored = true,
                _ => anyhow::bail!("could not confirm the writer"),
            }
        }
        ensure!(stored, "no space for index placement");
        Ok(())
    }

    pub(super) fn offered_roots(&self, offers: &Offers) -> Servers {
        let own = self.endpoint.id();
        let mut roots = self.roots();
        if roots.keys().all(|id| *id == own) {
            for (id, offer) in offers {
                if offer.offered_roles.iter().any(|role| role == INDEX) {
                    roots.entry(*id).or_insert_with(|| (*id).into());
                }
            }
        }
        super::routes::bounded(own, roots)
    }

    fn writer_roots(&self, offers: &Offers) -> Servers {
        let mut roots = self.offered_roots(offers);
        if roots.keys().all(|id| *id == self.endpoint.id()) {
            for id in self.neighbours.lock().unwrap().unheard() {
                roots.entry(id).or_insert_with(|| id.into());
            }
            if let Some(addr) = &self.inviter
                && !offers.contains_key(&addr.id)
            {
                roots.insert(addr.id, addr.clone());
            }
        }
        roots
    }

    fn candidates(
        &self,
        placement: &Placement<'_>,
        space: u64,
    ) -> (String, usize, Vec<EndpointAddr>) {
        let own = self.endpoint.id();
        let offers = self.neighbours.lock().unwrap().offers();
        let writers = &placement.writers;
        let mut candidates = BTreeMap::new();
        if self.admits(INDEX, space) {
            candidates.insert(own, own.into());
        }
        for (id, offer) in &offers {
            if willing(offer, INDEX, space)
                && offer.memory_bytes.is_none_or(|n| n >= space)
                && offer.cpu_millicores != Some(0)
            {
                candidates.insert(*id, (*id).into());
            }
        }
        for (_, addr) in writers {
            if candidates.contains_key(&addr.id)
                || (addr.id != own && !offers.contains_key(&addr.id))
            {
                candidates.insert(addr.id, addr.clone());
            }
        }
        if let Some(owner) = placement.owner {
            candidates.retain(|id, _| *id == owner);
            if owner != own && !offers.contains_key(&owner) {
                candidates.entry(owner).or_insert_with(|| owner.into());
            }
        }
        let reliable = self.reliable.lock().unwrap();
        let unreachable = self.unreachable.lock().unwrap();
        let mut candidates: Vec<_> = candidates
            .into_values()
            .filter(|a| !unreachable.contains(&a.id))
            .collect();
        let matching = |addr: &EndpointAddr| writers.iter().any(|(_, a)| a.id == addr.id);
        candidates.sort_by_key(|addr| {
            (
                !matching(addr),
                addr.id != own,
                !reliable.contains(&addr.id),
                Reverse(offers.get(&addr.id).and_then(|o| o.disk_bytes)),
            )
        });
        let (range, preferred) = match writers.first() {
            Some((id, _)) => (id.clone(), candidates.partition_point(matching)),
            None => (placement.site.into(), candidates.len()),
        };
        (range, preferred, candidates)
    }

    pub(super) async fn index_visit(
        &self,
        choices: &Choices,
        capture: &SignedCapture,
        live: Live,
        space: u64,
        logs: &Logs,
    ) -> (Option<EndpointId>, WriteResult) {
        let url = &capture.record().url;
        let Some(site) = Url::parse(url).ok().and_then(|url| owc_fetcher::site(&url)) else {
            return (None, WriteResult::Failed("no site for live indexing"));
        };
        let offers = self.neighbours.lock().unwrap().offers();
        let roots = self.writer_roots(&offers);
        if roots.is_empty() {
            return (None, WriteResult::Failed("no willing index writer"));
        }
        let lookup = async {
            let cell = choices.discovery(&site);
            let heads = cell
                .get_or_try_init(|| self.writer_heads(&site, roots.clone(), false))
                .await
                .map_err(|_| "parsed head lookup unavailable")?;
            match heads.writers(self, url).await {
                Ok(writers) => Ok((writers, heads.indexes.clone())),
                Err(error) => {
                    let Some(BranchChanged(remaining)) = error.downcast_ref() else {
                        return Err("parsed branch lookup unavailable");
                    };
                    let fresh = self
                        .read_heads(&site, roots, false, *remaining)
                        .await
                        .map_err(|_| "fresh parsed head unavailable")?;
                    let writers = fresh.writers(self, url).await.map_err(|error| {
                        if error.is::<BranchChanged>() {
                            "parsed branch digest mismatch after fresh lookup"
                        } else {
                            "fresh parsed branch unavailable"
                        }
                    })?;
                    Ok((writers, fresh.indexes))
                }
            }
        };
        let (writers, indexes) = match timeout(HANDSHAKE * 2, lookup).await {
            Ok(Ok(found)) => found,
            Ok(Err(reason)) => return (None, WriteResult::Failed(reason)),
            Err(_) => return (None, WriteResult::Failed("parsed lookup timed out")),
        };
        let placement = Placement {
            site: &site,
            writers,
            indexes: &indexes,
            owner: None,
            source: Source::Fetcher(logs),
        };
        self.place_visit(choices, capture, live, space, placement)
            .await
    }

    pub(super) async fn place_visit(
        &self,
        choices: &Choices,
        capture: &SignedCapture,
        live: Live,
        space: u64,
        placement: Placement<'_>,
    ) -> (Option<EndpointId>, WriteResult) {
        let (range, mut preferred, mut candidates) = self.candidates(&placement, space);
        let delivery = Delivery {
            job: live.with_indexes(placement.indexes),
            source: placement.source,
        };
        let mut last = (None, WriteResult::Failed("no willing index writer"));
        for _ in 0..ATTEMPTS {
            let next = choices
                .choose(&range, &candidates[..preferred])
                .or_else(|| candidates.first().cloned());
            let Some(addr) = next else {
                break;
            };
            let id = addr.id;
            #[cfg(test)]
            self.attempts.lock().unwrap().push(id);
            let outcome = if id == self.endpoint.id() {
                let repair = matches!(placement.source, Source::Sealed);
                match self.admit_transfer(INDEX, space, repair).await {
                    Some((_guard, writer, space)) => {
                        let dir = self.dir.clone();
                        let signed = capture.clone();
                        let site = placement.site.to_owned();
                        if self.assign(delivery.job, capture).await.is_err() {
                            return (Some(id), WriteResult::Failed("index placement unresolved"));
                        }
                        let yield_to = repair.then(|| self.live_write.clone());
                        let saving = tokio::task::spawn_blocking(move || {
                            accept(&dir, &writer, &site, &signed, space, yield_to.as_deref())
                        });
                        match awaiting_receipt(placement.source.logs(), capture, id, saving).await {
                            Ok(Ok(Reply::Accepted(_))) => WriteResult::Confirmed,
                            Err(_) | Ok(Err(_)) => WriteResult::Unconfirmed,
                            _ => WriteResult::Failed("local writer refused the visit"),
                        }
                    }
                    None => WriteResult::Failed("local writer unavailable"),
                }
            } else {
                self.deliver(addr, capture, Some(delivery)).await
            };
            last = (Some(id), outcome);
            if !matches!(outcome, WriteResult::Failed(_)) {
                break;
            }
            choices.refused(&range, id);
            preferred = preferred.saturating_sub(1);
            candidates.retain(|addr| addr.id != id);
        }
        last
    }
}
