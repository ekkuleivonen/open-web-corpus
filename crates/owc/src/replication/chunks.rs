use super::{
    Mutex, Replication, SealedChunk, disk, keep,
    protocol::{HANDSHAKE, Session, TRANSFER, blocking},
    transfer::receive_blob,
};
use anyhow::{Context, Result, ensure};
use iroh::{
    EndpointId,
    endpoint::{Connection, SendStream},
};
use iroh_blobs::Hash;
use owc_control::ChunkHealth;
use owc_ranking::{Job, Purpose};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    sync::Notify,
    time::{Instant, timeout, timeout_at},
};

const FILE: &str = "chunks.json";
const PIECE: usize = 1 << 20;
const DAY: Duration = Duration::from_secs(86400);
const HOUR: Duration = Duration::from_secs(3600);
const SOON: Duration = Duration::from_secs(2);
const LOOK_AGAIN: Duration = Duration::from_secs(10);
const TRY_AGAIN: Duration = Duration::from_secs(600);

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    reached: Option<SealedChunk>,
    damaged: BTreeSet<SealedChunk>,
    found: u64,
    repaired: u64,
}

type Tried = BTreeMap<SealedChunk, (Instant, Vec<EndpointId>)>;

#[derive(Default)]
pub(super) struct Chunks {
    saved: Mutex<Saved>,
    pub(super) tried: Mutex<Tried>,
    asked: Mutex<BTreeSet<SealedChunk>>,
    reading: tokio::sync::Mutex<()>,
    mending: tokio::sync::Mutex<()>,
    check: Notify,
    mend: Notify,
}

impl Chunks {
    pub(super) fn open(dir: &Path) -> Self {
        let saved = disk::read(&dir.join(FILE)).unwrap_or_else(|error| {
            tracing::warn!(%error, "the check of sealed chunks starts again");
            Saved::default()
        });
        Self {
            saved: Mutex::new(saved),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(super) fn replace(&self, other: Self) {
        *self.saved.lock().unwrap() = other.saved.into_inner().unwrap();
    }

    fn update(&self, dir: &Path, change: impl FnOnce(&mut Saved)) {
        let mut saved = self.saved.lock().unwrap();
        let before = saved.clone();
        change(&mut saved);
        if *saved != before
            && let Err(error) = disk::save(&dir.join(FILE), &*saved)
        {
            tracing::warn!(%error, "cannot save which chunks were checked");
        }
    }
}

fn next_after(dir: &Path, reached: Option<SealedChunk>) -> Result<Option<SealedChunk>> {
    let archive = dir.join("archive");
    let mut days = BTreeSet::new();
    if archive.try_exists()? {
        for day in std::fs::read_dir(archive)? {
            days.insert(day?.path());
        }
    }
    for day in days.into_iter().filter(|day| day.is_dir()) {
        let mut next = None;
        for file in std::fs::read_dir(day)? {
            let chunk = SealedChunk::parse(&file?.path());
            let chunk = chunk.filter(|chunk| Some(*chunk) > reached);
            next = next.into_iter().chain(chunk).min();
        }
        if next.is_some() {
            return Ok(next);
        }
    }
    Ok(None)
}

impl Replication {
    pub(crate) fn chunk_health(&self) -> ChunkHealth {
        let saved = self.chunks.saved.lock().unwrap();
        let tried = self.chunks.tried.lock().unwrap();
        ChunkHealth {
            found: saved.found,
            repaired: saved.repaired,
            unavailable: tried.len() as u64,
        }
    }

    pub(super) fn note_read(&self, chunk: SealedChunk, stamp: disk::Stamp) {
        let mut checked = self.checked.lock().unwrap();
        checked.retain(|_, (_, at)| at.elapsed() < DAY);
        checked.insert(chunk, (stamp, Instant::now()));
    }

    fn was_read(&self, chunk: &SealedChunk) -> bool {
        let checked = self.checked.lock().unwrap();
        checked.get(chunk).is_some_and(|(stamp, at)| {
            at.elapsed() < DAY
                && disk::Stamp::read(&chunk.path(&self.dir)).is_ok_and(|now| now == *stamp)
        })
    }

    async fn read_chunk(&self, chunk: SealedChunk, rest: u32) {
        let _reading = self.chunks.reading.lock().await;
        if self.was_read(&chunk) {
            return;
        }
        let path = chunk.path(&self.dir);
        let (Ok(stamp), Ok(mut file)) =
            (disk::Stamp::read(&path), tokio::fs::File::open(&path).await)
        else {
            return;
        };
        let (mut hash, mut bytes) = (blake3::Hasher::new(), vec![0; PIECE]);
        let intact = loop {
            let began = Instant::now();
            match file.read(&mut bytes).await {
                Ok(0) => break Hash::from(hash.finalize()) == chunk.hash,
                Ok(read) => hash.update(&bytes[..read]),
                Err(_) => break false,
            };
            let waiting = !self.chunks.asked.lock().unwrap().is_empty();
            tokio::time::sleep(began.elapsed() * if waiting { 1 } else { rest }).await;
        };
        if disk::Stamp::read(&path).ok().as_ref() != Some(&stamp) {
            return;
        }
        if intact {
            self.note_read(chunk, stamp);
        } else if let Ok(writer) = self.archive_writer() {
            tracing::warn!(file = %path.display(), "a sealed chunk is damaged");
            writer.with_store(|s| s.report_damage(&path, stamp));
            self.chunks.mend.notify_one();
        }
    }

    pub(super) async fn read_lately(&self, chunks: Vec<SealedChunk>) -> BTreeSet<Hash> {
        let deadline = Instant::now() + SOON;
        self.chunks.asked.lock().unwrap().extend(&chunks);
        for chunk in &chunks {
            if timeout_at(deadline, self.read_chunk(*chunk, 1))
                .await
                .is_ok()
            {
                self.chunks.asked.lock().unwrap().remove(chunk);
            }
        }
        self.chunks.check.notify_one();
        let read = chunks.into_iter().filter(|chunk| self.was_read(chunk));
        read.map(|chunk| chunk.hash).collect()
    }

    pub(super) async fn check_next(&self) -> Result<Duration> {
        let month = Duration::from_secs(self.policy.chunk_check_seconds.get());
        let reached = self.chunks.saved.lock().unwrap().reached;
        let dir = self.dir.clone();
        let next = blocking(move || next_after(&dir, reached)).await??;
        let Some(chunk) = next else {
            self.chunks.update(&self.dir, |saved| saved.reached = None);
            return Ok(if reached.is_some() {
                Duration::ZERO
            } else {
                HOUR.min(month)
            });
        };
        let size = chunk
            .path(&self.dir)
            .metadata()
            .map_or(0, |file| file.len());
        self.read_chunk(chunk, 9).await;
        self.chunks
            .update(&self.dir, |saved| saved.reached = Some(chunk));
        let on = self.uptime.lock().unwrap().info();
        let on = on.map_or(1.0, |time| time.last_30_days.share().clamp(0.05, 1.0));
        let [used, index] =
            [&self.used, &self.index_bytes].map(|n| n.load(super::Ordering::Relaxed));
        let all = used.saturating_sub(index).max(size).max(1);
        Ok(month.mul_f64(on * size as f64 / all as f64))
    }

    pub(super) async fn check_chunks(&self) {
        let mut due = Instant::now();
        loop {
            let asked = self.chunks.asked.lock().unwrap().first().copied();
            if let Some(chunk) = asked {
                self.read_chunk(chunk, 1).await;
                self.chunks.asked.lock().unwrap().remove(&chunk);
                continue;
            }
            if Instant::now() >= due {
                due = Instant::now()
                    + self.check_next().await.unwrap_or_else(|error| {
                        tracing::warn!(error = format!("{error:#}"), "cannot check sealed chunks");
                        HOUR
                    });
            }
            let _ = timeout_at(due, self.chunks.check.notified()).await;
        }
    }

    pub(super) async fn mend_chunks(&self) {
        let known = self.chunks.saved.lock().unwrap().damaged.clone();
        for chunk in known {
            self.read_chunk(chunk, 1).await;
        }
        loop {
            self.mend_damaged().await;
            let _ = timeout(LOOK_AGAIN, self.chunks.mend.notified()).await;
        }
    }

    pub(crate) async fn mend_damaged(&self) {
        let _mending = self.chunks.mending.lock().await;
        let Ok(writer) = self.archive_writer() else {
            return;
        };
        let damaged = blocking(move || writer.with_store(|s| s.damaged_chunks())).await;
        let damaged = damaged.unwrap_or_default().into_iter();
        let damaged: BTreeMap<_, _> = damaged
            .filter_map(|(site, path)| Some((SealedChunk::parse(&path)?, (site, path))))
            .collect();
        self.chunks.update(&self.dir, |saved| {
            let now: BTreeSet<_> = damaged.keys().copied().collect();
            saved.found += now.difference(&saved.damaged).count() as u64;
            saved.damaged = now;
        });
        let known = |chunk: &SealedChunk, _: &mut _| damaged.contains_key(chunk);
        self.chunks.tried.lock().unwrap().retain(known);
        for (chunk, (site, path)) in damaged {
            let own = self.endpoint.id();
            let (mut archivers, _) = self.keep.try_now(Job::Archive, &site, Purpose::Handover);
            archivers.retain(|id| *id != own);
            let tried = self.chunks.tried.lock().unwrap().get(&chunk).cloned();
            if tried.is_some_and(|(at, asked)| asked == archivers && at.elapsed() < TRY_AGAIN) {
                continue;
            }
            if let Err(error) = self.mend(&site, &path, chunk, &archivers).await {
                tracing::warn!(%site, file = %path.display(), error = format!("{error:#}"), "no archiver could supply a damaged chunk");
                let mut tried = self.chunks.tried.lock().unwrap();
                tried.insert(chunk, (Instant::now(), archivers));
                continue;
            }
            tracing::info!(%site, file = %path.display(), "a damaged chunk is repaired");
            self.chunks.tried.lock().unwrap().remove(&chunk);
            self.chunks.update(&self.dir, |saved| {
                saved.damaged.remove(&chunk);
                saved.repaired += 1;
            });
            self.keep.after_repair(self, &site).await;
        }
    }

    async fn mend(
        &self,
        site: &str,
        path: &Path,
        chunk: SealedChunk,
        archivers: &[EndpointId],
    ) -> Result<()> {
        let good = tempfile::NamedTempFile::new_in(&self.dir)?;
        let twin = self
            .archive_writer()?
            .with_store(|s| s.good_twin(site, path));
        let mut supplied = Err(anyhow::anyhow!("no other archiver"));
        if let Some(twin) = twin {
            supplied = self.copy_twin(twin, chunk, &good).await;
        }
        for &id in archivers {
            if supplied.is_ok() {
                break;
            }
            let fetched = timeout(TRANSFER, self.fetch_chunk(id, site, chunk, &good)).await;
            supplied = fetched.unwrap_or_else(|late| Err(late.into()));
        }
        supplied?;
        let sizes = [path, good.path()].map(|file| file.metadata().map_or(0, |file| file.len()));
        let (writer, path) = (self.archive_writer()?, path.to_owned());
        blocking(move || {
            writer.with_store(|s| s.mend(&path, good.path()))?;
            let _ = good.into_temp_path().keep();
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        keep::account(&self.used, (sizes[0], sizes[1]));
        Ok(())
    }

    async fn copy_twin(
        &self,
        twin: PathBuf,
        chunk: SealedChunk,
        good: &tempfile::NamedTempFile,
    ) -> Result<()> {
        let to = good.path().to_owned();
        blocking(move || {
            std::fs::copy(twin, &to)?;
            let mut hash = blake3::Hasher::new();
            hash.update_reader(std::fs::File::open(&to)?)?;
            ensure!(
                Hash::from(hash.finalize()) == chunk.hash,
                "the twin is damaged too"
            );
            Ok(())
        })
        .await?
    }

    async fn fetch_chunk(
        &self,
        id: EndpointId,
        site: &str,
        chunk: SealedChunk,
        good: &tempfile::NamedTempFile,
    ) -> Result<()> {
        let request = Session::Chunk(site.to_owned(), chunk.hash);
        let (conn, mut rx) = self.begin(self.address(id).await, &request).await?;
        let mut size = [0; 8];
        timeout(HANDSHAKE, rx.read_exact(&mut size)).await??;
        let size = u64::from_le_bytes(size);
        ensure!((1..=keep::MAX_FILE).contains(&size));
        good.as_file().set_len(0)?;
        receive_blob(conn, chunk.hash, size, good).await
    }

    pub(super) async fn serve_chunk(
        &self,
        conn: Connection,
        mut tx: SendStream,
        site: String,
        hash: Hash,
    ) -> Result<()> {
        let own = self.endpoint.id();
        ensure!(self.keep.archivers(&site).contains(&own), "not an archiver");
        let files = self
            .archive_writer()?
            .with_store(|s| s.sealed_chunks(&site))?;
        let mut files = files.into_iter().map(keep::chunk);
        let chunk = files
            .find(|chunk| chunk.hash == hash)
            .context("no such chunk")?;
        let (_, size) = self.local(chunk).await?;
        tx.write_all(&size.to_le_bytes()).await?;
        self.provide(&conn, chunk).await?;
        tx.finish()?;
        Ok(())
    }
}
