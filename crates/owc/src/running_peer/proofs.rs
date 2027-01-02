use super::{RunningPeer, Session, protocol::blocking};
use anyhow::{Context, Result, ensure};
use futures::{StreamExt, stream};
use iroh::{EndpointId, endpoint::Connection};
use iroh_blobs::{
    Hash,
    get::{
        fsm::{self, BlobContentNext, ConnectedNext, EndBlobNext},
        request::get_verified_size,
    },
    protocol::{ChunkRanges, ChunkRangesExt, ChunkRangesSeq, GetRequest},
    store::IROH_BLOCK_SIZE,
};
use owc_crawl::CrawlStore;
use owc_store::ArchiveChunk;
use rand::seq::index::sample;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
    time::Duration,
};
use tokio::{sync::Notify, time::timeout};

const PIECES: usize = 4;
const AT_ONCE: usize = 4;
const PROOF: Duration = Duration::from_secs(30);

pub(super) type SiteHashes = Vec<(String, Vec<Hash>)>;
type Files = BTreeMap<Hash, ArchiveChunk>;

#[derive(Default)]
pub(super) struct Pauses {
    chunks: Mutex<BTreeMap<u64, usize>>,
    ended: Notify,
}

pub(super) struct Pause<'a> {
    pauses: &'a Pauses,
    id: u64,
}

impl Pauses {
    pub(super) fn pause(&self, id: u64) -> Pause<'_> {
        *self.chunks.lock().unwrap().entry(id).or_default() += 1;
        Pause { pauses: self, id }
    }

    pub(super) async fn wait(&self, id: u64) {
        loop {
            let mut ended = std::pin::pin!(self.ended.notified());
            ended.as_mut().enable();
            if !self.chunks.lock().unwrap().contains_key(&id) {
                return;
            }
            ended.await;
        }
    }
}

impl Drop for Pause<'_> {
    fn drop(&mut self) {
        let mut chunks = self.pauses.chunks.lock().unwrap();
        let count = chunks.get_mut(&self.id).unwrap();
        *count -= 1;
        if *count == 0 {
            chunks.remove(&self.id);
            self.pauses.ended.notify_waiters();
        }
    }
}

fn held_files(writer: &CrawlStore, sites: SiteHashes) -> std::io::Result<Files> {
    writer.with_store(|store| {
        let mut held = Files::new();
        for (site, hashes) in sites {
            let files = store.sealed_chunks(&site)?.into_iter();
            let files = files.map(|file| (Hash::from_bytes(file.hash), file));
            held.extend(files.filter(|(hash, _)| hashes.contains(hash)));
        }
        Ok(held)
    })
}

pub(super) async fn check_pieces(conn: &Connection, hash: Hash) -> Result<u64> {
    let (size, _) = get_verified_size(conn, &hash).await?;
    let piece = IROH_BLOCK_SIZE.bytes() as u64;
    let pieces = size.div_ceil(piece);
    ensure!(pieces > 0, "an empty chunk");
    let last = pieces - 1;
    let others = sample(&mut rand::rng(), last as usize, PIECES.min(last as usize));
    let ranges = others
        .into_iter()
        .map(|at| at as u64)
        .chain([last])
        .map(|at| ChunkRanges::bytes(at * piece..(at + 1) * piece))
        .fold(ChunkRanges::empty(), |all, one| all | one);
    let request = GetRequest::new(hash, ChunkRangesSeq::from_ranges([ranges]));
    let started = fsm::start(conn.clone(), request, Default::default());
    let ConnectedNext::StartRoot(root) = started.next().await?.next().await? else {
        anyhow::bail!("no pieces were asked for")
    };
    let (mut content, claimed) = root.next().next().await?;
    ensure!(claimed == size, "the size of the chunk changed");
    let end = loop {
        match content.next().await {
            BlobContentNext::More((next, item)) => {
                item?;
                content = next;
            }
            BlobContentNext::Done(end) => break end,
        }
    };
    let EndBlobNext::Closing(closing) = end.next() else {
        anyhow::bail!("more than one chunk was sent")
    };
    Ok(closing.next().await?.payload_bytes_read)
}

impl RunningPeer {
    pub(super) async fn proven(
        &self,
        holder: EndpointId,
        confirmed: SiteHashes,
    ) -> Result<SiteHashes> {
        let hashes: BTreeSet<_> = confirmed
            .iter()
            .flat_map(|(_, hashes)| hashes.iter().copied())
            .collect();
        if hashes.is_empty() {
            return Ok(confirmed);
        }
        let (writer, sites) = (self.archive_writer()?, confirmed.clone());
        let ids = blocking(move || {
            let files = held_files(&writer, sites)?;
            Ok::<_, std::io::Error>(files.into_iter().map(|(hash, file)| (hash, file.id)))
        });
        let ids: BTreeMap<_, _> = ids.await??.collect();
        let request = Session::Prove(confirmed);
        let (conn, _rx) = self.begin(self.address(holder).await, &request).await?;
        let Session::Prove(mut confirmed) = request else {
            unreachable!()
        };
        let (conn, ids) = (&conn, &ids);
        let mut answers = stream::iter(hashes)
            .map(|hash| async move {
                let _pause = ids.get(&hash).map(|id| self.pauses.pause(*id));
                let proof = timeout(PROOF, check_pieces(conn, hash)).await;
                let proof = proof.unwrap_or_else(|late| Err(late.into()));
                if let Err(error) = &proof {
                    tracing::warn!(peer = %holder, chunk = %hash, error = format!("{error:#}"), "an archiver did not prove that it holds a sealed chunk");
                }
                (hash, proof.is_ok())
            })
            .buffer_unordered(AT_ONCE);
        let mut proven = BTreeSet::new();
        while let Some((hash, held)) = answers.next().await {
            if held {
                proven.insert(hash);
            } else if conn.close_reason().is_some() {
                break;
            }
        }
        conn.close(0u8.into(), b"done");
        for (_, hashes) in &mut confirmed {
            hashes.retain(|hash| proven.contains(hash));
        }
        Ok(confirmed)
    }

    pub(super) async fn serve_proofs(&self, conn: Connection, sites: SiteHashes) -> Result<()> {
        let writer = self.archive_writer()?;
        let files = blocking(move || held_files(&writer, sites)).await??;
        let (conn, files) = (&conn, &files);
        stream::unfold((), |()| async {
            let streams = conn.accept_bi().await.ok()?;
            Some((streams, ()))
        })
        .for_each_concurrent(AT_ONCE, |streams| async move {
            let sent = self.send_blob(conn, streams, |request| {
                ensure!(request.ranges.is_blob(), "expected one chunk");
                files.get(&request.hash).copied().context("no such chunk")
            });
            if let Err(error) = sent.await {
                tracing::debug!(
                    error = format!("{error:#}"),
                    "cannot prove that a sealed chunk is held"
                );
            }
        })
        .await;
        Ok(())
    }
}
