use super::{
    ARCHIVE, INDEX, Replication, Reservation, Segment, Session,
    protocol::{HANDSHAKE, TRANSFER, blocking},
    transfer::receive_blob,
};
use anyhow::{Context, Result, ensure};
use futures::future::join_all;
use iroh::{
    EndpointId,
    endpoint::{Connection, SendStream},
};
use iroh_blobs::Hash;
use owc_store::{ArchiveFile, SignedCapture};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::{Instant, timeout, timeout_at},
};

const WINDOW: Duration = Duration::from_millis(50);
const MAX_FILE: u64 = (256 << 20) + owc_store::MAX_CAPTURE;

#[derive(Deserialize)]
struct Piece {
    writer: EndpointId,
    holders: BTreeSet<EndpointId>,
}

struct Pending {
    capture: SignedCapture,
    bytes: u64,
    site: String,
    permit: tokio::sync::OwnedSemaphorePermit,
    reply: oneshot::Sender<io::Result<()>>,
}

pub(super) struct Keep {
    pieces: BTreeMap<String, Piece>,
    send: mpsc::Sender<Pending>,
    receive: Mutex<Option<mpsc::Receiver<Pending>>>,
    changed: watch::Sender<()>,
}

impl Keep {
    pub(super) fn read(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join("holders.json");
        if !path.try_exists()? {
            return Ok(None);
        }
        let pieces = serde_json::from_slice(&std::fs::read(path)?)?;
        let (send, receive) = mpsc::channel(1024);
        Ok(Some(Self {
            pieces,
            send,
            receive: Mutex::new(Some(receive)),
            changed: watch::Sender::new(()),
        }))
    }

    pub(super) fn changed(&self) {
        self.changed.send_replace(());
    }

    pub(super) async fn write(
        &self,
        peer: &Replication,
        capture: &SignedCapture,
        bytes: u64,
    ) -> io::Result<bool> {
        let part = capture.part()?;
        if !self
            .pieces
            .get(&part.site)
            .is_some_and(|p| p.writer == peer.endpoint.id())
        {
            return Err(io::Error::other("not the writer for this piece"));
        }
        let permit = peer
            .live_bytes
            .clone()
            .acquire_many_owned(u32::try_from(bytes).map_err(io::Error::other)?)
            .await
            .map_err(io::Error::other)?;

        let (reply, rx) = oneshot::channel();
        self.send
            .send(Pending {
                capture: capture.clone(),
                bytes,
                site: part.site,
                permit,
                reply,
            })
            .await
            .map_err(|_| io::Error::other("writer stopped"))?;
        rx.await.map_err(io::Error::other)??;
        Ok(true)
    }

    async fn groups(&self, peer: &Replication) {
        let mut receive = self.receive.lock().unwrap().take().unwrap();
        while let Some(first) = receive.recv().await {
            let until = Instant::now() + WINDOW;
            let mut pending = vec![first];
            while pending.len() < 1024 && Instant::now() < until {
                let Ok(Some(next)) = timeout_at(until, receive.recv()).await else {
                    break;
                };
                pending.push(next);
            }
            let Some(writer) = peer.writer.get().and_then(|w| w.upgrade()) else {
                return;
            };
            let dir = peer.dir.clone();
            let used = peer.used.clone();
            if let Err(e) = blocking(move || {
                let mut groups = BTreeMap::<_, Vec<_>>::new();
                for item in pending {
                    groups.entry(item.site.clone()).or_default().push(item);
                }
                for group in groups.into_values() {
                    let bytes = group.iter().map(|item| item.bytes).sum();
                    let (captures, replies): (Vec<_>, Vec<_>) = group
                        .into_iter()
                        .map(|item| (item.capture, (item.permit, item.reply)))
                        .unzip();
                    let result = (|| -> Result<()> {
                        let space = Reservation::new(&used, &dir, bytes)?;
                        ensure!(
                            space.fits_capture(&dir, ARCHIVE) && space.fits_capture(&dir, INDEX),
                            "insufficient contribution"
                        );
                        let kept = writer.with_store(|store| store.archive_group(&captures))?;
                        space.commit(kept.iter().map(|k| k.warc_bytes).sum());
                        Ok(())
                    })();
                    for (_, reply) in replies {
                        let _ = reply.send(
                            result
                                .as_ref()
                                .map(|_| ())
                                .map_err(|e| io::Error::other(e.to_string())),
                        );
                    }
                }
            })
            .await
            {
                eprintln!("owc: confirming captures: {e}");
                return;
            }
            self.changed();
        }
    }

    pub(super) async fn run(&self, peer: &Replication) {
        let own = peer.endpoint.id();
        let following = self
            .pieces
            .iter()
            .filter(|(_, piece)| piece.writer != own && piece.holders.contains(&own))
            .map(|(site, piece)| async move {
                loop {
                    if let Err(error) = peer.follow(site, piece.writer).await {
                        eprintln!("owc: following {site}: {error:#}");
                    }
                    tokio::select! {
                        _ = peer.changed.notified() => (),
                        _ = tokio::time::sleep(Duration::from_secs(10)) => ()
                    }
                }
            });
        tokio::join!(self.groups(peer), join_all(following));
    }
}

fn inventory(files: &[ArchiveFile]) -> Hash {
    let mut hash = blake3::Hasher::new();
    for file in files {
        hash.update(&file.hash);
    }
    Hash::from_bytes(*hash.finalize().as_bytes())
}

fn segment(file: ArchiveFile) -> Segment {
    Segment {
        day: chrono::DateTime::from_timestamp_nanos(file.id as i64).date_naive(),
        hash: Hash::from_bytes(file.hash),
    }
}

impl Replication {
    fn archive_writer(&self) -> Result<Arc<owc_crawl::CrawlStore>> {
        self.writer
            .get()
            .and_then(|w| w.upgrade())
            .context("writer stopped")
    }

    pub(super) async fn serve_follow(
        &self,
        conn: Connection,
        mut tx: SendStream,
        site: String,
        inventory_hash: Hash,
        mut offset: Option<(u64, u64)>,
    ) -> Result<()> {
        let keep = self.keep.as_ref().context("not following")?;
        let piece = keep.pieces.get(&site).context("unknown piece")?;
        ensure!(piece.writer == self.endpoint.id() && piece.holders.contains(&conn.remote_id()));
        let mut changes = keep.changed.subscribe();
        let mut known = BTreeSet::new();
        let mut replies = None;
        loop {
            changes.borrow_and_update();
            ensure!(!self.fleets.removed(conn.remote_id()) && self.allows(ARCHIVE, 0));
            let writer = self.archive_writer()?;
            let name = site.clone();
            let first = replies.is_none();
            let (mut sealed, open) = blocking(move || {
                writer.with_store(|s| {
                    let open = s.open_bytes(&name)?;
                    let same_file = offset
                        .is_some_and(|(id, _)| open.as_ref().is_some_and(|(f, _)| f.id == id));
                    let sealed = if first || !same_file {
                        s.sealed_archives(&name)?
                    } else {
                        Vec::new()
                    };
                    Ok::<_, io::Error>((sealed, open))
                })
            })
            .await??;
            if first {
                let same = inventory(&sealed) == inventory_hash;
                tx.write_all(&[u8::from(same)]).await?;
                let mut stream = timeout(HANDSHAKE, conn.accept_uni()).await??;
                timeout(HANDSHAKE, async {
                    let mut count = [0; 8];
                    stream.read_exact(&mut count).await?;
                    let count = u64::from_le_bytes(count);
                    ensure!(count <= sealed.len() as u64);
                    if same {
                        ensure!(count == 0);
                        known.extend(sealed.iter().map(|f| segment(*f).hash));
                    } else {
                        for _ in 0..count {
                            let mut bytes = [0; 32];
                            stream.read_exact(&mut bytes).await?;
                            known.insert(Hash::from_bytes(bytes));
                        }
                    }
                    Ok::<_, anyhow::Error>(())
                })
                .await??;
                replies = Some(stream);
            }
            let replies = replies.as_mut().unwrap();
            sealed.retain(|f| !known.contains(&segment(*f).hash));
            for (file, source) in sealed
                .into_iter()
                .map(|f| (f, None))
                .chain(open.map(|(f, s)| (f, Some(s))))
            {
                let sealed = source.is_none();
                let start = match offset {
                    Some((id, n)) => {
                        ensure!(id == file.id && n <= file.end);
                        n
                    }
                    None => 0,
                };
                if !sealed && start == file.end {
                    continue;
                }
                let blob = sealed && start == 0;
                let mut header = vec![if blob { 2 } else { u8::from(sealed) }];
                header.extend(file.id.to_le_bytes());
                header.extend(file.end.to_le_bytes());
                header.extend(file.hash);
                tx.write_all(&header).await?;
                if blob {
                    timeout(TRANSFER, self.provide(&conn, segment(file))).await??;
                } else if start < file.end {
                    use tokio::io::{AsyncReadExt, AsyncSeekExt};
                    let mut input = match source {
                        Some(file) => tokio::fs::File::from_std(file),
                        None => {
                            tokio::fs::File::open(segment(file).path(&self.dir, "archive")).await?
                        }
                    };
                    input.seek(io::SeekFrom::Start(start)).await?;
                    ensure!(
                        timeout(
                            TRANSFER,
                            tokio::io::copy_buf(
                                &mut tokio::io::BufReader::with_capacity(
                                    256 << 10,
                                    input.take(file.end - start)
                                ),
                                &mut tx
                            )
                        )
                        .await??
                            == file.end - start
                    );
                }
                let mut ack = [0; 16];
                timeout(TRANSFER, replies.read_exact(&mut ack)).await??;
                ensure!(ack == header[1..17]);
                if sealed {
                    known.insert(segment(file).hash);
                    offset = None;
                } else {
                    offset = Some((file.id, file.end));
                }
            }
            tokio::select! { _=conn.closed()=>return Ok(()), result=changes.changed()=>result? }
        }
    }

    async fn follow(&self, site: &str, writer: EndpointId) -> Result<()> {
        let (sealed, mut open) = self
            .archive_writer()?
            .with_store(|s| Ok::<_, io::Error>((s.sealed_archives(site)?, s.open_archive(site))))?;
        let request = Session::Follow(
            site.to_owned(),
            inventory(&sealed),
            open.map(|f| (f.id, f.end)),
        );
        let (conn, mut rx) = self.begin(self.address(writer).await, &request).await?;
        let mut ready = [0];
        timeout(HANDSHAKE, rx.read_exact(&mut ready)).await??;
        ensure!(ready[0] <= 1);
        let mut ack = conn.open_uni().await?;
        let missing = if ready == [0] { sealed.as_slice() } else { &[] };
        ack.write_all(&(missing.len() as u64).to_le_bytes()).await?;
        for file in missing {
            ack.write_all(&file.hash).await?;
        }
        loop {
            let mut header = [0; 49];
            rx.read_exact(&mut header).await?;
            ensure!(!self.fleets.removed(writer));
            let file = ArchiveFile {
                id: u64::from_le_bytes(header[1..9].try_into()?),
                end: u64::from_le_bytes(header[9..17].try_into()?),
                hash: header[17..].try_into()?,
            };
            let start = open.map_or(0, |f| f.end);
            ensure!(
                header[0] <= 2
                    && file.id <= i64::MAX as u64
                    && open.is_none_or(|f| f.id == file.id)
                    && (1..=MAX_FILE).contains(&file.end)
                    && start <= file.end
            );
            let length = file.end - start;
            let blob = header[0] == 2;
            ensure!(!blob || start == 0);
            let space = length * (if blob { 2 } else { 1 }) + owc_store::fingerprint::INPUT_BYTES;
            ensure!(self.admits(ARCHIVE, space) && self.admits(INDEX, space));
            let reservation = self.reserve(space)?;
            let _permit = self
                .live_bytes
                .acquire_many(length.min(super::LIVE_BYTES as u64) as u32)
                .await?;
            let bytes = if blob {
                let temp = tempfile::NamedTempFile::new_in(&self.dir)?;
                receive_blob(conn.clone(), segment(file).hash, file.end, &temp).await?;
                tokio::fs::read(temp.path()).await?
            } else {
                let mut bytes = vec![0; length as usize];
                timeout(TRANSFER, rx.read_exact(&mut bytes)).await??;
                bytes
            };
            ensure!(
                reservation.fits_capture(&self.dir, ARCHIVE)
                    && reservation.fits_capture(&self.dir, INDEX)
            );
            let name = site.to_owned();
            let holder = self.archive_writer()?;
            let sealed = header[0] != 0;
            blocking(move || {
                holder.with_store(|s| -> Result<()> {
                    if !bytes.is_empty() {
                        s.follow(&name, file, start, &bytes)?;
                    }
                    if sealed {
                        s.seal_followed(&name, file)?;
                    }
                    Ok(())
                })
            })
            .await??;
            reservation.commit(length);
            open = (!sealed).then_some(file);
            ack.write_all(&header[1..17]).await?;
        }
    }
}
