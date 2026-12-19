mod end;
mod recovery;
use super::{
    Replication, Reservation, Segment, Session,
    protocol::{Follow, FrontierRequest, HANDSHAKE, Place, TRANSFER, blocking},
    transfer::receive_blob,
};
use anyhow::{Context, Result, ensure};
use futures::{StreamExt, stream};
use iroh::{
    EndpointId,
    endpoint::{Connection, SendStream},
};
use iroh_blobs::Hash;
use owc_store::{ArchiveFile, SignedCapture};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::{Instant, timeout, timeout_at},
};

const WINDOW: Duration = Duration::from_millis(50);
const MAX_FILE: u64 = (256 << 20) + owc_store::MAX_CAPTURE;
type Offer = (String, Option<u64>);
type Board = Vec<owc_ranking::Peer<String>>;

fn holders(board: &[owc_ranking::Peer<String>], site: &str) -> Vec<EndpointId> {
    let order = owc_ranking::ranking(board, site.as_bytes());
    owc_ranking::choose(&order, |taken| taken.len() >= 3, |_| true)
        .into_iter()
        .map(|id| id.parse().unwrap())
        .collect()
}

fn first_answering(
    board: &Board,
    site: &str,
    skipped: &watch::Sender<recovery::Skipped>,
) -> Option<EndpointId> {
    let skipped = skipped.borrow();
    holders(board, site)
        .into_iter()
        .find(|id| !skipped.get(site).is_some_and(|ids| ids.contains(id)))
}

#[test]
fn the_same_board_in_any_order_names_the_same_holders_in_order() {
    let mut board: Board = (1..=6)
        .map(|i| owc_ranking::Peer {
            id: iroh::SecretKey::from_bytes(&[i; 32]).public().to_string(),
            weight: u64::from(i),
        })
        .collect();
    let first = holders(&board, "example.com");
    board.reverse();
    assert_eq!(first, holders(&board, "example.com"));
    assert_eq!(first.len(), 3);
}

#[derive(Default)]
struct Piece {
    receipts: watch::Sender<BTreeMap<EndpointId, ArchiveFile>>,
    pace: Option<Arc<owc_fetcher::rate::FrontierPace>>,
    frontier: Weak<owc_crawl::frontier::Frontier>,
    following: Weak<(EndpointId, u64)>,
    agreed: Option<Instant>,
    confirmed: BTreeMap<EndpointId, BTreeSet<Hash>>,
}

struct Pending {
    capture: SignedCapture,
    bytes: u64,
    site: String,
    permit: tokio::sync::OwnedSemaphorePermit,
    reply: oneshot::Sender<io::Result<Option<u64>>>,
}

pub(super) struct Keep {
    pub(super) recovery: recovery::Recovery,
    view: watch::Sender<Board>,
    pieces: Mutex<BTreeMap<String, Piece>>,
    pub(super) submit: mpsc::Sender<super::dispatcher::Submission>,
    submissions: Mutex<Option<mpsc::Receiver<super::dispatcher::Submission>>>,
    sealed: mpsc::UnboundedSender<Offer>,
    seals: Mutex<Option<mpsc::UnboundedReceiver<Offer>>>,
    send: mpsc::Sender<Pending>,
    receive: Mutex<Option<mpsc::Receiver<Pending>>>,
    changed: watch::Sender<()>,
}

impl Keep {
    pub(super) fn new() -> Self {
        let (send, receive) = mpsc::channel(1024);
        let (submit, submissions) = mpsc::channel(super::routes::MAX_ROOTS);
        let (sealed, seals) = mpsc::unbounded_channel();
        Self {
            recovery: Default::default(),
            view: watch::Sender::new(Vec::new()),
            pieces: Mutex::default(),
            submit,
            submissions: Mutex::new(Some(submissions)),
            sealed,
            seals: Mutex::new(Some(seals)),
            send,
            receive: Mutex::new(Some(receive)),
            changed: watch::Sender::new(()),
        }
    }

    pub(super) fn storage_peers(&self) -> Vec<EndpointId> {
        self.view
            .borrow()
            .iter()
            .filter_map(|p| p.id.parse().ok())
            .collect()
    }

    pub(super) fn has_holders(&self) -> bool {
        !self.view.borrow().is_empty()
    }

    pub(super) fn holders(&self, site: &str) -> Vec<EndpointId> {
        holders(&self.view.borrow(), site)
    }

    pub(super) fn dispatcher(&self, site: &str) -> io::Result<EndpointId> {
        first_answering(&self.view.borrow(), site, &self.recovery.skipped)
            .ok_or_else(|| io::Error::other(format!("no dispatcher for {site}")))
    }

    pub(super) fn pace(
        &self,
        site: &str,
        limit: std::num::NonZeroU32,
    ) -> Arc<owc_fetcher::rate::FrontierPace> {
        self.pieces
            .lock()
            .unwrap()
            .entry(site.into())
            .or_default()
            .pace
            .get_or_insert_with(|| Arc::new(owc_fetcher::rate::FrontierPace::new(limit)))
            .clone()
    }

    pub(super) fn frontier(&self, site: &str) -> Result<Arc<owc_crawl::frontier::Frontier>> {
        let mut pieces = self.pieces.lock().unwrap();
        let piece = pieces.entry(site.into()).or_default();
        if let Some(frontier) = piece.frontier.upgrade() {
            return Ok(frontier);
        }
        let frontier = owc_crawl::frontier::Frontier::open()?;
        piece.frontier = Arc::downgrade(&frontier);
        Ok(frontier)
    }

    pub(super) fn compared(&self, site: &str, other: EndpointId) {
        if self.holders(site).contains(&other) {
            self.pieces
                .lock()
                .unwrap()
                .entry(site.into())
                .or_default()
                .agreed = Some(Instant::now());
        }
    }

    pub(super) fn agreement(&self, site: &str, own: EndpointId) -> Result<Option<u64>> {
        let holders = self.holders(site);
        ensure!(holders.contains(&own), "not a holder of {site}");
        if holders.len() == 1 {
            return Ok(None);
        }
        let agreed = self
            .pieces
            .lock()
            .unwrap()
            .get(site)
            .and_then(|piece| piece.agreed)
            .context("cannot tell yet: holder has not compared sealed files")?;
        Ok(Some(agreed.elapsed().as_secs()))
    }

    pub(super) fn refresh(&self, view: Board) {
        self.view.send_if_modified(|old| {
            if *old == view {
                return false;
            }
            for (site, piece) in self.pieces.lock().unwrap().iter_mut() {
                let before = holders(old, site);
                let after = holders(&view, site);
                if before != after {
                    piece.agreed = None;
                    piece.confirmed.clear();
                    piece.receipts.send_replace(BTreeMap::new());
                }
            }
            *old = view;
            true
        });
    }

    pub(super) fn answering(&self, id: EndpointId) {
        if self
            .recovery
            .skipped
            .borrow()
            .values()
            .any(|ids| ids.contains(&id))
        {
            self.recovery.recheck.notify_waiters();
        }
    }

    pub(super) fn reconnected(&self) {
        self.view.send_modify(|_| ());
    }

    pub(super) fn changed(&self, site: &str) {
        self.changed.send_replace(());
        let _ = self.sealed.send((site.into(), None));
    }

    pub(super) fn receipts(
        &self,
        site: &str,
    ) -> watch::Receiver<BTreeMap<EndpointId, ArchiveFile>> {
        self.pieces
            .lock()
            .unwrap()
            .entry(site.to_owned())
            .or_default()
            .receipts
            .subscribe()
    }

    pub(super) fn written(&self, site: &str, id: u64) {
        self.changed.send_replace(());
        let _ = self.sealed.send((site.into(), Some(id)));
    }

    pub(super) fn may_write(&self, site: &str, dispatcher: EndpointId) -> io::Result<()> {
        if self.dispatcher(site)? != dispatcher {
            return Err(io::Error::other(format!("dispatcher changed for {site}")));
        }
        Ok(())
    }

    async fn tell(
        &self,
        peer: &Replication,
        site: &str,
        open: Option<u64>,
        only: Option<EndpointId>,
    ) {
        stream::iter(self.holders(site))
            .filter(|id| {
                futures::future::ready(
                    *id != peer.endpoint.id()
                        && peer.same_version(*id)
                        && only.is_none_or(|other| other == *id),
                )
            })
            .for_each_concurrent(8, |id| async move {
                let _place = peer.requests.place(id, Place::Offer).await;
                let request = FrontierRequest::Offer(site.to_owned(), open);
                let reply = async {
                    let (_conn, mut rx) = peer
                        .frontier_request(peer.address(id).await, request)
                        .await?;
                    let mut answer = [0];
                    timeout(HANDSHAKE, rx.read_exact(&mut answer)).await??;
                    ensure!(answer[0] != 0, "holder refused offer");
                    Ok::<_, anyhow::Error>(())
                };
                let _ = reply.await.inspect_err(|error| {
                    if !self.holders(site).contains(&peer.endpoint.id())
                        && let Some(helper) = peer.helper.get()
                    {
                        helper.logs().write(
                            owc_logs::Line::new("keeping site until holder confirms")
                                .text("site", site)
                                .text("holder", id)
                                .text("reason", error),
                        );
                    }
                });
            })
            .await;
    }

    pub(super) async fn save_record(
        &self,
        peer: &Replication,
        saved: owc_store::WantRecord,
    ) -> Result<Option<ArchiveFile>> {
        let writer = peer.archive_writer()?;
        let dir = peer.dir.clone();
        let used = peer.used.clone();
        let skipped = self.recovery.skipped.clone();
        let view = self.view.subscribe();
        let own = peer.endpoint.id();
        blocking(move || {
            let board = view.borrow();
            let site = saved.site()?;
            ensure!(
                first_answering(&board, &site, &skipped) == Some(own),
                "dispatcher changed for {site}"
            );
            writer.with_store(|store| -> Result<_> {
                if let owc_store::WantRecord::Start(want) = &saved
                    && store.wants(&site)?.iter().any(|(w, _)| w.name == want.name)
                {
                    return Ok(None);
                }
                let bytes = saved.encode()?.len() as u64;
                let space = super::Reservation::new(&used, &dir, bytes)?;
                ensure!(space.fits_capture(&dir), "insufficient contribution");
                if store.following(&site) {
                    store.seal_site(&site)?;
                }
                let file = store.save_want(&saved)?;
                space.commit(bytes);
                Ok(Some(file))
            })
        })
        .await?
    }

    pub(super) async fn write(
        &self,
        peer: &Replication,
        capture: &SignedCapture,
    ) -> io::Result<bool> {
        let bytes = SignedCapture::space_for(capture.encoded().len(), capture.body().len())?;
        let part = capture.part()?;
        let site = part.site.clone();
        self.may_write(&site, peer.endpoint.id())?;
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
        if let Some(id) = rx.await.map_err(io::Error::other)?? {
            self.tell(peer, &site, Some(id), None).await;
        }
        self.may_write(&site, peer.endpoint.id())?;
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
            let skipped = self.recovery.skipped.clone();
            let view = self.view.subscribe();
            let own = peer.endpoint.id();
            if let Err(e) = blocking(move || {
                let mut groups = BTreeMap::<_, Vec<_>>::new();
                for item in pending {
                    groups.entry(item.site.clone()).or_default().push(item);
                }
                for (site, group) in groups {
                    let bytes = group.iter().map(|item| item.bytes).sum();
                    let (captures, replies): (Vec<_>, Vec<_>) = group
                        .into_iter()
                        .map(|item| (item.capture, (item.permit, item.reply)))
                        .unzip();
                    let result = (|| -> Result<Option<u64>> {
                        let space = Reservation::new(&used, &dir, bytes)?;
                        ensure!(space.fits_capture(&dir), "insufficient contribution");
                        let board = view.borrow();
                        ensure!(
                            first_answering(&board, &site, &skipped) == Some(own),
                            "dispatcher changed for {site}"
                        );
                        let (kept, opened) = writer.with_store(|store| {
                            if store.following(&site) {
                                store.seal_site(&site)?;
                            }
                            let old = store.open_archive(&site).map(|f| f.id);
                            let kept = store.archive_group(&captures)?;
                            Ok::<_, io::Error>((
                                kept,
                                store
                                    .open_archive(&site)
                                    .map(|f| f.id)
                                    .filter(|id| Some(*id) != old),
                            ))
                        })?;
                        space.commit(kept.iter().map(|k| k.warc_bytes).sum());
                        Ok(opened)
                    })();
                    for (i, (_, reply)) in replies.into_iter().enumerate() {
                        let _ = reply.send(
                            result
                                .as_ref()
                                .map(|opened| opened.filter(|_| i == 0))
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
            self.changed.send_replace(());
        }
    }

    async fn reconcile(&self, peer: &Replication, only: Option<EndpointId>) {
        let Ok(writer) = peer.archive_writer() else {
            return;
        };
        let sites = writer.with_store(|s| s.parts());
        drop(writer);
        stream::iter(sites)
            .for_each_concurrent(8, |part| async move {
                let site = part.site;
                let holders = self.holders(&site);
                if holders.is_empty() || only.is_some_and(|p| !holders.contains(&p)) {
                    return;
                }
                let Ok(writer) = peer.archive_writer() else {
                    return;
                };
                let (open, following, has_files) = writer
                    .with_store(|s| (s.open_archive(&site), s.following(&site), s.has_site(&site)));
                drop(writer);
                if has_files {
                    self.tell(peer, &site, open.filter(|_| !following).map(|f| f.id), only)
                        .await;
                }
            })
            .await;
    }

    async fn events(&self, peer: &Replication) {
        let seals = self.seals.lock().unwrap().take().unwrap();
        let announce = stream::unfold(seals, |mut seals| async move {
            seals.recv().await.map(|site| (site, seals))
        })
        .for_each_concurrent(8, |(site, open)| async move {
            self.tell(peer, &site, open, None).await;
        });
        tokio::pin!(announce);
        let mut view = self.view.subscribe();
        let mut connected = BTreeSet::new();
        let mut work = stream::FuturesUnordered::new();
        work.push(self.reconcile(peer, None));
        loop {
            tokio::select! {
                Some(())=work.next()=>(),
                _= &mut announce => return,
                Ok(())=view.changed()=>work.push(self.reconcile(peer,None)),
                _=peer.changed.notified()=>{
                    let current:BTreeSet<_>=peer.neighbours.lock().unwrap().direct_ids().collect();
                    for id in current.difference(&connected) {work.push(self.reconcile(peer,Some(*id)));}
                    connected=current;
                }
            }
        }
    }

    async fn slow_round(&self, peer: &Replication) {
        let own = peer.endpoint.id();
        let mut reverse = true;
        let mut parts = Vec::new().into_iter();
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            if parts.len() == 0 {
                let Ok(writer) = peer.archive_writer() else {
                    continue;
                };
                parts = writer.with_store(|s| s.parts()).into_iter();
                reverse = !reverse;
            }
            for part in parts.by_ref() {
                let site = part.site;
                let mut holders = self.holders(&site);
                if reverse {
                    holders.reverse();
                }
                let Some(index) = holders.iter().position(|id| *id == own) else {
                    continue;
                };
                holders.rotate_left(index);
                let Some(other) = holders[1..].iter().find(|id| peer.same_version(**id)) else {
                    continue;
                };
                let Ok(writer) = peer.archive_writer() else {
                    break;
                };
                if !writer.with_store(|s| s.has_site(&site)) {
                    continue;
                }
                drop(writer);
                let result = timeout(TRANSFER, peer.follow(&site, *other, None, false)).await;
                let Ok(writer) = peer.archive_writer() else {
                    break;
                };
                let open =
                    writer.with_store(|s| s.open_archive(&site).filter(|_| !s.following(&site)));
                drop(writer);
                if !self.holders(&site).contains(&own) {
                    break;
                }
                if let Some(file) = open.filter(|_| self.dispatcher(&site).ok() == Some(own)) {
                    self.tell(peer, &site, Some(file.id), None).await;
                } else if matches!(result, Ok(Ok(false))) {
                    self.tell(peer, &site, None, Some(*other)).await;
                }
                break;
            }
        }
    }

    pub(super) async fn run(&self, peer: &Replication) {
        let mut submissions = self.submissions.lock().unwrap().take().unwrap();
        let collecting = async {
            let mut active = stream::FuturesUnordered::new();
            loop {
                tokio::select! {
                    Some(item) = submissions.recv(), if active.len() < super::routes::MAX_ROOTS => active.push(peer.run_submission(item)),
                    Some(()) = active.next() => (),
                }
            }
        };
        tokio::join!(
            self.recover(peer),
            collecting,
            self.groups(peer),
            self.events(peer),
            self.slow_round(peer),
        );
    }

    pub(super) async fn confirm(
        &self,
        peer: &Replication,
        site: &str,
        holder: EndpointId,
        files: Vec<ArchiveFile>,
    ) -> Result<()> {
        let holders = self.holders(site);
        if holders.is_empty()
            || holders.contains(&peer.endpoint.id())
            || !holders.contains(&holder)
            || files.is_empty()
        {
            return Ok(());
        }
        let hashes: BTreeSet<_> = files.iter().map(|f| segment(*f).hash).collect();
        {
            let mut pieces = self.pieces.lock().unwrap();
            let piece = pieces.entry(site.to_owned()).or_default();
            piece.confirmed.insert(holder, hashes.clone());
            if !holders
                .iter()
                .all(|id| piece.confirmed.get(id) == Some(&hashes))
            {
                return Ok(());
            }
            piece.confirmed.clear();
        }
        let writer = peer.archive_writer()?;
        let site = site.to_owned();
        let used = peer.used.clone();
        let view = self.view.subscribe();
        blocking(move || {
            loop {
                writer.readers().wait_until_free();
                let current = view.borrow();
                if self::holders(&current, &site) != holders {
                    return Ok::<_, io::Error>(());
                }
                match writer.with_store(|s| s.let_go(&site, &files)) {
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                    result => {
                        let n = result?;
                        used.update(super::Ordering::Relaxed, super::Ordering::Relaxed, |v| {
                            v.saturating_sub(n)
                        });
                        return Ok(());
                    }
                }
            }
        })
        .await??;
        Ok(())
    }
}

fn inventory(files: &[ArchiveFile]) -> Hash {
    let mut hash = blake3::Hasher::new();
    let mut hashes: Vec<_> = files.iter().map(|file| file.hash).collect();
    hashes.sort_unstable();
    for value in hashes {
        hash.update(&value);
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
    pub(super) fn archive_writer(&self) -> Result<Arc<owc_crawl::CrawlStore>> {
        self.writer
            .get()
            .and_then(|w| w.upgrade())
            .context("writer stopped")
    }

    pub(super) async fn offer(
        &self,
        conn: Connection,
        mut tx: SendStream,
        site: String,
        file: Option<u64>,
    ) -> Result<()> {
        let keep = &self.keep;
        let writer = conn.remote_id();
        let own = self.endpoint.id();
        keep.answering(writer);
        let current = keep.holders(&site);
        let replacing = file.is_none() && current.contains(&writer) && !current.contains(&own);
        if replacing
            || (file.is_some()
                && keep.dispatcher(&site)? != writer
                && self.network_view().catching_up)
        {
            let mut view = keep.view.subscribe();
            let id = writer.to_string();
            drop(
                timeout(
                    HANDSHAKE,
                    view.wait_for(|board| {
                        if replacing {
                            holders(board, &site).contains(&own)
                        } else {
                            board.iter().any(|p| p.id == id)
                        }
                    }),
                )
                .await??,
            );
        }
        let accepted = keep.holders(&site).contains(&own)
            && (file.is_none()
                || (keep.dispatcher(&site)? == writer
                    && self.fleets.fleet_id(writer).is_some()
                    && !self.fleets.removed(writer)));
        tx.write_all(&[u8::from(accepted)]).await?;
        tx.finish()?;
        if !accepted {
            let _ = timeout(HANDSHAKE, tx.stopped()).await;
            return Ok(());
        }
        let _following = if let Some(id) = file {
            let permit = {
                let mut pieces = keep.pieces.lock().unwrap();
                let piece = pieces.entry(site.clone()).or_default();
                if piece
                    .following
                    .upgrade()
                    .is_some_and(|active| *active == (writer, id))
                {
                    return Ok(());
                }
                let permit = Arc::new((writer, id));
                piece.following = Arc::downgrade(&permit);
                permit
            };
            let store = self.archive_writer()?;
            if store.with_store(|s| s.open_archive(&site).is_some_and(|f| f.id != id)) {
                let _ = self.follow(&site, writer, None, true).await;
                let name = site.clone();
                let skipped = keep.recovery.skipped.clone();
                let view = keep.view.subscribe();
                blocking(move || {
                    let board = view.borrow();
                    ensure!(first_answering(&board, &name, &skipped) == Some(writer));
                    store.with_store(|s| -> Result<()> {
                        if s.open_archive(&name).is_some_and(|f| f.id != id) {
                            s.seal_site(&name)?;
                        }
                        Ok(())
                    })
                })
                .await??;
                keep.changed(&site);
            }
            let _ = keep.sealed.send((site.clone(), None));
            Some(permit)
        } else {
            None
        };
        self.follow(&site, writer, file, false).await.map(drop)
    }

    pub(super) async fn serve_follow(
        &self,
        conn: Connection,
        mut tx: SendStream,
        site: String,
        offered: Option<Follow>,
        inventory_hash: Hash,
        mut offset: Option<(u64, u64)>,
    ) -> Result<()> {
        let keep = &self.keep;
        let holders = keep.holders(&site);
        ensure!(holders.contains(&conn.remote_id()));
        let mut changes = keep.changed.subscribe();
        let mut known = BTreeSet::new();
        let mut replies = None;
        loop {
            changes.borrow_and_update();
            ensure!(
                keep.holders(&site) == holders
                    && !self.fleets.removed(conn.remote_id())
                    && self.may_share()
            );
            let writer = self.archive_writer()?;
            let name = site.clone();
            let first = replies.is_none();
            let (mut sealed, open, closed) = blocking(move || {
                writer.with_store(|s| {
                    let mut closed = false;
                    let open = match (offered, s.open_archive(&name)) {
                        (Some(Follow::Open(id)), Some(file))
                            if file.id == id && !s.following(&name) =>
                        {
                            s.open_bytes(&name)?
                        }
                        (Some(Follow::Seal(id)), Some(file))
                            if file.id == id && !s.following(&name) =>
                        {
                            s.seal_site(&name)?;
                            closed = true;
                            None
                        }
                        _ => None,
                    };
                    let same_file = offset
                        .is_some_and(|(id, _)| open.as_ref().is_some_and(|(f, _)| f.id == id));
                    let sealed = if first || !same_file {
                        s.sealed_archives(&name)?
                    } else {
                        Vec::new()
                    };
                    Ok::<_, io::Error>((sealed, open, closed))
                })
            })
            .await??;
            if closed {
                keep.changed(&site);
            }
            if first {
                let same = inventory(&sealed) == inventory_hash;
                tx.write_all(&[u8::from(same)]).await?;
                let mut stream = timeout(HANDSHAKE, conn.accept_uni()).await??;
                timeout(HANDSHAKE, async {
                    let mut count = [0; 8];
                    stream.read_exact(&mut count).await?;
                    let count = u64::from_le_bytes(count);
                    ensure!(count <= (super::protocol::MAX_METADATA / 32) as u64);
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
            let complete = open.is_none().then(|| sealed.clone());
            if let Some((id, _)) = offset {
                sealed.sort_by_key(|f| f.id != id);
            }
            sealed.retain(|f| !known.contains(&segment(*f).hash));
            for (file, source) in sealed
                .into_iter()
                .map(|f| (f, None))
                .chain(open.map(|(f, s)| (f, Some(s))))
            {
                let sealed = source.is_none();
                let start = match offset {
                    Some((id, n)) if id == file.id => {
                        ensure!(n <= file.end);
                        n
                    }
                    _ => 0,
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
                        None => tokio::fs::File::open(segment(file).path(&self.dir)).await?,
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
                let mut ack = [0; 48];
                timeout(TRANSFER, replies.read_exact(&mut ack)).await??;
                ensure!(ack == header[1..]);
                if let Some(piece) = keep.pieces.lock().unwrap().get(&site) {
                    piece.receipts.send_modify(|receipts| {
                        receipts.insert(conn.remote_id(), file);
                    });
                }
                if sealed {
                    known.insert(segment(file).hash);
                    offset = None;
                } else {
                    offset = Some((file.id, file.end));
                }
            }
            if let Some(files) = complete {
                let mut end = [3; 49];
                end[17..].copy_from_slice(inventory(&files).as_bytes());
                if holders.contains(&self.endpoint.id()) && known.len() == files.len() {
                    keep.compared(&site, conn.remote_id());
                }
                tx.write_all(&end).await?;
                tx.finish()?;
                let _ = timeout(HANDSHAKE, tx.stopped()).await;
                keep.confirm(self, &site, conn.remote_id(), files).await?;
                return Ok(());
            }
            tokio::select! { _=conn.closed()=>return Ok(()), result=changes.changed()=>result? }
        }
    }

    pub(super) async fn follow(
        &self,
        site: &str,
        writer: EndpointId,
        offered: Option<u64>,
        finish_previous: bool,
    ) -> Result<bool> {
        let keep = &self.keep;
        let (sealed, mut open) = self
            .archive_writer()?
            .with_store(|s| Ok::<_, io::Error>((s.sealed_archives(site)?, s.open_archive(site))))?;
        let request = Session::Follow(
            site.to_owned(),
            offered.map(|id| {
                if sealed.iter().any(|file| file.id == id) {
                    Follow::Seal(id)
                } else {
                    Follow::Open(id)
                }
            }),
            inventory(&sealed),
            open.map(|f| (f.id, f.end)),
        );
        let (conn, mut rx) = self.begin(self.address(writer).await, &request).await?;
        let mut ready = [0];
        timeout(HANDSHAKE, rx.read_exact(&mut ready)).await??;
        ensure!(ready[0] <= 1);
        if offered.is_none() && !finish_previous && ready == [1] {
            keep.compared(site, writer);
        }
        let mut ack = conn.open_uni().await?;
        let missing = if ready == [0] { sealed.as_slice() } else { &[] };
        ack.write_all(&(missing.len() as u64).to_le_bytes()).await?;
        for file in missing {
            ack.write_all(&file.hash).await?;
        }
        loop {
            let mut header = [0; 49];
            rx.read_exact(&mut header).await?;
            if header[0] == 3 {
                if keep.holders(site).contains(&writer) {
                    let files = self
                        .archive_writer()?
                        .with_store(|s| s.sealed_archives(site))?;
                    if inventory(&files).as_bytes() == &header[17..] {
                        keep.compared(site, writer);
                        return Ok(true);
                    }
                }
                return Ok(false);
            }
            ensure!(
                keep.holders(site).contains(&self.endpoint.id()) && !self.fleets.removed(writer)
            );
            let file = ArchiveFile {
                id: u64::from_le_bytes(header[1..9].try_into()?),
                end: u64::from_le_bytes(header[9..17].try_into()?),
                hash: header[17..].try_into()?,
            };
            if finish_previous && open.is_none_or(|f| f.id != file.id) {
                return Ok(false);
            }
            let start = open.filter(|f| f.id == file.id).map_or(0, |f| f.end);
            ensure!(
                header[0] <= 2
                    && file.id <= i64::MAX as u64
                    && (offered == Some(file.id) || header[0] != 0)
                    && (1..=MAX_FILE).contains(&file.end)
                    && start <= file.end
            );
            let blob = header[0] == 2;
            let mut changes = keep.changed.subscribe();
            while self.archive_writer()?.with_store(|s| {
                (!blob || s.following(site))
                    && s.open_archive(site).is_some_and(|f| f.id != file.id)
            }) {
                tokio::select! { _=conn.closed()=>return Ok(false), result=changes.changed()=>result? }
            }
            let length = file.end - start;
            ensure!(!blob || start == 0);
            let space = length * (if blob { 2 } else { 1 }) + owc_store::fingerprint::INPUT_BYTES;
            ensure!(self.admits(space));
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
            ensure!(reservation.fits_capture(&self.dir));
            let name = site.to_owned();
            let holder = self.archive_writer()?;
            let sealed = header[0] != 0;
            let skipped = keep.recovery.skipped.clone();
            let view = keep.view.subscribe();
            let kept = blocking(move || {
                let board = view.borrow();
                let current = sealed || first_answering(&board, &name, &skipped) == Some(writer);
                holder.with_store(|s| -> Result<bool> {
                    ensure!(
                        current
                            || (holders(&board, &name).first() == Some(&writer)
                                && s.following(&name)
                                && s.open_archive(&name).is_some_and(|f| f.id == file.id))
                    );
                    if sealed
                        && s.sealed_archives(&name)?
                            .iter()
                            .any(|f| f.hash == file.hash)
                    {
                        return Ok(false);
                    }
                    if sealed && start == 0 {
                        if !s.following(&name) {
                            s.seal_site(&name)?;
                        }
                        s.receive_sealed(&name, file, &bytes)?;
                        return Ok(true);
                    }
                    if !bytes.is_empty() {
                        s.follow(&name, file, start, &bytes)?;
                    }
                    if sealed {
                        s.seal_followed(&name, file)?;
                    }
                    Ok(true)
                })
            })
            .await??;
            if kept {
                reservation.commit(length);
                if start == 0
                    || sealed
                    || self
                        .archive_writer()?
                        .with_store(|s| s.want_since(site, start))
                {
                    keep.recovery.wake.notify_one();
                }
                if sealed {
                    keep.changed(site);
                }
            }
            open = (!sealed).then_some(file);
            ack.write_all(&header[1..]).await?;
            if finish_previous {
                return Ok(false);
            }
        }
    }
}
