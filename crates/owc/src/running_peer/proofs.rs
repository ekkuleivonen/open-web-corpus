use super::{RunningPeer, SealedChunk, Session, keep, protocol::blocking};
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
use rand::RngExt;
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

#[derive(Clone, Copy, PartialEq)]
enum Use {
    Sending,
    Proving,
}

#[derive(Default)]
pub(super) struct InUse {
    chunks: Mutex<BTreeMap<Hash, (Use, usize)>>,
    freed: Notify,
}

pub(super) struct Held<'a> {
    uses: &'a InUse,
    hash: Hash,
}

impl InUse {
    async fn hold(&self, hash: Hash, wanted: Use) -> Held<'_> {
        loop {
            let mut freed = std::pin::pin!(self.freed.notified());
            freed.as_mut().enable();
            {
                let mut chunks = self.chunks.lock().unwrap();
                let (now, count) = chunks.entry(hash).or_insert((wanted, 0));
                if *now == wanted {
                    *count += 1;
                    return Held { uses: self, hash };
                }
            }
            freed.await;
        }
    }

    pub(super) async fn send(&self, hash: Hash) -> Held<'_> {
        self.hold(hash, Use::Sending).await
    }

    pub(super) async fn prove(&self, hash: Hash) -> Held<'_> {
        self.hold(hash, Use::Proving).await
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let mut chunks = self.uses.chunks.lock().unwrap();
        let (_, count) = chunks.get_mut(&self.hash).unwrap();
        *count -= 1;
        if *count == 0 {
            chunks.remove(&self.hash);
            self.uses.freed.notify_waiters();
        }
    }
}

async fn check_pieces(conn: &Connection, hash: Hash) -> Result<()> {
    let (size, _) = get_verified_size(conn, &hash).await?;
    let piece = IROH_BLOCK_SIZE.bytes() as u64;
    let pieces = size.div_ceil(piece);
    if pieces <= 1 {
        return Ok(());
    }
    let ranges = (0..PIECES).fold(ChunkRanges::empty(), |ranges, _| {
        let start = rand::rng().random_range(0..pieces) * piece;
        ranges | ChunkRanges::bytes(start..start + piece)
    });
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
    closing.next().await?;
    Ok(())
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
        let request = Session::Prove(confirmed);
        let (conn, _rx) = self.begin(self.address(holder).await, &request).await?;
        let Session::Prove(mut confirmed) = request else {
            unreachable!()
        };
        let conn = &conn;
        let mut answers = stream::iter(hashes)
            .map(|hash| async move {
                let Ok(_held) = timeout(PROOF, self.in_use.prove(hash)).await else {
                    return Some((hash, false));
                };
                let proof = timeout(PROOF, check_pieces(conn, hash)).await.ok()?;
                if let Err(error) = &proof {
                    tracing::warn!(peer = %holder, chunk = %hash, error = format!("{error:#}"), "an archiver did not prove that it holds a sealed chunk");
                }
                Some((hash, proof.is_ok()))
            })
            .buffer_unordered(AT_ONCE);
        let mut proven = BTreeSet::new();
        while let Some(answer) = answers.next().await {
            let Some((hash, held)) = answer else {
                tracing::warn!(peer = %holder, "an archiver took too long to prove that it holds a sealed chunk");
                break;
            };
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
        let chunks = blocking(move || {
            writer.with_store(|store| {
                let mut chunks = BTreeMap::<Hash, SealedChunk>::new();
                for (site, hashes) in sites {
                    let files = store.sealed_chunks(&site)?.into_iter().map(keep::chunk);
                    let asked = files.filter(|chunk| hashes.contains(&chunk.hash));
                    chunks.extend(asked.map(|chunk| (chunk.hash, chunk)));
                }
                Ok::<_, std::io::Error>(chunks)
            })
        })
        .await??;
        let (conn, chunks) = (&conn, &chunks);
        stream::unfold((), |()| async {
            let streams = conn.accept_bi().await.ok()?;
            Some((streams, ()))
        })
        .for_each_concurrent(AT_ONCE, |streams| async move {
            let sent = self.send_blob(conn, streams, |request| {
                ensure!(request.ranges.is_blob(), "expected one chunk");
                chunks.get(&request.hash).copied().context("no such chunk")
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
