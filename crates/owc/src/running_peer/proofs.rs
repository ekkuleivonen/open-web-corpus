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
type Files = BTreeMap<Hash, ArchiveChunk>;

#[derive(Clone, Copy, PartialEq)]
enum Use {
    Sending,
    Proving,
}

#[derive(Default)]
pub(super) struct InUse {
    chunks: Mutex<BTreeMap<u64, (Use, usize)>>,
    freed: Notify,
}

pub(super) struct Held<'a> {
    uses: &'a InUse,
    id: u64,
}

impl InUse {
    async fn hold(&self, id: u64, wanted: Use) -> Held<'_> {
        loop {
            let mut freed = std::pin::pin!(self.freed.notified());
            freed.as_mut().enable();
            {
                let mut chunks = self.chunks.lock().unwrap();
                let (now, count) = chunks.entry(id).or_insert((wanted, 0));
                if *now == wanted {
                    *count += 1;
                    return Held { uses: self, id };
                }
            }
            freed.await;
        }
    }

    pub(super) async fn send(&self, id: u64) -> Held<'_> {
        self.hold(id, Use::Sending).await
    }

    pub(super) async fn prove(&self, id: u64) -> Held<'_> {
        self.hold(id, Use::Proving).await
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let mut chunks = self.uses.chunks.lock().unwrap();
        let (_, count) = chunks.get_mut(&self.id).unwrap();
        *count -= 1;
        if *count == 0 {
            chunks.remove(&self.id);
            self.uses.freed.notify_waiters();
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
    let chosen = (0..PIECES).map(|_| rand::rng().random_range(0..pieces));
    let ranges = chosen
        .chain([pieces - 1])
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
                let _held = match ids.get(&hash) {
                    Some(id) => match timeout(PROOF, self.in_use.prove(*id)).await {
                        Ok(held) => Some(held),
                        Err(_) => return Some((hash, false)),
                    },
                    None => None,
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
