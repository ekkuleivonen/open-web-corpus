pub(crate) mod connection;
#[cfg(test)]
mod tests;
mod usage;

use futures::{StreamExt, stream::FuturesUnordered};
use std::collections::BTreeMap;
use std::sync::{Arc, MutexGuard};
#[cfg(test)]
use std::time::SystemTime;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use iroh::{EndpointId, SecretKey, Signature};
use owc_control::{
    Contribution,
    reports::{Connection, NetworkView, PeerReport, Usage},
};
use owc_ranking::{Held, Job, MAX_BYTES, MAX_MILLICORES, Posted, Sketch};
use rand::seq::{IteratorRandom, SliceRandom};
use serde::{Deserialize, Serialize};

use super::{Reply, Request, RunningPeer, disk, fleet::SignedFleetBinding};
use crate::discovery::Discovery;

const BOARD: &str = "board.json";
const COUNTER: &str = "peer-report-counter.json";
const HELD: &str = "held.json";
const MAX_PERIOD: u64 = 6 * 3600;
#[cfg(not(test))]
const COMPARISON: Duration = Duration::from_secs(30);
#[cfg(test)]
const COMPARISON: Duration = Duration::from_secs(2);
#[cfg(not(test))]
const OLDER_BOARD_RECHECK: Duration = Duration::from_secs(120);
#[cfg(test)]
const OLDER_BOARD_RECHECK: Duration = Duration::from_secs(3);
const NO_PROGRESS_SAME_DIGEST: Duration = Duration::from_secs(COMPARISON.as_secs() / 2);
const NO_PROGRESS_FLOOR: Duration = Duration::from_millis(250);
const _: () = assert!(
    COMPARISON.as_secs() < super::protocol::POOL_IDLE.as_secs()
        && super::protocol::POOL_IDLE.as_secs() < super::protocol::SESSION_IDLE.as_secs()
);
pub(super) const LIMIT: usize = 1024;
const BATCH: usize = 32;
const MAX_BATCHES: usize = 4;
const OVERDUE_ASKED: usize = 4;
pub(crate) const MAX_REPORT: usize = 2560;
const NO_ANSWER: &str = "no_answer";
const RENEWAL: &str = "renewal";

type NoAnswer = [u8; 16];

fn no_answer_note(id: EndpointId, renewal: u64) -> NoAnswer {
    let mut note = [0; 16];
    note[..8].copy_from_slice(&id.as_bytes()[..8]);
    note[8..].copy_from_slice(&renewal.to_be_bytes());
    note
}

enum Post {
    Renewal { sketch: Option<Box<Sketch>> },
    Update,
    NoAnswer(NoAnswer),
}

const MAX_CORES: u64 = MAX_MILLICORES / 1000;

#[cfg(test)]
fn now() -> u64 {
    SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs()
}

const RENDERS_PAGES: &str = "renders_pages";
const LOCK_REASON: &str = "lock_reason";
const HOLDS_ARCHIVE: &str = "holds_archive";
const NOT_READY: &str = "not_ready";
const JOBS: [(Job, &str); 4] = [
    (Job::Archive, "Archive"),
    (Job::Index, "Index"),
    (Job::Dispatch, "Dispatch"),
    (Job::Fetch, "Fetch"),
];
const HOLDS_INDEX: &str = "holds_index";
const DISPLACED: &str = "displaced";
const HOLDS: [&str; 3] = [HOLDS_ARCHIVE, HOLDS_INDEX, DISPLACED];
const RELIABILITY_STEP: &str = "reliability_step";
const TOTAL_STEP: &str = "total_step";
const SKETCH: &str = "sketch";
const HANDED_OVER: &str = "handed_over";
const CONNECTION: &str = "connection";
const DATA_CENTRE: &str = "data_centre";
const SLOW_DISK: &str = "slow_disk";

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

fn fields(
    renders_pages: bool,
    lock_reason: Option<owc_control::LockReason>,
    connection: Option<Connection>,
) -> BTreeMap<String, String> {
    let mut fields =
        BTreeMap::from([("software_version".into(), env!("CARGO_PKG_VERSION").into())]);
    if renders_pages {
        fields.insert(RENDERS_PAGES.into(), "yes".into());
    } else if let Some(reason) = lock_reason {
        fields.insert(LOCK_REASON.into(), reason.as_str().into());
    }
    if let Some(connection) = connection {
        fields.insert(CONNECTION.into(), connection.as_str().into());
    }
    fields
}

impl Signed {
    fn new(
        key: &SecretKey,
        author: SignedFleetBinding,
        counter: u64,
        published: u64,
        mut contribution: Contribution,
        mut usage: Usage,
        mut fields: BTreeMap<String, String>,
    ) -> Self {
        loop {
            let signature = key.sign(&message(
                &author,
                counter,
                published,
                &contribution,
                &usage,
                &fields,
            ));
            let report = Self {
                author,
                counter,
                published,
                contribution,
                usage,
                fields,
                signature,
            };
            if !report.fields.contains_key(NO_ANSWER)
                || serde_json::to_vec(&report).unwrap().len() <= MAX_REPORT
            {
                return report;
            }
            Self {
                fields,
                contribution,
                usage,
                ..
            } = report;
            let notes = fields.get_mut(NO_ANSWER).unwrap();
            if let Some(end) = notes.rfind(',') {
                notes.truncate(end);
            } else {
                fields.remove(NO_ANSWER);
            }
        }
    }

    fn number<T: std::str::FromStr>(&self, field: &str) -> Option<T> {
        self.fields.get(field)?.parse().ok()
    }

    fn sketch(&self) -> Option<Sketch> {
        let mut sketch = [0; owc_ranking::PLACES];
        let read = STANDARD_NO_PAD.decode_slice(self.fields.get(SKETCH)?, &mut sketch);
        (read.ok()? == sketch.len()).then_some(sketch)
    }

    fn renewal_number(&self) -> u64 {
        self.number(RENEWAL).unwrap_or(self.counter)
    }

    fn no_answer_notes(&self) -> impl Iterator<Item = NoAnswer> + '_ {
        self.fields
            .get(NO_ANSWER)
            .into_iter()
            .flat_map(|v| v.split(','))
            .filter_map(|v| {
                let mut note = [0; 16];
                (STANDARD_NO_PAD.decode_slice(v, &mut note).ok()? == note.len()).then_some(note)
            })
    }

    fn leaving(&self) -> bool {
        self.contribution.disk_bytes == Some(0)
    }

    fn handed_over(&self) -> bool {
        self.fields
            .get(HANDED_OVER)
            .is_some_and(|value| value == "yes")
    }

    fn not_ready(&self) -> Vec<Job> {
        let jobs = self.fields.get(NOT_READY).map_or("", String::as_str);
        JOBS.into_iter()
            .filter_map(|(job, name)| jobs.split(',').any(|s| s == name).then_some(job))
            .collect()
    }

    fn flag(&self, field: &str) -> Option<bool> {
        match self.fields.get(field)?.as_str() {
            "yes" => Some(true),
            "no" => Some(false),
            _ => None,
        }
    }

    fn renders_pages(&self) -> bool {
        self.fields.get(RENDERS_PAGES).is_some_and(|v| v == "yes")
    }

    fn lock_reason(&self) -> Option<owc_control::LockReason> {
        if self.renders_pages() {
            return None;
        }
        let value = self.fields.get(LOCK_REASON)?;
        owc_control::LockReason::ALL
            .into_iter()
            .find(|reason| reason.as_str() == value)
    }

    fn data_centre(&self) -> bool {
        self.fields.get(DATA_CENTRE).is_some_and(|v| v == "yes")
    }

    fn connection(&self) -> Option<Connection> {
        let value = self.fields.get(CONNECTION)?;
        Connection::ALL.into_iter().find(|c| c.as_str() == value)
    }

    fn same_version(&self) -> bool {
        self.fields
            .get("software_version")
            .is_some_and(|v| v == env!("CARGO_PKG_VERSION"))
    }

    fn fresh(&self, at: u64, stay_up: u64) -> bool {
        self.published.saturating_sub(at) <= owc_browser::CLOCK_LIMIT
            && at.saturating_sub(self.published) < stay_up
    }

    fn verify(&self, network: [u8; 32], at: u64, stay_up: u64) -> Result<()> {
        ensure!(self.fresh(at, stay_up));
        ensure!(serde_json::to_vec(self)?.len() <= MAX_REPORT);
        let c = &self.contribution;
        ensure!(
            c.cpu_millicores <= Some(MAX_MILLICORES)
                && c.memory_bytes <= Some(MAX_BYTES)
                && c.disk_bytes <= Some(MAX_BYTES)
        );
        ensure!(c.inbound_bytes_per_second.is_none() && c.outbound_bytes_per_second.is_none());
        if let Some(country) = &c.ip_country {
            ensure!(crate::contribution::is_country(country));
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
    repair_from: BTreeMap<EndpointId, blake3::Hash>,
    board_digest_only: BTreeMap<EndpointId, Instant>,
    save_due: bool,
    revised: bool,
    counter: u64,
    clearing: Option<Clearing>,
    #[cfg(test)]
    time: Option<u64>,
    #[cfg(test)]
    posts: usize,
}

#[derive(Clone, Copy)]
struct ReportTime {
    seconds: u64,
    confirmed: bool,
}

struct Clearing {
    counter: u64,
    at: u64,
    delay: u64,
}

impl Clearing {
    fn next(previous: Option<&Self>, counter: u64, at: u64, period: u64) -> Self {
        let delay = previous
            .filter(|last| at.saturating_sub(last.at.saturating_add(last.delay)) < 3600)
            .map_or(0, |last| (last.delay * 2).max(60).min(period));
        Self { counter, at, delay }
    }

    fn due(&self, counter: u64, at: u64) -> bool {
        self.counter == counter && at >= self.at.saturating_add(self.delay)
    }
}

#[derive(Default)]
pub(super) struct Pull {
    more: bool,
    progress: bool,
}

impl Reports {
    fn accept(&mut self, report: Signed) {
        let id = report.author.peer;
        self.save_due |= self.latest.get(&id).is_none_or(|old| {
            old.leaving() != report.leaving()
                || old.handed_over() != report.handed_over()
                || old.not_ready() != report.not_ready()
                || HOLDS.map(|held| old.flag(held)) != HOLDS.map(|held| report.flag(held))
        });
        self.latest.insert(id, report);
    }

    fn current_note(&self, note: NoAnswer) -> bool {
        self.latest
            .iter()
            .any(|(&id, report)| no_answer_note(id, report.renewal_number()) == note)
    }

    fn noted(&self, id: EndpointId, counter: u64) -> bool {
        self.latest.values().any(|r| {
            r.no_answer_notes()
                .any(|note| note == no_answer_note(id, counter))
        })
    }

    fn digest(&self) -> blake3::Hash {
        let mut hash = blake3::Hasher::new();
        for report in self.latest.values() {
            hash.update(&report.signature.to_bytes());
        }
        hash.finalize()
    }
}

impl RunningPeer {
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

    fn report_time(&self) -> ReportTime {
        let (time, confirmed) = self.report_now();
        let seconds = time.as_secs();
        #[cfg(test)]
        let seconds = self.peer_reports.lock().unwrap().time.unwrap_or(seconds);
        ReportTime { seconds, confirmed }
    }

    pub(super) fn load_board(&self) {
        let path = self.dir.join(BOARD);
        let read = || -> Result<Vec<Signed>> {
            if let Ok(meta) = path.metadata() {
                ensure!(
                    meta.len() <= (LIMIT * (MAX_REPORT + 1) + 1) as u64,
                    "board too large"
                );
            }
            let saved: Vec<Signed> = disk::read(&path)?;
            ensure!(saved.len() <= LIMIT, "too many peer reports");
            Ok(saved)
        };
        match read() {
            Ok(saved) => {
                let network = self.fleets.own.binding.network_id;
                let verified = saved.into_iter().filter(|report| {
                    report
                        .verify(network, report.published, self.stay_up())
                        .is_ok()
                });
                let mut reports = self.peer_reports.lock().unwrap();
                self.merge_reports(&mut reports, verified);
                reports.save_due = false;
                if let Some(own) = reports.latest.get(&self.endpoint.id()) {
                    reports.counter = own.counter;
                }
                self.refresh_holders(&reports);
            }
            Err(error) => {
                let damaged = path.with_extension(format!("damaged-{}", rand::random::<u64>()));
                tracing::warn!(%error, file = %damaged.display(), "setting aside damaged board");
                if let Err(error) = std::fs::rename(path, damaged) {
                    tracing::warn!(%error, "cannot set aside damaged board");
                }
            }
        }
    }

    pub(crate) fn save_board(&self, stopping: bool) {
        let board = {
            let mut reports = self.current_reports(self.report_time());
            if !std::mem::take(&mut reports.save_due) && !stopping {
                return;
            }
            reports.latest.values().cloned().collect::<Vec<_>>()
        };
        if let Err(error) = disk::save(&self.dir.join(BOARD), &board) {
            self.peer_reports.lock().unwrap().save_due = true;
            tracing::warn!(%error, "cannot save board");
        }
    }

    fn retain_reports(&self, reports: &mut Reports, time: ReportTime) {
        reports.latest.retain(|_, report| {
            (!time.confirmed || report.fresh(time.seconds, self.stay_up()))
                && self.fleets.accepts_report(&report.author)
        });
    }

    fn current_reports(&self, time: impl Into<ReportTime>) -> MutexGuard<'_, Reports> {
        let mut reports = self.peer_reports.lock().unwrap();
        let count = reports.latest.len();
        self.retain_reports(&mut reports, time.into());
        if count != reports.latest.len() {
            reports.save_due = true;
            self.refresh_holders(&reports);
        }
        reports
    }

    pub(crate) fn expire_reports(&self) {
        drop(self.current_reports(self.report_time()));
    }

    pub(crate) fn contacts(&self) -> Vec<EndpointId> {
        self.expire_reports();
        self.keep.board().contacts(self.endpoint.id())
    }

    fn refresh_holders(&self, reports: &Reports) {
        let noted: std::collections::BTreeSet<_> = reports
            .latest
            .values()
            .flat_map(Signed::no_answer_notes)
            .collect();
        self.keep.refresh_board(
            reports
                .latest
                .iter()
                .map(|(id, report)| {
                    let c = &report.contribution;
                    owc_ranking::Offer {
                        id: id.to_string(),
                        fleet: report.author.binding.fleet_id.to_string(),
                        storage: c.disk_bytes.unwrap_or_default(),
                        cpu_millicores: c.cpu_millicores.unwrap_or_default(),
                        memory_bytes: c.memory_bytes.unwrap_or_default(),
                        renders_pages: report.renders_pages(),
                        reliability_step: report.number(RELIABILITY_STEP),
                        total_step: report.number(TOTAL_STEP),
                        holds_archive: report.flag(HOLDS_ARCHIVE),
                        holds_index: report.flag(HOLDS_INDEX),
                        not_ready: report.not_ready(),
                        data_centre: report.data_centre(),
                        displaced: report.flag(DISPLACED) == Some(true),
                        connection: report.connection().map(connection::level),
                        slow_disk: report.flag(SLOW_DISK) == Some(true),
                        no_answer: noted.contains(&no_answer_note(*id, report.renewal_number())),
                    }
                })
                .collect(),
            reports
                .latest
                .values()
                .filter(|report| report.leaving() && !report.handed_over())
                .count() as u64,
            reports
                .latest
                .get(&self.endpoint.id())
                .is_some_and(|report| report.leaving() && !report.handed_over()),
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
            .ids()
            .map(|id| {
                let contribution = reports.latest.get(&id).map(|r| r.contribution.clone());
                (id.to_string(), contribution)
            })
            .collect()
    }

    #[cfg(test)]
    pub(super) fn handing_over(&self) -> u64 {
        self.keep.board().handing_over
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
                .ids()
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
                    lock_reason: report.lock_reason(),
                    connection: report.connection(),
                    data_centre: report.data_centre().then_some(true),
                    displaced: report.flag(DISPLACED),
                    slow_disk: report.flag(SLOW_DISK),
                    not_ready: report
                        .not_ready()
                        .into_iter()
                        .map(|job| format!("{job:?}"))
                        .collect(),
                    holds_index: report.flag(HOLDS_INDEX),
                    holds_archive: report.flag(HOLDS_ARCHIVE),
                    reliability_step: report.number(RELIABILITY_STEP),
                    total_step: report.number(TOTAL_STEP),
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

    pub(crate) fn newer_fleet_version(&self, current: &str) -> Option<String> {
        let current = owc_update::parse_version(current).ok()?;
        let own_peer = self.endpoint.id();
        let own_fleet = self.fleets.own.binding.fleet_id;
        let reports = self.current_reports(self.report_time());
        let mut best: Option<owc_update::Version> = None;
        for report in reports.latest.values() {
            if report.author.peer == own_peer
                || report.author.binding.fleet_id != own_fleet
                || self.fleets.removed(report.author.peer)
            {
                continue;
            }
            let Some(raw) = report.fields.get("software_version") else {
                continue;
            };
            let Ok(candidate) = owc_update::parse_version(raw) else {
                continue;
            };
            if candidate > current && best.as_ref().is_none_or(|b| candidate > *b) {
                best = Some(candidate);
            }
        }
        best.map(|version| version.to_string())
    }

    pub(crate) fn revise_report(&self) {
        self.peer_reports.lock().unwrap().revised = true;
        self.report_changed.notify_one();
    }

    pub(crate) fn data_centre(&self) -> bool {
        self.data_centre.load(super::Ordering::Relaxed)
    }

    pub(crate) fn in_data_centre(&self, addr: &iroh::EndpointAddr) -> bool {
        self.policy.data_centre || crate::data_centre::known(addr)
    }

    pub(crate) fn set_data_centre(&self, known: bool) {
        if self.data_centre.swap(known, super::Ordering::Relaxed) != known {
            self.report_changed.notify_one();
        }
    }

    fn next_counter(&self, reports: &Reports) -> Result<u64> {
        let path = self.dir.join(COUNTER);
        let saved: u64 = disk::read(&path)?;
        let previous = reports.counter.max(saved);
        let (time, confirmed) = self.report_now();
        let floor = if confirmed {
            time.as_micros().try_into()?
        } else {
            0
        };
        let counter = previous
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("peer report counter exhausted"))?
            .max(floor);
        match disk::save(&path, &counter) {
            Err(error) if confirmed => {
                tracing::warn!(%error, "cannot save peer report counter; using the time");
            }
            saved => saved?,
        }
        Ok(counter)
    }

    fn holds_data(&self) -> Option<[bool; 3]> {
        let writer = self.archive_writer().ok()?;
        self.check_copies(&writer);
        let displaced = self.has_displaced();
        Some(writer.with_store(|s| [s.holds_archive(), s.holds_index(), displaced]))
    }

    fn archive_sketch(&self) -> Option<Box<Sketch>> {
        let writer = self.archive_writer().ok()?;
        let path = self.dir.join(HELD);
        let mut held = self.held.lock().unwrap();
        let held = held.get_or_insert_with(|| {
            let decode = |bytes: &[u8]| Ok(serde_json::from_slice(bytes)?);
            let ((now, let_go), _) = disk::read_list(&path, decode).unwrap_or_else(|error| {
                tracing::warn!(%error, "cannot read which segments this peer held");
                Default::default()
            });
            Held { now, let_go }
        });
        let mut now = BTreeMap::new();
        for segment in writer.with_store(|s| s.segments()) {
            let site = segment.site;
            let known = held.now.get(&site).copied();
            let (read, damaged) = writer.with_store(|s| {
                let read = s.archive_bytes(&site).ok();
                (read, s.damaged(&site) && !s.transient(&site))
            });
            let bytes = if damaged {
                known.or(read)
            } else {
                read.or(known)
            };
            if let Some(bytes @ 1..) = bytes {
                now.insert(site, bytes);
            }
        }
        let time = self.report_time();
        let forget_after = time.confirmed.then(|| self.stay_up());
        held.update(now, time.seconds, forget_after);
        if let Err(error) = disk::save(&path, &(&held.now, &held.let_go)) {
            tracing::warn!(%error, "cannot save which segments this peer held");
        }
        Some(Box::new(held.sketch()))
    }

    fn publish(&self, at: impl Into<ReportTime>, contribution: Contribution, usage: Usage) {
        self.publish_report(
            at.into(),
            contribution,
            usage,
            Post::Renewal {
                sketch: self.archive_sketch(),
            },
            self.holds_data(),
        );
    }

    fn publish_report(
        &self,
        at: ReportTime,
        mut contribution: Contribution,
        usage: Usage,
        post: Post,
        holds: Option<[bool; 3]>,
    ) {
        if self.settings.read().is_err() {
            return;
        }
        contribution.inbound_bytes_per_second = None;
        contribution.outbound_bytes_per_second = None;
        let mut reports = self.current_reports(at);
        self.post(&mut reports, at.seconds, contribution, usage, post, holds);
    }

    pub(super) fn renewal_number(&self, id: EndpointId) -> Option<u64> {
        self.peer_reports
            .lock()
            .unwrap()
            .latest
            .get(&id)
            .map(Signed::renewal_number)
    }

    pub(super) fn no_answer(&self, id: EndpointId, counter: Option<u64>) {
        let Some(counter) = counter else { return };
        let at = self.report_time();
        let mut reports = self.current_reports(at);
        let own = self.endpoint.id();
        if own == id
            || reports
                .latest
                .get(&id)
                .is_none_or(|r| r.renewal_number() != counter)
            || reports.noted(id, counter)
        {
            return;
        }
        let Some(report) = reports.latest.get(&own) else {
            return;
        };
        let contribution = report.contribution.clone();
        let usage = Usage {
            stored_bytes: self.used(),
            ..Default::default()
        };
        let [archive, index, displaced] = HOLDS.map(|held| report.flag(held));
        let holds = archive
            .zip(index)
            .map(|(archive, index)| [archive, index, displaced == Some(true)]);
        self.post(
            &mut reports,
            at.seconds,
            contribution,
            usage,
            Post::NoAnswer(no_answer_note(id, counter)),
            holds,
        );
    }

    fn post(
        &self,
        reports: &mut Reports,
        at: u64,
        mut contribution: Contribution,
        usage: Usage,
        post: Post,
        holds: Option<[bool; 3]>,
    ) {
        if self.leaving.load(super::Ordering::Acquire) {
            contribution.disk_bytes = Some(0);
        }
        let counter = match self.next_counter(reports) {
            Ok(counter) => counter,
            Err(error) => {
                tracing::warn!(%error, "cannot save peer report counter");
                reports.revised = true;
                return;
            }
        };
        let own = self.endpoint.id();
        let previous = reports.latest.get(&own);
        let renewal = matches!(post, Post::Renewal { .. });
        let (connection, slow_disk) = match previous {
            Some(report) if !renewal => (report.connection(), report.flag(SLOW_DISK)),
            _ => {
                let steady = self.uptime.lock().unwrap().connection();
                let slow = self.disk_level.lock().unwrap().slow;
                let policy = &self.policy;
                (policy.connection.or(steady), policy.slow_disk.or(slow))
            }
        };
        let (renders_pages, lock_reason) = self.board_readiness();
        let mut fields = fields(renders_pages, lock_reason, connection);
        let [archive, index] = self.keep.copying();
        let mut jobs = Vec::new();
        if archive {
            jobs.push("Archive");
        }
        if index {
            jobs.push("Index");
        }
        if super::crawl::shortfall(&contribution).is_some() {
            jobs.push("Fetch");
        }
        if !jobs.is_empty() {
            fields.insert(NOT_READY.into(), jobs.join(","));
        }
        if self.data_centre() {
            fields.insert(DATA_CENTRE.into(), "yes".into());
        }
        let held = HOLDS.into_iter().enumerate();
        let held = held.map(|(n, field)| (field, holds.map(|holds| holds[n])));
        for (field, flag) in held.chain([(SLOW_DISK, slow_disk)]) {
            if let Some(flag) = flag {
                fields.insert(field.into(), if flag { "yes" } else { "no" }.into());
            }
        }
        if contribution.disk_bytes == Some(0) && self.sites_held() == Some(0) {
            fields.insert(HANDED_OVER.into(), "yes".into());
        }
        if !renewal && let Some(report) = previous {
            fields.insert(RENEWAL.into(), report.renewal_number().to_string());
        }
        let mut step = previous.and_then(|r| r.number(RELIABILITY_STEP));
        if renewal || step.is_none() {
            step = self.uptime.lock().unwrap().step(step);
        }
        let mut total = previous.and_then(|r| r.number(TOTAL_STEP));
        let mut sketch = previous.and_then(Signed::sketch);
        if let Post::Renewal { sketch: now } = &post {
            sketch = now.as_deref().copied().or(sketch);
            let others = reports.latest.iter().filter(|&(&id, _)| id != own);
            let others = others.map(|(_, r)| (r.contribution.disk_bytes, r.sketch()));
            let all = others.chain([(contribution.disk_bytes, sketch)]);
            let offers = all.map(|(disk, sketch)| (disk.unwrap_or_default(), sketch));
            total = owc_ranking::vote(total, reports.last_match.is_some(), offers);
        }
        for (field, number) in [(RELIABILITY_STEP, step.map(u16::from)), (TOTAL_STEP, total)] {
            if let Some(number) = number {
                fields.insert(field.into(), number.to_string());
            }
        }
        if let Some(sketch) = sketch {
            fields.insert(SKETCH.into(), STANDARD_NO_PAD.encode(sketch));
        }
        let note = match post {
            Post::NoAnswer(note) => Some(note),
            _ => None,
        };
        let notes = previous
            .into_iter()
            .flat_map(Signed::no_answer_notes)
            .filter(|&note| reports.current_note(note))
            .chain(note)
            .map(|note| STANDARD_NO_PAD.encode(note))
            .collect::<Vec<_>>();
        if !notes.is_empty() {
            fields.insert(NO_ANSWER.into(), notes.join(","));
        }
        let signed = Signed::new(
            self.endpoint.secret_key(),
            self.fleets.own,
            counter,
            at,
            contribution,
            usage,
            fields,
        );
        if note.is_some_and(|note| !signed.no_answer_notes().any(|n| n == note)) {
            return;
        }
        if signed
            .verify(self.fleets.own.binding.network_id, at, self.stay_up())
            .is_ok()
            && self.fleets.accepts_report(&signed.author)
        {
            reports.counter = counter;
            reports.save_due |= renewal;
            reports.accept(signed);
            #[cfg(test)]
            {
                reports.posts += 1;
            }
            self.peer_report_posted.notify_one();
            self.refresh_holders(reports);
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
        self.neighbours.lock().unwrap().contains(&peer)
            && !self.fleets.removed(peer)
            && !self.fleets.removed(self.endpoint.id())
    }

    fn overdue_peers(&self) -> Vec<EndpointId> {
        let at = self.report_time();
        let own = self.endpoint.id();
        let reports = self.current_reports(at);
        let neighbours = self.neighbours.lock().unwrap();
        self.fleets
            .known_peers()
            .into_iter()
            .filter(|&(id, _, removed)| {
                !removed
                    && id != own
                    && !neighbours.contains(&id)
                    && reports
                        .latest
                        .get(&id)
                        .is_none_or(|r| !r.fresh(at.seconds, 2 * self.report_period() + 1))
            })
            .map(|(id, ..)| id)
            .sample(&mut rand::rng(), OVERDUE_ASKED)
    }

    pub(crate) async fn reachable_overdue_peer(&self) -> Option<EndpointId> {
        let mut asked: FuturesUnordered<_> = self
            .overdue_peers()
            .into_iter()
            .map(|id| async move {
                let reply = self.ask(self.address(id).await, Request::AdmitGossip).await;
                matches!(reply, Ok(Reply::GossipApproval(_))).then_some(id)
            })
            .collect();
        while let Some(answered) = asked.next().await {
            if answered.is_some() {
                return answered;
            }
        }
        None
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
        time: impl Into<ReportTime>,
    ) -> Result<Pull> {
        let time = time.into();
        let at = time.seconds;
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
        let mut reports = self.current_reports(time);
        let (progress, upgraded) = self.merge_reports(&mut reports, verified);
        if progress {
            self.refresh_holders(&reports);
            let own = self.endpoint.id();
            if let Some(report) = reports.latest.get(&own)
                && reports
                    .clearing
                    .as_ref()
                    .is_none_or(|last| last.counter != report.renewal_number())
                && reports.noted(own, report.renewal_number())
            {
                reports.clearing = Some(Clearing::next(
                    reports.clearing.as_ref(),
                    report.renewal_number(),
                    at,
                    self.report_period(),
                ));
                self.report_changed.notify_one();
            }
            if upgraded {
                self.keep.reconnected();
            }
            self.board_changed.notify_one();
        }
        Ok(Pull {
            more: more && progress && reports.latest.len() < LIMIT,
            progress,
        })
    }

    fn merge_reports(
        &self,
        reports: &mut Reports,
        verified: impl IntoIterator<Item = Signed>,
    ) -> (bool, bool) {
        let mut progress = false;
        let mut upgraded = false;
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
            } else if id != self.endpoint.id()
                && reports.latest.len()
                    >= LIMIT - usize::from(!reports.latest.contains_key(&self.endpoint.id()))
            {
                let neighbours = self.neighbours.lock().unwrap();
                if !neighbours.contains(&id) {
                    continue;
                }
                let oldest = reports
                    .latest
                    .iter()
                    .filter(|(author, _)| {
                        **author != self.endpoint.id() && !neighbours.contains(author)
                    })
                    .min_by_key(|(_, r)| r.published)
                    .map(|(&id, _)| id);
                let Some(oldest) = oldest else { continue };
                reports.latest.remove(&oldest);
            }
            reports.accept(report);
            progress = true;
        }
        (progress, upgraded)
    }

    async fn ask_reports(self: &Arc<Self>, peer: EndpointId) -> Result<Pull> {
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
        let running_peer = self.clone();
        tokio::task::spawn_blocking(move || {
            running_peer.receive_reports(peer, batch, more, running_peer.report_time())
        })
        .await?
    }

    pub(super) fn board_digest(
        &self,
        peer: EndpointId,
        remote: Option<blake3::Hash>,
    ) -> Result<Reply> {
        ensure!(self.report_neighbour(peer));
        let at = self.report_time();
        let mut reports = self.current_reports(at);
        let digest = reports.digest();
        if let Some(remote) = remote {
            reports.board_digest_only.remove(&peer);
            if remote == digest {
                reports.last_match = Some((peer, at.seconds, digest));
                self.board_matched.notify_one();
            } else {
                reports.repair_from.insert(peer, remote);
                self.repair_board_now.notify_one();
            }
        } else {
            reports
                .board_digest_only
                .entry(peer)
                .or_insert_with(Instant::now);
        }
        Ok(Reply::BoardDigest(digest.to_string()))
    }

    async fn pull_board(self: &Arc<Self>, peer: EndpointId, remote: blake3::Hash) -> Result<Pull> {
        let mut more = true;
        let mut progress = false;
        for round in 0..=MAX_BATCHES {
            ensure!(self.report_neighbour(peer));
            let at = self.report_time();
            {
                let mut reports = self.current_reports(at);
                if reports.digest() == remote {
                    reports.last_match = Some((peer, at.seconds, remote));
                    self.board_matched.notify_one();
                    return Ok(Pull {
                        more: false,
                        progress: true,
                    });
                }
            }
            if !more || round == MAX_BATCHES {
                break;
            }
            let step = self.ask_reports(peer).await?;
            progress |= step.progress;
            more = step.more;
        }
        Ok(Pull { more, progress })
    }

    pub(super) async fn compare_board(self: &Arc<Self>, peer: EndpointId) -> Result<Pull> {
        let (local, older) = {
            let reports = self.current_reports(self.report_time());
            (
                reports.digest(),
                reports
                    .board_digest_only
                    .get(&peer)
                    .is_some_and(|at| at.elapsed() < OLDER_BOARD_RECHECK),
            )
        };
        let reply = if older {
            self.ask_bounded(peer.into(), Request::BoardDigest, &mut 96)
                .await?
        } else {
            match self
                .ask_bounded(
                    peer.into(),
                    Request::CompareBoard(*local.as_bytes()),
                    &mut 96,
                )
                .await
            {
                Ok(reply) => {
                    self.peer_reports
                        .lock()
                        .unwrap()
                        .board_digest_only
                        .remove(&peer);
                    reply
                }
                Err(error)
                    if matches!(
                        error.downcast_ref::<iroh::endpoint::ReadToEndError>(),
                        Some(iroh::endpoint::ReadToEndError::Read(
                            iroh::endpoint::ReadError::Reset(_)
                        ))
                    ) =>
                {
                    let reply = self
                        .ask_bounded(peer.into(), Request::BoardDigest, &mut 96)
                        .await?;
                    self.peer_reports
                        .lock()
                        .unwrap()
                        .board_digest_only
                        .insert(peer, Instant::now());
                    reply
                }
                Err(error) => return Err(error),
            }
        };
        let Reply::BoardDigest(digest) = reply else {
            anyhow::bail!("board digest unavailable");
        };
        self.pull_board(peer, blake3::Hash::from_hex(digest)?).await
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

    async fn run_comparison(
        self: &Arc<Self>,
        peer: EndpointId,
        remote: Option<blake3::Hash>,
    ) -> (EndpointId, Option<blake3::Hash>, Pull) {
        let pull = match remote {
            None => self.compare_board(peer).await,
            Some(remote) => self.pull_board(peer, remote).await,
        };
        (peer, remote, pull.unwrap_or_default())
    }

    async fn compare_boards(self: &Arc<Self>) {
        let mut interval = tokio::time::interval(COMPARISON);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut updates = self.fleets.updates.subscribe();
        let mut comparing = BTreeMap::new();
        let mut last_no_progress: BTreeMap<EndpointId, (blake3::Hash, Instant)> = BTreeMap::new();
        let mut requests = FuturesUnordered::new();
        loop {
            enum Event {
                All { periodic: bool },
                Repair,
                Done(EndpointId, Option<blake3::Hash>, Pull),
            }
            let event = tokio::select! {
                _ = interval.tick() => Event::All { periodic: true },
                _ = self.compare_board_now.notified() => Event::All { periodic: false },
                _ = updates.changed() => {
                    last_no_progress.clear();
                    Event::All { periodic: false }
                }
                _ = self.repair_board_now.notified() => Event::Repair,
                Some((peer, remote, pull)) = requests.next() => Event::Done(peer, remote, pull),
            };
            self.expire_reports();
            match event {
                Event::Repair => {
                    let repairs: Vec<_> = {
                        let mut reports = self.peer_reports.lock().unwrap();
                        std::mem::take(&mut reports.repair_from)
                            .into_iter()
                            .collect()
                    };
                    for (peer, remote) in repairs {
                        if !self.report_neighbour(peer) || comparing.contains_key(&peer) {
                            continue;
                        }
                        if last_no_progress.get(&peer).is_some_and(|(digest, at)| {
                            (*digest == remote && at.elapsed() < NO_PROGRESS_SAME_DIGEST)
                                || at.elapsed() < NO_PROGRESS_FLOOR
                        }) {
                            continue;
                        }
                        comparing.insert(peer, false);
                        requests.push(self.run_comparison(peer, Some(remote)));
                    }
                }
                Event::Done(peer, remote, pull) => {
                    let pending = comparing.remove(&peer).unwrap_or(false);
                    if let Some(remote) = remote {
                        if pull.progress {
                            last_no_progress.remove(&peer);
                        } else {
                            last_no_progress.insert(peer, (remote, Instant::now()));
                        }
                    }
                    if !(pending || pull.more) || !self.report_neighbour(peer) {
                        continue;
                    }
                    comparing.insert(peer, false);
                    requests.push(self.run_comparison(peer, remote.filter(|_| !pending)));
                }
                Event::All { periodic } => {
                    if periodic {
                        self.save_board(false);
                    }
                    let older = {
                        let mut reports = self.peer_reports.lock().unwrap();
                        if periodic {
                            reports
                                .board_digest_only
                                .retain(|peer, _| self.report_neighbour(*peer));
                            last_no_progress.retain(|peer, (_, at)| {
                                self.report_neighbour(*peer)
                                    && at.elapsed() < NO_PROGRESS_SAME_DIGEST
                            });
                        }
                        reports.board_digest_only.clone()
                    };
                    for peer in self.neighbours.lock().unwrap().ids() {
                        if periodic && self.endpoint.id() > peer && !older.contains_key(&peer) {
                            continue;
                        }
                        if let Some(pending) = comparing.get_mut(&peer) {
                            *pending = true;
                        } else {
                            comparing.insert(peer, false);
                            requests.push(self.run_comparison(peer, None));
                        }
                    }
                }
            }
        }
    }
}

impl Discovery {
    pub(crate) fn reporting(&self) -> impl Future<Output = ()> {
        let usage = Usage {
            stored_bytes: self.running_peer.used(),
            ..Usage::default()
        };
        self.running_peer
            .publish(self.running_peer.report_time(), self.contribution(), usage);
        async {
            tokio::join!(
                self.renew_reports(),
                self.keep_uptime(),
                self.running_peer.keep_disk_level(),
                self.running_peer.compare_boards(),
                self.running_peer.confirm_board()
            );
        }
    }

    async fn renew_reports(&self) {
        let running_peer = &self.running_peer;
        let offset = running_peer.report_offset();
        let period = running_peer.report_period();
        let mut totals = usage::Totals::default();
        let mut sample = 0;
        let mut clock = (running_peer.report_time().seconds, Instant::now());
        let mut check_data = tokio::time::Instant::now();
        let mut holds = None;
        let mut forgot = false;
        loop {
            let time = running_peer.report_time();
            let at = time.seconds;
            if time.confirmed && !forgot {
                forgot = true;
                let peer = running_peer.clone();
                let _ = tokio::task::spawn_blocking(move || peer.archive_sketch()).await;
            }
            let wake = at.abs_diff(clock.0 + clock.1.elapsed().as_secs()) > 5
                || at.saturating_sub(clock.0) > 120;
            clock = (at, Instant::now());
            if tokio::time::Instant::now() >= check_data {
                let peer = running_peer.clone();
                holds = tokio::task::spawn_blocking(move || peer.holds_data())
                    .await
                    .ok()
                    .flatten();
                check_data = tokio::time::Instant::now() + Duration::from_secs(1);
            }
            let (published, due, same_offer, renewal) = {
                let mut reports = running_peer.peer_reports.lock().unwrap();
                let own = reports.latest.get(&running_peer.endpoint.id());
                let published = own.map(|r| r.published);
                let posted = own.map(|r| Posted {
                    at: r.published,
                    total: r.number(TOTAL_STEP),
                });
                let matched = reports.last_match.is_some();
                let fell = own.is_some_and(|r| {
                    let mut uptime = running_peer.uptime.lock().unwrap();
                    uptime.fell_below(r.number(RELIABILITY_STEP))
                });
                let renew = fell || owc_ranking::renews(posted, matched, at, offset, period);
                let clear = own.is_some_and(|report| {
                    reports
                        .clearing
                        .as_ref()
                        .is_some_and(|note| note.due(report.renewal_number(), at))
                        && reports.noted(running_peer.endpoint.id(), report.renewal_number())
                });
                let same_offer = own
                    .filter(|_| !renew && !reports.revised)
                    .map(|r| r.contribution.clone());
                let handover_changed = own.is_some_and(|report| {
                    report.leaving()
                        && report.handed_over() != (running_peer.sites_held() == Some(0))
                });
                let copying_changed = own.is_some_and(|r| {
                    let jobs = r.not_ready();
                    running_peer.keep.copying()
                        != [jobs.contains(&Job::Archive), jobs.contains(&Job::Index)]
                });
                let due = (renew
                    || copying_changed
                    || reports.revised
                    || own.is_some_and(|r| {
                        (r.renders_pages(), r.lock_reason()) != running_peer.board_readiness()
                            || r.data_centre() != running_peer.data_centre()
                    })
                    || clear
                    || own.is_some_and(|r| {
                        holds.is_some_and(|holds| HOLDS.map(|held| r.flag(held)) != holds.map(Some))
                    })
                    || handover_changed)
                    && !running_peer.fleets.removed(running_peer.endpoint.id());
                if due {
                    reports.revised = false;
                }
                (published, due, same_offer, renew || clear)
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
                    let mut post = Post::Update;
                    if renewal {
                        let peer = running_peer.clone();
                        let sketch = tokio::task::spawn_blocking(move || peer.archive_sketch());
                        post = Post::Renewal {
                            sketch: sketch.await.ok().flatten(),
                        };
                    }
                    let usage = totals.take(running_peer.used());
                    running_peer.publish_report(
                        running_peer.report_time(),
                        same_offer.unwrap_or(contribution),
                        usage,
                        post,
                        holds,
                    );
                }
            }
            if wake {
                running_peer.compare_board_now.notify_one();
            }
            tokio::select! {
                _ = tokio::time::sleep_until(check_data) => (),
                _ = running_peer.report_changed.notified() => (),
            }
        }
    }
}
