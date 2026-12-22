#[cfg(test)]
mod tests;
mod usage;

use futures::{StreamExt, stream::FuturesUnordered};
use std::collections::BTreeMap;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, ensure};
use iroh::{EndpointId, SecretKey, Signature};
use owc_control::{
    Contribution,
    reports::{NetworkView, PeerReport, Usage},
};
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};

use super::{Replication, Reply, Request, disk, fleet::SignedFleetBinding};
use crate::discovery::Discovery;

const COUNTER: &str = "peer-report-counter.json";
const MAX_PERIOD: u64 = 6 * 3600;
#[cfg(not(test))]
const COMPARISON: Duration = Duration::from_secs(30);
#[cfg(test)]
const COMPARISON: Duration = Duration::from_secs(2);
pub(super) const LIMIT: usize = 1024;
const BATCH: usize = 32;
const MAX_BATCHES: usize = 4;
pub(crate) const MAX_REPORT: usize = 2048;
const MAX_BYTES: u64 = (1 << 53) - 1;
const MAX_CORES: u64 = 8192;

fn now() -> u64 {
    SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs()
}

const RENDERS_PAGES: &str = "renders_pages";

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Signed {
    author: SignedFleetBinding,
    counter: u64,
    published: u64,
    contribution: Contribution,
    usage: Usage,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    fields: BTreeMap<String, String>,
    signature: Signature,
}

fn message(
    author: &SignedFleetBinding,
    counter: u64,
    published: u64,
    contribution: &Contribution,
    usage: &Usage,
    fields: &BTreeMap<String, String>,
) -> Vec<u8> {
    serde_json::to_vec(&(
        "owc:peer-report:1",
        author,
        counter,
        published,
        contribution,
        usage,
        fields,
    ))
    .unwrap()
}

impl Signed {
    fn new(
        key: &SecretKey,
        author: SignedFleetBinding,
        counter: u64,
        published: u64,
        contribution: Contribution,
        usage: Usage,
        renders_pages: bool,
    ) -> Self {
        let mut fields =
            BTreeMap::from([("software_version".into(), env!("CARGO_PKG_VERSION").into())]);
        if renders_pages {
            fields.insert(RENDERS_PAGES.into(), "yes".into());
        }
        let signature = key.sign(&message(
            &author,
            counter,
            published,
            &contribution,
            &usage,
            &fields,
        ));
        Self {
            author,
            counter,
            published,
            contribution,
            usage,
            fields,
            signature,
        }
    }

    fn renders_pages(&self) -> bool {
        self.fields.get(RENDERS_PAGES).is_some_and(|v| v == "yes")
    }

    fn same_version(&self) -> bool {
        self.fields
            .get("software_version")
            .is_some_and(|v| v == env!("CARGO_PKG_VERSION"))
    }

    fn fresh(&self, at: u64, stay_up: u64) -> bool {
        at.checked_sub(self.published)
            .is_some_and(|age| age < stay_up)
    }

    fn verify(&self, network: [u8; 32], at: u64, stay_up: u64) -> Result<()> {
        ensure!(self.fresh(at, stay_up));
        ensure!(serde_json::to_vec(self)?.len() <= MAX_REPORT);
        let c = &self.contribution;
        ensure!(
            c.cpu_millicores <= Some(MAX_CORES * 1000)
                && c.memory_bytes <= Some(MAX_BYTES)
                && c.disk_bytes <= Some(MAX_BYTES)
        );
        ensure!(c.inbound_bytes_per_second.is_none() && c.outbound_bytes_per_second.is_none());
        if let Some(country) = &c.ip_country {
            ensure!(isocountry::CountryCode::for_alpha2(country).is_ok());
        }
        ensure!(self.usage.stored_bytes <= MAX_BYTES);
        if let Some(cpu) = &self.usage.cpu {
            ensure!((1..=(MAX_PERIOD + 120) * 1000).contains(&cpu.elapsed_ms));
            ensure!(cpu.cpu_ms <= cpu.elapsed_ms * MAX_CORES);
            ensure!(cpu.contributed_millicore_ms <= cpu.elapsed_ms * MAX_CORES * 1000);
        }
        if let Some(memory) = &self.usage.memory {
            ensure!((1..=(MAX_PERIOD + 120) * 1000).contains(&memory.elapsed_ms));
            ensure!(memory.resident_bytes <= MAX_BYTES && memory.contributed_bytes <= MAX_BYTES);
        }
        self.author.verify(network)?;
        self.author.peer.verify(
            &message(
                &self.author,
                self.counter,
                self.published,
                c,
                &self.usage,
                &self.fields,
            ),
            &self.signature,
        )?;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Reports {
    latest: BTreeMap<EndpointId, Signed>,
    last_match: Option<(EndpointId, u64, blake3::Hash)>,
    revised: bool,
    counter: u64,
    #[cfg(test)]
    time: Option<u64>,
}

impl Reports {
    fn digest(&self) -> blake3::Hash {
        let mut hash = blake3::Hasher::new();
        for report in self.latest.values() {
            hash.update(&report.signature.to_bytes());
        }
        hash.finalize()
    }
}

impl Replication {
    fn stay_up(&self) -> u64 {
        self.policy.report_stay_up_seconds.get().into()
    }

    fn report_period(&self) -> u64 {
        (self.stay_up() / 4).clamp(1, MAX_PERIOD)
    }

    fn report_offset(&self) -> u64 {
        let own = self.fleets.own;
        let hash = blake3::keyed_hash(&own.binding.network_id, own.peer.as_bytes());
        u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap())
    }

    fn report_time(&self) -> u64 {
        #[cfg(test)]
        if let Some(at) = self.peer_reports.lock().unwrap().time {
            return at;
        }
        now()
    }

    fn retain_reports(&self, reports: &mut Reports, at: u64) {
        reports.latest.retain(|_, report| {
            report.fresh(at, self.stay_up()) && self.fleets.accepts_report(&report.author)
        });
    }

    fn current_reports(&self, at: u64) -> MutexGuard<'_, Reports> {
        let mut reports = self.peer_reports.lock().unwrap();
        let count = reports.latest.len();
        self.retain_reports(&mut reports, at);
        if count != reports.latest.len() {
            self.refresh_holders(&reports);
        }
        reports
    }

    pub(super) fn expire_reports(&self) {
        drop(self.current_reports(self.report_time()));
    }

    fn refresh_holders(&self, reports: &Reports) {
        self.keep.refresh(
            reports
                .latest
                .iter()
                .map(|(id, report)| {
                    let c = &report.contribution;
                    owc_ranking::Offer {
                        id: id.to_string(),
                        storage: c.disk_bytes.unwrap_or_default(),
                        cpu_millicores: c.cpu_millicores.unwrap_or_default(),
                        memory_bytes: c.memory_bytes.unwrap_or_default(),
                        renders_pages: report.renders_pages(),
                    }
                })
                .collect(),
        );
    }

    fn matches_neighbour(&self, reports: &Reports) -> bool {
        reports.last_match.is_some_and(|(peer, _, digest)| {
            self.report_neighbour(peer) && reports.digest() == digest
        })
    }

    pub(crate) fn neighbour_contributions(&self) -> BTreeMap<String, Option<Contribution>> {
        let reports = self.current_reports(self.report_time());
        self.neighbours
            .lock()
            .unwrap()
            .direct_ids()
            .map(|id| {
                let contribution = reports.latest.get(&id).map(|r| r.contribution.clone());
                (id.to_string(), contribution)
            })
            .collect()
    }

    pub(crate) fn board_peers(&self) -> u32 {
        self.current_reports(self.report_time()).latest.len() as u32
    }

    pub(crate) fn network_view(&self) -> NetworkView {
        let neighbours = !self.fleets.removed(self.endpoint.id())
            && self
                .neighbours
                .lock()
                .unwrap()
                .direct_ids()
                .any(|id| !self.fleets.removed(id));
        let reports = self.current_reports(self.report_time());
        NetworkView {
            connected_peer: self.endpoint.id().to_string(),
            neighbours,
            last_board_match: reports.last_match.map(|(_, at, _)| at),
            catching_up: reports.latest.len() == LIMIT
                || neighbours && !self.matches_neighbour(&reports),
            reports: reports
                .latest
                .values()
                .map(|report| PeerReport {
                    peer_id: report.author.peer.to_string(),
                    fleet_id: report.author.binding.fleet_id.to_string(),
                    published: report.published,
                    contribution: report.contribution.clone(),
                    usage: report.usage.clone(),
                    software_version: report.fields.get("software_version").cloned(),
                    renders_pages: report.renders_pages(),
                })
                .collect(),
        }
    }

    pub(crate) fn own_report_renders_pages(&self) -> bool {
        self.peer_reports
            .lock()
            .unwrap()
            .latest
            .get(&self.endpoint.id())
            .is_some_and(Signed::renders_pages)
    }

    pub(crate) fn revise_report(&self) {
        self.peer_reports.lock().unwrap().revised = true;
        self.report_changed.notify_one();
    }

    fn next_counter(&self) -> Result<u64> {
        let path = self.dir.join(COUNTER);
        let saved: u64 = disk::read(&path)?;
        let previous = self.peer_reports.lock().unwrap().counter.max(saved);
        let floor = SystemTime::UNIX_EPOCH
            .elapsed()
            .unwrap_or_default()
            .as_micros()
            .try_into()?;
        let counter = previous
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("peer report counter exhausted"))?
            .max(floor);
        disk::save(&path, &counter)?;
        Ok(counter)
    }

    fn publish(&self, at: u64, mut contribution: Contribution, usage: Usage) {
        if self.settings.read().is_err() {
            return;
        }
        contribution.inbound_bytes_per_second = None;
        contribution.outbound_bytes_per_second = None;
        let counter = match self.next_counter() {
            Ok(counter) => counter,
            Err(error) => {
                eprintln!("owc: cannot save peer report counter: {error}");
                self.peer_reports.lock().unwrap().revised = true;
                return;
            }
        };
        let signed = Signed::new(
            self.endpoint.secret_key(),
            self.fleets.own,
            counter,
            at,
            contribution,
            usage,
            self.renders_pages(),
        );
        if signed
            .verify(self.fleets.own.binding.network_id, at, self.stay_up())
            .is_ok()
            && self.fleets.accepts_report(&signed.author)
        {
            let mut reports = self.peer_reports.lock().unwrap();
            if reports.counter >= counter {
                return;
            }
            self.retain_reports(&mut reports, at);
            reports.counter = counter;
            reports.latest.insert(self.endpoint.id(), signed);
            self.peer_report_posted.notify_one();
            self.refresh_holders(&reports);
            self.board_changed.notify_one();
        }
    }

    pub(crate) fn own_peer_report(&self) -> Option<Vec<u8>> {
        let reports = self.current_reports(self.report_time());
        serde_json::to_vec(reports.latest.get(&self.endpoint.id())?).ok()
    }

    pub(crate) fn receive_peer_report(&self, peer: EndpointId, bytes: &[u8]) -> Result<()> {
        ensure!(bytes.len() <= MAX_REPORT);
        let report: Signed = serde_json::from_slice(bytes)?;
        ensure!(serde_json::to_vec(&report)? == bytes);
        self.receive_reports(peer, vec![report], false, self.report_time())?;
        Ok(())
    }

    pub(super) fn report_neighbour(&self, peer: EndpointId) -> bool {
        self.neighbours.lock().unwrap().direct(&peer)
            && !self.fleets.removed(peer)
            && !self.fleets.removed(self.endpoint.id())
    }

    pub(super) fn report_reply(
        &self,
        peer: EndpointId,
        entries: Vec<(EndpointId, u64)>,
    ) -> Result<Reply> {
        ensure!(entries.len() <= LIMIT && self.report_neighbour(peer));
        let inventory: BTreeMap<_, _> = entries.into_iter().collect();
        let reports = self.current_reports(self.report_time());
        let mut missing: Vec<_> = reports
            .latest
            .iter()
            .filter(|(id, report)| {
                inventory
                    .get(*id)
                    .is_none_or(|counter| report.counter > *counter)
            })
            .map(|(_, report)| report)
            .collect();
        let more = missing.len() > BATCH;
        if more {
            missing.shuffle(&mut rand::rng());
        }
        let batch = missing.into_iter().take(BATCH).cloned().collect();
        Ok(Reply::PeerReports(
            batch,
            more || reports.latest.len() == LIMIT,
        ))
    }

    fn receive_reports(
        &self,
        peer: EndpointId,
        batch: Vec<Signed>,
        more: bool,
        at: u64,
    ) -> Result<bool> {
        ensure!(batch.len() <= BATCH && self.report_neighbour(peer));
        let network = self.fleets.own.binding.network_id;
        let mut verified = Vec::new();
        for report in batch {
            if report.author.peer == self.endpoint.id() {
                if report.author == self.fleets.own
                    && report
                        .verify(network, report.published, self.stay_up())
                        .is_ok()
                {
                    let mut reports = self.peer_reports.lock().unwrap();
                    if report.counter > reports.counter {
                        reports.counter = report.counter;
                        reports.revised = true;
                        self.report_changed.notify_one();
                    }
                }
                continue;
            }
            if report.verify(network, at, self.stay_up()).is_ok() {
                verified.push(report);
            }
        }
        ensure!(self.report_neighbour(peer));
        let mut progress = false;
        let mut upgraded = false;
        let mut reports = self.current_reports(at);
        for report in verified {
            let id = report.author.peer;
            if !self.fleets.accepts_report(&report.author) {
                continue;
            }
            if let Some(old) = reports.latest.get(&id) {
                if old.counter >= report.counter || old.author != report.author {
                    continue;
                }
                upgraded |= !old.same_version() && report.same_version();
            } else if reports.latest.len()
                >= LIMIT - usize::from(!reports.latest.contains_key(&self.endpoint.id()))
            {
                let neighbours = self.neighbours.lock().unwrap();
                if !neighbours.direct(&id) {
                    continue;
                }
                let oldest = reports
                    .latest
                    .iter()
                    .filter(|(author, _)| {
                        **author != self.endpoint.id() && !neighbours.direct(author)
                    })
                    .min_by_key(|(_, r)| r.published)
                    .map(|(&id, _)| id);
                let Some(oldest) = oldest else { continue };
                reports.latest.remove(&oldest);
            }
            reports.latest.insert(id, report);
            progress = true;
        }
        if progress {
            self.refresh_holders(&reports);
            if upgraded {
                self.keep.reconnected();
            }
            self.board_changed.notify_one();
        }
        Ok(more && progress && reports.latest.len() < LIMIT)
    }

    async fn ask_reports(self: &Arc<Self>, peer: EndpointId) -> Result<bool> {
        ensure!(self.report_neighbour(peer));
        let inventory = self
            .current_reports(self.report_time())
            .latest
            .iter()
            .map(|(&id, report)| (id, report.counter))
            .collect();
        let mut bytes = BATCH * (MAX_REPORT + 1) + 64;
        let Reply::PeerReports(batch, more) = self
            .ask_bounded(peer.into(), Request::PeerReports(inventory), &mut bytes)
            .await?
        else {
            anyhow::bail!("peer reports unavailable");
        };
        let replication = self.clone();
        tokio::task::spawn_blocking(move || {
            replication.receive_reports(peer, batch, more, replication.report_time())
        })
        .await?
    }

    pub(super) fn board_digest(&self, peer: EndpointId, remote: String) -> Result<Reply> {
        ensure!(self.report_neighbour(peer));
        let remote = blake3::Hash::from_hex(&remote)?;
        let at = self.report_time();
        let mut reports = self.current_reports(at);
        let digest = reports.digest();
        if remote == digest {
            reports.last_match = Some((peer, at, digest));
            self.board_matched.notify_waiters();
            self.board_matched.notify_one();
        } else {
            self.compare_board_now.notify_one();
        }
        Ok(Reply::BoardDigest(digest.to_string()))
    }

    pub(super) async fn compare_board(self: &Arc<Self>, peer: EndpointId) -> Result<bool> {
        let local = self
            .current_reports(self.report_time())
            .digest()
            .to_string();
        let Reply::BoardDigest(digest) = self
            .ask_bounded(peer.into(), Request::BoardDigest(local), &mut 96)
            .await?
        else {
            anyhow::bail!("board digest unavailable");
        };
        let digest = blake3::Hash::from_hex(digest)?;
        let mut more = true;
        for round in 0..=MAX_BATCHES {
            ensure!(self.report_neighbour(peer));
            let at = self.report_time();
            {
                let mut reports = self.current_reports(at);
                if reports.digest() == digest {
                    reports.last_match = Some((peer, at, digest));
                    self.board_matched.notify_waiters();
                    self.board_matched.notify_one();
                    return Ok(false);
                }
            }
            if !more || round == MAX_BATCHES {
                break;
            }
            more = self.ask_reports(peer).await?;
        }
        Ok(more)
    }

    async fn confirm_board(&self) {
        loop {
            self.board_changed.notified().await;
            tokio::time::sleep(Duration::from_millis(250)).await;
            let reports = self.current_reports(self.report_time());
            if !self.matches_neighbour(&reports) {
                self.compare_board_now.notify_one();
            }
        }
    }

    async fn compare_boards(self: &Arc<Self>) {
        let mut interval = tokio::time::interval(COMPARISON);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut updates = self.fleets.updates.subscribe();
        let mut comparing = BTreeMap::new();
        let mut requests = FuturesUnordered::new();
        loop {
            let (repeat, periodic) = tokio::select! {
                _ = interval.tick() => (None, true),
                _ = self.compare_board_now.notified() => (None, false),
                _ = updates.changed() => (None, false),
                Some((peer, more)) = requests.next() => {
                    let pending = comparing.remove(&peer).unwrap_or(false);
                    if !(pending || more) {
                        continue;
                    }
                    (Some(peer), false)
                }
            };
            self.expire_reports();
            for peer in self.neighbours.lock().unwrap().direct_ids() {
                if repeat.is_some_and(|id| id != peer) {
                    continue;
                }
                if periodic && self.endpoint.id() > peer {
                    continue;
                }
                if let Some(pending) = comparing.get_mut(&peer) {
                    *pending = true;
                } else {
                    comparing.insert(peer, false);
                    requests.push(async move {
                        (peer, self.compare_board(peer).await.unwrap_or(false))
                    });
                }
            }
        }
    }
}

fn next(at: u64, offset: u64, interval: u64) -> u64 {
    at + interval - (at + interval - offset % interval) % interval
}

impl Discovery {
    pub(crate) fn reporting(&self) -> impl Future<Output = ()> {
        let usage = Usage {
            stored_bytes: self.replication.used(),
            ..Usage::default()
        };
        self.replication
            .publish(self.replication.report_time(), self.contribution(), usage);
        async {
            tokio::join!(
                self.renew_reports(),
                self.replication.compare_boards(),
                self.replication.confirm_board()
            );
        }
    }

    async fn renew_reports(&self) {
        let replication = &self.replication;
        let offset = replication.report_offset();
        let period = replication.report_period();
        let mut totals = usage::Totals::default();
        let mut sample = 0;
        let mut clock = (replication.report_time(), Instant::now());
        loop {
            let at = replication.report_time();
            let wake = at.abs_diff(clock.0 + clock.1.elapsed().as_secs()) > 5
                || at.saturating_sub(clock.0) > 120;
            clock = (at, Instant::now());
            let (published, due) = {
                let mut reports = replication.peer_reports.lock().unwrap();
                let published = reports
                    .latest
                    .get(&replication.endpoint.id())
                    .map(|r| r.published);
                let due = published.is_none_or(|time| {
                    at < time || at >= next(time, offset, period) || reports.revised
                }) && !replication.fleets.removed(replication.endpoint.id());
                if due {
                    reports.revised = false;
                }
                (published, due)
            };
            if due || wake || at >= sample {
                let contribution = self.contribution();
                let reading = tokio::task::spawn_blocking(usage::read)
                    .await
                    .ok()
                    .flatten();
                if published.is_some_and(|time| at < time || at - time > period + 120) {
                    totals = usage::Totals::default();
                } else if wake {
                    totals.interrupted();
                }
                totals.observe(Instant::now(), reading, &contribution);
                sample = at + 60;
                if due {
                    let usage = totals.take(replication.used());
                    replication.publish(at, contribution, usage);
                }
            }
            if wake {
                replication.compare_board_now.notify_one();
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(1)) => (),
                _ = replication.report_changed.notified() => (),
            }
        }
    }
}
