use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use iroh::EndpointId;
use iroh_blobs::Hash;
use owc_crawl::archival::WriteResult;
use owc_logs::{Line, Logs};
use owc_parse::PARSER_VERSION;
use owc_store::{Bodies, ParsedKey};
use serde::{Deserialize, Serialize};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep_until, timeout};
use url::Url;

use super::{
    Limits, Replication, Reply, Segment, Servers,
    capture::Live,
    disk,
    live::{Choices, Placement, Source},
    parsed::{BATCH, Known, Operation, Unresolved},
    protocol::{HANDSHAKE, MAX_METADATA},
    routes::{Directory, prefix},
};

const CLAIM: Duration = Duration::from_secs(30);
const PERIOD: Duration = Duration::from_secs(5);

pub(super) type Claims = BTreeMap<(u32, Hash), (EndpointId, Instant)>;

impl Replication {
    pub(super) fn claim_build(&self, peer: EndpointId, parser: u32, hash: Hash) -> Result<Reply> {
        let mut builds = self.builds.lock().unwrap();
        let now = Instant::now();
        builds.retain(|_, (_, until)| *until > now);
        let key = (parser, hash);
        match builds.get(&key) {
            Some((owner, until)) if *owner != peer => {
                return Ok(Reply::Claimed((*until - now).as_millis() as u64));
            }
            None if builds.len() >= 1024 => return Ok(Reply::Busy),
            _ => (),
        }
        builds.insert(key, (peer, now + CLAIM));
        Ok(Reply::Ready)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Checkpoint {
    next: u64,
    checked: BTreeMap<u64, u64>,
    sources: BTreeMap<u64, BTreeMap<String, Known>>,
}

impl Checkpoint {
    fn advance(&mut self, mut end: u64, size: u64, ready: bool) {
        if ready {
            let mut start = self.next;
            if let Some((&previous, &through)) = self.checked.range(..start).next_back()
                && through == start
            {
                self.checked.remove(&previous);
                start = previous;
            }
            if let Some(through) = self.checked.remove(&end) {
                end = through;
            }
            self.checked.insert(start, end);
        }
        self.next = self.checked.get(&end).copied().unwrap_or(end);
        if self.next == size && !self.complete(size) {
            self.next = self.checked.get(&0).copied().unwrap_or(0);
        }
    }

    fn complete(&self, size: u64) -> bool {
        self.checked.get(&0) == Some(&size)
    }
}

impl Segment {
    pub(super) fn checkpoint(self, dir: &Path, parser: u32) -> PathBuf {
        dir.join("index/checks")
            .join(format!("parsed-v{parser}"))
            .join(self.hash.to_hex())
    }
}

pub(crate) fn pending(dir: &Path) -> Result<bool> {
    for segment in disk::inventory(dir)?.into_keys() {
        let progress: Checkpoint = disk::read(&segment.checkpoint(dir, PARSER_VERSION))?;
        let original = segment.path(dir, "archive");
        let path = if original.try_exists()? {
            original
        } else {
            segment.path(dir, "replicas")
        };
        if !progress.complete(disk::Stamp::read(&path)?.size()) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Reason {
    Claimed(Duration),
    Temporary(&'static str),
    Problem(&'static str),
}

impl Reason {
    fn message(self) -> &'static str {
        match self {
            Self::Claimed(_) => "another builder is checking this segment",
            Self::Temporary(reason) | Self::Problem(reason) => reason,
        }
    }

    fn failure(error: anyhow::Error, fallback: &'static str) -> Self {
        Self::Problem(
            error
                .downcast_ref::<&'static str>()
                .copied()
                .unwrap_or(fallback),
        )
    }
}

impl From<Unresolved> for Reason {
    fn from(value: Unresolved) -> Self {
        match value {
            Unresolved::Changed(_) => Self::Temporary("parsed version changed"),
            Unresolved::Refresh(reason) => Self::Temporary(reason),
            Unresolved::Busy => Self::Temporary("peer at capacity"),
            Unresolved::Parsing => Self::Temporary("waiting for parsed rows"),
            Unresolved::Unknown => Self::Problem("unknown capture coverage"),
        }
    }
}

#[derive(Default, Debug)]
pub(super) struct Batch {
    pub captures: usize,
    pub confirmed: usize,
    pub accepted: usize,
    pub complete: bool,
    pub pending: Option<Reason>,
    wrapped: bool,
}

impl Batch {
    fn pending(reason: Reason) -> Self {
        Self {
            pending: Some(reason),
            wrapped: true,
            ..Self::default()
        }
    }

    fn defer(&mut self, reason: Reason) {
        if self.pending.is_none() || matches!(reason, Reason::Temporary(_)) {
            self.pending = Some(reason);
        }
    }

    fn problem(&mut self, line: Line, reason: Reason) -> Line {
        self.defer(reason);
        line.text("outcome", "pending")
            .text("problem", reason.message())
    }

    fn report(&self, segment: Segment) -> Line {
        Line::new("index_check")
            .text("segment", segment.hash)
            .number("parser", PARSER_VERSION.into())
            .number("checked", self.captures as u64)
            .number("confirmed", self.confirmed as u64)
            .number("accepted", self.accepted as u64)
            .text(
                "outcome",
                if self.complete { "complete" } else { "pending" },
            )
    }
}

#[derive(Default)]
struct Pass {
    confirmed: usize,
    progress: bool,
    temporary: bool,
}

#[derive(Default)]
struct Retry {
    until: Option<Instant>,
    delay: Duration,
    short: u8,
    confirmed: usize,
    pass: Pass,
}

impl Retry {
    fn ready(&self, now: Instant) -> bool {
        self.until.is_none_or(|until| now >= until)
    }

    fn checked(&mut self, now: Instant, batch: &Batch) -> Duration {
        let after = match batch.pending {
            Some(Reason::Claimed(wait)) => wait.clamp(Duration::from_millis(250), CLAIM),
            _ => self.advance(batch),
        };
        self.until = (!after.is_zero()).then(|| now + after);
        after
    }

    fn advance(&mut self, batch: &Batch) -> Duration {
        let temporary = matches!(batch.pending, Some(Reason::Temporary(_)));
        if batch.captures == 0 {
            return self.stalled(temporary);
        }
        let finished = batch.confirmed == batch.captures;
        if !finished {
            self.pass.confirmed += batch.confirmed;
        }
        self.pass.progress |= finished || batch.accepted > 0;
        self.pass.temporary |= temporary;
        if !batch.wrapped {
            return Duration::ZERO;
        }
        let pass = std::mem::take(&mut self.pass);
        if pass.progress || pass.confirmed > self.confirmed {
            self.confirmed = pass.confirmed;
            self.delay = Duration::ZERO;
            self.short = 0;
            return Duration::ZERO;
        }
        self.stalled(pass.temporary)
    }

    fn stalled(&mut self, temporary: bool) -> Duration {
        if temporary && self.short < 3 {
            self.short += 1;
            return PERIOD;
        }
        self.delay = (self.delay * 2).clamp(PERIOD, Duration::from_secs(600));
        self.delay
    }
}

#[cfg(test)]
#[test]
fn a_waiting_copy_tracks_claim_expiry_and_only_stalled_passes_back_off() {
    let mut retry = Retry::default();
    let mut now = Instant::now();
    let mut batch = Batch {
        captures: 128,
        confirmed: 120,
        wrapped: true,
        ..Default::default()
    };
    assert_eq!(retry.checked(now, &batch), Duration::ZERO);
    for seconds in [25, 17, 3] {
        let wait = Duration::from_secs(seconds);
        let claim = Batch::pending(Reason::Claimed(wait));
        assert_eq!(retry.checked(now, &claim), wait);
        assert!(!retry.ready(now + wait - Duration::from_millis(1)));
        now += wait;
        assert!(retry.ready(now));
    }
    for reason in [Unresolved::Changed(Hash::new([])), Unresolved::Busy] {
        batch.pending = Some(reason.into());
        for seconds in [5, 5, 5, 5, 10, 20] {
            let wait = Duration::from_secs(seconds);
            assert_eq!(retry.checked(now, &batch), wait);
            now += wait;
        }
        batch.confirmed += 1;
        assert_eq!(retry.checked(now, &batch), Duration::ZERO);
    }
    batch.pending = Some(Unresolved::Unknown.into());
    for seconds in [5, 10, 20, 40, 80, 160, 320, 600, 600] {
        let wait = Duration::from_secs(seconds);
        assert_eq!(retry.checked(now, &batch), wait);
        assert!(!retry.ready(now));
        now += wait;
    }
    batch.confirmed += 1;
    assert_eq!(retry.checked(now, &batch), Duration::ZERO);
    assert_eq!(retry.checked(now, &batch), PERIOD);
    batch.accepted = 1;
    assert_eq!(retry.checked(now + PERIOD, &batch), Duration::ZERO);
}

#[cfg(test)]
#[test]
fn each_pass_counts_progress_across_batches_even_when_the_tail_finishes_first() {
    let mut retry = Retry::default();
    let now = Instant::now();
    let mut first = Batch {
        captures: 128,
        confirmed: 10,
        ..Default::default()
    };
    let mut tail = Batch {
        captures: 128,
        confirmed: 127,
        wrapped: true,
        ..Default::default()
    };
    for count in [10, 20, 30] {
        first.confirmed = count;
        assert_eq!(retry.checked(now, &first), Duration::ZERO);
        assert_eq!(retry.checked(now, &tail), Duration::ZERO);
    }
    tail.confirmed = 128;
    assert_eq!(retry.checked(now, &first), Duration::ZERO);
    assert_eq!(retry.checked(now, &tail), Duration::ZERO);
    first.wrapped = true;
    for count in [40, 50] {
        first.confirmed = count;
        assert_eq!(retry.checked(now, &first), Duration::ZERO);
    }
    assert_eq!(retry.checked(now, &first), PERIOD);
}

#[derive(Clone, Copy)]
struct Pointer {
    segment: Segment,
    start: u64,
    length: u64,
}

impl Pointer {
    fn end(self) -> Result<u64> {
        ensure!((1..=owc_store::MAX_CAPTURE).contains(&self.length));
        let end = self
            .start
            .checked_add(self.length)
            .context("invalid archive range")?;
        ensure!(end <= i64::MAX as u64);
        Ok(end)
    }
}

struct Site {
    keys: Vec<ParsedKey>,
    slots: Vec<Hash>,
    pointers: Vec<(Pointer, u64)>,
}

fn scan(
    path: &Path,
    segment: Segment,
    checkpoint: &Checkpoint,
) -> Result<(u64, BTreeMap<String, Site>)> {
    let mut sites = BTreeMap::<String, Site>::new();
    let mut end = checkpoint.next;
    let mut count = 0;
    let mut bytes = 0;
    owc_store::scan_warc(path, end, Bodies::None, |stored, span| {
        let record = stored.record;
        let site = Url::parse(&record.url)
            .ok()
            .and_then(|url| owc_fetcher::site(&url))
            .context("missing site for archived capture")
            .map_err(std::io::Error::other)?;
        let group = sites.entry(site).or_insert_with(|| Site {
            keys: Vec::new(),
            slots: Vec::new(),
            pointers: Vec::new(),
        });
        group.slots.push(Hash::new(record.encode()));
        group.keys.push(ParsedKey::new(
            &record.url,
            Some((record.observed_at, stored.capture_id)),
        )?);
        group.pointers.push((
            Pointer {
                segment,
                start: span.start,
                length: span.end - span.start,
            },
            record.fingerprint.and(record.byte_length).unwrap_or(0),
        ));
        bytes += record.url.len();
        count += 1;
        end = span.end;
        Ok(count < BATCH && bytes < MAX_METADATA && !checkpoint.checked.contains_key(&end))
    })?;
    ensure!(end > checkpoint.next, "invalid sealed check position");
    Ok((end, sites))
}

impl Replication {
    async fn local_bytes<T: Send + 'static>(
        &self,
        pointer: Pointer,
        read: impl FnOnce(Vec<u8>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let end = pointer.end()?;
        ensure!(
            Limits::read(&self.dir)
                .is_ok_and(|limits| limits.fits_in_memory(pointer.length + 2048))
        );
        let dir = self.dir.clone();
        tokio::task::spawn_blocking(move || {
            let path = pointer.segment.path(&dir, "archive");
            let path = if path.try_exists()? {
                path
            } else {
                pointer.segment.path(&dir, "replicas")
            };
            ensure!(end <= disk::Stamp::read(&path)?.size());
            let mut file = File::open(path)?;
            file.seek(SeekFrom::Start(pointer.start))?;
            let mut warc = vec![0; pointer.length as usize];
            file.read_exact(&mut warc)?;
            read(warc)
        })
        .await?
    }

    fn building(&self, bytes: u64) -> bool {
        Limits::read(&self.dir).is_ok_and(|l| {
            l.can_build(bytes)
                && l.after_storing(self.used())
                    .space(&self.dir)
                    .is_some_and(|n| n >= 4096)
        })
    }

    async fn check_site(
        &self,
        roots: &Servers,
        site: &str,
        group: Site,
        known: &mut Known,
        batch: &mut Batch,
        logs: &Logs,
    ) -> Result<()> {
        ensure!(self.building(MAX_METADATA as u64), "sealed checks disabled");
        let mut heads = timeout(HANDSHAKE * 2, self.writer_heads(site, roots.clone(), true))
            .await
            .context("parsed head lookup timed out")??;
        let coverage = heads
            .coverage(self, site, &group.keys, &group.slots, known)
            .await?;
        let choices = Choices::default();
        for (at, ((key, (pointer, document)), result)) in group
            .keys
            .into_iter()
            .zip(group.pointers)
            .zip(coverage)
            .enumerate()
        {
            if result.ready {
                batch.confirmed += 1;
                continue;
            }
            if let Some(reason) = result.unresolved {
                batch.defer(reason.into());
                continue;
            }
            let id = *key.capture.unwrap().1;
            let mut line = Line::new("index_repair")
                .text("capture_id", owc_store::hex(&id))
                .text("segment", pointer.segment.hash)
                .number("parser", PARSER_VERSION.into());
            let memory = (pointer.length + owc_store::MAX_CAPTURE).saturating_add(document);
            if !self.building(memory) {
                logs.write(batch.problem(line, Reason::Temporary("archive reads disabled")));
                continue;
            }
            let capture = self
                .local_bytes(pointer, move |warc| {
                    Ok(owc_store::signed_capture(&warc, id)?)
                })
                .await?;
            let job = Live::new(&capture);
            let bytes = job.space(capture.encoded().len(), capture.body().len())?;
            line = line.text("crawl", &capture.record().crawl);
            if !self.building(bytes) {
                logs.write(batch.problem(
                    line,
                    Reason::Temporary("not enough memory to forward capture"),
                ));
                continue;
            }
            let placement = Placement {
                site,
                writers: result.writers,
                indexes: &heads.indexes,
                owner: result.owner,
                source: Source::Sealed,
            };
            let (writer, outcome) = self
                .place_capture(&choices, &capture, job, bytes, placement)
                .await;
            if let Some(peer) = writer {
                line = line.text("peer", peer);
                if !matches!(outcome, WriteResult::Failed(_)) {
                    known.assigned(at, peer);
                }
            }
            logs.write(match outcome {
                WriteResult::Confirmed => {
                    batch.accepted += 1;
                    line.text("outcome", "accepted")
                }
                WriteResult::Busy => batch.problem(line, Reason::Temporary("index writer busy")),
                WriteResult::Unconfirmed => {
                    batch
                        .pending
                        .get_or_insert(Reason::Problem("writer receipt unconfirmed"));
                    line.text("outcome", "unconfirmed")
                }
                WriteResult::Failed(error) => batch.problem(line, Reason::Problem(error)),
            });
        }
        Ok(())
    }

    async fn save_check(&self, file: PathBuf, checkpoint: Checkpoint) -> Result<()> {
        let old = file.metadata().map_or(0, |m| m.len());
        let size = serde_json::to_vec(&checkpoint)?.len() as u64;
        let growth = size.saturating_sub(old);
        let space = self.reserve(growth)?;
        tokio::task::spawn_blocking(move || disk::save(&file, &checkpoint)).await??;
        space.commit(growth);
        if old > size {
            self.used.fetch_sub(old - size, super::Ordering::Relaxed);
        }
        Ok(())
    }

    pub(super) async fn check_segment(&self, segment: Segment, logs: &Logs) -> Result<Batch> {
        ensure!(self.building(MAX_METADATA as u64), "sealed checks disabled");
        let (path, size) = self
            .local(segment)
            .await
            .context("sealed archive verification failed")?;
        let file = segment.checkpoint(&self.dir, PARSER_VERSION);
        let checkpoint: Checkpoint =
            disk::read(&file).context("cannot read sealed check progress")?;
        if checkpoint.complete(size) {
            return Ok(Batch {
                complete: true,
                ..Default::default()
            });
        }
        let contributions = self.neighbours.lock().unwrap().contributions();
        let roots = self.index_roots(&contributions);
        let mut directory = Directory::default();
        let targets = directory
            .targets(self, prefix(segment.hash.as_bytes()), &roots)
            .await;
        ensure!(!directory.partial, "incomplete directory for sealed checks");
        let addr = targets
            .into_iter()
            .next()
            .context("no directory for sealed checks")?;
        let mut budget = MAX_METADATA;
        let op = Operation::Build(PARSER_VERSION, segment.hash);
        match self
            .exchange_parsed(addr, op, &mut budget)
            .await
            .context("sealed check claim unavailable")?
        {
            Reply::Ready => (),
            Reply::Claimed(ms) => {
                return Ok(Batch::pending(Reason::Claimed(Duration::from_millis(ms))));
            }
            Reply::Busy => return Ok(Batch::pending(Reason::Temporary("claim directory busy"))),
            _ => {
                return Ok(Batch::pending(Reason::Problem(
                    "sealed check claim refused",
                )));
            }
        }
        let stamp = self
            .checked
            .lock()
            .unwrap()
            .get(&segment)
            .context("not verified")?
            .clone();
        let (mut checkpoint, end, sites) = tokio::task::spawn_blocking(move || {
            let (end, sites) = scan(&path, segment, &checkpoint)?;
            ensure!(
                disk::Stamp::read(&path)? == stamp,
                "archive changed during sealed check"
            );
            Ok::<_, anyhow::Error>((checkpoint, end, sites))
        })
        .await??;
        let mut batch = Batch::default();
        let start = checkpoint.next;
        let sources = checkpoint.sources.entry(start).or_default();
        for (site, group) in sites {
            batch.captures += group.keys.len();
            let known = sources.entry(site.clone()).or_default();
            if let Err(error) = self
                .check_site(&roots, &site, group, known, &mut batch, logs)
                .await
            {
                batch.defer(Reason::failure(error, "sealed site check unavailable"));
            }
            if known.is_empty() {
                sources.remove(&site);
            }
        }
        let ready = batch.captures == batch.confirmed;
        if ready || sources.is_empty() {
            checkpoint.sources.remove(&start);
        }
        checkpoint.advance(end, size, ready);
        batch.complete = checkpoint.complete(size);
        batch.wrapped = checkpoint.next <= start;
        self.save_check(file, checkpoint)
            .await
            .context("cannot save sealed check progress")?;
        Ok(batch)
    }

    pub(crate) async fn check_sealed_warcs(&self, logs: Logs) {
        if self.keep.is_some() {
            return std::future::pending().await;
        }
        let mut retries = BTreeMap::<Segment, Retry>::new();
        let mut periodic = interval(PERIOD);
        periodic.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut next = None;
        loop {
            let due = next.take();
            let all = tokio::select! {
                _ = periodic.tick() => true,
                _ = self.sealed.notified() => true,
                _ = async { sleep_until(due.unwrap()).await }, if due.is_some() => false,
            };
            if !self.building(MAX_METADATA as u64) {
                continue;
            }
            let segments: Vec<_> = if all {
                let dir = self.dir.clone();
                let inventory = tokio::task::spawn_blocking(move || disk::inventory(&dir)).await;
                let Ok(Ok(segments)) = inventory else {
                    logs.write(
                        Line::new("index_check")
                            .text("outcome", "pending")
                            .text("problem", "sealed archive inventory unavailable")
                            .number("retry_after_ms", PERIOD.as_millis() as u64),
                    );
                    continue;
                };
                retries.retain(|segment, _| segments.contains_key(segment));
                segments.into_keys().collect()
            } else {
                retries
                    .iter()
                    .filter_map(|(&segment, retry)| retry.until.map(|_| segment))
                    .collect()
            };
            for segment in segments {
                if retries
                    .get(&segment)
                    .is_some_and(|r| !r.ready(Instant::now()))
                {
                    continue;
                }
                tokio::task::yield_now().await;
                let batch = self
                    .check_segment(segment, &logs)
                    .await
                    .unwrap_or_else(|error| {
                        Batch::pending(Reason::failure(error, "sealed check unavailable"))
                    });
                if batch.complete {
                    retries.remove(&segment);
                    if batch.captures > 0 {
                        logs.write(batch.report(segment));
                    }
                    continue;
                }
                let after = retries
                    .entry(segment)
                    .or_default()
                    .checked(Instant::now(), &batch);
                let mut line = batch
                    .report(segment)
                    .number("retry_after_ms", after.as_millis() as u64);
                if let Some(reason) = batch.pending {
                    line = line.text("problem", reason.message());
                } else if batch.accepted > 0 {
                    line = line.text("problem", "waiting for parsed rows");
                }
                logs.write(line);
            }
            next = retries.values().filter_map(|r| r.until).min();
        }
    }
}
