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
use tokio::time::{Instant, MissedTickBehavior, interval, timeout};
use url::Url;

use super::{
    Limits, Replication, Reply, Segment, Servers,
    capture::Live,
    disk,
    live::{Choices, Placement, Source},
    parsed::{BATCH, Known, Operation},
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
        ensure!(
            builds
                .get(&key)
                .map_or(builds.len() < 1024, |(owner, _)| *owner == peer)
        );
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

#[derive(Default, Debug)]
pub(super) struct Batch {
    pub captures: usize,
    pub confirmed: usize,
    pub accepted: usize,
    pub complete: bool,
    wrapped: bool,
}

#[derive(Default)]
struct Retry {
    delay: Duration,
    until: Option<Instant>,
}

impl Retry {
    fn ready(&self, now: Instant) -> bool {
        self.until.is_none_or(|until| now >= until)
    }

    fn checked(&mut self, now: Instant, batch: Option<&Batch>) {
        if let Some(batch) = batch {
            if batch.accepted > 0 || batch.confirmed == batch.captures {
                *self = Self::default();
                return;
            }
            if !batch.wrapped {
                return;
            }
        }
        self.delay = if self.delay.is_zero() {
            PERIOD
        } else {
            (self.delay * 2).clamp(CLAIM + PERIOD * 2, Duration::from_secs(600))
        };
        self.until = Some(now + self.delay);
    }
}

#[cfg(test)]
#[test]
fn a_stalled_pass_yields_the_claim_without_delaying_the_next_batch_or_new_work() {
    let mut retry = Retry::default();
    let now = Instant::now();
    let mut batch = Batch {
        captures: 128,
        confirmed: 127,
        ..Default::default()
    };
    retry.checked(now, Some(&batch));
    assert!(retry.ready(now));
    batch.wrapped = true;
    retry.checked(now, Some(&batch));
    assert!(!retry.ready(now));
    let later = now + PERIOD;
    assert!(retry.ready(later));
    retry.checked(later, Some(&batch));
    assert!(!retry.ready(later + CLAIM + PERIOD));
    let resumed = later + CLAIM + PERIOD * 2;
    assert!(retry.ready(resumed));
    batch.accepted = 1;
    retry.checked(resumed, Some(&batch));
    assert!(retry.ready(resumed));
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
        ensure!(
            self.building(MAX_METADATA as u64),
            "not offering sealed checks"
        );
        let heads = timeout(HANDSHAKE * 2, self.writer_heads(site, roots.clone(), true)).await??;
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
            if result.unresolved {
                continue;
            }
            let id = *key.capture.unwrap().1;
            let mut line = Line::new("index_repair")
                .text("capture_id", owc_store::hex(&id))
                .text("segment", pointer.segment.hash)
                .number("parser", PARSER_VERSION.into());
            let memory = (pointer.length + owc_store::MAX_CAPTURE).saturating_add(document);
            if !self.building(memory) {
                logs.write(
                    line.text("outcome", "pending")
                        .text("problem", "not offering archive reads"),
                );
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
                logs.write(
                    line.text("outcome", "pending")
                        .text("problem", "not offering enough memory to forward capture"),
                );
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
                if matches!(outcome, WriteResult::Confirmed | WriteResult::Unconfirmed) {
                    known.assigned(at, peer);
                }
            }
            logs.write(match outcome {
                WriteResult::Confirmed => {
                    batch.accepted += 1;
                    line.text("outcome", "accepted")
                }
                WriteResult::Unconfirmed => line.text("outcome", "unconfirmed"),
                WriteResult::Failed(error) => {
                    line.text("outcome", "pending").text("problem", error)
                }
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
        ensure!(
            self.building(MAX_METADATA as u64),
            "not offering sealed checks"
        );
        let (path, size) = self.local(segment).await?;
        let file = segment.checkpoint(&self.dir, PARSER_VERSION);
        let checkpoint: Checkpoint = disk::read(&file)?;
        if checkpoint.complete(size) {
            return Ok(Batch {
                complete: true,
                ..Default::default()
            });
        }
        let offers = self.neighbours.lock().unwrap().offers();
        let roots = self.offered_roots(&offers);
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
        ensure!(
            matches!(
                self.exchange_parsed(addr, op, &mut budget).await?,
                Reply::Ready
            ),
            "another builder is checking this segment"
        );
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
                eprintln!("owc: sealed check for {site}: {error:#}");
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
        self.save_check(file, checkpoint).await?;
        logs.write(
            Line::new("index_check")
                .text("segment", segment.hash)
                .number("parser", PARSER_VERSION.into())
                .number("checked", batch.captures as u64)
                .number("confirmed", batch.confirmed as u64)
                .number("accepted", batch.accepted as u64)
                .text(
                    "outcome",
                    if batch.complete {
                        "complete"
                    } else {
                        "pending"
                    },
                ),
        );
        Ok(batch)
    }

    pub(crate) async fn check_sealed_warcs(&self, logs: Logs) {
        let mut retries = BTreeMap::<Segment, Retry>::new();
        let mut periodic = interval(PERIOD);
        periodic.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! { _ = periodic.tick() => (), _ = self.sealed.notified() => () }
            if !self.building(MAX_METADATA as u64) {
                continue;
            }
            let dir = self.dir.clone();
            let inventory = tokio::task::spawn_blocking(move || disk::inventory(&dir)).await;
            let segments = match inventory.map_err(anyhow::Error::from).and_then(|s| s) {
                Ok(segments) => segments,
                Err(error) => {
                    logs.write(
                        Line::new("index_check")
                            .text("outcome", "pending")
                            .text("problem", error),
                    );
                    continue;
                }
            };
            retries.retain(|segment, _| segments.contains_key(segment));
            for segment in segments.into_keys() {
                if retries
                    .get(&segment)
                    .is_some_and(|retry| !retry.ready(Instant::now()))
                {
                    continue;
                }
                tokio::task::yield_now().await;
                let result = self.check_segment(segment, &logs).await;
                if result.as_ref().is_ok_and(|batch| batch.complete) {
                    retries.remove(&segment);
                    continue;
                }
                retries
                    .entry(segment)
                    .or_default()
                    .checked(Instant::now(), result.as_ref().ok());
                if let Err(error) = result {
                    logs.write(
                        Line::new("index_check")
                            .text("segment", segment.hash)
                            .number("parser", PARSER_VERSION.into())
                            .text("outcome", "pending")
                            .text("problem", error),
                    );
                }
            }
        }
    }
}
