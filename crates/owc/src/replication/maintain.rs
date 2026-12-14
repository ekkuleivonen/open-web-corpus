use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use futures::{StreamExt, stream};
use owc_control::{ArchiveStatus, Offer};
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior, interval};

use super::*;

pub(super) type Offers = BTreeMap<EndpointId, Offer>;

pub(super) fn willing(offer: &Offer, role: &str, bytes: u64) -> bool {
    offer.offered_roles.iter().any(|s| s == role)
        && offer.disk_bytes.is_some_and(|space| space >= bytes)
}

pub(super) struct Check {
    pub(super) live: usize,
    pub(super) reachable: usize,
    pub(super) stored: usize,
    at: Instant,
    protected: Option<bool>,
    pub(super) offline: u64,
}

#[derive(Default)]
struct Round {
    now: u64,
    ready: Vec<(Segment, Servers)>,
}

#[derive(Default)]
pub(super) struct Progress {
    pub(super) count: Option<u64>,
    pub(super) covered: Option<u64>,
    checks: BTreeMap<Segment, Check>,
    published: BTreeMap<Segment, (Hash, u64)>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(untagged)]
pub(super) enum Work<'a> {
    Crawl(&'a records::Signed),
    Archive(Segment),
    Parsed(parsed::PartKey),
}

impl Work<'_> {
    fn check(self) -> Request {
        match self {
            Self::Crawl(s) => Request::CheckRecord(Box::new(s.clone())),
            Self::Archive(segment) => Request::Check(segment),
            Self::Parsed(key) => Request::CheckPart(key),
        }
    }

    fn keep(self, size: u64, statements: Statements, servers: &Servers) -> Request {
        match self {
            Self::Crawl(s) => Request::KeepRecord(Box::new(s.clone()), statements),
            Self::Archive(segment) => Request::Keep(segment, size, statements, servers.clone()),
            Self::Parsed(key) => Request::KeepPart(key, statements),
        }
    }
}

impl Replication {
    pub fn status(&self, now: Instant) -> Option<ArchiveStatus> {
        let progress = self.progress.lock().unwrap();
        let mut status = ArchiveStatus {
            open: u64::from(self.open.load(Ordering::Relaxed)),
            unknown: progress.count?,
            ..Default::default()
        };
        for check in progress.checks.values() {
            let age = now.saturating_duration_since(check.at).as_secs();
            if age >= 180 {
                continue;
            }
            status.offline_copies += check.offline;
            if let Some(protected) = check.protected {
                status.unknown -= 1;
                status.protected += u64::from(protected);
                status.under_replicated += u64::from(!protected);
                status.oldest_check_seconds = status.oldest_check_seconds.max(Some(age));
            }
        }
        Some(status)
    }

    pub async fn run(&self, offers: impl Fn() -> Offers) {
        let (next, mut rounds) = watch::channel(Arc::new(Round::default()));
        let publish = async {
            while rounds.changed().await.is_ok() {
                let round = Arc::clone(&rounds.borrow_and_update());
                self.publish_pending(&round).await;
            }
        };
        tokio::join!(
            self.protect(&offers, next),
            publish,
            self.share_parsed(),
            self.protect_records(&offers),
            self.protect_parts(&offers)
        );
    }

    async fn protect(&self, offers: impl Fn() -> Offers, next: watch::Sender<Arc<Round>>) {
        let mut periodic = interval(Duration::from_secs(60));
        periodic.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = periodic.tick() => {}
                _ = self.changed.notified() => {}
            }
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            match self.check_archives(&offers(), now).await {
                Ok(round) => {
                    next.send_replace(Arc::new(round));
                }
                Err(error) => {
                    eprintln!("owc: archive protection: {error:#}");
                    *self.progress.lock().unwrap() = Progress::default();
                }
            }
        }
    }

    pub(super) fn check_index(&self) -> Result<()> {
        if !self.dir.join(index::DATABASE).try_exists()? {
            let mut progress = self.progress.lock().unwrap();
            for file in self.checked.lock().unwrap().values_mut() {
                file.indexed = false;
            }
            progress.covered = None;
            progress.published.clear();
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) async fn maintain(&self, offers: &Offers, now: u64) -> Result<ArchiveStatus> {
        let round = self.check_archives(offers, now).await?;
        self.publish_pending(&round).await;
        Ok(self.status(Instant::now()).unwrap())
    }

    async fn check_archives(&self, offers: &Offers, now: u64) -> Result<Round> {
        let generation = self.generation.load(Ordering::Relaxed);
        let segments = disk::inventory(&self.dir)?;
        self.check_index()?;
        {
            let mut progress = self.progress.lock().unwrap();
            let arrivals = self.generation.load(Ordering::Relaxed) - generation;
            progress.count = Some(segments.len() as u64 + arrivals);
            progress.checks.retain(|id, _| segments.contains_key(id));
            progress.published.retain(|id, _| segments.contains_key(id));
        }
        self.reliable
            .lock()
            .unwrap()
            .retain(|id| offers.contains_key(id));
        self.refresh(offers).await?;
        self.copies.dirty.notify_one();
        self.records_changed.notify_one();
        let mut ready = Vec::new();
        let mut directory = routes::Directory::default();
        let mut covered = true;
        let mut order: Vec<_> = segments.into_iter().rev().collect();
        order.sort_by_key(|(_, has_history)| *has_history);
        for (segment, _) in order {
            let result = self.repair(offers, segment, now, &mut directory).await;
            let indexed = self
                .checked
                .lock()
                .unwrap()
                .get(&segment)
                .is_some_and(|f| f.indexed);
            covered &= indexed && result.is_ok();
            let mut progress = self.progress.lock().unwrap();
            match result {
                Ok((check, servers)) => {
                    if indexed {
                        ready.push((segment, servers));
                    }
                    progress.checks.insert(segment, check);
                }
                Err(error) => {
                    eprintln!("owc: {} {}: {error:#}", segment.day, segment.hash);
                    progress.checks.remove(&segment);
                }
            }
        }
        {
            let mut progress = self.progress.lock().unwrap();
            covered &= progress.count
                == Some(
                    self.checked
                        .lock()
                        .unwrap()
                        .values()
                        .filter(|f| f.indexed)
                        .count() as u64,
                );
            progress.covered = covered.then_some(generation);
        }
        Ok(Round { now, ready })
    }

    async fn publish_pending(&self, round: &Round) {
        let roots = self.book.lock().unwrap().clone();
        if roots.is_empty() || !self.allows(ARCHIVE, 0) {
            return;
        }
        let mut routing = blake3::Hasher::new();
        for id in roots.keys() {
            routing.update(id.as_bytes());
        }
        let mut directory = routes::Directory::default();
        for (segment, servers) in &round.ready {
            let revision = Hash::from(
                routing
                    .clone()
                    .update(&serde_json::to_vec(servers).unwrap())
                    .finalize(),
            );
            let due = self
                .progress
                .lock()
                .unwrap()
                .published
                .get(segment)
                .is_none_or(|(version, at)| {
                    *version != revision || round.now.saturating_sub(*at) >= 3600
                });
            if !due {
                continue;
            }
            match self
                .publish(*segment, &roots, servers, &mut directory)
                .await
            {
                Ok(_) => {
                    self.progress
                        .lock()
                        .unwrap()
                        .published
                        .insert(*segment, (revision, round.now));
                }
                Err(error) => eprintln!("owc: {} visit index: {error:#}", segment.hash),
            }
        }
    }

    async fn sync(
        &self,
        segment: Segment,
        history: &mut History,
        now: u64,
        directory: &mut routes::Directory,
    ) -> Result<Servers> {
        let statements = &mut history.statements;
        let indexes = &mut history.indexes;
        let wait_for_index = !indexes.is_empty()
            && now.saturating_sub(history.index_offline_since.unwrap_or(now))
                < u64::from(self.policy.offline_grace_seconds);
        let book = self.book.lock().unwrap().clone();
        let mut candidates = directory
            .targets(self, Key::HoldersV1(segment).prefix(), &book)
            .await;
        for id in indexes.iter() {
            if !candidates.iter().any(|addr| addr.id == *id) {
                candidates.push(book.get(id).cloned().unwrap_or_else(|| (*id).into()));
            }
        }
        let mut servers = Servers::new();
        for _ in 0..routes::FANOUT {
            let previous = wait_for_index && servers.is_empty();
            let Some(i) = candidates
                .iter()
                .position(|addr| !previous || indexes.contains(&addr.id))
            else {
                break;
            };
            let addr = candidates.remove(i);
            let peer = addr.id;
            let (server, found) = if peer == self.endpoint.id() {
                let Ok(found) = self.index(segment, statements.clone()) else {
                    continue;
                };
                (self.endpoint.addr(), found)
            } else {
                let Ok(Reply::Index(server, found)) = self
                    .ask(addr, Request::Index(segment, statements.clone()))
                    .await
                else {
                    continue;
                };
                if server.id != peer
                    || self.verify(segment, &found).is_err()
                    || !found.contains_key(&self.endpoint.id())
                {
                    continue;
                }
                (server, found)
            };
            servers.insert(peer, server);
            merge(statements, found);
            if servers.len() == INDEX_COPIES {
                break;
            }
        }
        if servers.is_empty() {
            history.index_offline_since.get_or_insert(now);
        } else {
            history.index_offline_since = None;
            self.routes(servers.clone())?;
            *indexes = servers.keys().copied().collect();
        }
        Ok(servers)
    }

    async fn repair(
        &self,
        offers: &Offers,
        segment: Segment,
        now: u64,
        directory: &mut routes::Directory,
    ) -> Result<(Check, Servers)> {
        let own = self.endpoint.id();
        let (_, size) = self.local(segment, true).await?;
        let path = self.history(segment);
        let mut history: History = disk::read(&path)?;
        self.verify(segment, &history.statements)?;
        if history
            .statements
            .get(&own)
            .is_none_or(|s| !s.stored || s.addr != self.endpoint.addr())
        {
            history
                .statements
                .insert(own, self.statement(segment, true));
        }
        let mut servers = self.sync(segment, &mut history, now, directory).await?;
        let (mut check, refresh) = self
            .top_up(
                offers,
                Work::Archive(segment),
                size,
                now,
                &mut history,
                &servers,
            )
            .await?;
        disk::save(&path, &history)?;
        if refresh && !servers.is_empty() {
            servers = self.sync(segment, &mut history, now, directory).await?;
            disk::save(&path, &history)?;
        }
        if servers.is_empty() || !history.statements[&own].stored {
            check.protected = None;
        }
        Ok((check, servers))
    }

    pub(super) async fn top_up(
        &self,
        offers: &Offers,
        work: Work<'_>,
        size: u64,
        now: u64,
        history: &mut History,
        servers: &Servers,
    ) -> Result<(Check, bool)> {
        let own = self.endpoint.id();
        let statements = &mut history.statements;
        let crawl = matches!(work, Work::Crawl(_));
        history.offline.retain(|id, _| {
            statements.get(id).is_some_and(|s| s.stored) || (crawl && history.previous.contains(id))
        });
        let mut live = BTreeSet::from([own]);
        let mut refused = BTreeSet::new();
        let mut waiting = 0;
        let mut refresh = !statements[&own].stored;
        if refresh {
            statements.insert(own, self.statement(work, true));
        }
        let goal = usize::from(self.policy.copies.get());
        let grace = u64::from(self.policy.offline_grace_seconds);
        let mut check: Servers = statements
            .iter()
            .filter(|(id, s)| **id != own && s.stored)
            .map(|(id, s)| (*id, s.addr.clone()))
            .collect();
        if crawl {
            for &id in &history.previous {
                if id != own && !statements.contains_key(&id) {
                    check.insert(id, id.into());
                }
            }
        }
        if check.len().saturating_sub(history.offline.len()) + 1 >= goal {
            check.retain(|id, _| {
                offers.contains_key(id)
                    || history
                        .offline
                        .get(id)
                        .is_none_or(|since| now.saturating_sub(*since) < grace)
            });
        }
        let probes = stream::iter(check)
            .map(|(id, addr)| async move { (id, self.ask(addr, work.check()).await) })
            .buffer_unordered(4);
        tokio::pin!(probes);
        while let Some((id, reply)) = probes.next().await {
            self.reliable.lock().unwrap().remove(&id);
            match reply {
                Ok(Reply::State(reply)) if self.valid(work, id, &reply) => {
                    history.offline.remove(&id);
                    if reply.stored {
                        live.insert(id);
                        self.reliable.lock().unwrap().insert(id);
                    }
                    if !reply.stored
                        || statements
                            .get(&id)
                            .is_none_or(|s| !s.stored || s.addr != reply.addr)
                    {
                        statements.insert(id, reply);
                        refresh = true;
                    }
                }
                Ok(Reply::Superseded(head)) if matches!(work, Work::Parsed(key) if self.newer(key, &head)) =>
                {
                    self.retire(&head)?;
                    anyhow::bail!("retired parsed part")
                }
                Ok(Reply::NewerRecord(new)) if let Work::Crawl(old) = work => {
                    self.retire_record(old, &new)?;
                    anyhow::bail!("superseded crawl")
                }
                Ok(Reply::Stale) if matches!(work, Work::Crawl(_)) => {
                    anyhow::bail!("superseded crawl")
                }
                Ok(Reply::Refused | Reply::Stale | Reply::Superseded(_))
                    if matches!(work, Work::Parsed(_) | Work::Crawl(_)) =>
                {
                    refused.insert(id);
                    history.offline.remove(&id);
                    if crawl {
                        history.previous.remove(&id);
                        statements.remove(&id);
                    }
                }
                _ => {
                    let since = *history.offline.entry(id).or_insert(now);
                    if now.saturating_sub(since) < grace {
                        waiting += 1;
                    }
                }
            }
        }
        let sharing = match work {
            Work::Crawl(s) => self.can_send_record(s),
            Work::Archive(_) => self.allows(ARCHIVE, 0),
            Work::Parsed(_) => self.shares_parts(),
        };
        if live.len() + waiting < goal
            && sharing
            && let Work::Parsed(key) = work
        {
            let alternatives = self.alternatives(key).await?;
            for (id, addr) in alternatives
                .into_iter()
                .filter(|(id, _)| *id != own)
                .take(routes::CONTACTS)
            {
                if !statements.contains_key(&id)
                    && let Ok(Reply::State(receipt)) = self.ask(addr, work.check()).await
                    && receipt.stored
                    && self.valid(work, id, &receipt)
                {
                    live.insert(id);
                    statements.insert(id, receipt);
                    if live.len() + waiting >= goal {
                        break;
                    }
                }
            }
        }
        if live.len() + waiting < goal && sharing {
            if let Work::Archive(segment) = work {
                self.progress.lock().unwrap().checks.remove(&segment);
            }
            let mut available: Vec<_> = offers
                .iter()
                .filter(|(id, offer)| {
                    !live.contains(*id)
                        && !history.offline.contains_key(*id)
                        && !refused.contains(*id)
                        && match work {
                            Work::Crawl(_) => willing(
                                offer,
                                INDEX,
                                if history.previous.contains(*id) {
                                    1
                                } else {
                                    size
                                },
                            ),
                            Work::Archive(_) => willing(offer, ARCHIVE, size),
                            Work::Parsed(_) => {
                                willing(
                                    offer,
                                    INDEX,
                                    if history.previous.contains(*id) {
                                        1
                                    } else {
                                        size
                                    },
                                ) && willing(offer, parsed::SQL, 0)
                                    && offer.cpu_millicores != Some(0)
                                    && offer.memory_bytes.is_none_or(|n| n >= size)
                            }
                        }
                })
                .collect();
            {
                let reliable = self.reliable.lock().unwrap();
                available.sort_by_key(|(id, offer)| {
                    (
                        !matches!(work, Work::Archive(_)) && !history.previous.contains(*id),
                        match work {
                            Work::Crawl(s) => {
                                routes::prefix(blake3::hash(s.summary.crawl.as_bytes()).as_bytes())
                                    ^ routes::prefix(id.as_bytes())
                            }
                            _ => 0,
                        },
                        !reliable.contains(*id),
                        statements.contains_key(*id),
                        Reverse(offer.disk_bytes),
                        **id,
                    )
                });
            }
            if !matches!(work, Work::Archive(_)) {
                available.truncate(routes::FANOUT.max(goal));
            }
            for (&id, _) in available {
                self.reliable.lock().unwrap().remove(&id);
                let result = self
                    .ask(id.into(), work.keep(size, statements.clone(), servers))
                    .await;
                let reply = match result {
                    Ok(reply) => reply,
                    Err(_) => match self.ask(id.into(), work.check()).await {
                        Ok(reply) => reply,
                        Err(_) => continue,
                    },
                };
                if let Reply::Superseded(head) = &reply
                    && let Work::Parsed(key) = work
                    && self.newer(key, head)
                {
                    self.retire(head)?;
                    anyhow::bail!("retired parsed part");
                }
                if matches!(work, Work::Parsed(_)) && matches!(reply, Reply::Staged { fresh: true })
                {
                    break;
                }
                if let Reply::State(receipt) = reply
                    && receipt.stored
                    && self.valid(work, id, &receipt)
                {
                    live.insert(id);
                    self.reliable.lock().unwrap().insert(id);
                    statements.insert(id, receipt);
                    refresh = true;
                    if live.len() + waiting >= goal {
                        break;
                    }
                }
            }
        }
        Ok((
            Check {
                at: Instant::now(),
                protected: Some(live.len() >= goal),
                offline: waiting as u64,
                live: live.len(),
                reachable: live.len() + refused.len(),
                stored: statements.values().filter(|s| s.stored).count(),
            },
            refresh,
        ))
    }
}
