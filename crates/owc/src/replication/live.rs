use std::{
    cmp::Reverse,
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex, Weak},
    time::Instant,
};

use anyhow::{Context, Result};
use iroh::{EndpointAddr, EndpointId};
use owc_crawl::archival::{Indexing, WriteResult};
use owc_diary::{Diary, Line};
use owc_store::{Part, SignedCapture, hex};
use tokio::{sync::OnceCell, time::timeout};
use url::Url;

use super::{
    INDEX, Replication, Reply, Reservation, capture::Live, maintain::willing, parsed::WriterHeads,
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

type Lookup = OnceCell<Option<WriterHeads>>;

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
    diary: &Diary,
    capture: &SignedCapture,
    peer: Option<EndpointId>,
    outcome: WriteResult,
    started: Instant,
) {
    let mut line = line(capture).took(started.elapsed());
    if let Some(peer) = peer {
        line = line.text("peer", peer);
    }
    diary.write(match outcome {
        WriteResult::Confirmed => line.text("outcome", "accepted"),
        WriteResult::Unconfirmed => line.text("outcome", "unconfirmed"),
        WriteResult::Failed(problem) => line.text("outcome", "pending").text("problem", problem),
    });
}

pub(super) async fn awaiting_receipt<T>(
    diary: Option<&Diary>,
    capture: &SignedCapture,
    peer: EndpointId,
    work: impl Future<Output = T>,
) -> T {
    struct Pending<'a> {
        diary: Option<&'a Diary>,
        capture: &'a SignedCapture,
        peer: EndpointId,
        started: Instant,
    }

    impl Drop for Pending<'_> {
        fn drop(&mut self) {
            if let Some(diary) = self.diary {
                report(
                    diary,
                    self.capture,
                    Some(self.peer),
                    WriteResult::Unconfirmed,
                    self.started,
                );
            }
        }
    }

    let mut pending = Pending {
        diary,
        capture,
        peer,
        started: Instant::now(),
    };
    let result = work.await;
    pending.diary = None;
    result
}

impl Indexing for Crawl {
    fn submit(&self, capture: SignedCapture, diary: &Diary) {
        let started = Instant::now();
        let service = self.peer.replication.clone();
        let live = Live::new(&capture);
        let Ok(space) = live.space(capture.encoded().len(), capture.body().len()) else {
            return report(
                diary,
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
                diary,
                &capture,
                None,
                WriteResult::Failed("live queue full"),
                started,
            );
        };
        let choices = self.choices.clone();
        let diary = diary.clone();
        diary.write(line(&capture).text("outcome", "pending"));
        jobs.spawn(async move {
            let _permit = permit;
            let (peer, result) = service
                .index_visit(&choices, &capture, live, space, &diary)
                .await;
            report(&diary, &capture, peer, result, started);
        });
    }
}

pub(super) fn accept(
    dir: &Path,
    writer: &owc_crawl::CrawlStore,
    site: &str,
    capture: &SignedCapture,
    space: Reservation,
) -> Result<Reply> {
    let plan = writer.with_store(|store| store.plan_rows(&Part::whole_site(site), capture));
    let Ok(rows) = plan.prepare() else {
        return Ok(Reply::Refused);
    };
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

impl Replication {
    async fn candidates(
        &self,
        choices: &Choices,
        site: &str,
        url: &str,
        space: u64,
    ) -> Result<(String, usize, Vec<EndpointAddr>)> {
        let own = self.endpoint.id();
        let offers = self.neighbours.lock().unwrap().offers();
        let mut roots = self.roots();
        if roots.keys().all(|id| *id == own) {
            for (id, offer) in &offers {
                if offer.offered_roles.iter().any(|role| role == INDEX) {
                    roots.entry(*id).or_insert_with(|| (*id).into());
                }
            }
        }
        if roots.keys().all(|id| *id == own) {
            for id in self.neighbours.lock().unwrap().unheard() {
                roots.entry(id).or_insert_with(|| id.into());
            }
            if let Some(addr) = &self.inviter
                && !offers.contains_key(&addr.id)
            {
                roots.insert(addr.id, addr.clone());
            }
        }
        let writers = if roots.is_empty() {
            Vec::new()
        } else {
            let cell = choices.discovery(site);
            let heads = cell
                .get_or_init(|| async { self.writer_heads(site, roots).await.ok() })
                .await
                .as_ref()
                .context("parsed lookup unavailable")?;
            heads.writers(self, url).await?
        };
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
        for (_, addr) in &writers {
            if candidates.contains_key(&addr.id)
                || (addr.id != own && !offers.contains_key(&addr.id))
            {
                candidates.insert(addr.id, addr.clone());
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
            None => (site.into(), candidates.len()),
        };
        Ok((range, preferred, candidates))
    }

    pub(super) async fn index_visit(
        &self,
        choices: &Choices,
        capture: &SignedCapture,
        live: Live,
        space: u64,
        diary: &Diary,
    ) -> (Option<EndpointId>, WriteResult) {
        let url = &capture.record().url;
        let Some(site) = Url::parse(url).ok().and_then(|url| owc_fetcher::site(&url)) else {
            return (None, WriteResult::Failed("no site for live indexing"));
        };
        let Ok(Ok((range, mut preferred, mut candidates))) =
            timeout(HANDSHAKE * 2, self.candidates(choices, &site, url, space)).await
        else {
            return (None, WriteResult::Failed("parsed lookup unavailable"));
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
                match self.admit(INDEX, space).await {
                    Some((_guard, writer, space)) => {
                        let dir = self.dir.clone();
                        let signed = capture.clone();
                        let site = site.clone();
                        let saving = tokio::task::spawn_blocking(move || {
                            accept(&dir, &writer, &site, &signed, space)
                        });
                        match awaiting_receipt(Some(diary), capture, id, saving).await {
                            Ok(Ok(Reply::Accepted(_))) => WriteResult::Confirmed,
                            Err(_) | Ok(Err(_)) => WriteResult::Unconfirmed,
                            _ => WriteResult::Failed("local writer refused the visit"),
                        }
                    }
                    None => WriteResult::Failed("local writer unavailable"),
                }
            } else {
                self.deliver(addr, capture, Some((live, diary))).await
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
