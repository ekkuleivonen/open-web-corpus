mod end;
mod feed;
mod index;
use super::{
    Replication, Reservation, Segment, Session,
    protocol::{FrontierRequest, HANDSHAKE, Place, TRANSFER, blocking},
    transfer::receive_blob,
};
use anyhow::{Context, Result, ensure};
use futures::{StreamExt, stream};
use iroh::{
    EndpointId,
    endpoint::{Connection, SendStream},
};
use iroh_blobs::Hash;
use owc_ranking::{Job, Offer, ranking_for};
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
type Opening = (EndpointId, Arc<feed::Feed>);
type Board = Vec<Offer<String>>;

#[derive(Default)]
pub(super) struct View {
    board: Board,
    previous: Board,
    handed_over: Mutex<BTreeSet<Hash>>,
    archives: BTreeSet<String>,
}

impl View {
    fn dispatch_holders(&self, site: &str) -> Vec<EndpointId> {
        first_three(&ranking_for(&self.board, Job::Dispatch, site.as_bytes()))
    }

    fn former_dispatch_holders(&self, site: &str, ranks: &[EndpointId]) -> Vec<EndpointId> {
        let mut former = first_three(&ranking_for(&self.previous, Job::Dispatch, site.as_bytes()));
        former.retain(|peer| !ranks.contains(peer));
        former
    }

    pub(super) fn hand_over(
        &self,
        site: &str,
        key: Hash,
        ranks: &[EndpointId],
        former: Option<EndpointId>,
        publish: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        const MAX_HANDOVERS: usize = 4096;
        ensure!(
            self.dispatch_holders(site) == ranks,
            "dispatcher ranking changed"
        );
        let displaced = self.former_dispatch_holders(site, ranks);
        if let Some(peer) = former {
            ensure!(displaced.contains(&peer));
            let done = self.handed_over.lock().unwrap();
            ensure!(done.len() < MAX_HANDOVERS && !done.contains(&key));
        }
        publish()?;
        if !displaced.is_empty() {
            let mut done = self.handed_over.lock().unwrap();
            if done.len() < MAX_HANDOVERS {
                done.insert(key);
            }
        }
        Ok(())
    }
}

fn holders(view: &View, site: &str) -> Vec<EndpointId> {
    archive_ranks(&view.board, site)
}
fn archive_ranks(board: &[Offer<String>], site: &str) -> Vec<EndpointId> {
    first_three(&ranking_for(board, Job::Archive, site.as_bytes()))
}

fn first_three(order: &[impl AsRef<str> + Clone]) -> Vec<EndpointId> {
    owc_ranking::choose(order, |taken| taken.len() >= 3, |_| true)
        .into_iter()
        .map(|id| id.as_ref().parse().unwrap())
        .collect()
}

fn after(ranks: &[EndpointId], id: EndpointId) -> Option<&[EndpointId]> {
    let rank = ranks.iter().position(|p| *p == id)?;
    Some(&ranks[rank + 1..])
}

fn downstream(ranks: &[EndpointId], from: EndpointId, to: EndpointId) -> bool {
    after(ranks, from).is_some_and(|rest| rest.contains(&to))
}

#[test]
fn the_same_board_in_any_order_names_the_same_holders_in_order() {
    let mut board: Board = (1..=6)
        .map(|i| Offer {
            id: iroh::SecretKey::from_bytes(&[i; 32]).public().to_string(),
            storage: u64::from(i),
            cpu_millicores: 1,
            memory_bytes: 1,
        })
        .collect();
    let first = archive_ranks(&board, "example.com");
    board.reverse();
    assert_eq!(first, archive_ranks(&board, "example.com"));
    assert_eq!(first.len(), 3);
}

#[derive(PartialEq)]
enum Receive {
    Sealed,
    FinishPrevious,
    Join,
}

#[derive(PartialEq)]
enum Comparison {
    Same,
    Different,
    SealFirst,
}

#[derive(Default)]
struct Piece {
    clock: Arc<std::sync::atomic::AtomicI64>,
    receipts: watch::Sender<BTreeMap<EndpointId, ArchiveFile>>,
    pace: Option<Arc<owc_fetcher::rate::FrontierPace>>,
    frontier: Weak<owc_crawl::frontier::Frontier>,
    forwarded: BTreeMap<[u8; 32], EndpointId>,
    confirmed: BTreeMap<EndpointId, BTreeSet<Hash>>,
}

#[derive(Default)]
struct Announcements {
    changed: watch::Sender<()>,
    cleanup: Mutex<BTreeSet<String>>,
    clean: tokio::sync::Notify,
    archive: Queue,
    index: Queue,
}

#[derive(Default)]
struct Queue {
    pending: Mutex<BTreeMap<(String, Option<EndpointId>), bool>>,
    ready: tokio::sync::Notify,
}

impl Announcements {
    fn committed(&self, site: &str, live: bool) {
        self.changed.send_replace(());
        self.announce(site, live, None);
    }

    fn announce(&self, site: &str, live: bool, failed: Option<EndpointId>) {
        self.archive.push(site, live, failed);
        self.index.push(site, live, failed);
    }
}

impl Queue {
    fn push(&self, site: &str, live: bool, failed: Option<EndpointId>) {
        *self
            .pending
            .lock()
            .unwrap()
            .entry((site.into(), failed))
            .or_default() |= live;
        self.ready.notify_one();
    }
}

struct Pending {
    capture: SignedCapture,
    site: String,
    permit: tokio::sync::OwnedSemaphorePermit,
    archive: bool,
    reply: oneshot::Sender<io::Result<(u64, u64)>>,
}

pub(super) struct Keep {
    #[cfg(test)]
    pub(super) feed_yielded: tokio::sync::Notify,
    #[cfg(test)]
    pub(super) loans: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(super) feeds: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(super) followed: Mutex<Vec<EndpointId>>,
    #[cfg(test)]
    pub(super) offers: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    break_after_chunk: Mutex<Option<oneshot::Sender<()>>>,
    #[cfg(test)]
    pub(super) received: std::sync::atomic::AtomicU64,
    links: Mutex<BTreeMap<EndpointId, Weak<feed::Feed>>>,
    dial: mpsc::Sender<Opening>,
    openings: Mutex<Option<mpsc::Receiver<Opening>>>,
    view: watch::Sender<View>,
    pub(super) dispatch_changed: tokio::sync::Notify,
    pieces: Mutex<BTreeMap<String, Piece>>,
    pub(super) submit: mpsc::Sender<super::dispatcher::Submission>,
    submissions: Mutex<Option<mpsc::Receiver<super::dispatcher::Submission>>>,
    announcements: Arc<Announcements>,
    send: mpsc::Sender<Pending>,
    receive: Mutex<Option<mpsc::Receiver<Pending>>>,
}

impl Keep {
    fn holders_for(&self, job: Job, site: &str) -> Vec<EndpointId> {
        first_three(&ranking_for(
            &self.view.borrow().board,
            job,
            site.as_bytes(),
        ))
    }

    pub(super) fn archive_holders(&self, site: &str) -> Vec<EndpointId> {
        self.holders_for(Job::Archive, site)
    }

    pub(super) fn index_holders(&self, site: &str) -> Vec<EndpointId> {
        self.holders_for(Job::Index, site)
    }

    pub(super) fn dispatch_holders(&self, site: &str) -> Vec<EndpointId> {
        self.view.borrow().dispatch_holders(site)
    }

    pub(super) fn fetch_ranking(&self, key: &[u8]) -> Vec<EndpointId> {
        ranking_for(&self.view.borrow().board, Job::Fetch, key)
            .into_iter()
            .map(|id| id.parse().unwrap())
            .collect()
    }
}

impl Keep {
    pub(super) fn new() -> Self {
        let (dial, openings) = mpsc::channel(super::routes::MAX_ROOTS);
        let (send, receive) = mpsc::channel(1024);
        let (submit, submissions) = mpsc::channel(super::routes::MAX_ROOTS);
        Self {
            #[cfg(test)]
            feed_yielded: Default::default(),
            #[cfg(test)]
            loans: Default::default(),
            #[cfg(test)]
            feeds: Default::default(),
            #[cfg(test)]
            followed: Default::default(),
            #[cfg(test)]
            offers: Default::default(),
            #[cfg(test)]
            break_after_chunk: Default::default(),
            #[cfg(test)]
            received: Default::default(),
            links: Mutex::default(),
            dial,
            openings: Mutex::new(Some(openings)),
            view: watch::Sender::default(),
            dispatch_changed: Default::default(),
            pieces: Mutex::default(),
            submit,
            submissions: Mutex::new(Some(submissions)),
            announcements: Arc::default(),
            send,
            receive: Mutex::new(Some(receive)),
        }
    }

    #[cfg(test)]
    pub(super) fn interrupt_after_chunk(&self) -> oneshot::Receiver<()> {
        let (send, received) = oneshot::channel();
        *self.break_after_chunk.lock().unwrap() = Some(send);
        received
    }

    pub(super) fn board_view(&self) -> watch::Receiver<View> {
        self.view.subscribe()
    }

    pub(super) fn dispatch_copy(
        &self,
        site: &str,
        own: EndpointId,
        peer: EndpointId,
    ) -> Result<Vec<EndpointId>> {
        let view = self.view.borrow();
        let ranks = view.dispatch_holders(site);
        ensure!(ranks.contains(&own));
        ensure!(
            ranks.contains(&peer)
                || (view.former_dispatch_holders(site, &ranks).contains(&peer)
                    && view.board.iter().any(|offer| offer.id == peer.to_string()))
        );
        Ok(ranks)
    }

    pub(super) fn has_holders(&self) -> bool {
        self.view
            .borrow()
            .board
            .iter()
            .any(|offer| offer.weight(Job::Index) > 0)
    }

    #[cfg(test)]
    pub(super) fn holders(&self, site: &str) -> Vec<EndpointId> {
        self.archive_holders(site)
    }

    fn pure(&self, site: &str) -> bool {
        self.view.borrow().archives.contains(site)
    }

    fn chain(&self, site: &str) -> Vec<EndpointId> {
        holders(&self.view.borrow(), site)
    }

    pub(super) fn peers_for_everything(&self) -> BTreeMap<EndpointId, u64> {
        owc_ranking::peers_for_everything(&owc_ranking::weighted_peers(
            &self.view.borrow().board,
            Job::Index,
        ))
        .into_iter()
        .map(|peer| (peer.id.parse().unwrap(), peer.weight))
        .collect()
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

    pub(super) fn refresh(&self, view: Board) {
        if self.view.send_if_modified(|old| {
            if old.board == view {
                return false;
            }
            for (site, piece) in self.pieces.lock().unwrap().iter_mut() {
                if old.indexes(site)
                    != first_three(&ranking_for(&view, Job::Index, site.as_bytes()))
                {
                    piece.forwarded.clear();
                }
                let before = holders(old, site);
                let after = archive_ranks(&view, site);
                if before != after {
                    piece.confirmed.clear();
                    piece.receipts.send_replace(BTreeMap::new());
                }
            }
            let before = std::mem::replace(&mut old.board, view);
            if owc_ranking::weighted_peers(&before, Job::Dispatch)
                != owc_ranking::weighted_peers(&old.board, Job::Dispatch)
            {
                old.previous = before;
                old.handed_over.get_mut().unwrap().clear();
            }
            true
        }) {
            self.dispatch_changed.notify_one();
        }
    }

    pub(super) fn reconnected(&self) {
        self.view.send_modify(|_| ());
        self.dispatch_changed.notify_one();
    }

    pub(super) fn changed(&self, site: &str) {
        self.announcements.committed(site, false);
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

    pub(super) fn clock(&self, site: &str) -> Arc<std::sync::atomic::AtomicI64> {
        self.pieces
            .lock()
            .unwrap()
            .entry(site.into())
            .or_default()
            .clock
            .clone()
    }

    #[cfg(test)]
    pub(super) fn may_write(&self, site: &str, id: EndpointId) -> io::Result<()> {
        if self.pure(site) || self.holders(site).first() != Some(&id) {
            return Err(io::Error::other("writer changed"));
        }
        Ok(())
    }

    pub(super) async fn tell(
        &self,
        peer: &Replication,
        site: &str,
        live: bool,
        only: Option<EndpointId>,
        failed: Option<EndpointId>,
    ) {
        let ranks = self.chain(site);
        let Some(rest) = after(&ranks, peer.endpoint.id()) else {
            if peer
                .archive_writer()
                .is_ok_and(|w| w.with_store(|s| s.transient(site)))
            {
                return;
            }
            if failed.is_none() {
                for id in ranks {
                    if only.is_none_or(|other| other == id) {
                        let _ = self.offer_sealed(peer, id, site).await;
                    }
                }
            }
            return;
        };
        let rest = match failed {
            Some(id) => after(rest, id).unwrap_or_default(),
            None => rest,
        };
        let Some(&id) = rest.first() else { return };
        if only.is_some_and(|other| other != id) {
            return;
        }
        if only.is_none()
            && failed.is_none()
            && let Some(&fallback) = rest.get(1)
            && !self.connected_feed(id)
            && self.connected_feed(fallback)
            && self.receipts(site).borrow().contains_key(&fallback)
        {
            self.queue_site(fallback, site, live).await;
        }
        if !self.queue_site(id, site, live).await
            && self.offer_sealed(peer, id, site).await.is_err()
        {
            self.announcements.announce(site, false, Some(id));
        }
    }

    async fn offer_sealed(&self, peer: &Replication, id: EndpointId, site: &str) -> Result<()> {
        self.offer_files(
            peer,
            id,
            site,
            if self.pure(site) && !self.chain(site).contains(&id) {
                FrontierRequest::IndexOffer(site.to_owned())
            } else if self.pure(site) {
                FrontierRequest::ArchiveOffer(site.to_owned())
            } else {
                FrontierRequest::Offer(site.to_owned())
            },
        )
        .await
    }

    async fn offer_files(
        &self,
        peer: &Replication,
        id: EndpointId,
        site: &str,
        request: FrontierRequest,
    ) -> Result<()> {
        let _place = peer.requests.place(id, Place::Offer).await;
        let reply = async {
            let (_conn, mut rx) = peer
                .frontier_request(peer.address(id).await, request)
                .await?;
            let mut answer = [0];
            timeout(HANDSHAKE, rx.read_exact(&mut answer)).await??;
            ensure!(answer[0] != 0, "holder refused offer");
            timeout(TRANSFER, rx.read_to_end(0)).await??;
            Ok::<_, anyhow::Error>(())
        };
        reply.await.inspect_err(|error| {
            if !self.chain(site).contains(&peer.endpoint.id())
                && let Some(helper) = peer.helper.get()
            {
                helper.logs().write(
                    owc_logs::Line::new("keeping site until holder confirms")
                        .text("site", site)
                        .text("holder", id)
                        .text("reason", error),
                );
            }
        })
    }

    #[cfg(test)]
    pub(super) async fn write(
        &self,
        peer: &Replication,
        capture: &SignedCapture,
    ) -> io::Result<bool> {
        let bytes = SignedCapture::space_for(capture.encoded().len(), capture.body().len())?;
        let site = capture.part()?.site;
        self.may_write(&site, peer.endpoint.id())?;
        let permit = peer
            .live_bytes
            .clone()
            .acquire_many_owned(u32::try_from(bytes).map_err(io::Error::other)?)
            .await
            .map_err(io::Error::other)?;

        self.enqueue(capture.clone(), site.clone(), false, permit)
            .await?;
        self.may_write(&site, peer.endpoint.id())?;
        Ok(true)
    }

    async fn enqueue(
        &self,
        capture: SignedCapture,
        site: String,
        archive: bool,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) -> io::Result<(u64, u64)> {
        let (reply, rx) = oneshot::channel();
        self.send
            .send(Pending {
                capture,
                site,
                archive,
                permit,
                reply,
            })
            .await
            .map_err(|_| io::Error::other("writer stopped"))?;
        rx.await.map_err(io::Error::other)?
    }

    pub(super) async fn archive(
        &self,
        peer: &Replication,
        capture: SignedCapture,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<()> {
        ensure!(
            *capture.record().network_id == peer.fleets.own.binding.network_id,
            "wrong network"
        );
        let site = capture.part()?.site;
        let own = peer.endpoint.id();
        ensure!(self.archive_holders(&site).contains(&own));
        peer.select_archive(&site)?;
        let mut receipts = self.receipts(&site);
        let (file, end) = self.enqueue(capture, site.clone(), true, permit).await?;
        let writer = peer.archive_writer()?;
        let ranks = self.archive_holders(&site);
        let rest = after(&ranks, own).context("archive ranking changed")?;
        for &next in rest {
            let wait = async {
                loop {
                    ensure!(
                        self.archive_holders(&site) == ranks,
                        "archive ranking changed"
                    );
                    let rotated = {
                        let saved = receipts.borrow_and_update();
                        if rest
                            .iter()
                            .filter_map(|id| saved.get(id))
                            .any(|f| f.id == file && f.end >= end)
                        {
                            return Ok::<_, anyhow::Error>(());
                        }
                        saved.values().any(|f| f.id != file)
                    };
                    if rotated && writer.with_store(|s| s.confirmed_through(file, end, rest))? {
                        return Ok(());
                    }
                    receipts.changed().await?;
                }
            };
            if let Ok(result) = timeout(HANDSHAKE * 2, wait).await {
                return result;
            }
            self.announcements.announce(&site, true, Some(next));
        }
        ensure!(rest.is_empty(), "archive receipt missing");
        Ok(())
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
            let settings = peer.settings.clone();
            let used = peer.used.clone();
            let view = self.view.subscribe();
            let own = peer.endpoint.id();
            let mut groups = BTreeMap::<_, Vec<_>>::new();
            for item in pending {
                groups
                    .entry((item.site.clone(), item.archive))
                    .or_default()
                    .push(item);
            }
            let announcements = self.announcements.clone();
            if let Err(e) = blocking(move || {
                for ((site, archive), group) in groups {
                    let bytes = group
                        .iter()
                        .map(|item| item.permit.num_permits() as u64)
                        .sum();
                    let (captures, replies): (Vec<_>, Vec<_>) = group
                        .into_iter()
                        .map(|item| (item.capture, (item.permit, item.reply)))
                        .unzip();
                    let result = (|| -> Result<Vec<owc_store::Kept>> {
                        let space = Reservation::new(&used, &settings, bytes)?;
                        ensure!(space.fits_capture(&settings), "insufficient contribution");
                        let board = view.borrow();

                        let ranks = holders(&board, &site);
                        ensure!(
                            archive == board.archives.contains(&site)
                                && if archive {
                                    ranks.contains(&own)
                                } else {
                                    ranks.first() == Some(&own)
                                },
                            "writer changed for {site}"
                        );
                        let (kept, opened) = writer.with_store(|store| {
                            if archive {
                                store.select_storage(&site, true)?;
                            }
                            if store.following(&site) {
                                store.seal_site(&site)?;
                            }
                            let kept = store.archive_group(&captures)?;
                            Ok::<_, io::Error>((kept, store.open_archive(&site).is_some()))
                        })?;
                        space.commit(kept.iter().map(|k| k.warc_bytes).sum());
                        if opened || archive {
                            announcements.committed(&site, opened);
                        }
                        Ok(kept)
                    })();
                    for (i, (_, reply)) in replies.into_iter().enumerate() {
                        let _ = reply.send(
                            result
                                .as_ref()
                                .map(|kept| kept[i].archive_end.unwrap())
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
            self.announcements.changed.send_replace(());
        }
    }

    async fn reconcile(&self, peer: &Replication, only: Option<EndpointId>) {
        let Ok(writer) = peer.archive_writer() else {
            return;
        };
        let sites = writer.with_store(|s| {
            s.wake_rows();
            s.parts()
        });
        drop(writer);
        stream::iter(sites)
            .for_each_concurrent(8, |part| async move {
                let site = part.site;
                let holders = self.chain(&site);
                if holders.is_empty() {
                    return;
                }
                let Ok(writer) = peer.archive_writer() else {
                    return;
                };
                let name = site.clone();
                let Ok((open, local, has_files)) = blocking(move || {
                    writer.with_store(|s| {
                        (
                            s.open_archive(&name),
                            !s.following(&name),
                            s.has_site(&name),
                        )
                    })
                })
                .await
                else {
                    return;
                };
                if !has_files {
                    return;
                }
                let index = async {
                    if self.pure(&site) {
                        self.index_reconcile(peer, &site, only, open.is_some())
                            .await;
                    }
                };
                let archive = async {
                    if only.is_some_and(|p| !holders.contains(&p)) {
                        return;
                    }
                    if self.pure(&site)
                        && local
                        && let Some(rank) = holders.iter().position(|id| *id == peer.endpoint.id())
                    {
                        for &higher in &holders[..rank] {
                            if only.is_none_or(|id| id == higher)
                                && self.offer_sealed(peer, higher, &site).await.is_ok()
                            {
                                if let Some(file) = open {
                                    let _ =
                                        peer.seal_for_holder(&site, higher, Some(file.id)).await;
                                }
                                break;
                            }
                        }
                    }
                    self.tell(peer, &site, open.is_some(), only, None).await;
                };
                tokio::join!(index, archive);
            })
            .await;
    }

    async fn events(&self, peer: &Replication) {
        let announce = |index: bool| async move {
            let queue = if index {
                &self.announcements.index
            } else {
                &self.announcements.archive
            };
            loop {
                queue.ready.notified().await;
                let sites = std::mem::take(&mut *queue.pending.lock().unwrap());
                stream::iter(sites)
                    .for_each_concurrent(8, |((site, failed), live)| async move {
                        if index {
                            self.tell_index(peer, &site, live, failed).await;
                        } else {
                            self.tell(peer, &site, live, None, failed).await;
                        }
                    })
                    .await;
            }
        };
        let announce = async {
            tokio::join!(announce(true), announce(false));
        };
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

    pub(in crate::replication) async fn repair(&self, peer: &Replication, site: &str) {
        let own = peer.endpoint.id();
        let ranks = self.chain(site);
        if !ranks.contains(&own) {
            return;
        }
        for other in ranks {
            if other == own {
                continue;
            }
            let Ok(Ok(same)) = timeout(TRANSFER, peer.follow(site, other, false)).await else {
                continue;
            };
            let Ok(writer) = peer.archive_writer() else {
                return;
            };
            let open = writer.with_store(|s| s.open_archive(site));
            drop(writer);
            if !self.chain(site).contains(&own) {
                return;
            }
            if open.is_some() {
                self.tell(peer, site, true, None, None).await;
            } else if !same && self.offer_sealed(peer, other, site).await.is_err() {
                continue;
            }
            break;
        }
    }

    async fn slow_round(&self, peer: &Replication) {
        let mut parts = Vec::new().into_iter();
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            let Ok(writer) = peer.archive_writer() else {
                continue;
            };
            if parts.len() == 0 {
                parts = writer.with_store(|s| s.parts()).into_iter();
            }
            for part in parts.by_ref() {
                let site = part.site;
                let ranks = self.chain(&site);
                if self.pure(&site)
                    && self.index_holders(&site).contains(&peer.endpoint.id())
                    && !ranks.contains(&peer.endpoint.id())
                {
                    drop(writer);
                    self.catch_up(peer, &site, None).await;
                    self.tell_index(peer, &site, false, None).await;
                    break;
                }
                if ranks.len() < 2
                    || !ranks.contains(&peer.endpoint.id())
                    || !writer.with_store(|s| s.has_site(&site))
                {
                    continue;
                }
                drop(writer);
                self.repair(peer, &site).await;
                if self.pure(&site) {
                    self.index_reconcile(peer, &site, None, false).await;
                }
                break;
            }
        }
    }

    pub(super) async fn run(&self, peer: &Replication) {
        if let Ok(writer) = peer.archive_writer() {
            let archives = writer.with_store(|s| s.archive_sites().clone());
            self.view.send_modify(|view| view.archives.extend(archives));
        }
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
            collecting,
            self.groups(peer),
            self.events(peer),
            self.dial_feeds(peer),
            self.slow_round(peer),
            self.cleanup_indexes(peer),
        );
    }

    pub(super) async fn confirm(
        &self,
        peer: &Replication,
        site: &str,
        holder: EndpointId,
        files: Vec<ArchiveFile>,
    ) -> Result<()> {
        let holders = self.chain(site);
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
        let announcements = self.announcements.clone();
        let own = peer.endpoint.id();
        blocking(move || {
            loop {
                writer.readers().wait_until_free();
                let current = view.borrow();
                if self::holders(&current, &site) != holders {
                    return Ok::<_, io::Error>(());
                }
                match writer.with_store(|s| {
                    if current.archives.contains(&site) && current.indexes(&site).contains(&own) {
                        s.retain_index(&site, &files)?;
                        if s.transient(&site) {
                            announcements.index.push(&site, false, None);
                        }
                        Ok(0)
                    } else {
                        s.let_go(&site, &files)
                    }
                }) {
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

async fn check_prefix(
    input: tokio::fs::File,
    file: ArchiveFile,
    prefix: ArchiveFile,
) -> Result<tokio::fs::File> {
    ensure!(prefix.id == file.id && prefix.end <= file.end);
    if prefix.end == file.end {
        ensure!(prefix.hash == file.hash);
        return Ok(input);
    }
    let mut input = input.into_std().await;
    blocking(move || {
        use std::io::Read;
        let mut hash = blake3::Hasher::new();
        let mut bytes = (&mut input).take(prefix.end);
        hash.update_reader(&mut bytes)?;
        ensure!(
            bytes.limit() == 0 && hash.finalize().as_bytes() == &prefix.hash,
            "different archive prefix"
        );
        Ok(tokio::fs::File::from_std(input))
    })
    .await?
}

const TAKEOVER: u8 = 0x80;

fn archive_end(bytes: &[u8]) -> Result<ArchiveFile> {
    let file = ArchiveFile {
        id: u64::from_le_bytes(bytes[..8].try_into()?),
        end: u64::from_le_bytes(bytes[8..16].try_into()?),
        hash: bytes[16..].try_into()?,
    };
    ensure!(file.id <= i64::MAX as u64 && (1..=MAX_FILE).contains(&file.end));
    Ok(file)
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
    pub(super) fn select_archive(&self, site: &str) -> Result<()> {
        if !self.keep.pure(site) {
            let writer = self.archive_writer()?;
            let mut result = Ok(());
            self.keep.view.send_if_modified(|view| {
                result = writer.with_store(|s| -> Result<()> {
                    ensure!(s.wants(site)?.is_empty(), "combined crawl still active");
                    Ok(())
                });
                if result.is_ok() {
                    view.archives.insert(site.to_owned());
                }
                false
            });
            result?;
        }
        Ok(())
    }

    pub(super) fn archive_writer(&self) -> Result<Arc<owc_crawl::CrawlStore>> {
        self.writer
            .get()
            .and_then(|w| w.upgrade())
            .context("writer stopped")
    }

    async fn join_next(&self, site: &str, sender: EndpointId) -> bool {
        let own = self.endpoint.id();
        let ranks = self.keep.chain(site);
        if downstream(&ranks, sender, own) {
            for &next in after(&ranks, own).unwrap_or_default() {
                if let Ok(Ok(comparison)) =
                    timeout(TRANSFER, self.receive_files(site, next, Receive::Join)).await
                {
                    return comparison != Comparison::SealFirst;
                }
            }
        }
        true
    }

    pub(super) async fn offer(
        &self,
        conn: Connection,
        mut tx: SendStream,
        site: String,
        index: bool,
    ) -> Result<()> {
        let keep = &self.keep;
        #[cfg(test)]
        keep.offers.fetch_add(1, super::Ordering::Relaxed);
        let writer = conn.remote_id();
        let own = self.endpoint.id();
        let current = keep.chain(&site);
        if !index && current.contains(&writer) && !current.contains(&own) {
            let mut view = keep.view.subscribe();
            drop(
                timeout(
                    HANDSHAKE,
                    view.wait_for(|board| holders(board, &site).contains(&own)),
                )
                .await??,
            );
        }
        let accepted = if index {
            self.accept_index(&site, writer)
        } else {
            keep.chain(&site).contains(&own)
        };
        tx.write_all(&[u8::from(accepted)]).await?;
        if accepted {
            if let Err(error) = self.follow(&site, writer, false).await {
                let _ = tx.reset(1u8.into());
                if index && !current.contains(&own) && !current.contains(&writer) {
                    keep.catch_up(self, &site, Some(writer)).await;
                }
                return Err(error);
            }
            if index && !current.contains(&own) {
                keep.announcements.index.push(&site, false, None);
            }
        }
        if accepted && !keep.pure(&site) {
            self.join_next(&site, writer).await;
        }
        tx.finish()?;
        let _ = timeout(HANDSHAKE, tx.stopped()).await;
        Ok(())
    }

    pub(super) async fn serve_follow(
        &self,
        conn: Connection,
        mut tx: SendStream,
        site: String,
        inventory_hash: Hash,
        mut prefix: Option<ArchiveFile>,
    ) -> Result<()> {
        let keep = &self.keep;
        let holders = keep.chain(&site);
        ensure!(
            (holders.contains(&conn.remote_id())
                || (keep.pure(&site)
                    && keep.index_holders(&site).contains(&conn.remote_id())
                    && (holders.contains(&self.endpoint.id())
                        || keep.index_holders(&site).contains(&self.endpoint.id()))))
                && !self.fleets.removed(conn.remote_id())
                && self.settings.read().is_ok()
        );
        let mut known = BTreeSet::new();
        let mut ends = BTreeMap::new();
        let writer = self.archive_writer()?;
        let name = site.clone();
        let (mut sealed, inputs) = blocking(move || {
            writer.with_store(|s| {
                let inputs = s
                    .transient(&name)
                    .then(|| s.known_inputs(&name))
                    .transpose()?;
                Ok::<_, io::Error>((s.sealed_archives(&name)?, inputs))
            })
        })
        .await??;
        let advertised = inputs.as_deref().unwrap_or(&sealed);
        let same = inventory(advertised) == inventory_hash;
        tx.write_all(&[u8::from(same)]).await?;
        let mut stream = timeout(HANDSHAKE, conn.accept_uni()).await??;
        timeout(HANDSHAKE, async {
            let mut count = [0; 8];
            stream.read_exact(&mut count).await?;
            let count = u64::from_le_bytes(count);
            ensure!(count <= (super::protocol::MAX_METADATA / 49) as u64);
            if same {
                ensure!(count == 0);
                known.extend(advertised.iter().map(|f| segment(*f).hash));
            } else {
                for _ in 0..count {
                    let mut bytes = [0; 49];
                    stream.read_exact(&mut bytes).await?;
                    let file = archive_end(&bytes[..48])?;
                    known.insert(segment(file).hash);
                    ends.insert(file.id, (file, bytes[48] == 1));
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        let mut replaced = false;
        for &local in &sealed {
            if holders.contains(&conn.remote_id())
                && holders.contains(&self.endpoint.id())
                && let Some(&(remote, true)) = ends.get(&local.id)
                && remote.end < local.end
                && !known.contains(&segment(local).hash)
            {
                replaced |= self
                    .take_seal(&site, conn.remote_id(), local, remote)
                    .await?;
            }
        }
        if replaced {
            sealed = self
                .archive_writer()?
                .with_store(|s| s.sealed_archives(&site))?;
        }
        let files = sealed.clone();
        if self.archive_writer()?.with_store(|s| s.transient(&site))
            && holders.contains(&conn.remote_id())
        {
            ensure!(files.iter().all(|f| known.contains(&segment(*f).hash)));
        }
        if let Some(open) = prefix {
            sealed.sort_by_key(|f| f.id != open.id);
        }
        sealed.retain(|f| !known.contains(&segment(*f).hash));
        for file in sealed {
            let resume = prefix.take().filter(|f| f.id == file.id);
            let takeover = self.archive_writer()?.with_store(|s| s.took_over(file))?;
            let ahead = takeover
                && resume
                    .or_else(|| ends.get(&file.id).map(|(f, _)| *f))
                    .is_some_and(|f| f.end > file.end);
            let mut header = vec![if ahead {
                4
            } else if resume.is_some() {
                1
            } else {
                2
            }];
            if takeover && !ahead {
                header[0] |= TAKEOVER;
            }
            header.extend(file.id.to_le_bytes());
            header.extend(file.end.to_le_bytes());
            header.extend(file.hash);
            tx.write_all(&header).await?;
            if !ahead && let Some(open) = resume {
                use tokio::io::AsyncReadExt;
                let input = tokio::fs::File::open(segment(file).path(&self.dir)).await?;
                let input = check_prefix(input, file, open).await?;
                let length = file.end - open.end;
                ensure!(
                    timeout(
                        TRANSFER,
                        tokio::io::copy_buf(
                            &mut tokio::io::BufReader::with_capacity(256 << 10, input.take(length)),
                            &mut tx
                        )
                    )
                    .await??
                        == length
                );
            } else if !ahead {
                timeout(TRANSFER, self.provide(&conn, segment(file))).await??;
            }
            let mut ack = [0; 48];
            timeout(TRANSFER, stream.read_exact(&mut ack)).await??;
            ensure!(ack == header[1..]);
            self.saved(&site, conn.remote_id(), file).await?;
            known.insert(segment(file).hash);
        }
        let advertised = inputs.as_deref().unwrap_or(&files);
        if inputs.is_some() {
            ensure!(
                advertised.iter().all(|f| known.contains(&segment(*f).hash)),
                "index has retired a requested archive"
            );
        }
        let mut end = [3; 49];
        end[17..].copy_from_slice(inventory(advertised).as_bytes());
        tx.write_all(&end).await?;
        tx.finish()?;
        let _ = timeout(HANDSHAKE, tx.stopped()).await;
        if !holders.contains(&self.endpoint.id())
            && keep.index_holders(&site).contains(&self.endpoint.id())
        {
            self.keep.forwarded(&site, conn.remote_id(), &files);
        }
        if !self.archive_writer()?.with_store(|s| s.transient(&site)) {
            keep.confirm(self, &site, conn.remote_id(), files).await?;
        }
        Ok(())
    }

    pub(super) async fn follow(
        &self,
        site: &str,
        writer: EndpointId,
        finish_previous: bool,
    ) -> Result<bool> {
        let mode = if finish_previous {
            Receive::FinishPrevious
        } else {
            Receive::Sealed
        };
        Ok(self.receive_files(site, writer, mode).await? == Comparison::Same)
    }

    async fn receive_files(
        &self,
        site: &str,
        writer: EndpointId,
        mode: Receive,
    ) -> Result<Comparison> {
        #[cfg(test)]
        self.keep.followed.lock().unwrap().push(writer);
        let finish_previous = mode == Receive::FinishPrevious;

        let keep = &self.keep;
        let own = self.endpoint.id();
        let indexing = !keep.chain(site).contains(&own);
        if indexing {
            ensure!(keep.view.borrow().index_input(site, writer, own));
        }
        let (sealed, mut open) = self.archive_writer()?.with_store(|s| {
            Ok::<_, io::Error>((
                if indexing {
                    s.known_inputs(site)?
                } else {
                    s.sealed_archives(site)?
                },
                s.open_archive(site),
            ))
        })?;
        let request = Session::Follow(site.to_owned(), inventory(&sealed), open);
        let (conn, mut rx) = self.begin(self.address(writer).await, &request).await?;
        let mut ready = [0];
        timeout(HANDSHAKE, rx.read_exact(&mut ready)).await??;
        ensure!(ready[0] <= 1);
        let mut ack = conn.open_uni().await?;
        let missing = if ready == [0] { sealed.as_slice() } else { &[] };
        ack.write_all(&(missing.len() as u64).to_le_bytes()).await?;
        for file in missing {
            ack.write_all(&file.id.to_le_bytes()).await?;
            ack.write_all(&file.end.to_le_bytes()).await?;
            ack.write_all(&file.hash).await?;
            let takeover = self.archive_writer()?.with_store(|s| s.took_over(*file))?;
            ack.write_all(&[u8::from(takeover)]).await?;
        }
        loop {
            let mut header = [0; 49];
            rx.read_exact(&mut header).await?;
            if header[0] == 3 {
                if indexing || keep.chain(site).contains(&writer) {
                    let files = self.archive_writer()?.with_store(|s| {
                        if indexing {
                            s.known_inputs(site)
                        } else {
                            s.sealed_archives(site)
                        }
                    })?;
                    if inventory(&files).as_bytes() == &header[17..] {
                        return Ok(Comparison::Same);
                    }
                }
                return Ok(Comparison::Different);
            }
            if mode == Receive::Join && open.is_some() {
                return Ok(Comparison::SealFirst);
            }
            ensure!(!self.fleets.removed(writer));
            if indexing {
                ensure!(keep.view.borrow().index_input(site, writer, own));
            } else {
                ensure!(keep.chain(site).contains(&own));
            }
            let file = archive_end(&header[1..])?;
            if finish_previous && open.is_none_or(|f| f.id != file.id) {
                return Ok(Comparison::Different);
            }
            let previous = open.filter(|f| f.id == file.id);
            let start = previous.map_or(0, |f| f.end);
            if header[0] == 4 {
                let old = previous
                    .or_else(|| sealed.iter().find(|f| f.id == file.id).copied())
                    .context("missing longer archive")?;
                ensure!(old.end > file.end);
                if !self.take_seal(site, writer, old, file).await? {
                    return Ok(Comparison::Different);
                }
                if previous.is_some() {
                    open = None;
                }
                ack.write_all(&header[1..]).await?;
                if finish_previous {
                    return Ok(Comparison::Different);
                }
                continue;
            }
            let takeover = header[0] & TAKEOVER != 0;
            header[0] &= !TAKEOVER;

            ensure!((matches!(header[0], 1 | 2)) && start <= file.end);
            let blob = header[0] == 2;
            let mut changes = keep.announcements.changed.subscribe();
            while self.archive_writer()?.with_store(|s| {
                (!(blob) || s.following(site))
                    && s.open_archive(site).is_some_and(|f| f.id != file.id)
            }) {
                ensure!(!keep.pure(site), "finish the open archive before catch-up");
                tokio::select! { _=conn.closed()=>anyhow::bail!("archive transfer interrupted"), result=changes.changed()=>result? }
            }
            let length = file.end - start;
            ensure!(!blob || start == 0);
            let space = length * (1 + u64::from(blob) + u64::from(indexing))
                + owc_store::fingerprint::INPUT_BYTES;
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
            #[cfg(test)]
            keep.received.fetch_add(length, super::Ordering::Relaxed);
            ensure!(reservation.fits_capture(&self.settings));
            let name = site.to_owned();
            let holder = self.archive_writer()?;

            let view = keep.view.subscribe();
            let announcements = keep.announcements.clone();
            blocking(move || {
                let board = view.borrow();
                let archive = holders(&board, &name).contains(&own);
                ensure!(if indexing {
                    !archive && board.index_input(&name, writer, own)
                } else {
                    archive
                });
                let kept = holder.with_store(|s| -> Result<Option<u64>> {
                    if board.archives.contains(&name) {
                        s.select_storage(&name, archive)?;
                    }
                    if (if archive {
                        s.sealed_archives(&name)?
                    } else {
                        s.known_inputs(&name)?
                    })
                    .iter()
                    .any(|f| f.hash == file.hash)
                    {
                        return Ok(None);
                    }
                    if start == 0 {
                        if !s.following(&name) {
                            s.seal_site(&name)?;
                        }
                        if !takeover {
                            return Ok(Some(s.receive_sealed(&name, file, &bytes)?));
                        }
                    }
                    let inputs = if bytes.is_empty() {
                        0
                    } else {
                        s.follow(&name, file, start, &bytes)?
                    };
                    if takeover {
                        ensure!(s.open_archive(&name) == Some(file) && s.following(&name));
                        s.seal_site(&name)?;
                    } else {
                        s.seal_followed(&name, file)?;
                    }
                    Ok(Some(inputs))
                })?;
                if let Some(inputs) = kept {
                    reservation.commit(length + inputs);
                    announcements.committed(&name, false);
                }
                Ok::<_, anyhow::Error>(())
            })
            .await??;
            open = None;
            ack.write_all(&header[1..]).await?;
            if finish_previous {
                return Ok(Comparison::Different);
            }
        }
    }
}
