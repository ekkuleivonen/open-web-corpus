use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use anyhow::{Result, ensure};
use futures::{FutureExt, StreamExt, stream::FuturesUnordered};
use iroh::{
    Endpoint, EndpointAddr, EndpointId,
    address_lookup::MemoryLookup,
    endpoint::{
        ConnectError, ConnectWithOptsError, ConnectingError, Connection, ConnectionError,
        RecvStream, SendStream,
    },
    protocol::{AcceptError, ProtocolHandler},
};
use iroh_util::connection_pool::{ConnectionPool, ConnectionRef, Options, PoolConnectError};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, timeout, timeout_at},
};

use super::{RunningPeer, fleet::Fleets, routes};

pub(crate) const ALPN: &[u8] = b"owc/archive/3";
#[derive(Debug)]
pub(super) struct NoAnswer;

impl std::fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no answer")
    }
}

pub(super) const MAX_METADATA: usize = 512 << 10;
pub(super) const HANDSHAKE: Duration = Duration::from_secs(5);
#[cfg(not(test))]
pub(super) const POOL_IDLE: Duration = Duration::from_secs(45);
#[cfg(test)]
pub(super) const POOL_IDLE: Duration = Duration::from_secs(5);
#[cfg(not(test))]
pub(super) const SESSION_IDLE: Duration = Duration::from_secs(60);
#[cfg(test)]
pub(super) const SESSION_IDLE: Duration = Duration::from_secs(10);
pub(super) const TRANSFER: Duration = Duration::from_secs(3600);

#[derive(Serialize, Deserialize)]
pub(super) enum FrontierRequest {
    Crawl(super::dispatcher::Crawl),
    Borrow(Box<owc_crawl::work::Job>, i64, bool),
    ArchiveOffer(String),
    IndexOffer(String),
}

#[derive(Serialize, Deserialize)]
pub(super) struct Follower {
    pub known: super::Hash,
    pub open: Option<owc_store::ArchiveChunk>,
    pub keeps: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Session {
    #[serde(skip)]
    Feed,
    Follow(String, Follower),
    Chunk(String, super::Hash),
    Prove(super::proofs::SiteHashes),
    Requests,
    Sql(super::sql::Job),
}

#[derive(Serialize, Deserialize)]
pub(super) enum Request {
    Segments(String, super::segments::Action),
    Dispatch(Box<super::dispatch::Message>),
    Frontier(Box<FrontierRequest>),
    CanAnswer(Vec<String>),
    CountWords(Box<super::sql::Count>),
    EmptySegment(String),
    Archived(String, Vec<super::Hash>),
    Staying(Vec<(String, Vec<super::Hash>)>),
    IndexedChunks(Vec<(String, Vec<super::Hash>)>),
    Displaced(Vec<String>),
    AdmitGossip,
    ConfirmGossip([u8; 16], [u8; 32]),
    BoardDigest,
    CompareBoard([u8; 32]),
    PeerReports(Vec<(EndpointId, u64)>),
    CheckFleetUpdates(Vec<(EndpointId, EndpointId, bool)>),
    FleetUpdates(Vec<super::fleet::FleetUpdate>),
    Recommend,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Reply {
    Segments(super::segments::SegmentRecord),
    DispatchHead(EndpointId, u64, super::Hash),
    Saved,
    Archived(Vec<bool>),
    Staying(Vec<(String, Vec<super::Hash>)>),
    Available(Vec<String>),
    Partial(Vec<String>, Vec<String>),
    Displaced(bool, Vec<(String, bool)>),
    WordCounts(super::sql::Counted),
    Answering(super::sql::Progress),
    GossipApproval([u8; 16]),
    BoardDigest(String),
    PeerReports(Vec<super::reports::Signed>, bool),
    MissingFleetUpdates(Vec<EndpointId>),
    FleetUpdated,
    SqlError(super::sql::Failure),
    Stale,
    Recommendations(Vec<super::recommend::Suggestion>),
    Ready,
    Missing,
    Busy,
    Refused,
}

pub(super) async fn send(stream: &mut SendStream, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= MAX_METADATA);
    stream.write_all(&bytes).await?;
    stream.finish()?;
    Ok(())
}

tokio::task_local! {
    static REQUEST_SLOT: Arc<OwnedSemaphorePermit>;
    pub(super) static SQL_WORKER: Arc<OwnedSemaphorePermit>;
}

pub(super) fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> tokio::task::JoinHandle<T> {
    let slot = REQUEST_SLOT.try_with(Arc::clone).ok();
    let worker = SQL_WORKER.try_with(Arc::clone).ok();
    tokio::task::spawn_blocking(move || {
        let _permits = (slot, worker);
        work()
    })
}

#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq)]
pub(super) enum Place {
    Opening,
    Checkpoint,
    Crawl,
    Link,
    Borrow,
    Offer,
    Handover,
}

type IdleSession = (u64, Arc<Mutex<Option<OwnedSemaphorePermit>>>, Connection);

#[derive(Default)]
struct IdleSessions {
    next: u64,
    queue: VecDeque<IdleSession>,
}

struct SessionLease<'a> {
    requests: &'a Requests,
    idle: Option<u64>,
    permit: Arc<Mutex<Option<OwnedSemaphorePermit>>>,
}

impl<'a> SessionLease<'a> {
    fn new(requests: &'a Requests, permit: OwnedSemaphorePermit) -> Self {
        Self {
            requests,
            idle: None,
            permit: Arc::new(Mutex::new(Some(permit))),
        }
    }

    fn mark_idle(&mut self, conn: &Connection) {
        if self.idle.is_none() && self.alive() {
            self.idle = Some(self.requests.register_idle(&self.permit, conn));
        }
    }

    fn mark_busy(&mut self) {
        if let Some(id) = self.idle.take() {
            self.requests.unregister_idle(id);
        }
    }

    fn alive(&self) -> bool {
        self.permit.lock().unwrap().is_some()
    }
}

impl Drop for SessionLease<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.idle.take() {
            self.requests.unregister_idle(id);
        }
    }
}

pub(super) struct Requests {
    #[cfg(test)]
    pub(super) other_version: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    pub(super) off: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    pub(super) board_digest_only: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    pub(super) delay_ms: std::sync::atomic::AtomicU64,
    places: Mutex<BTreeMap<(EndpointId, Place), Weak<Semaphore>>>,
    pub(super) openings: Semaphore,
    pub(super) pool: ConnectionPool,
    #[cfg(test)]
    pub(super) report_bytes: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    pub(super) fleet_attempts: std::sync::atomic::AtomicU64,
    hints: MemoryLookup,
    recent: Mutex<VecDeque<EndpointId>>,
    pub(super) sessions: Arc<Semaphore>,
    idle_sessions: Mutex<IdleSessions>,
    pub(super) streams: Arc<Semaphore>,
}

impl Requests {
    fn check_on(&self) -> Result<()> {
        #[cfg(test)]
        ensure!(!self.off.load(super::Ordering::Relaxed), "switched off");
        Ok(())
    }

    pub(super) async fn switched_off(&self) {
        #[cfg(test)]
        while !self.off.load(super::Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        #[cfg(not(test))]
        std::future::pending().await
    }

    pub(super) fn version(&self) -> &'static [u8] {
        #[cfg(test)]
        if self.other_version.load(super::Ordering::Relaxed) {
            return b"\x01other\n";
        }
        concat!("\x01", env!("CARGO_PKG_VERSION"), "\n").as_bytes()
    }

    pub(super) async fn send_request(&self, tx: &mut SendStream, request: &Request) -> Result<()> {
        if request.work() {
            tx.write_all(self.version()).await?;
        }
        send(tx, request).await
    }

    pub(super) fn new(endpoint: &Endpoint, fleets: Arc<Fleets>, secret: [u8; 32]) -> Result<Self> {
        let hints = MemoryLookup::new();
        endpoint.address_lookup()?.add(hints.clone());
        let mut options = Options::default().with_on_connected(move |_, conn| {
            let fleets = fleets.clone();
            async move {
                let result: Result<(), std::io::Error> = async {
                    let (_, mut rx) = start(&conn, &fleets, &secret, &Session::Requests, &[])
                        .await
                        .map_err(std::io::Error::other)?;
                    let bytes = rx.read_to_end(32).await.map_err(std::io::Error::other)?;
                    if !matches!(serde_json::from_slice(&bytes)?, Reply::Ready) {
                        return Err(std::io::Error::other("peer refused requests"));
                    }
                    Ok(())
                }
                .await;
                if result.is_err()
                    && let Some(ConnectionError::ApplicationClosed(close)) = conn.close_reason()
                {
                    fleets.observe_removal_close(&close.reason).await;
                }
                result
            }
        });
        options.connect_timeout = HANDSHAKE;
        options.idle_timeout = POOL_IDLE;
        options.max_connections = routes::MAX_ROOTS;
        options.max_pending_connections = routes::CONTACTS;
        Ok(Self {
            places: Mutex::default(),
            #[cfg(test)]
            other_version: Default::default(),
            #[cfg(test)]
            off: Default::default(),
            #[cfg(test)]
            board_digest_only: Default::default(),
            #[cfg(test)]
            delay_ms: Default::default(),
            openings: Semaphore::new(routes::FANOUT),
            pool: ConnectionPool::new(endpoint.clone(), ALPN, options),
            #[cfg(test)]
            report_bytes: Default::default(),
            #[cfg(test)]
            fleet_attempts: Default::default(),
            hints,
            recent: Mutex::default(),
            sessions: Arc::new(Semaphore::new(routes::MAX_ROOTS)),
            idle_sessions: Mutex::default(),
            streams: Arc::new(Semaphore::new(routes::CONTACTS * routes::FANOUT)),
        })
    }

    pub(super) async fn place(&self, id: EndpointId, kind: Place) -> OwnedSemaphorePermit {
        let queue = {
            let mut places = self.places.lock().unwrap();
            places.retain(|_, q| q.strong_count() > 0);
            let entry = places.entry((id, kind)).or_default();
            entry.upgrade().unwrap_or_else(|| {
                let count = match kind {
                    Place::Opening | Place::Handover => 1,
                    Place::Checkpoint => 2,
                    Place::Borrow => routes::CONTACTS,
                    Place::Crawl | Place::Link | Place::Offer => routes::FANOUT,
                };
                let queue = Arc::new(Semaphore::new(count));
                *entry = Arc::downgrade(&queue);
                queue
            })
        };
        queue.acquire_owned().await.unwrap()
    }

    async fn opening(
        &self,
        id: EndpointId,
        kind: Place,
    ) -> (OwnedSemaphorePermit, tokio::sync::SemaphorePermit<'_>) {
        let peer = self.place(id, kind).await;
        (peer, self.openings.acquire().await.unwrap())
    }

    fn acquire_session(&self) -> Result<OwnedSemaphorePermit> {
        if let Ok(permit) = self.sessions.clone().try_acquire_owned() {
            return Ok(permit);
        }
        let evicted = {
            let mut idle = self.idle_sessions.lock().unwrap();
            loop {
                let Some((_, slot, conn)) = idle.queue.pop_front() else {
                    break None;
                };
                if let Some(permit) = slot.lock().unwrap().take() {
                    break Some((permit, conn));
                }
            }
        };
        if let Some((permit, conn)) = evicted {
            conn.close(0u8.into(), b"idle");
            return Ok(permit);
        }
        Ok(self.sessions.clone().try_acquire_owned()?)
    }

    fn register_idle(
        &self,
        slot: &Arc<Mutex<Option<OwnedSemaphorePermit>>>,
        conn: &Connection,
    ) -> u64 {
        let mut idle = self.idle_sessions.lock().unwrap();
        idle.next = idle.next.wrapping_add(1);
        let id = idle.next;
        idle.queue.push_back((id, slot.clone(), conn.clone()));
        id
    }

    #[cfg(test)]
    pub(super) fn idle_session_count(&self) -> usize {
        self.idle_sessions.lock().unwrap().queue.len()
    }

    fn unregister_idle(&self, id: u64) {
        if let Ok(mut idle) = self.idle_sessions.lock() {
            idle.queue.retain(|entry| entry.0 != id);
        }
    }

    pub(super) fn hint(&self, peer: EndpointAddr) -> bool {
        if peer.is_empty() {
            return false;
        }
        let id = peer.id;
        let mut recent = self.recent.lock().unwrap();
        let previous = self.hints.set_endpoint_info(peer.clone());
        if previous.is_some() {
            recent.retain(|old| *old != id);
        }
        recent.push_back(id);
        if recent.len() > routes::MAX_ROOTS {
            self.hints.remove_endpoint_info(recent.pop_front().unwrap());
        }
        previous.is_none_or(|old| old.addrs().ne(&peer.addrs))
    }
}

async fn start(
    conn: &Connection,
    fleets: &Arc<Fleets>,
    secret: &[u8; 32],
    request: &Session,
    version: &[u8],
) -> Result<(SendStream, RecvStream)> {
    let (mut tx, mut rx) = conn.open_bi().await?;
    fleets.authenticate(conn, &mut tx, &mut rx, secret).await?;
    tx.write_all(version).await?;
    if matches!(request, Session::Feed) {
        tx.write_all(&[0]).await?;
    } else {
        send(&mut tx, request).await?;
    }
    Ok((tx, rx))
}

impl Request {
    fn reply_timeout(&self) -> Duration {
        use super::segments::Action;
        match self {
            Self::Segments(_, Action::Raise(_) | Action::Handover(_)) => HANDSHAKE * 6,
            Self::Segments(_, Action::Copy(_)) => HANDSHAKE * 3,
            _ => HANDSHAKE,
        }
    }

    fn work(&self) -> bool {
        matches!(
            self,
            Self::Segments(..)
                | Self::Frontier(_)
                | Self::Dispatch(_)
                | Self::CanAnswer(_)
                | Self::CountWords(_)
                | Self::EmptySegment(_)
                | Self::Archived(..)
                | Self::Staying(_)
                | Self::IndexedChunks(_)
                | Self::Displaced(_)
        )
    }

    fn decode_reply(&self, bytes: &[u8]) -> Result<Reply> {
        let reply = serde_json::from_slice(bytes)?;
        if matches!(self, Self::PeerReports(..)) {
            ensure!(serde_json::to_vec(&reply)? == bytes);
        }
        Ok(reply)
    }
}

async fn read_reply(rx: &mut RecvStream, remaining: &mut usize) -> Result<Vec<u8>> {
    let bytes = rx
        .read_to_end(MAX_METADATA.min(*remaining))
        .await
        .inspect_err(|error| {
            if matches!(error, iroh::endpoint::ReadToEndError::TooLong) {
                *remaining = 0;
            }
        })?;
    *remaining -= bytes.len();
    Ok(bytes)
}

async fn retry_opening(backoff: &mut Duration) {
    tokio::time::sleep(*backoff).await;
    *backoff = (*backoff * 2).min(Duration::from_millis(100));
}

fn closed_removal_reason(error: &ConnectError) -> Option<bytes::Bytes> {
    match error {
        ConnectError::Connecting {
            source:
                ConnectingError::ConnectionError {
                    source: ConnectionError::ApplicationClosed(close),
                    ..
                },
            ..
        } => Some(close.reason.clone()),
        _ => None,
    }
}

impl RunningPeer {
    async fn request_connection(
        &self,
        peer: EndpointAddr,
        deadline: Instant,
    ) -> Result<ConnectionRef> {
        self.requests.check_on()?;
        ensure!(
            !self.fleets.removed(self.fleets.own.peer) || self.is_leaving(),
            "removed peer ID"
        );
        let id = peer.id;
        let counter = self.renewal_number(id);
        let fresh = self.requests.hint(peer);
        let mut refreshed = false;
        let mut backoff = Duration::from_millis(5);
        loop {
            let opening = timeout_at(deadline, self.requests.pool.get_or_connect(id)).await;
            if let Ok(Err(PoolConnectError::ConnectError { source, .. })) = &opening
                && let Some(reason) = closed_removal_reason(source)
            {
                self.fleets.observe_removal_close(&reason).await;
            }
            match &opening {
                Ok(Err(PoolConnectError::TooManyPendingConnections { .. })) => {
                    timeout_at(deadline, retry_opening(&mut backoff)).await?;
                    continue;
                }
                Ok(Err(PoolConnectError::Timeout { .. }))
                    if fresh && !refreshed && Instant::now() < deadline =>
                {
                    refreshed = true;
                    continue;
                }
                Ok(Err(PoolConnectError::ConnectError { source, .. }))
                    if matches!(
                        source.as_ref(),
                        ConnectError::Connect {
                            source: ConnectWithOptsError::NoAddress { .. },
                            ..
                        }
                    ) && !refreshed
                        && self.requests.hints.get_endpoint_info(id).is_some() =>
                {
                    refreshed = true;
                    continue;
                }
                _ => (),
            }
            if matches!(opening, Err(_) | Ok(Err(PoolConnectError::Timeout { .. }))) {
                self.no_answer(id, counter);
            }
            return Ok(opening??);
        }
    }

    pub(super) async fn ask(&self, peer: EndpointAddr, request: Request) -> Result<Reply> {
        let mut remaining = MAX_METADATA;
        self.ask_bounded(peer, request, &mut remaining).await
    }

    pub(super) async fn ask_bounded(
        &self,
        peer: EndpointAddr,
        request: Request,
        remaining: &mut usize,
    ) -> Result<Reply> {
        let id = peer.id;
        ensure!(!self.fleets.removed(id), "removed peer ID");
        #[cfg(test)]
        if let delay @ 1.. = self.requests.delay_ms.load(super::Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        #[cfg(test)]
        if matches!(
            request,
            Request::CheckFleetUpdates(..) | Request::FleetUpdates(..)
        ) {
            self.requests
                .fleet_attempts
                .fetch_add(1, super::Ordering::Relaxed);
        }
        let deadline = Instant::now() + HANDSHAKE;
        let conn = self.request_connection(peer, deadline).await?;
        let (tx, mut rx) = timeout_at(deadline, async {
            let (mut tx, rx) = conn.open_bi().await?;
            ensure!(!self.fleets.removed(id), "removed peer ID");
            if matches!(
                request,
                Request::BoardDigest | Request::CompareBoard(..) | Request::PeerReports(..)
            ) {
                ensure!(self.report_neighbour(id));
            }
            self.requests.send_request(&mut tx, &request).await?;
            Ok::<_, anyhow::Error>((tx, rx))
        })
        .await??;
        let bytes = self
            .wait_for_answer(
                &conn,
                &tx,
                request.reply_timeout(),
                read_reply(&mut rx, remaining),
            )
            .await??;
        #[cfg(test)]
        if matches!(request, Request::Recommend) {
            &self.lookups
        } else {
            &self.traffic
        }
        .lock()
        .unwrap()
        .push((id, serde_json::to_vec(&request)?.len() + bytes.len()));
        #[cfg(test)]
        if matches!(
            request,
            Request::BoardDigest | Request::CompareBoard(..) | Request::PeerReports(..)
        ) {
            self.requests.report_bytes.fetch_add(
                (serde_json::to_vec(&request)?.len() + bytes.len()) as u64,
                super::Ordering::Relaxed,
            );
        }
        request.decode_reply(&bytes)
    }

    pub(super) async fn wait_for_answer<T>(
        &self,
        conn: &Connection,
        tx: &SendStream,
        limit: Duration,
        answer: impl Future<Output = T>,
    ) -> Result<T> {
        let id = conn.remote_id();
        let counter = self.renewal_number(id);
        let received = conn.stats().udp_rx.datagrams;
        timeout(limit, answer).await.map_err(|error| {
            if tx.stopped().now_or_never().is_none() && conn.stats().udp_rx.datagrams == received {
                self.no_answer(id, counter);
                conn.close(0u8.into(), b"no answer");
                anyhow::Error::from(error).context(NoAnswer)
            } else {
                error.into()
            }
        })
    }

    pub(super) async fn frontier_stream(
        &self,
        peer: EndpointAddr,
    ) -> Result<(ConnectionRef, SendStream, RecvStream)> {
        self.open_frontier(peer, Place::Opening).await
    }

    pub(super) async fn open_frontier(
        &self,
        peer: EndpointAddr,
        kind: Place,
    ) -> Result<(ConnectionRef, SendStream, RecvStream)> {
        self.requests.check_on()?;
        ensure!(
            !self.fleets.removed(self.fleets.own.peer) || self.is_leaving(),
            "removed peer ID"
        );
        let id = peer.id;
        self.requests.hint(peer);
        let mut backoff = Duration::from_millis(5);
        let mut searched = false;
        loop {
            let opening = self.requests.opening(id, kind).await;
            ensure!(!self.fleets.removed(id), "unavailable frontier peer");
            let deadline = Instant::now() + HANDSHAKE;
            let counter = self.renewal_number(id);
            let conn = match timeout_at(deadline, self.requests.pool.get_or_connect(id))
                .await
                .map_err(|error| {
                    self.no_answer(id, counter);
                    anyhow::Error::from(error).context(NoAnswer)
                })? {
                Err(error @ PoolConnectError::Timeout { .. }) => {
                    self.no_answer(id, counter);
                    return Err(anyhow::Error::from(error).context(NoAnswer));
                }
                Err(
                    PoolConnectError::TooManyPendingConnections { .. }
                    | PoolConnectError::TooManyConnections { .. },
                ) => {
                    drop(opening);
                    retry_opening(&mut backoff).await;
                    continue;
                }
                Err(PoolConnectError::ConnectError { source, .. })
                    if matches!(
                        source.as_ref(),
                        ConnectError::Connect {
                            source: ConnectWithOptsError::NoAddress { .. },
                            ..
                        }
                    ) =>
                {
                    if !searched
                        && let Ok(Some(addr)) = timeout_at(deadline, self.holder_address(id)).await
                    {
                        searched = true;
                        self.requests.hint(addr);
                        continue;
                    }
                    self.no_answer(id, counter);
                    return Err(anyhow::anyhow!(source).context(NoAnswer));
                }
                Err(error @ PoolConnectError::ConnectError { .. }) => {
                    if let PoolConnectError::ConnectError { source, .. } = &error
                        && let Some(reason) = closed_removal_reason(source)
                    {
                        self.fleets.observe_removal_close(&reason).await;
                    }
                    return Err(error.into());
                }
                result => result?,
            };
            let (tx, rx) = timeout_at(deadline, conn.open_bi()).await??;
            ensure!(!self.fleets.removed(id), "unavailable frontier peer");
            return Ok((conn, tx, rx));
        }
    }

    pub(super) async fn send_frontier(
        &self,
        peer: EndpointAddr,
        request: FrontierRequest,
    ) -> Result<(ConnectionRef, SendStream, RecvStream)> {
        let (conn, mut tx, rx) = self.frontier_stream(peer).await?;
        timeout(
            HANDSHAKE,
            self.requests
                .send_request(&mut tx, &Request::Frontier(Box::new(request))),
        )
        .await??;
        Ok((conn, tx, rx))
    }

    pub(super) async fn frontier_request(
        &self,
        peer: EndpointAddr,
        request: FrontierRequest,
    ) -> Result<(ConnectionRef, RecvStream)> {
        let crawl = matches!(request, FrontierRequest::Crawl(_));
        let (conn, tx, mut rx) = self.send_frontier(peer, request).await?;
        if crawl {
            let mut ready = [0];
            self.wait_for_answer(&conn, &tx, HANDSHAKE, rx.read_exact(&mut ready))
                .await??;
            ensure!(ready == [1], "dispatcher refused crawl");
        }
        Ok((conn, rx))
    }

    pub(super) async fn begin(
        &self,
        peer: EndpointAddr,
        request: &Session,
    ) -> Result<(Connection, RecvStream)> {
        let (conn, _, rx) = self.open_session(peer, request).await?;
        Ok((conn, rx))
    }

    pub(super) async fn open_session(
        &self,
        peer: EndpointAddr,
        request: &Session,
    ) -> Result<(Connection, SendStream, RecvStream)> {
        self.requests.check_on()?;
        let _opening = if matches!(request, Session::Feed | Session::Follow(..)) {
            Some(self.requests.opening(peer.id, Place::Opening).await)
        } else {
            None
        };
        let id = peer.id;
        let counter = self.renewal_number(id);
        let deadline = Instant::now() + HANDSHAKE;
        ensure!(
            !self.fleets.removed(self.fleets.own.peer) || self.is_leaving(),
            "removed peer ID"
        );
        ensure!(!self.fleets.removed(id), "removed peer ID");
        let conn = timeout_at(deadline, async {
            match self.endpoint.connect(peer, ALPN).await {
                Err(
                    error @ ConnectError::Connect {
                        source: ConnectWithOptsError::NoAddress { .. },
                        ..
                    },
                ) if matches!(request, Session::Feed | Session::Follow(..)) => {
                    let addr = self.holder_address(id).await.ok_or(error)?;
                    match self.endpoint.connect(addr, ALPN).await {
                        Err(error) => {
                            if let Some(reason) = closed_removal_reason(&error) {
                                self.fleets.observe_removal_close(&reason).await;
                            }
                            Err(error.into())
                        }
                        Ok(conn) => Ok::<_, anyhow::Error>(conn),
                    }
                }
                Err(error) => {
                    if let Some(reason) = closed_removal_reason(&error) {
                        self.fleets.observe_removal_close(&reason).await;
                    }
                    Err(error.into())
                }
                Ok(conn) => Ok(conn),
            }
        })
        .await
        .inspect_err(|_| self.no_answer(id, counter))??;
        let received = conn.stats().udp_rx.datagrams;
        let (tx, rx) = timeout_at(
            deadline,
            start(
                &conn,
                &self.fleets,
                &self.secret,
                request,
                self.requests.version(),
            ),
        )
        .await
        .inspect_err(|_| {
            if conn.stats().udp_rx.datagrams == received && conn.close_reason().is_none() {
                self.no_answer(id, counter);
                conn.close(0u8.into(), b"no answer");
            }
        })??;
        Ok((conn, tx, rx))
    }

    async fn serve_requests(&self, conn: Connection, mut tx: SendStream) -> Result<()> {
        let mut lease = SessionLease::new(&self.requests, self.requests.acquire_session()?);
        timeout(HANDSHAKE, send(&mut tx, &Reply::Ready)).await??;
        drop(tx);
        let mut active = FuturesUnordered::new();
        let mut crawls = FuturesUnordered::new();
        let mut loans = FuturesUnordered::new();
        let mut following = FuturesUnordered::new();
        loop {
            let idle =
                active.is_empty() && crawls.is_empty() && loans.is_empty() && following.is_empty();
            if idle {
                lease.mark_idle(&conn);
            } else {
                lease.mark_busy();
            }
            tokio::select! {
                _ = conn.closed() => break,
                Some(result) = active.next() => match result {
                    Some((FrontierRequest::IndexOffer(site),tx)) if following.len()<routes::MAX_ROOTS => {
                        following.push(self.offer(conn.clone(), tx, site, true));
                    }
                    Some((FrontierRequest::ArchiveOffer(site), tx)) if following.len() < routes::MAX_ROOTS => {
                        following.push(self.offer(conn.clone(), tx, site, false));
                    }
                    Some((FrontierRequest::Crawl(crawl), tx)) if crawls.len() < routes::CONTACTS => {
                        crawls.push(self.serve_crawl(tx, crawl));
                    }
                    Some((FrontierRequest::Borrow(job,lent,keep), tx)) if loans.len() < routes::CONTACTS => {
                        loans.push(self.borrow(conn.clone(), tx, *job,lent,Instant::now(),keep));
                    }
                    Some((_,mut tx)) => { let _ = tx.reset(1u8.into()); }
                    None => (),
                },
                Some(_) = crawls.next() => (),
                Some(_) = loans.next() => (),
                Some(_) = following.next() => (),
                incoming = conn.accept_bi(), if active.len() <= routes::CONTACTS => {
                    let Ok((tx, rx)) = incoming else { break };
                    lease.mark_busy();
                    if !lease.alive() {
                        break;
                    }
                    let slot = if active.len() == routes::CONTACTS {
                        None
                    } else {
                        self.requests.streams.clone().try_acquire_owned().ok()
                    };
                    active.push(self.serve_request(&conn, tx, rx, slot));
                }
                _ = tokio::time::sleep(SESSION_IDLE), if idle => return Ok(()),
            }
        }
        drop(active);
        drop(crawls);
        drop(loans);
        drop(lease);
        while following.next().await.is_some() {}
        Ok(())
    }

    async fn serve_request(
        &self,
        conn: &Connection,
        mut tx: SendStream,
        mut rx: RecvStream,
        slot: Option<OwnedSemaphorePermit>,
    ) -> Option<(FrontierRequest, SendStream)> {
        let handle = async {
            let slot = match slot {
                Some(slot) => slot,
                None => self.requests.streams.clone().acquire_owned().await?,
            };
            let slot = Arc::new(slot);
            let version = self.requests.version();
            let mut first = [0];
            timeout(HANDSHAKE, rx.read_exact(&mut first)).await??;
            let peer = conn.remote_id();
            ensure!(!self.fleets.removed(peer), "removed peer ID");
            if first == [super::capture::CAPTURE] {
                self.receive_capture(peer, &mut rx, &mut tx).await?;
                return Ok(None);
            }
            if first == [super::dispatch::SNAPSHOT] {
                REQUEST_SLOT
                    .scope(slot, self.serve_snapshot(peer, &mut rx, &mut tx))
                    .await?;
                return Ok(None);
            }
            if first == [super::status::PROGRESS] {
                self.serve_progress(&mut rx, &mut tx).await?;
                return Ok(None);
            }
            let mut bytes = first.to_vec();
            bytes.extend(
                timeout(HANDSHAKE, rx.read_to_end(MAX_METADATA + version.len() - 1)).await??,
            );
            let work = bytes.strip_prefix(version);
            let body = work.unwrap_or(&bytes);
            ensure!(body.len() <= MAX_METADATA);
            let request: Request = serde_json::from_slice(body)?;
            ensure!(request.work() == work.is_some(), "peer on another version");
            drop(bytes);
            if let Request::Frontier(request) = request {
                return Ok(Some(*request));
            }
            let reply = tokio::select! {
                _ = tx.stopped() => return Ok(None),
                reply = REQUEST_SLOT.scope(slot.clone(), self.read_request(conn, request)) => reply?,
            };
            timeout(HANDSHAKE, send(&mut tx, &reply)).await??;
            timeout(HANDSHAKE, tx.stopped()).await??;
            Ok::<_, anyhow::Error>(None)
        };
        match handle.await {
            Ok(Some(request)) => Some((request, tx)),
            Ok(None) => None,
            Err(_) => {
                let _ = tx.reset(1u8.into());
                None
            }
        }
    }

    async fn read_request(&self, conn: &Connection, request: Request) -> Result<Reply> {
        let peer = conn.remote_id();
        #[cfg(test)]
        if matches!(
            request,
            Request::FleetUpdates(..) | Request::PeerReports(..)
        ) {
            self.reached_gate.notify_one();
            drop(self.reply_gate.lock().await);
        }
        let reply = timeout(request.reply_timeout(), self.reply(peer, request)).await??;
        #[cfg(test)]
        let reply = self.before_reply(conn, reply).await;
        Ok(reply)
    }

    pub(super) async fn reply(&self, peer: EndpointId, request: Request) -> Result<Reply> {
        Ok(match request {
            Request::Segments(key, action) => self.answer_segments(peer, &key, action).await?,
            Request::Dispatch(msg) => self.receive_dispatch(*msg).await?,
            Request::Frontier(_) => Reply::Refused,
            Request::BoardDigest => self.board_digest(peer, None)?,
            Request::CompareBoard(remote) => {
                #[cfg(test)]
                ensure!(
                    !self
                        .requests
                        .board_digest_only
                        .load(super::Ordering::Relaxed)
                );
                self.board_digest(peer, Some(blake3::Hash::from(remote)))?
            }
            Request::CanAnswer(sites) => self.can_answer(sites),
            Request::CountWords(count) => self.answer_word_counts(*count).await?,
            Request::EmptySegment(key) => self.empty_segment(&key).await,
            Request::Archived(site, hashes) => self.archived(site, hashes).await?,
            Request::Staying(sites) => self.staying(sites).await?,
            Request::IndexedChunks(sites) => self.indexed_chunks(sites).await?,
            Request::Displaced(sites) => self.has_for_others(sites),
            Request::PeerReports(entries) => self.report_reply(peer, entries)?,
            Request::CheckFleetUpdates(entries) => {
                ensure!(self.neighbours.lock().unwrap().contains(&peer));
                Reply::MissingFleetUpdates(self.fleets.missing(entries)?)
            }
            Request::FleetUpdates(entries) => {
                ensure!(self.neighbours.lock().unwrap().contains(&peer));
                self.fleets.receive(peer, entries).await?
            }
            Request::AdmitGossip => self.fleets.approve(peer)?,
            Request::ConfirmGossip(code, binding) => {
                self.fleets.confirm_gossip(peer, code, binding).await?
            }
            Request::Recommend => self.recommend(peer).await,
        })
    }

    #[cfg(test)]
    async fn before_reply(&self, conn: &Connection, reply: Reply) -> Reply {
        if matches!(reply, Reply::FleetUpdated)
            && self.lose_acceptance.swap(false, super::Ordering::Relaxed)
        {
            conn.close(1u8.into(), b"lost acceptance");
            return reply;
        }
        if matches!(reply, Reply::Recommendations(_) | Reply::Archived(_)) {
            self.reached_gate.notify_one();
            drop(self.reply_gate.lock().await);
        }
        reply
    }

    async fn respond(&self, conn: Connection) -> Result<()> {
        let (tx, rx, request, size) = timeout(HANDSHAKE, async {
            let (mut tx, mut rx) = conn.accept_bi().await?;
            self.fleets
                .authenticate(&conn, &mut tx, &mut rx, &self.secret)
                .await?;
            let mut first = [0];
            rx.read_exact(&mut first).await?;
            let work = first == [1];
            if work {
                let version = self.requests.version();
                let mut rest = vec![0; version.len() - 1];
                rx.read_exact(&mut rest).await?;
                ensure!(rest == version[1..], "peer on another version");
                rx.read_exact(&mut first).await?;
                if first == [0] {
                    return Ok((tx, rx, Session::Feed, 1));
                }
            }
            let mut bytes = first.to_vec();
            bytes.extend(rx.read_to_end(MAX_METADATA - 1).await?);
            let size = bytes.len();
            let request = serde_json::from_slice(&bytes)?;
            ensure!(
                matches!(request, Session::Requests) != work,
                "peer on another version"
            );
            Ok::<_, anyhow::Error>((tx, rx, request, size))
        })
        .await??;
        ensure!(!self.fleets.removed(conn.remote_id()), "removed peer ID");
        match request {
            Session::Feed => self.accept_feed(conn, tx, rx).await,
            Session::Follow(site, follower) => self.serve_follow(conn, tx, site, follower).await,
            Session::Chunk(site, hash) => self.serve_chunk(conn, tx, site, hash).await,
            Session::Prove(sites) => timeout(TRANSFER, self.serve_proofs(conn, sites)).await?,
            Session::Requests => self.serve_requests(conn, tx).await,
            Session::Sql(job) => self.serve_sql(conn, tx, job, size).await,
        }
    }
}

impl ProtocolHandler for RunningPeer {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let answered = tokio::select! {
            answered = self.respond(connection) => answered,
            _ = self.requests.switched_off() => Ok(()),
        };
        answered.map_err(|e| AcceptError::from_boxed(e.into_boxed_dyn_error()))
    }

    async fn shutdown(&self) {
        if let Some(cache) = self.cache.get() {
            let _ = cache.shutdown().await;
        }
    }
}

#[test]
fn a_peer_report_reply_cannot_carry_extra_bytes() {
    let request = Request::PeerReports(vec![]);
    let mut bytes = serde_json::to_vec(&Reply::PeerReports(vec![], false)).unwrap();
    assert!(request.decode_reply(&bytes).is_ok());
    bytes.push(b' ');
    assert!(request.decode_reply(&bytes).is_err());
}
