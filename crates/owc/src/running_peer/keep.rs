mod copying;
mod displaced;
mod end;
mod feed;
mod grow;
mod index;
use super::{
    Reply, Request, Reservation, RunningPeer, SealedChunk, Session,
    capture::Receipt,
    protocol::{Follower, FrontierRequest, HANDSHAKE, Place, TRANSFER, blocking},
    transfer::receive_blob,
};
use anyhow::{Context, Result, ensure};
use futures::{FutureExt, StreamExt, TryStreamExt, stream};
use iroh::{
    EndpointId,
    endpoint::{Connection, SendStream},
};
use iroh_blobs::Hash;
use owc_ranking::{Job, Offer, Purpose, active_order, full_order, job_order, split_segment_key};
use owc_store::{ArchiveChunk, SignedCapture};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{Arc, Mutex, Weak, atomic::AtomicU64},
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, mpsc, oneshot, watch},
    time::{Instant, timeout, timeout_at},
};

const WINDOW: Duration = Duration::from_millis(50);
const ANSWER_LASTS: Duration = Duration::from_secs(3600);
const MOST_CHUNKS: u64 = 1 << 20;
const RETRY_OFFERS: Duration = Duration::from_secs(10);
pub(super) const MAX_FILE: u64 = (256 << 20) + owc_store::MAX_CAPTURE;
const MAX_METHOD_CACHES: usize = 256;
type Opening = (EndpointId, Arc<feed::Feed>);
type Board = owc_ranking::Board<String>;
type SiteMethodCache = (Arc<Mutex<owc_crawl::MethodCache>>, Instant);

#[derive(Clone, Default)]
pub(super) struct View {
    pub(super) board: Arc<Board>,
    pub(super) handing_over: u64,
    pub(super) leaving: bool,
}

impl View {
    pub(super) fn ask_first(&self, job: Job, key: &[u8]) -> Vec<EndpointId> {
        let order = full_order(&self.board, job, key);
        ids(owc_ranking::ask_first(order))
    }

    pub(super) fn ask_first_planned(&self, job: Job, key: &[u8]) -> Vec<EndpointId> {
        let order = job_order(&self.board, job, key);
        ids(owc_ranking::ask_first(order))
    }

    pub(super) fn try_now(
        &self,
        job: Job,
        site: &str,
        purpose: Purpose,
    ) -> (Vec<EndpointId>, Vec<EndpointId>) {
        let order = job_order(&self.board, job, site.as_bytes());
        let now = owc_ranking::try_now(order, purpose);
        (ids(now.ask), ids(now.unanswered))
    }

    pub(super) fn try_now_all(
        &self,
        job: Job,
        site: &str,
        purpose: Purpose,
    ) -> (Vec<EndpointId>, Vec<EndpointId>) {
        let order = full_order(&self.board, job, site.as_bytes());
        let now = owc_ranking::try_now(order, purpose);
        (ids(now.ask), ids(now.unanswered))
    }

    pub(super) fn no_planned_reachable(&self, job: Job, site: &str) -> bool {
        self.try_now(job, site, Purpose::Handover).0.is_empty()
    }

    pub(super) fn read_archivers(&self, site: &str) -> [(Vec<EndpointId>, Vec<EndpointId>); 2] {
        owc_ranking::root_archivers(&self.board, site.as_bytes())
            .map(|now| (ids(now.ask), ids(now.unanswered)))
    }

    pub(super) fn full_repair_order(
        &self,
        job: Job,
        site: &str,
        own: EndpointId,
    ) -> [Vec<EndpointId>; 2] {
        let ranks = full_order(&self.board, job, site.as_bytes());
        owc_ranking::repair_order(ranks, &own.to_string()).map(ids)
    }

    pub(super) fn read_indexers(&self, key: &[u8]) -> Vec<EndpointId> {
        ids(owc_ranking::read_order(&self.board, Job::Index, key))
    }

    pub(super) fn displaced_archivers(&self, site: &str) -> (Vec<EndpointId>, Vec<EndpointId>) {
        let order = owc_ranking::displaced(&self.board, Job::Archive, site.as_bytes());
        let now = owc_ranking::try_now(order, Purpose::Handover);
        (ids(now.ask), ids(now.unanswered))
    }

    pub(super) fn displaced(&self) -> Vec<EndpointId> {
        let order = owc_ranking::displaced(&self.board, Job::Index, &[]);
        ids(owc_ranking::try_now(order, Purpose::Handover).ask)
    }

    pub(super) fn contacts(&self, inviter: EndpointId) -> Vec<EndpointId> {
        let invitation: [u8; 32] = rand::random();
        owc_ranking::contacts(&self.board, &invitation, &inviter.to_string())
            .iter()
            .map(|id| id.parse().unwrap())
            .collect()
    }

    fn offers(&self, id: EndpointId) -> bool {
        let id = id.to_string();
        let board = &self.board;
        owc_ranking::candidates(board, Job::Index).any(|(offer, _)| offer.id == id)
    }

    pub(super) fn accepts_pages(&self, id: EndpointId) -> bool {
        let id = id.to_string();
        let mut offers = self.board.iter();
        offers.any(|offer| offer.id == id && offer.storage > 0)
    }

    pub(super) fn moving(&self, site: &str) -> bool {
        self.copying(site) || self.any_holder(site, |p| p.displaced)
    }

    fn copying(&self, site: &str) -> bool {
        self.any_holder(site, |p| p.not_ready.contains(&Job::Index))
    }

    fn any_holder(&self, site: &str, fact: impl Fn(&Offer<String>) -> bool) -> bool {
        let jobs = [Job::Archive, Job::Index].into_iter();
        jobs.flat_map(|job| job_order(&self.board, job, site.as_bytes()))
            .any(fact)
    }

    pub(super) fn has_holders(&self) -> bool {
        !owc_ranking::peers_for_everything(&self.board, Job::Index).is_empty()
    }

    pub(super) fn question(&self, peers: &BTreeSet<EndpointId>) -> super::sql::Indexers {
        let peers = owc_ranking::candidates(&self.board, Job::Index)
            .map(|(offer, weight)| {
                let id = offer.id.parse().unwrap();
                let indexer = super::sql::Indexer {
                    weight,
                    taking_part: peers.contains(&id),
                    not_ready: offer.not_ready.contains(&Job::Index),
                };
                (id, indexer)
            })
            .collect();
        super::sql::Indexers {
            copies: self.board.copies(Job::Index),
            peers,
        }
    }

    pub(super) fn same_indexers(&self, peers: &super::sql::Indexers) -> bool {
        let offers = owc_ranking::peers_for_everything(&self.board, Job::Index);
        let own = self.question(&ids(offers).into_iter().collect());
        peers.copies == own.copies
            && peers.peers.len() == own.peers.len()
            && peers.peers.iter().zip(&own.peers).all(|((a, x), (b, y))| {
                (a, x.weight, x.taking_part) == (b, y.weight, y.taking_part)
            })
    }

    pub(super) fn peers_for_everything(&self) -> (BTreeSet<EndpointId>, usize) {
        let peers = owc_ranking::peers_for_everything(&self.board, Job::Index);
        let expected = peers.len();
        let now = owc_ranking::try_now(peers, Purpose::Read);
        let asked = now.ask.into_iter().map(|p| p.id.parse().unwrap()).collect();
        (asked, expected)
    }

    pub(super) fn dispatchers(&self, site: &str) -> Vec<EndpointId> {
        ranks(&self.board, Job::Dispatch, site)
    }

    pub(super) fn all_dispatchers(&self, site: &str) -> Vec<EndpointId> {
        ids(full_order(&self.board, Job::Dispatch, site.as_bytes()))
    }

    pub(super) fn active_dispatchers(&self, site: &str, own: EndpointId) -> Vec<EndpointId> {
        ids(active_order(
            &self.board,
            Job::Dispatch,
            site.as_bytes(),
            Some(&own.to_string()),
        ))
    }

    pub(super) fn all_archivers(&self, site: &str) -> Vec<EndpointId> {
        ids(full_order(&self.board, Job::Archive, site.as_bytes()))
    }

    pub(super) fn active_archivers(&self, site: &str, own: EndpointId) -> Vec<EndpointId> {
        ids(active_order(
            &self.board,
            Job::Archive,
            site.as_bytes(),
            Some(&own.to_string()),
        ))
    }

    pub(super) fn all_indexers(&self, site: &str) -> Vec<EndpointId> {
        ids(full_order(&self.board, Job::Index, site.as_bytes()))
    }

    pub(super) fn active_indexers(&self, site: &str, own: EndpointId) -> Vec<EndpointId> {
        ids(active_order(
            &self.board,
            Job::Index,
            site.as_bytes(),
            Some(&own.to_string()),
        ))
    }

    pub(super) fn archives_for(&self, site: &str, own: EndpointId) -> bool {
        holders(self, site).contains(&own) || self.active_archivers(site, own).contains(&own)
    }
}

pub(super) fn holders(view: &View, site: &str) -> Vec<EndpointId> {
    ranks(&view.board, Job::Archive, site)
}

fn ranks(board: &Board, job: Job, site: &str) -> Vec<EndpointId> {
    ids(job_order(board, job, site.as_bytes()))
}

fn ids(order: Vec<&Offer<String>>) -> Vec<EndpointId> {
    order
        .into_iter()
        .map(|offer| offer.id.parse().unwrap())
        .collect()
}

pub(super) fn after(ranks: &[EndpointId], id: EndpointId) -> Option<&[EndpointId]> {
    let rank = ranks.iter().position(|p| *p == id)?;
    Some(&ranks[rank + 1..])
}

pub(super) fn downstream(ranks: &[EndpointId], from: EndpointId, to: EndpointId) -> bool {
    after(ranks, from).is_some_and(|rest| rest.contains(&to))
}

#[test]
fn the_same_board_in_any_order_names_the_same_holders_in_order() {
    let mut board: Vec<_> = (1..=6)
        .map(|i| Offer {
            holds_archive: None,
            holds_index: None,
            not_ready: Vec::new(),
            no_answer: false,
            data_centre: false,
            displaced: false,
            connection: None,
            slow_disk: false,
            id: iroh::SecretKey::from_bytes(&[i; 32]).public().to_string(),
            fleet: "fleet".into(),
            storage: u64::from(i),
            cpu_millicores: 1,
            memory_bytes: 1,
            renders_pages: true,
            reliability_step: None,
            total_step: None,
        })
        .collect();
    let first = ranks(&board.clone().into(), Job::Archive, "example.com");
    board.reverse();
    assert_eq!(first, ranks(&board.into(), Job::Archive, "example.com"));
    assert_eq!(first.len(), 3);
}

#[derive(Default)]
struct SegmentState {
    clock: Arc<owc_fetcher::fetch::SiteClock>,
    receipts: watch::Sender<BTreeMap<EndpointId, ArchiveChunk>>,
    pace: Option<Arc<owc_fetcher::rate::FrontierPace>>,
    frontier: Weak<owc_crawl::frontier::Frontier>,
    forwarded: BTreeMap<[u8; 32], EndpointId>,
    confirmed: BTreeMap<EndpointId, BTreeSet<Hash>>,
}

#[derive(Clone, Copy, Default, Ord, PartialOrd, Eq, PartialEq)]
pub(super) enum Change {
    #[default]
    Sealed,
    Live,
    Copy,
}

impl Change {
    fn existing(open: bool) -> Self {
        if open { Self::Copy } else { Self::Sealed }
    }
}

#[derive(Default)]
struct Announcements {
    cleanup: Queue<BTreeSet<String>>,
    grow: Queue<BTreeSet<String>>,
    unforwarded: Mutex<BTreeSet<String>>,
    archive: Queue<BTreeMap<(String, Option<EndpointId>), Change>>,
    index: Queue<BTreeMap<(String, Option<EndpointId>), Change>>,
}

#[derive(Default)]
struct Queue<T> {
    pending: Mutex<T>,
    ready: tokio::sync::Notify,
}

impl Announcements {
    fn committed(&self, site: &str, live: bool) {
        self.announce(site, live, None);
    }

    fn announce(&self, site: &str, live: bool, failed: Option<EndpointId>) {
        if !live && failed.is_none() {
            self.grow.push(site);
        }
        let change = if live { Change::Live } else { Change::Sealed };
        self.archive.push(site, change, failed);
        self.index.push(site, change, failed);
    }
}

impl<T: Default> Queue<T> {
    async fn next(&self) -> T {
        self.ready.notified().await;
        std::mem::take(&mut *self.pending.lock().unwrap())
    }
}

impl Queue<BTreeSet<String>> {
    fn push(&self, site: &str) {
        self.pending.lock().unwrap().insert(site.into());
        self.ready.notify_one();
    }
}

impl Queue<BTreeMap<(String, Option<EndpointId>), Change>> {
    fn push(&self, site: &str, change: Change, failed: Option<EndpointId>) {
        self.pending
            .lock()
            .unwrap()
            .entry((site.into(), failed))
            .and_modify(|old| *old = (*old).max(change))
            .or_insert(change);
        self.ready.notify_one();
    }
}

pub(super) fn account(used: &AtomicU64, (before, after): (u64, u64)) {
    used.update(super::Ordering::Relaxed, super::Ordering::Relaxed, |v| {
        v.saturating_sub(before).saturating_add(after)
    });
}

fn free_space(
    writer: &owc_crawl::CrawlStore,
    used: &AtomicU64,
    mut attempt: impl FnMut() -> io::Result<Option<u64>>,
) -> io::Result<Option<u64>> {
    loop {
        writer.readers().wait_until_free();
        match attempt() {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            result => {
                if let Ok(Some(freed)) = result {
                    account(used, (freed, 0));
                }
                return result;
            }
        }
    }
}

fn inputs(s: &owc_store::Store, site: &str, archive: bool) -> io::Result<Vec<ArchiveChunk>> {
    if archive {
        s.sealed_chunks(site)
    } else {
        s.known_inputs(site)
    }
}

fn holds(s: &owc_store::Store, site: &str, archive: bool, hash: [u8; 32]) -> io::Result<bool> {
    Ok(inputs(s, site, archive)?.iter().any(|f| f.hash == hash))
}

struct Pending {
    capture: SignedCapture,
    site: String,
    permit: tokio::sync::OwnedSemaphorePermit,
    reply: oneshot::Sender<io::Result<Receipt<(u64, u64)>>>,
}

pub(super) struct Keep {
    copying: Mutex<copying::Copying>,
    displaced: Mutex<displaced::Displaced>,
    pub(super) refused: AtomicU64,
    pub(super) delivery_counts: Mutex<BTreeMap<String, (super::segments::SegmentRecord, Instant)>>,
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
    pub(super) hurry: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    break_after_chunk: Mutex<Option<oneshot::Sender<()>>>,
    #[cfg(test)]
    pub(super) received: std::sync::atomic::AtomicU64,
    links: Mutex<BTreeMap<EndpointId, Weak<feed::Feed>>>,
    dial: mpsc::Sender<Opening>,
    openings: Mutex<Option<mpsc::Receiver<Opening>>>,
    view: watch::Sender<View>,
    pub(super) dispatch_changed: tokio::sync::Notify,
    segments: Mutex<BTreeMap<String, SegmentState>>,
    method_caches: Mutex<BTreeMap<String, SiteMethodCache>>,
    pub(super) submit: mpsc::Sender<super::dispatcher::Submission>,
    submissions: Mutex<Option<mpsc::Receiver<super::dispatcher::Submission>>>,
    announcements: Arc<Announcements>,
    unconfirmed: Mutex<BTreeMap<EndpointId, BTreeSet<String>>>,
    waiting: Queue<BTreeMap<Option<EndpointId>, BTreeSet<String>>>,
    warned: Mutex<BTreeSet<(EndpointId, String)>>,
    send: mpsc::Sender<Pending>,
    receive: Mutex<Option<mpsc::Receiver<Pending>>>,
}

impl Keep {
    fn holders_for(&self, job: Job, site: &str) -> Vec<EndpointId> {
        ranks(&self.view.borrow().board, job, site)
    }

    pub(super) fn archivers(&self, site: &str) -> Vec<EndpointId> {
        self.holders_for(Job::Archive, site)
    }

    pub(super) fn all_archivers(&self, site: &str) -> Vec<EndpointId> {
        self.view.borrow().all_archivers(site)
    }

    pub(super) fn active_archivers(&self, site: &str, own: EndpointId) -> Vec<EndpointId> {
        self.view.borrow().active_archivers(site, own)
    }

    pub(super) fn archives_for(&self, site: &str, own: EndpointId) -> bool {
        self.view.borrow().archives_for(site, own)
    }

    pub(super) fn no_planned_reachable(&self, job: Job, site: &str) -> bool {
        self.view.borrow().no_planned_reachable(job, site)
    }

    pub(super) fn mark_displaced(&self) {
        self.displaced.lock().unwrap().view.mark_changed();
    }

    pub(super) fn dispatch_order(
        &self,
        site: &str,
        own: EndpointId,
    ) -> (Vec<EndpointId>, Vec<EndpointId>) {
        let view = self.view.borrow();
        let ranks = full_order(&view.board, Job::Dispatch, site.as_bytes());
        (
            ids(ranks.clone()),
            ids(owc_ranking::dispatch_order(ranks, &own.to_string())),
        )
    }

    pub(super) fn earlier_dispatchers(&self, site: &str, own: EndpointId) -> Vec<EndpointId> {
        let view = self.view.borrow();
        let ranks = full_order(&view.board, Job::Dispatch, site.as_bytes());
        ids(owc_ranking::earlier_dispatchers(ranks, &own.to_string()).unanswered)
    }

    pub(super) fn holders_and_order(
        &self,
        job: Job,
        site: &str,
    ) -> (Vec<EndpointId>, Vec<EndpointId>) {
        let view = self.view.borrow();
        let holders = job_order(&view.board, job, site.as_bytes());
        (ids(holders.clone()), ids(owc_ranking::ask_first(holders)))
    }

    pub(super) fn ask_first(&self, job: Job, key: &[u8]) -> Vec<EndpointId> {
        self.view.borrow().ask_first(job, key)
    }

    pub(super) fn ask_first_planned(&self, job: Job, key: &[u8]) -> Vec<EndpointId> {
        self.view.borrow().ask_first_planned(job, key)
    }

    pub(super) fn try_now(
        &self,
        job: Job,
        site: &str,
        purpose: Purpose,
    ) -> (Vec<EndpointId>, Vec<EndpointId>) {
        self.view.borrow().try_now(job, site, purpose)
    }

    pub(super) fn indexers(&self, site: &str) -> Vec<EndpointId> {
        self.holders_for(Job::Index, site)
    }

    pub(super) fn active_indexers(&self, site: &str, own: EndpointId) -> Vec<EndpointId> {
        self.view.borrow().active_indexers(site, own)
    }

    pub(super) fn dispatchers(&self, site: &str) -> Vec<EndpointId> {
        self.view.borrow().dispatchers(site)
    }

    pub(super) fn all_dispatchers(&self, site: &str) -> Vec<EndpointId> {
        self.view.borrow().all_dispatchers(site)
    }

    pub(super) fn fetchers(&self, page: &[u8]) -> (Vec<EndpointId>, Vec<EndpointId>) {
        let view = self.view.borrow();
        let now = owc_ranking::fetchers(&view.board, page);
        (ids(now.ask), ids(now.unanswered))
    }

    #[cfg(test)]
    pub(super) fn fetch_ranking(&self, page: &[u8]) -> Vec<EndpointId> {
        let (ask, unanswered) = self.fetchers(page);
        [ask, unanswered].concat()
    }
}

impl Keep {
    pub(super) fn new() -> Self {
        let (dial, openings) = mpsc::channel(super::routes::MAX_ROOTS);
        let (send, receive) = mpsc::channel(1024);
        let (submit, submissions) = mpsc::channel(super::routes::MAX_ROOTS);
        let view = watch::Sender::default();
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
            hurry: Default::default(),
            #[cfg(test)]
            break_after_chunk: Default::default(),
            #[cfg(test)]
            received: Default::default(),
            copying: Mutex::default(),
            displaced: displaced::Displaced::new(&view),
            refused: AtomicU64::default(),
            links: Mutex::default(),
            dial,
            openings: Mutex::new(Some(openings)),
            view,
            dispatch_changed: Default::default(),
            segments: Mutex::default(),
            method_caches: Mutex::default(),
            delivery_counts: Mutex::default(),
            submit,
            submissions: Mutex::new(Some(submissions)),
            announcements: Arc::default(),
            unconfirmed: Mutex::default(),
            waiting: Queue::default(),
            warned: Mutex::default(),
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

    pub(super) fn board(&self) -> View {
        self.view.borrow().clone()
    }

    pub(super) fn clock(&self, site: &str) -> Arc<owc_fetcher::fetch::SiteClock> {
        self.segments
            .lock()
            .unwrap()
            .entry(site.into())
            .or_default()
            .clock
            .clone()
    }

    pub(super) fn pace(
        &self,
        site: &str,
        limit: std::num::NonZeroU32,
    ) -> Arc<owc_fetcher::rate::FrontierPace> {
        self.segments
            .lock()
            .unwrap()
            .entry(site.into())
            .or_default()
            .pace
            .get_or_insert_with(|| Arc::new(owc_fetcher::rate::FrontierPace::new(limit)))
            .clone()
    }

    pub(super) fn frontier(&self, site: &str) -> Result<Arc<owc_crawl::frontier::Frontier>> {
        let mut segments = self.segments.lock().unwrap();
        let segment = segments.entry(site.into()).or_default();
        if let Some(frontier) = segment.frontier.upgrade() {
            return Ok(frontier);
        }
        let frontier = owc_crawl::frontier::Frontier::open()?;
        segment.frontier = Arc::downgrade(&frontier);
        Ok(frontier)
    }

    #[cfg(test)]
    pub(super) fn refresh(&self, view: Vec<Offer<String>>) {
        self.refresh_board(view, 0, false);
    }

    pub(super) fn refresh_board(
        &self,
        offers: Vec<Offer<String>>,
        handing_over: u64,
        leaving: bool,
    ) {
        if self.view.send_if_modified(|old| {
            old.handing_over = handing_over;
            old.leaving = leaving;
            if old.board[..] == offers {
                return false;
            }
            let view = Arc::new(Board::from(offers));
            let old_board = std::mem::replace(&mut old.board, view.clone());
            if old_board.same_for_keeping(&view) {
                return false;
            }
            for (site, segment) in self.segments.lock().unwrap().iter_mut() {
                if ranks(&old_board, Job::Index, site) != ranks(&view, Job::Index, site) {
                    segment.forwarded.clear();
                }
                if ranks(&old_board, Job::Archive, site) != ranks(&view, Job::Archive, site) {
                    segment.confirmed.clear();
                    segment.receipts.send_replace(BTreeMap::new());
                }
            }
            true
        }) {
            self.warned.lock().unwrap().clear();
            self.dispatch_changed.notify_one();
        }
    }

    fn round(&self) -> Duration {
        #[cfg(test)]
        if self.hurry.load(super::Ordering::Relaxed) {
            return Duration::from_secs(1);
        }
        RETRY_OFFERS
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
    ) -> watch::Receiver<BTreeMap<EndpointId, ArchiveChunk>> {
        self.segments
            .lock()
            .unwrap()
            .entry(site.to_owned())
            .or_default()
            .receipts
            .subscribe()
    }

    pub(super) fn method_cache(&self, site: &str) -> Arc<Mutex<owc_crawl::MethodCache>> {
        let now = Instant::now();
        let mut caches = self.method_caches.lock().unwrap();
        if let Some((cache, last_used)) = caches.get_mut(site) {
            *last_used = now;
            return Arc::clone(cache);
        }
        while caches.len() >= MAX_METHOD_CACHES {
            let Some(oldest) = caches
                .iter()
                .min_by_key(|(_, (_, last_used))| *last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            caches.remove(&oldest);
        }
        let cache = Arc::new(Mutex::new(owc_crawl::MethodCache::new()));
        caches.insert(site.into(), (Arc::clone(&cache), now));
        cache
    }

    pub(super) async fn tell(
        &self,
        peer: &RunningPeer,
        site: &str,
        change: Change,
        only: Option<EndpointId>,
        failed: Option<EndpointId>,
    ) {
        let own = peer.endpoint.id();
        let planned = self.archivers(site);
        let active = self.active_archivers(site, own);
        let all = self.all_archivers(site);
        let in_active = active.contains(&own);
        let rest = if planned.contains(&own) || in_active {
            let chain = if in_active { &active } else { &planned };
            let next = match failed {
                Some(id) => after(chain, id)
                    .filter(|rest| !rest.is_empty())
                    .or_else(|| {
                        let start = after(&all, own).unwrap_or_default();
                        after(start, id)
                    })
                    .unwrap_or_default(),
                None => after(chain, own).unwrap_or_default(),
            };
            if !planned.contains(&own)
                && failed.is_none()
                && !peer
                    .archive_writer()
                    .is_ok_and(|w| w.with_store(|s| s.transient(site)))
            {
                let mut unconfirmed = self.unconfirmed.lock().unwrap();
                let mut waiting = self.waiting.pending.lock().unwrap();
                for &id in &planned {
                    if only.is_none_or(|other| other == id) {
                        unconfirmed.entry(id).or_default().insert(site.to_owned());
                        waiting.entry(Some(id)).or_default().insert(site.to_owned());
                    }
                }
                self.waiting.ready.notify_one();
            }
            next.to_vec()
        } else {
            if peer
                .archive_writer()
                .is_ok_and(|w| w.with_store(|s| s.transient(site)))
            {
                return;
            }
            if failed.is_none() {
                let mut unconfirmed = self.unconfirmed.lock().unwrap();
                let mut waiting = self.waiting.pending.lock().unwrap();
                for &id in &planned {
                    if only.is_none_or(|other| other == id) {
                        unconfirmed.entry(id).or_default().insert(site.to_owned());
                        waiting.entry(Some(id)).or_default().insert(site.to_owned());
                    }
                }
                self.waiting.ready.notify_one();
            }
            Vec::new()
        };
        let Some(&id) = rest.first() else { return };
        if only.is_some_and(|other| !rest.contains(&other)) {
            return;
        }
        let all_planned_after_confirmed = || {
            let planned_after = after(&planned, own).unwrap_or_default();
            if !planned_after.is_empty() {
                planned_after
                    .iter()
                    .all(|&p| self.sealed_confirmed_by(peer, site, p))
            } else {
                let skipped: Vec<_> = planned
                    .iter()
                    .copied()
                    .filter(|p| !active.contains(p) || failed == Some(*p))
                    .collect();
                !skipped.is_empty()
                    && skipped
                        .into_iter()
                        .all(|p| self.sealed_confirmed_by(peer, site, p))
            }
        };
        if change == Change::Sealed
            && planned.contains(&own)
            && !planned.contains(&id)
            && all_planned_after_confirmed()
        {
            return;
        }
        if !self.queue_site(id, site, change).await
            && self.offer_sealed(peer, id, site).await.is_err()
            && !(change == Change::Sealed
                && planned.contains(&own)
                && planned.contains(&id)
                && all_planned_after_confirmed())
        {
            self.announcements.announce(site, false, Some(id));
        }
    }

    pub(super) async fn offer_sealed(
        &self,
        peer: &RunningPeer,
        id: EndpointId,
        site: &str,
    ) -> Result<()> {
        let board = self.view.borrow().clone();
        let archive = board.archives_for(site, id)
            || (!board.indexes(site).contains(&id)
                && downstream(&board.all_archivers(site), peer.endpoint.id(), id));
        self.offer_files(
            peer,
            id,
            site,
            if archive {
                FrontierRequest::ArchiveOffer(site.to_owned())
            } else {
                FrontierRequest::IndexOffer(site.to_owned())
            },
            None,
        )
        .await
    }

    async fn offer_files(
        &self,
        peer: &RunningPeer,
        id: EndpointId,
        site: &str,
        request: FrontierRequest,
        turn: Option<OwnedSemaphorePermit>,
    ) -> Result<()> {
        let planned = self.archivers(site);
        let displaced = !planned.contains(&peer.endpoint.id());
        let handover = displaced
            && planned.contains(&id)
            && matches!(request, FrontierRequest::ArchiveOffer(_));
        let turn = match turn {
            None if handover => Some(peer.requests.place(id, Place::Handover).await),
            other => other,
        };
        let _place = peer.requests.place(id, Place::Offer).await;
        let reply = async {
            if handover {
                let (ask, _) = self.try_now(Job::Archive, site, Purpose::Handover);
                ensure!(ask.contains(&id), "holder has not answered");
            }
            let (conn, tx, mut rx) = peer.send_frontier(peer.address(id).await, request).await?;
            let mut answer = [0];
            peer.wait_for_answer(&conn, &tx, HANDSHAKE, rx.read_exact(&mut answer))
                .await??;
            if let Some(turn) = turn {
                drop(turn);
                self.waiting.ready.notify_one();
            }
            ensure!(answer[0] != 0, "holder refused offer");
            timeout(TRANSFER, rx.read_to_end(0)).await??;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let offer = (id, site.to_owned());
        if reply.is_ok() {
            self.warned.lock().unwrap().remove(&offer);
        } else if handover {
            self.unconfirmed
                .lock()
                .unwrap()
                .entry(id)
                .or_default()
                .insert(site.to_owned());
        }
        if let Err(error) = &reply
            && displaced
            && self.warned.lock().unwrap().insert(offer)
        {
            tracing::warn!(
                %site,
                holder = %id,
                reason = %error,
                "keeping site until holder confirms"
            );
        }
        reply
    }

    async fn repeat_offer(
        &self,
        peer: &RunningPeer,
        id: Option<EndpointId>,
        site: &str,
        turn: Option<OwnedSemaphorePermit>,
    ) {
        let Some(id) = id else {
            let waiting = self
                .announcements
                .unforwarded
                .lock()
                .unwrap()
                .contains(site);
            if waiting {
                self.tell_index(peer, site, Change::Sealed, None).await;
            }
            return;
        };
        {
            let mut unconfirmed = self.unconfirmed.lock().unwrap();
            let Some(sites) = unconfirmed.get_mut(&id) else {
                return;
            };
            if !sites.remove(site) {
                return;
            }
            if sites.is_empty() {
                unconfirmed.remove(&id);
            }
        }
        let ranks = self.archivers(site);
        if !ranks.contains(&id)
            || ranks.contains(&peer.endpoint.id())
            || !peer
                .archive_writer()
                .is_ok_and(|w| w.with_store(|s| s.has_site(site) && !s.transient(site)))
        {
            return;
        }
        let request = FrontierRequest::ArchiveOffer(site.to_owned());
        let _ = self.offer_files(peer, id, site, request, turn).await;
    }

    fn refill_offers(&self) {
        let unconfirmed = self.unconfirmed.lock().unwrap();
        let unforwarded = self.announcements.unforwarded.lock().unwrap();
        let mut waiting = self.waiting.pending.lock().unwrap();
        for (id, sites) in unconfirmed.iter() {
            waiting.entry(Some(*id)).or_insert_with(|| sites.clone());
        }
        waiting.entry(None).or_insert_with(|| unforwarded.clone());
    }

    pub(super) async fn repeat_offers(&self, peer: &RunningPeer, limit: usize) {
        let mut retry = tokio::time::interval(RETRY_OFFERS);
        let mut active = stream::FuturesUnordered::new();
        let mut repeating = BTreeSet::<(Option<EndpointId>, String)>::new();
        loop {
            tokio::select! {
                Some(offer) = active.next() => { repeating.remove(&offer); }
                _ = self.waiting.ready.notified() => {}
                _ = retry.tick() => self.refill_offers(),
            }
            let mut waiting = self.waiting.pending.lock().unwrap();
            while active.len() < limit {
                let next = waiting.iter_mut().find_map(|(&id, sites)| {
                    let turn = match id {
                        Some(id) => Some(peer.requests.place(id, Place::Handover).now_or_never()?),
                        None => None,
                    };
                    let site = sites
                        .iter()
                        .find(|site| !repeating.contains(&(id, (*site).clone())))?;
                    let offer = (id, site.clone());
                    sites.remove(&offer.1);
                    repeating.insert(offer.clone());
                    Some((offer, turn))
                });
                let Some((offer, turn)) = next else { break };
                active.push(async move {
                    self.repeat_offer(peer, offer.0, &offer.1, turn).await;
                    offer
                });
            }
            waiting.retain(|_, sites| !sites.is_empty());
        }
    }

    async fn enqueue(
        &self,
        capture: SignedCapture,
        site: String,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) -> io::Result<Receipt<(u64, u64)>> {
        let (reply, rx) = oneshot::channel();
        self.send
            .send(Pending {
                capture,
                site,
                permit,
                reply,
            })
            .await
            .map_err(|_| io::Error::other("writer stopped"))?;
        rx.await.map_err(io::Error::other)?
    }

    pub(super) async fn archive(
        &self,
        peer: &RunningPeer,
        capture: SignedCapture,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<Receipt> {
        ensure!(
            *capture.record().network_id == peer.fleets.own.binding.network_id,
            "wrong network"
        );
        let site = capture.segment()?.site;
        let own = peer.endpoint.id();
        ensure!(self.all_archivers(&site).contains(&own));
        peer.count_segment(&site).await?;
        let receipts = self.receipts(&site);
        match self.enqueue(capture, site.clone(), permit).await? {
            Receipt::Saved((file, end)) => {
                if !self.archivers(&site).contains(&own) {
                    self.mark_displaced();
                    peer.report_changed.notify_one();
                }
                let copies = receipts
                    .borrow()
                    .values()
                    .filter(|f| f.id == file && f.end >= end)
                    .count();
                Ok(Receipt::Saved(1 + copies as u8))
            }
            Receipt::DamagedFile => {
                if let Err(error) = peer.begin_next_segment(&site).await {
                    tracing::warn!(%site, error = format!("{error:#}"), "cannot begin the next segment");
                }
                Ok(Receipt::DamagedFile)
            }
        }
    }

    async fn groups(&self, peer: &RunningPeer) {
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
                groups.entry(item.site.clone()).or_default().push(item);
            }
            let announcements = self.announcements.clone();
            if let Err(e) = blocking(move || {
                for (site, mut group) in groups {
                    let result = (|| -> Result<Vec<owc_store::Kept>> {
                        let board = view.borrow();
                        ensure!(
                            board.all_archivers(&site).contains(&own),
                            "writer changed for {site}"
                        );
                        writer.with_store(|store| {
                            let bytes = group
                                .iter()
                                .map(|item| item.permit.num_permits() as u64)
                                .sum();
                            let space = Reservation::new(&used, &settings, bytes)?;
                            ensure!(space.fits_capture(&settings), "insufficient contribution");
                            if store.paused(&site).is_some() {
                                for item in group.drain(..) {
                                    let _ = item.reply.send(Ok(Receipt::DamagedFile));
                                }
                                return Ok(Vec::new());
                            }
                            store.select_storage(&site, true)?;
                            if store.following(&site) {
                                store.seal_site(&site)?;
                            }
                            let captures = group.iter().map(|item| &item.capture);
                            let kept = match store.archive_group_in(&site, captures) {
                                Err(error) if owc_store::is_unchecked(&error) => {
                                    for item in group.drain(..) {
                                        let _ = item.reply.send(Ok(Receipt::DamagedFile));
                                    }
                                    return Ok(Vec::new());
                                }
                                kept => kept?,
                            };
                            space.commit(kept.iter().map(|k| k.warc_bytes).sum());
                            announcements.committed(&site, store.open_chunk(&site).is_some());
                            Ok(kept)
                        })
                    })();
                    for (i, item) in group.into_iter().enumerate() {
                        let _ = item.reply.send(
                            result
                                .as_ref()
                                .map(|kept| Receipt::Saved(kept[i].archive_end.unwrap()))
                                .map_err(|e| io::Error::other(e.to_string())),
                        );
                    }
                }
            })
            .await
            {
                tracing::warn!(error = %e, "confirming captures failed");
                return;
            }
        }
    }

    async fn reconcile(
        &self,
        peer: &RunningPeer,
        only: Option<EndpointId>,
        previous: Option<View>,
    ) {
        peer.reconcile_segments(only).await;
        let Ok(writer) = peer.archive_writer() else {
            return;
        };
        let sites = writer.with_store(|s| {
            s.wake_rows();
            s.segments()
        });
        drop(writer);
        let previous = previous.as_ref();
        stream::iter(sites)
            .for_each_concurrent(8, |segment| async move {
                let site = segment.site;
                let Ok(writer) = peer.archive_writer() else {
                    return;
                };
                let name = site.clone();
                let view = self.view.subscribe();
                let own = peer.endpoint.id();
                let previous = previous.cloned();
                let Ok(Ok(Some((holders, open, local, build)))) = blocking(move || {
                    let board = view.borrow();
                    let ranks = holders(&board, &name);
                    writer.with_store(|s| -> io::Result<_> {
                        if ranks.is_empty() || !s.has_site(&name) {
                            return Ok(None);
                        }
                        if !ranks.contains(&own)
                            && !s.transient(&name)
                            && !board.active_archivers(&name, own).contains(&own)
                        {
                            s.seal_open(&name)?;
                        }
                        let build = previous.is_some_and(|old| {
                            !s.indexed(&name)
                                && board.indexes(&name).contains(&own)
                                && !old.indexes(&name).contains(&own)
                        });
                        Ok(Some((
                            ranks,
                            s.open_chunk(&name),
                            !s.following(&name),
                            build,
                        )))
                    })
                })
                .await
                else {
                    return;
                };
                if build {
                    peer.start_copying(&site, false, true);
                }
                if holders.contains(&peer.endpoint.id()) {
                    self.announcements.grow.push(&site);
                }
                let index = self.index_reconcile(peer, &site, only, open.is_some());
                let archive = async {
                    let active = self.active_archivers(&site, peer.endpoint.id());
                    if only.is_some_and(|p| !holders.contains(&p) && !active.contains(&p)) {
                        return;
                    }
                    if local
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
                    self.tell(peer, &site, Change::existing(open.is_some()), only, None)
                        .await;
                };
                tokio::join!(index, archive);
            })
            .await;
    }

    async fn events(&self, peer: &RunningPeer) {
        let announce = |index: bool| async move {
            let queue = if index {
                &self.announcements.index
            } else {
                &self.announcements.archive
            };
            loop {
                stream::iter(queue.next().await)
                    .for_each_concurrent(8, |((site, failed), change)| async move {
                        if index {
                            self.tell_index(peer, &site, change, failed).await;
                        } else {
                            self.tell(peer, &site, change, None, failed).await;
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
        let mut previous = view.borrow().clone();
        work.push(self.reconcile(peer, None, None));
        loop {
            tokio::select! {
                Some(())=work.next()=>(),
                _= &mut announce => return,
                Ok(()) = view.changed() => {
                    let old = std::mem::replace(&mut previous, view.borrow_and_update().clone());
                    work.push(self.reconcile(peer, None, Some(old)));
                }
                _=peer.changed.notified()=>{
                    let current:BTreeSet<_>=peer.neighbours.lock().unwrap().ids().collect();
                    for id in current.difference(&connected) {
                        self.dispatch_changed.notify_one();
                        work.push(self.reconcile(peer,Some(*id),None));
                    }
                    connected=current;
                }
            }
        }
    }

    pub(super) async fn after_repair(&self, peer: &RunningPeer, site: &str) {
        self.announcements.committed(site, false);
        if self.archivers(site).contains(&peer.endpoint.id()) {
            self.repair(peer, site).await;
        } else {
            self.catch_up(peer, site, None).await;
        }
    }

    pub(in crate::running_peer) async fn repair(&self, peer: &RunningPeer, site: &str) {
        let own = peer.endpoint.id();
        let (ranks, order) = self.holders_and_order(Job::Archive, site);
        if !ranks.contains(&own) {
            return;
        }
        let (_, silent) = self.try_now(Job::Archive, site, Purpose::Handover);
        let mut told = false;
        for other in order {
            if other == own || silent.contains(&other) {
                continue;
            }
            let mut compared = Compared::default();
            let same = peer.compare(site, other, false, &mut compared).await;
            let Ok(same) = same else {
                continue;
            };
            let Ok(writer) = peer.archive_writer() else {
                return;
            };
            let open = writer.with_store(|s| s.open_chunk(site));
            drop(writer);
            if !self.archivers(site).contains(&own) {
                return;
            }
            if open.is_none() && !same {
                let _ = self.offer_sealed(peer, other, site).await;
            } else if open.is_some() && !std::mem::replace(&mut told, true) {
                self.tell(peer, site, Change::Live, None, None).await;
            }
        }
        peer.note_unheld(site, false);
        peer.lacks_any(site);
    }

    async fn repair_segment_counts(&self, peer: &RunningPeer) {
        let mut sites = Vec::new().into_iter();
        loop {
            tokio::time::sleep(self.round()).await;
            if sites.len() == 0 {
                sites = peer.counted_sites().await.into_iter();
            }
            if let Some(site) = sites.next() {
                peer.repair_segments(&site, None).await;
            }
        }
    }

    async fn slow_round(&self, peer: &RunningPeer) {
        let mut segments = Vec::new().into_iter();
        loop {
            tokio::time::sleep(self.round()).await;
            for site in self.lacking() {
                if self.archivers(&site).contains(&peer.endpoint.id()) {
                    self.repair(peer, &site).await;
                } else {
                    self.catch_up(peer, &site, None).await;
                }
            }
            let Ok(writer) = peer.archive_writer() else {
                continue;
            };
            if segments.len() == 0 {
                segments = writer.with_store(|s| s.segments()).into_iter();
            }
            for segment in segments.by_ref() {
                let site = segment.site;
                let ranks = self.archivers(&site);
                if self.indexers(&site).contains(&peer.endpoint.id())
                    && !ranks.contains(&peer.endpoint.id())
                {
                    drop(writer);
                    self.catch_up(peer, &site, None).await;
                    self.tell_index(peer, &site, Change::Sealed, None).await;
                    break;
                }
                if ranks.len() < 2
                    || !ranks.contains(&peer.endpoint.id())
                    || !writer.with_store(|s| s.has_site(&site))
                {
                    continue;
                }
                drop(writer);
                self.announcements.grow.push(&site);
                self.repair(peer, &site).await;
                self.index_reconcile(peer, &site, None, false).await;
                break;
            }
        }
    }

    pub(super) async fn run(&self, peer: &RunningPeer) {
        self.run_with_offer_limit(peer, super::routes::MAX_ROOTS)
            .await;
    }

    pub(super) async fn run_with_offer_limit(&self, peer: &RunningPeer, limit: usize) {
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
            self.grow(peer),
            self.dial_feeds(peer),
            self.slow_round(peer),
            self.repeat_offers(peer, limit),
            self.repair_segment_counts(peer),
            self.cleanup_indexes(peer),
            peer.hand_over_tables(),
        );
    }

    pub(super) fn handover(&self, peer: &RunningPeer) -> Result<owc_control::fleet::Handover> {
        let writer = peer.archive_writer()?;
        let board = self.view.borrow();
        writer.with_store(|store| {
            Self::count_copies(peer, &board, store, |site, id, file| {
                self.segments
                    .lock()
                    .unwrap()
                    .get(site)
                    .and_then(|s| s.confirmed.get(&id))
                    .is_some_and(|hashes| hashes.contains(&Hash::from_bytes(*file)))
            })
        })
    }

    pub(super) async fn check_deletion<T>(
        &self,
        peer: &RunningPeer,
        requester: EndpointId,
        discard: bool,
        closed: impl Future<Output = T>,
    ) -> Result<owc_control::fleet::Handover> {
        let writer = peer.archive_writer()?;
        let own = peer.endpoint.id();
        let id = own.to_string();
        let mut changes = self.board_view();
        let stopped = |view: &View| !view.accepts_pages(own);
        let mut check = async || {
            let before = timeout(HANDSHAKE, changes.wait_for(stopped))
                .await
                .context("This computer is still accepting pages.")??
                .clone();
            let mut confirmed = BTreeMap::<String, BTreeMap<EndpointId, BTreeSet<Hash>>>::new();
            if !discard {
                let source = writer.clone();
                let sites = blocking(move || source.with_store(|store| store.segments())).await?;
                confirmed = stream::iter(sites)
                    .map(|part| {
                        let site = part.site;
                        let board = &before;
                        let writer = writer.clone();
                        async move {
                            let key = site.clone();
                            let hashes = blocking(move || {
                                writer.with_store(|store| {
                                    Ok::<Vec<_>, io::Error>(
                                        store
                                            .hashes_to_keep(&key)?
                                            .into_iter()
                                            .map(Hash::from_bytes)
                                            .collect(),
                                    )
                                })
                            })
                            .await??;
                            let mut copies = BTreeMap::new();
                            for id in board.try_now(Job::Archive, &site, Purpose::Handover).0 {
                                if id != own && !hashes.is_empty() {
                                    let found = peer.confirmed_hashes(id, &site, &hashes).await;
                                    if !found.is_empty() {
                                        copies.insert(id, found);
                                    }
                                }
                            }
                            Ok::<_, anyhow::Error>((site, copies))
                        }
                    })
                    .buffer_unordered(8)
                    .try_collect()
                    .await?;
            }
            Ok::<_, anyhow::Error>((before, confirmed))
        };
        let mut closed = std::pin::pin!(closed);
        let mut retry = true;
        let (before, mut confirmed) = loop {
            let (before, mut confirmed) = tokio::select! {
                biased;
                _ = &mut closed => anyhow::bail!("The connection was lost."),
                result = check() => result?,
            };
            let mut relied_on = BTreeMap::<EndpointId, Vec<_>>::new();
            for (site, copies) in &confirmed {
                for (&holder, files) in copies {
                    relied_on
                        .entry(holder)
                        .or_default()
                        .push((site.clone(), files.iter().copied().collect()));
                }
            }
            if relied_on.is_empty() {
                break (before, confirmed);
            }
            let staying = futures::future::join_all(relied_on.into_iter().map(
                |(holder, sites)| async move {
                    let held = peer
                        .check_held(holder, sites, Request::Staying)
                        .await
                        .unwrap_or_default();
                    (holder, held)
                },
            ));
            let replies = tokio::select! {
                biased;
                _ = &mut closed => anyhow::bail!("The connection was lost."),
                result = staying => result,
            };
            let held: BTreeMap<_, _> = replies.into_iter().collect();
            let mut refused = false;
            for (site, copies) in &mut confirmed {
                for (id, files) in copies {
                    let before = files.len();
                    let current = held[id].get(site);
                    files.retain(|hash| current.is_some_and(|set| set.contains(hash)));
                    refused |= before != files.len();
                }
            }
            if !refused || !retry {
                break (before, confirmed);
            }
            retry = false;
        };
        let board = self.view.borrow();
        ensure!(stopped(&board), "This computer is still accepting pages.");
        writer.with_store(|store| {
            let result = if discard {
                Default::default()
            } else {
                confirmed.retain(|site, _| holders(&before, site) == holders(&board, site));
                Self::count_copies(peer, &board, store, |site, id, file| {
                    confirmed
                        .get(site)
                        .and_then(|copies| copies.get(&id))
                        .is_some_and(|hashes| hashes.contains(&Hash::from_bytes(*file)))
                })?
            };
            if result.without_copy == 0 && !peer.moving_away() {
                peer.fleets
                    .while_member(requester, || {
                        owc_keys::replace_private_if(
                            &peer.dir.join(crate::network::DELETING),
                            id.as_bytes(),
                            || {
                                if closed.now_or_never().is_some() {
                                    return Err(io::Error::other("The connection was lost."));
                                }
                                Ok(())
                            },
                        )
                        .map_err(|e| format!("Could not save the deletion. {e}"))
                    })
                    .map_err(anyhow::Error::msg)?;
            }
            Ok(result)
        })
    }

    fn count_copies(
        peer: &RunningPeer,
        board: &View,
        store: &owc_store::Store,
        confirmed: impl Fn(&str, EndpointId, &[u8; 32]) -> bool,
    ) -> Result<owc_control::fleet::Handover> {
        let own = peer.endpoint.id();
        let mut result = owc_control::fleet::Handover {
            alone: peer
                .fleets
                .known_peers()
                .iter()
                .all(|(id, _, removed)| *id == own || *removed),
            unreachable: peer.neighbours.lock().unwrap().ids().next().is_none(),
            ..Default::default()
        };
        ensure!(!store.is_broken(), "The store needs to be opened again.");
        let mut sites = store.segments();
        sites.sort_unstable_by(|a, b| {
            owc_ranking::root_site(&a.site).cmp(owc_ranking::root_site(&b.site))
        });
        for group in sites
            .chunk_by(|a, b| owc_ranking::root_site(&a.site) == owc_ranking::root_site(&b.site))
        {
            let mut copies = usize::MAX;
            let mut waiting = false;
            for part in group {
                let key = &part.site;
                let mut files = store.hashes_to_keep(key)?;
                files.retain(|file| !peer.comes_along(file));
                let open = store.open_chunk(key).is_some() || store.paused(key).is_some();
                if files.is_empty() && !open && !store.damaged(key) {
                    continue;
                }
                let (ask, unanswered) = board.try_now(Job::Archive, key, Purpose::Handover);
                let confirmed = if files.is_empty() || open || store.transient(key) {
                    0
                } else {
                    files
                        .iter()
                        .map(|file| {
                            ask.iter()
                                .filter(|&&id| id != own && confirmed(key, id, file))
                                .count()
                        })
                        .min()
                        .unwrap_or_default()
                };
                copies = copies.min(confirmed);
                waiting |= confirmed == 0 || confirmed < ask.len() + unanswered.len();
            }
            result.waiting += u64::from(waiting);
            let (count, names) = match copies {
                0 => (&mut result.without_copy, &mut result.without_copy_sites),
                1 => (&mut result.one_copy, &mut result.one_copy_sites),
                _ => continue,
            };
            *count += 1;
            if names.len() < 20 {
                names.push(owc_ranking::root_site(&group[0].site).to_owned());
            }
        }
        Ok(result)
    }

    #[cfg(test)]
    pub(super) fn confirmed_by(&self, site: &str, holder: EndpointId) -> bool {
        self.segments
            .lock()
            .unwrap()
            .get(site)
            .is_some_and(|s| s.confirmed.contains_key(&holder))
    }

    pub(super) fn passed_on(
        &self,
        peer: &RunningPeer,
        site: &str,
        holder: EndpointId,
        files: &[ArchiveChunk],
    ) -> Result<()> {
        let own = peer.endpoint.id();
        let writer = peer.archive_writer()?;
        if !self.archives_for(site, own)
            && downstream(&self.active_indexers(site, own), own, holder)
            && !files.is_empty()
            && !writer.with_store(|s| s.damaged(site))
        {
            self.forwarded(&writer, site, holder, files);
        }
        Ok(())
    }

    pub(super) fn note_sealed_confirmed(
        &self,
        site: &str,
        holder: EndpointId,
        hashes: impl IntoIterator<Item = Hash>,
    ) {
        let mut segments = self.segments.lock().unwrap();
        segments
            .entry(site.to_owned())
            .or_default()
            .confirmed
            .entry(holder)
            .or_default()
            .extend(hashes);
    }

    fn sealed_confirmed_by(&self, peer: &RunningPeer, site: &str, holder: EndpointId) -> bool {
        let Ok(writer) = peer.archive_writer() else {
            return false;
        };
        let Ok(files) = writer.with_store(|s| s.sealed_chunks(site)) else {
            return false;
        };
        if files.is_empty() {
            return false;
        }
        let segments = self.segments.lock().unwrap();
        let Some(confirmed) = segments.get(site).and_then(|s| s.confirmed.get(&holder)) else {
            return false;
        };
        files.iter().all(|f| confirmed.contains(&chunk(*f).hash))
    }

    pub(super) async fn confirm(
        &self,
        peer: &RunningPeer,
        site: &str,
        holder: EndpointId,
        files: Vec<ArchiveChunk>,
    ) -> Result<()> {
        let holders = self.archivers(site);
        let own = peer.endpoint.id();
        if holders.is_empty() || files.is_empty() {
            return Ok(());
        }
        let writer = peer.archive_writer()?;
        if writer.with_store(|s| s.damaged(site)) {
            return Ok(());
        }
        if holders.contains(&own) {
            if holders.contains(&holder) {
                self.note_sealed_confirmed(site, holder, files.iter().map(|f| chunk(*f).hash));
            }
            return Ok(());
        }
        self.passed_on(peer, site, holder, &files)?;
        if !holders.contains(&holder) || writer.with_store(|s| s.transient(site)) {
            return Ok(());
        }
        let hashes: BTreeSet<_> = files.iter().map(|f| chunk(*f).hash).collect();
        {
            let current = self.view.borrow();
            if self::holders(&current, site) != holders {
                return Ok(());
            }
            let mut segments = self.segments.lock().unwrap();
            let segment = segments.entry(site.to_owned()).or_default();
            segment.confirmed.insert(holder, hashes.clone());
            if peer.leaving.load(super::Ordering::Acquire) {
                peer.report_changed.notify_one();
                return Ok(());
            }
            if !holders
                .iter()
                .all(|id| segment.confirmed.get(id) == Some(&hashes))
            {
                return Ok(());
            }
        }
        self.delete_once_read(peer, site, || self.ask_to_let_go(peer, site, &files))
            .await?;
        peer.report_changed.notify_one();
        Ok(())
    }

    async fn delete_once_read<T, A, F>(
        &self,
        peer: &RunningPeer,
        site: &str,
        ask: impl Fn() -> F,
    ) -> Result<Option<T>>
    where
        T: Send + 'static,
        A: FnMut(&View) -> io::Result<(u64, T)> + Send + 'static,
        F: Future<Output = Result<Option<A>>>,
    {
        let ranks = |view: &View, site: &str| (holders(view, site), view.indexes(site));
        loop {
            let writer = peer.archive_writer()?;
            blocking(move || writer.readers().wait_until_free()).await?;
            let (asked, view) = (Instant::now(), self.view.subscribe());
            let before = ranks(&view.borrow(), site);
            let Some(mut attempt) = ask().await? else {
                return Ok(None);
            };
            let (writer, used) = (peer.archive_writer()?, peer.used.clone());
            let site = site.to_owned();
            let done = blocking(move || {
                writer.readers().wait_until_free();
                let mut done = None;
                free_space(&writer, &used, || {
                    let view = view.borrow();
                    if asked.elapsed() >= ANSWER_LASTS || ranks(&view, &site) != before {
                        return Ok(None);
                    }
                    let (freed, result) = match attempt(&view) {
                        Ok(done) => done,
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                        Err(error) => return Err(error),
                    };
                    done = Some(result);
                    Ok(Some(freed))
                })?;
                Ok::<_, io::Error>(done)
            });
            if let Some(done) = done.await?? {
                return Ok(Some(done));
            }
        }
    }

    async fn ask_to_let_go(
        &self,
        peer: &RunningPeer,
        site: &str,
        files: &[ArchiveChunk],
    ) -> Result<Option<impl FnMut(&View) -> io::Result<(u64, ())> + Send + use<>>> {
        let own = peer.endpoint.id();
        let mut lacking = self.archivers(site);
        if lacking.is_empty() || lacking.contains(&own) {
            return Ok(None);
        }
        let hashes: Vec<_> = files.iter().map(|file| chunk(*file).hash).collect();
        for (id, read) in peer.read_by(&lacking.clone(), site, &hashes).await {
            lacking.retain(|other| *other != id || !hashes.iter().all(|hash| read.contains(hash)));
        }
        if !lacking.is_empty() {
            let mut unconfirmed = self.unconfirmed.lock().unwrap();
            for id in lacking {
                unconfirmed.entry(id).or_default().insert(site.to_owned());
            }
            return Ok(None);
        }
        let (site, files) = (site.to_owned(), files.to_vec());
        let writer = peer.archive_writer()?;
        let keeps_tables = peer.keeps_tables(&site);
        let announcements = self.announcements.clone();
        Ok(Some(move |current: &View| {
            writer.with_store(|s| {
                if keeps_tables || current.indexes(&site).contains(&own) {
                    s.retain_index(&site, &files)?;
                    if s.transient(&site) {
                        announcements.index.push(&site, Change::Sealed, None);
                        announcements.cleanup.push(&site);
                    }
                    Ok((0, ()))
                } else {
                    Ok((s.let_go(&site, &files)?, ()))
                }
            })
        }))
    }
}

async fn check_prefix(
    input: tokio::fs::File,
    file: ArchiveChunk,
    prefix: ArchiveChunk,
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

#[derive(Default)]
struct Compared {
    missing: Option<BTreeSet<Hash>>,
    unheld: bool,
    empty: bool,
}

fn archive_end(bytes: &[u8]) -> Result<ArchiveChunk> {
    let file = ArchiveChunk {
        id: u64::from_le_bytes(bytes[..8].try_into()?),
        end: u64::from_le_bytes(bytes[8..16].try_into()?),
        hash: bytes[16..].try_into()?,
    };
    ensure!(file.id <= i64::MAX as u64 && (1..=MAX_FILE).contains(&file.end));
    Ok(file)
}

fn inventory(files: &[ArchiveChunk]) -> Hash {
    let mut hash = blake3::Hasher::new();
    for value in files.iter().map(|file| file.hash).collect::<BTreeSet<_>>() {
        hash.update(&value);
    }
    Hash::from_bytes(*hash.finalize().as_bytes())
}

pub(super) fn chunk(file: ArchiveChunk) -> SealedChunk {
    SealedChunk {
        day: chrono::DateTime::from_timestamp_nanos(file.id as i64).date_naive(),
        hash: Hash::from_bytes(file.hash),
    }
}

impl RunningPeer {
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
        index: bool,
    ) -> Result<()> {
        let keep = &self.keep;
        #[cfg(test)]
        keep.offers.fetch_add(1, super::Ordering::Relaxed);
        let writer = conn.remote_id();
        let own = self.endpoint.id();
        let current = keep.archivers(&site);
        let archive_accept = |board: &View| {
            board.archives_for(&site, own)
                || (!board.indexes(&site).contains(&own)
                    && downstream(&board.all_archivers(&site), writer, own))
        };
        if !index
            && (current.is_empty() || current.contains(&writer))
            && !archive_accept(&keep.board())
        {
            let mut view = keep.view.subscribe();
            drop(timeout(HANDSHAKE, view.wait_for(archive_accept)).await??);
        } else if index
            && (current.is_empty()
                || current.contains(&writer)
                || keep.indexers(&site).contains(&writer))
            && !self.accept_index(&site, writer)
        {
            let mut view = keep.view.subscribe();
            let _ = timeout(
                HANDSHAKE,
                view.wait_for(|board| board.index_source(&site, writer, own)),
            )
            .await;
        }
        let current = keep.archivers(&site);
        let accepted = if index {
            self.accept_index(&site, writer)
        } else {
            archive_accept(&keep.board())
        };
        tx.write_all(&[u8::from(accepted)]).await?;
        if accepted {
            let as_archive = !index || keep.archives_for(&site, own);
            if let Err(error) = self.follow_as(&site, writer, false, as_archive).await {
                let _ = tx.reset(1u8.into());
                if index && !current.contains(&own) && !current.contains(&writer) {
                    keep.catch_up(self, &site, Some(writer)).await;
                }
                return Err(error);
            }
            if index && !keep.archives_for(&site, own) {
                keep.announcements.index.push(&site, Change::Sealed, None);
            }
        }
        tx.finish()?;
        let _ = timeout(HANDSHAKE, tx.stopped()).await;
        if accepted && !index && !current.contains(&writer) && current.contains(&own) {
            keep.repair(self, &site).await;
        }
        Ok(())
    }

    pub(super) async fn serve_follow(
        &self,
        conn: Connection,
        mut tx: SendStream,
        site: String,
        follower: Follower,
    ) -> Result<()> {
        let Follower {
            known: inventory_hash,
            open: mut prefix,
            keeps,
        } = follower;
        let keep = &self.keep;
        let own = self.endpoint.id();
        let remote = conn.remote_id();
        let holders = keep.archivers(&site);
        let board = keep.board();
        ensure!(
            (holders.contains(&remote)
                || downstream(&board.all_archivers(&site), own, remote)
                || board.index_input(&site, own, remote))
                && !self.fleets.removed(remote)
                && self.settings.read().is_ok()
        );
        let mut known = BTreeSet::new();
        let mut ends = BTreeMap::new();
        let writer = self.archive_writer()?;
        let name = site.clone();
        let (mut sealed, inputs, open) = blocking(move || {
            writer.with_store(|s| {
                let inputs = s
                    .transient(&name)
                    .then(|| s.known_inputs(&name))
                    .transpose()?;
                Ok::<_, io::Error>((s.sealed_chunks(&name)?, inputs, s.open_chunk(&name)))
            })
        })
        .await??;
        let here = |file: ArchiveChunk| sealed.iter().chain(&open).any(|f| f.id == file.id);
        let unheld = prefix.is_some_and(|file| !here(file));
        let advertised = inputs.as_deref().unwrap_or(&sealed);
        let same = inventory(advertised) == inventory_hash;
        tx.write_all(&[u8::from(same)]).await?;
        let mut stream = timeout(HANDSHAKE, conn.accept_uni()).await??;
        timeout(TRANSFER, async {
            let mut count = [0; 8];
            stream.read_exact(&mut count).await?;
            let count = u64::from_le_bytes(count);
            ensure!(count <= MOST_CHUNKS);
            if same {
                ensure!(count == 0);
                known.extend(advertised.iter().map(|f| chunk(*f).hash));
            } else {
                for _ in 0..count {
                    let mut bytes = [0; 49];
                    stream.read_exact(&mut bytes).await?;
                    let file = archive_end(&bytes[..48])?;
                    known.insert(chunk(file).hash);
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
                && !known.contains(&chunk(local).hash)
            {
                let taken = self.take_seal(&site, conn.remote_id(), local, remote);
                replaced |= taken.await.unwrap_or(false);
            }
        }
        if replaced {
            sealed = self
                .archive_writer()?
                .with_store(|s| s.sealed_chunks(&site))?;
        }
        let files = sealed.clone();
        if let Some(open) = prefix {
            sealed.sort_by_key(|f| f.id != open.id);
        }
        sealed.retain(|f| !known.contains(&chunk(*f).hash));
        let kept = self
            .archive_writer()?
            .with_store(|s| s.hashes_to_keep(&site))?;
        let mut kept: BTreeSet<_> = kept.into_iter().map(Hash::from_bytes).collect();
        kept.retain(|hash| !known.contains(hash));
        tx.write_all(&(kept.len() as u64).to_le_bytes()).await?;
        for hash in kept {
            tx.write_all(hash.as_bytes()).await?;
        }
        for file in sealed {
            let resume = prefix.take().filter(|f| f.id == file.id);
            let takeover = self.archive_writer()?.with_store(|s| s.took_over(file))?;
            let ahead = takeover
                && resume
                    .or_else(|| ends.get(&file.id).map(|(f, _)| *f))
                    .is_some_and(|f| f.end > file.end);
            let mut suffix = None;
            if !ahead && let Some(open) = resume {
                let input = tokio::fs::File::open(chunk(file).path(&self.dir)).await?;
                suffix = check_prefix(input, file, open).await.ok();
            }
            let mut header = vec![if ahead {
                4
            } else if suffix.is_some() {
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
            if let (Some(input), Some(open)) = (suffix, resume) {
                use tokio::io::AsyncReadExt;
                let mut input = input.take(file.end - open.end);
                let send = async {
                    let mut bytes = Vec::with_capacity(256 << 10);
                    while input.limit() > 0 {
                        bytes.clear();
                        ensure!(
                            input.read_buf(&mut bytes).await? > 0,
                            "the chunk ended early"
                        );
                        self.pauses.wait(file.id).await;
                        tx.write_all(&bytes).await?;
                    }
                    Ok(())
                };
                timeout(TRANSFER, send).await??;
            } else if !ahead {
                timeout(TRANSFER, self.provide(&conn, file)).await??;
            }
            let mut ack = [0; 48];
            timeout(TRANSFER, stream.read_exact(&mut ack)).await??;
            if ahead && ack == [0; 48] {
                timeout(TRANSFER, self.provide(&conn, file)).await??;
                timeout(TRANSFER, stream.read_exact(&mut ack)).await??;
            }
            ensure!(ack == header[1..]);
            self.saved(&site, conn.remote_id(), file, keeps).await?;
            known.insert(chunk(file).hash);
        }
        let advertised = inputs.as_deref().unwrap_or(&files);
        if inputs.is_some() && !holders.contains(&conn.remote_id()) {
            ensure!(
                advertised.iter().all(|f| known.contains(&chunk(*f).hash)),
                "index has retired a requested archive"
            );
        }
        let mut end = [3; 49];
        end[1] = u8::from(unheld);
        end[17..].copy_from_slice(inventory(advertised).as_bytes());
        tx.write_all(&end).await?;
        tx.finish()?;
        let _ = timeout(HANDSHAKE, tx.stopped()).await;
        if !keeps {
            return keep.passed_on(self, &site, conn.remote_id(), &files);
        }
        let mut files = files;
        if self.leaving.load(super::Ordering::Acquire) && holders.contains(&conn.remote_id()) {
            let asked = known.iter().copied().collect();
            let read = self.check_held(
                conn.remote_id(),
                vec![(site.clone(), asked)],
                Request::Staying,
            );
            let read = read.await?.remove(&site).unwrap_or_default();
            if read.len() < known.len() {
                let mut unconfirmed = keep.unconfirmed.lock().unwrap();
                let sites = unconfirmed.entry(conn.remote_id()).or_default();
                sites.insert(site.clone());
            }
            files.retain(|file| read.contains(&chunk(*file).hash));
            known = read;
        }
        if self.leaving.load(super::Ordering::Acquire)
            && holders.contains(&conn.remote_id())
            && self.archive_writer()?.with_store(|s| s.damaged(&site))
        {
            let view = keep.view.borrow();
            if self::holders(&view, &site) == holders {
                keep.segments
                    .lock()
                    .unwrap()
                    .entry(site)
                    .or_default()
                    .confirmed
                    .insert(conn.remote_id(), known);
                self.report_changed.notify_one();
            }
            return Ok(());
        }
        keep.confirm(self, &site, conn.remote_id(), files).await
    }

    pub(super) async fn follow(
        &self,
        site: &str,
        writer: EndpointId,
        finish_previous: bool,
    ) -> Result<bool> {
        let as_archive = self.keep.archives_for(site, self.endpoint.id());
        self.follow_as(site, writer, finish_previous, as_archive)
            .await
    }

    async fn follow_as(
        &self,
        site: &str,
        writer: EndpointId,
        finish_previous: bool,
        as_archive: bool,
    ) -> Result<bool> {
        let mut compared = Compared::default();
        self.compare_as(site, writer, finish_previous, as_archive, &mut compared)
            .await
    }

    async fn compare(
        &self,
        site: &str,
        writer: EndpointId,
        finish_previous: bool,
        compared: &mut Compared,
    ) -> Result<bool> {
        let as_archive = self.keep.archives_for(site, self.endpoint.id());
        self.compare_as(site, writer, finish_previous, as_archive, compared)
            .await
    }

    async fn compare_as(
        &self,
        site: &str,
        writer: EndpointId,
        finish_previous: bool,
        as_archive: bool,
        compared: &mut Compared,
    ) -> Result<bool> {
        let followed = self.follow_files(site, writer, finish_previous, as_archive, compared);
        let result = timeout(TRANSFER, followed).await;
        let result = result.unwrap_or_else(|late| Err(late.into()));
        if let Some(missing) = compared.missing.take()
            && (result.is_err() || !finish_previous)
        {
            self.note_lacking(site, writer, missing);
        }
        result
    }

    async fn follow_files(
        &self,
        site: &str,
        writer: EndpointId,
        finish_previous: bool,
        as_archive: bool,
        compared: &mut Compared,
    ) -> Result<bool> {
        #[cfg(test)]
        self.keep.followed.lock().unwrap().push(writer);

        let keep = &self.keep;
        let own = self.endpoint.id();
        let indexing = !as_archive;
        if indexing {
            ensure!(keep.view.borrow().index_input(site, writer, own));
        }
        let (sealed, mut open) = self.archive_writer()?.with_store(|s| {
            if !indexing && s.transient(site) {
                s.select_storage(site, true)?;
            }
            Ok::<_, io::Error>((inputs(s, site, !indexing)?, s.open_chunk(site)))
        })?;
        let follower = Follower {
            known: inventory(&sealed),
            open,
            keeps: !indexing,
        };
        let request = Session::Follow(site.to_owned(), follower);
        let (conn, mut rx) = self.begin(self.address(writer).await, &request).await?;
        let mut ready = [0];
        timeout(HANDSHAKE, rx.read_exact(&mut ready)).await??;
        ensure!(ready[0] <= 1);
        let _copying = if ready == [0] && sealed.is_empty() && open.is_none() {
            self.copying_segment(site)
        } else {
            None
        };
        let mut ack = conn.open_uni().await?;
        let own_files = if ready == [0] { sealed.as_slice() } else { &[] };
        ack.write_all(&(own_files.len() as u64).to_le_bytes())
            .await?;
        for file in own_files {
            ack.write_all(&file.id.to_le_bytes()).await?;
            ack.write_all(&file.end.to_le_bytes()).await?;
            ack.write_all(&file.hash).await?;
            let takeover = self.archive_writer()?.with_store(|s| s.took_over(*file))?;
            ack.write_all(&[u8::from(takeover)]).await?;
        }
        let mut count = [0; 8];
        timeout(TRANSFER, rx.read_exact(&mut count)).await??;
        let count = u64::from_le_bytes(count);
        ensure!(count <= MOST_CHUNKS);
        let mut missing = BTreeSet::new();
        for _ in 0..count {
            let mut hash = [0; 32];
            timeout(HANDSHAKE, rx.read_exact(&mut hash)).await??;
            missing.insert(Hash::from_bytes(hash));
        }
        let missing = compared.missing.insert(missing);
        loop {
            let mut header = [0; 49];
            rx.read_exact(&mut header).await?;
            if header[0] == 3 {
                compared.unheld = header[1] == 1;
                compared.empty = inventory(&[]).as_bytes() == &header[17..];
                if indexing || keep.archives_for(site, writer) {
                    let files = self
                        .archive_writer()?
                        .with_store(|s| inputs(s, site, !indexing))?;
                    if inventory(&files).as_bytes() == &header[17..] {
                        if !indexing && !files.is_empty() {
                            keep.note_sealed_confirmed(
                                site,
                                writer,
                                files.iter().map(|f| chunk(*f).hash),
                            );
                        }
                        return Ok(true);
                    }
                }
                return Ok(false);
            }
            ensure!(!self.fleets.removed(writer));
            if indexing {
                ensure!(keep.view.borrow().index_input(site, writer, own));
            } else {
                ensure!(
                    keep.archivers(site).contains(&own)
                        || downstream(&keep.all_archivers(site), writer, own)
                );
            }
            let file = archive_end(&header[1..])?;
            if finish_previous && open.is_none_or(|f| f.id != file.id) {
                return Ok(false);
            }
            let previous = open.filter(|f| f.id == file.id);
            if header[0] == 4 {
                let old = previous
                    .or_else(|| sealed.iter().find(|f| f.id == file.id).copied())
                    .context("missing longer archive")?;
                ensure!(old.end > file.end);
                let taken = self.take_seal(site, writer, old, file);
                if taken.await.unwrap_or(false) {
                    if previous.is_some() {
                        open = None;
                    }
                    missing.remove(&chunk(file).hash);
                    ack.write_all(&header[1..]).await?;
                    if finish_previous {
                        return Ok(false);
                    }
                    continue;
                }
                if finish_previous {
                    return Ok(false);
                }
                ack.write_all(&[0; 48]).await?;
                header[0] = 2;
            }
            let takeover = header[0] & TAKEOVER != 0;
            header[0] &= !TAKEOVER;
            let start = previous.filter(|_| header[0] == 1).map_or(0, |f| f.end);

            ensure!((matches!(header[0], 1 | 2)) && start <= file.end);
            let blob = header[0] == 2;
            ensure!(
                !self.archive_writer()?.with_store(|s| {
                    !blob && s.open_chunk(site).is_some_and(|f| f.id != file.id)
                }),
                "finish the open chunk before catch-up"
            );
            let length = file.end - start;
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
                receive_blob(conn.clone(), chunk(file).hash, file.end, &temp).await?;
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
            let used = self.used.clone();
            blocking(move || {
                let board = view.borrow();
                let archive = if indexing {
                    holders(&board, &name).contains(&own)
                } else {
                    board.archives_for(&name, own)
                        || (!board.indexes(&name).contains(&own)
                            && downstream(&board.all_archivers(&name), writer, own))
                };
                ensure!(if indexing {
                    !archive && board.index_input(&name, writer, own)
                } else {
                    archive
                });
                let mut replaced = 0;
                let (sealed_here, kept) = holder.with_store(|s| -> Result<(bool, bool)> {
                    s.select_storage(&name, archive)?;
                    if holds(s, &name, archive, file.hash)? {
                        return Ok((false, false));
                    }
                    if start == 0 {
                        let sealed_here = s.open_chunk(&name).is_some();
                        s.seal_open(&name)?;
                        if holds(s, &name, archive, file.hash)? {
                            return Ok((true, false));
                        }
                        replaced = s.receive_chunk(&name, file, &bytes, takeover)?;
                        return Ok((sealed_here, true));
                    }
                    if !bytes.is_empty() {
                        s.follow(&name, file, start, &bytes)?;
                    }
                    if takeover || !s.following(&name) {
                        ensure!(s.open_chunk(&name) == Some(file));
                        s.seal_site(&name)?;
                    } else {
                        s.seal_followed(&name, file)?;
                    }
                    Ok((false, true))
                })?;
                if kept {
                    reservation.commit(length);
                    account(&used, (replaced, 0));
                    announcements.committed(&name, false);
                } else if sealed_here {
                    announcements.committed(&name, false);
                }
                Ok::<_, anyhow::Error>(kept && !holders(&board, &name).contains(&own))
            })
            .await??
            .then(|| {
                keep.mark_displaced();
                self.report_changed.notify_one();
            });
            open = None;
            missing.remove(&chunk(file).hash);
            ack.write_all(&header[1..]).await?;
            if finish_previous {
                return Ok(false);
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn method_caches_stay_bounded_by_evicting_oldest_site() {
    let keep = Keep::new();
    for i in 0..MAX_METHOD_CACHES {
        tokio::time::advance(Duration::from_millis(1)).await;
        let _ = keep.method_cache(&format!("site-{i}.example"));
    }
    tokio::time::advance(Duration::from_millis(1)).await;
    let refreshed = keep.method_cache("site-0.example");
    tokio::time::advance(Duration::from_millis(1)).await;
    let _ = keep.method_cache("extra.example");
    let caches = keep.method_caches.lock().unwrap();
    assert_eq!(caches.len(), MAX_METHOD_CACHES);
    assert!(caches.contains_key("site-0.example"));
    assert!(Arc::ptr_eq(&caches["site-0.example"].0, &refreshed));
    assert!(!caches.contains_key("site-1.example"));
    assert!(caches.contains_key("extra.example"));
}

#[test]
fn failed_handovers_wait_for_later_sites_before_the_next_round() {
    let keep = Keep::new();
    let slow = iroh::SecretKey::generate().public();
    let other = iroh::SecretKey::generate().public();
    let pending = &keep.waiting.pending;
    keep.unconfirmed.lock().unwrap().extend([
        (slow, BTreeSet::from(["a.test".into(), "b.test".into()])),
        (other, BTreeSet::from(["c.test".into()])),
    ]);
    keep.refill_offers();
    let next = |id| {
        let mut waiting = pending.lock().unwrap();
        let sites = waiting.get_mut(&Some(id)).unwrap();
        let site = sites.pop_first().unwrap();
        if sites.is_empty() {
            waiting.remove(&Some(id));
        }
        site
    };
    assert_eq!(next(slow), "a.test");
    assert_eq!(next(other), "c.test");
    keep.refill_offers();
    assert_eq!(next(slow), "b.test");
    assert_eq!(next(other), "c.test");
    keep.refill_offers();
    assert_eq!(next(slow), "a.test");
}

impl RunningPeer {
    pub(super) async fn check_held(
        &self,
        holder: EndpointId,
        sites: Vec<(String, Vec<Hash>)>,
        request: fn(Vec<(String, Vec<Hash>)>) -> Request,
    ) -> Result<BTreeMap<String, BTreeSet<Hash>>> {
        let addr = self.address(holder).await;
        let mut held = BTreeMap::<String, BTreeSet<Hash>>::new();
        let mut ask = async |batch: Vec<(String, Vec<Hash>)>| {
            let wanted: BTreeSet<_> = batch
                .iter()
                .flat_map(|(_, hashes)| hashes)
                .copied()
                .collect();
            let asked = request(batch);
            let prove = matches!(asked, Request::Staying(_)) && holder != self.endpoint.id();
            let reply = if holder == self.endpoint.id() {
                self.reply(holder, asked).await?
            } else {
                self.ask(addr.clone(), asked).await?
            };
            if let Reply::Staying(mut confirmed) = reply {
                if prove {
                    for (_, hashes) in &mut confirmed {
                        hashes.retain(|hash| wanted.contains(hash));
                    }
                    confirmed = self.proven(holder, confirmed).await?;
                }
                for (site, hashes) in confirmed {
                    held.entry(site).or_default().extend(hashes);
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        let mut batch = Vec::new();
        let overhead = serde_json::to_vec(&request(Vec::new()))?.len();
        let mut bytes = overhead;
        for (site, hashes) in sites {
            let none = hashes.is_empty().then_some(&hashes[..]);
            let some = hashes.chunks(super::protocol::MAX_METADATA / 128);
            for files in none.into_iter().chain(some) {
                let size = serde_json::to_vec(&(&site, files))?.len() + 1;
                if bytes + size > super::protocol::MAX_METADATA {
                    ask(std::mem::take(&mut batch)).await?;
                    bytes = overhead;
                }
                batch.push((site.clone(), files.to_vec()));
                bytes += size;
            }
        }
        ask(batch).await?;
        Ok(held)
    }

    async fn read_by(
        &self,
        holders: &[EndpointId],
        site: &str,
        hashes: &[Hash],
    ) -> Vec<(EndpointId, BTreeSet<Hash>)> {
        let asked = holders.iter().map(|&id| async move {
            let sites = vec![(site.to_owned(), hashes.to_vec())];
            let read = self.check_held(id, sites, Request::Staying).await;
            let read = read.unwrap_or_default().remove(site);
            (id, read.unwrap_or_default())
        });
        futures::future::join_all(asked).await
    }

    pub(super) async fn staying(&self, mut sites: Vec<(String, Vec<Hash>)>) -> Result<Reply> {
        #[cfg(test)]
        if self.claims_everything.load(super::Ordering::Relaxed) {
            return Ok(Reply::Staying(sites));
        }
        let own = self.endpoint.id();
        let view = self.keep.board_view();
        let writer = self.archive_writer()?;
        let (mut sites, held) = blocking(move || {
            let board = view.borrow();
            let mut held = Vec::new();
            writer.with_store(|store| {
                sites.retain_mut(|(site, hashes)| {
                    if store.is_broken()
                        || !holders(&board, site).contains(&own)
                        || store.transient(site)
                    {
                        return false;
                    }
                    let Ok(files) = store.sealed_chunks(site) else {
                        return false;
                    };
                    let files = files.into_iter().map(chunk);
                    let files = files.filter(|file| hashes.contains(&file.hash));
                    held.extend(files);
                    !hashes.is_empty()
                });
                (sites, held)
            })
        })
        .await?;
        let read = self.read_lately(held).await;
        for (_, hashes) in &mut sites {
            hashes.retain(|hash| read.contains(hash));
        }
        sites.retain(|(_, hashes)| !hashes.is_empty());
        let held = sites;
        Ok(
            if !held.is_empty() && !self.leaving.load(super::Ordering::Acquire) {
                Reply::Staying(held)
            } else {
                Reply::Refused
            },
        )
    }
}
