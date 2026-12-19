use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use anyhow::{Result, ensure};
use futures::{StreamExt, stream::FuturesUnordered};
use iroh::{
    Endpoint, EndpointAddr, EndpointId,
    address_lookup::MemoryLookup,
    endpoint::{ConnectError, ConnectWithOptsError, Connection, RecvStream, SendStream},
    protocol::{AcceptError, ProtocolHandler},
};
use iroh_util::connection_pool::{ConnectionPool, ConnectionRef, Options, PoolConnectError};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, timeout, timeout_at},
};

use super::{Replication, Segment, Servers, Statement, Statements, fleet::Fleets, routes};

pub(crate) const ALPN: &[u8] = b"owc/archive/3";
pub(super) const MAX_METADATA: usize = 512 << 10;
pub(super) const HANDSHAKE: Duration = Duration::from_secs(5);
pub(super) const TRANSFER: Duration = Duration::from_secs(3600);

#[derive(Serialize, Deserialize)]
pub(super) enum FrontierRequest {
    Want(super::keeper::Want),
    Borrow(Box<owc_crawl::work::Job>),
    Offer(String, Option<u64>),
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum Follow {
    Open(u64),
    Seal(u64),
}

#[derive(Serialize, Deserialize)]
pub(super) enum Session {
    End(String, u64, u64, bool),
    Follow(String, Option<Follow>, super::Hash, Option<(u64, u64)>),
    Requests,
    PinViews(Vec<(super::Hash, super::Hash)>),
    SqlV2(super::sql::Job),
    Capture(usize, usize),
    LiveV2(usize, usize, super::capture::Live),
    ForwardV1(usize, usize, super::capture::Live, iroh::EndpointId),
    CrawlV1(String),
    KeepRecord(Box<super::records::Signed>, Statements),
    RefreshPart(super::Hash, u64, super::Hash),
    KeepPart(super::parsed::PartKey, Statements),
    Keep(Segment, u64, Statements, Servers),
}

#[derive(Serialize, Deserialize)]
pub(super) enum Request {
    Frontier(Box<FrontierRequest>),
    CanAnswer(Vec<String>),
    Length(String, u64),
    AdmitGossip,
    ConfirmGossip([u8; 16], [u8; 32]),
    BoardDigest(Option<u64>),
    ContributionReports(Vec<(EndpointId, u64)>),
    CheckFleetUpdates(Vec<(EndpointId, EndpointId, bool)>),
    FleetUpdates(Vec<super::fleet::FleetUpdate>),
    Routes,
    ParsedV1(Box<super::parsed::Operation>),
    FindArchive(u64),
    Confirm(String, [u8; 32]),
    ConfirmForV1(String, [u8; 32], iroh::EndpointId, iroh::Signature),
    RecommendV1(String),
    Index(Segment, Statements),
    AnnounceRecord(Box<super::records::Notice>),
    ListRecords(super::records::List),
    CheckCrawls(
        Option<String>,
        Vec<super::parsed::Assignment>,
        Option<super::Hash>,
    ),
    Membership(String, super::Hash, u64, super::records::Membership),
    ReadMembers(String, super::Hash, u64, u64),
    CheckRecord(Box<super::records::Signed>),
    Check(Segment),
    CheckPart(super::parsed::PartKey),
}

#[derive(Serialize, Deserialize)]
pub(super) enum Reply {
    Available(usize, Vec<String>),
    Length(u64),
    Answering(super::sql::Progress),
    GossipApproval([u8; 16]),
    BoardDigest(String, Option<Vec<u8>>),
    ContributionReports(Vec<super::reports::Signed>, bool),
    MissingFleetUpdates(Vec<EndpointId>),
    FleetUpdated,
    Routes(Servers),
    ParsedHeads {
        claims: Vec<super::parsed::Claim>,
        #[serde(default)]
        expired: Vec<super::parsed::Claim>,
        damaged: bool,
        limited: bool,
    },
    Records(Vec<super::records::Notice>, bool),
    CrawlCoverage(super::Hash, Option<u64>),
    Fingerprint(super::Hash),
    Sketch(String, Option<String>),
    Membership(Vec<bool>),
    SqlCrawls(Vec<String>),
    SqlError(super::sql::Failure),
    Members(Vec<super::Hash>),
    NewerRecord(Box<super::records::Signed>),
    Stale,
    Outcomes(Vec<super::parsed::Outcome>),
    Writers(Vec<Option<iroh::EndpointId>>),
    Staged {
        fresh: bool,
    },
    Superseded(Box<super::parsed::Head>),
    Checked(Vec<super::parsed::Availability>),
    ParsedPage(super::parsed::Page),
    Published,
    Index(EndpointAddr, Statements),
    State(Statement),
    Replacement(super::parsed::PartKey, Statement),
    Candidate(EndpointAddr),
    Recommendations(Vec<super::recommend::Suggestion>),
    Ready,
    Saved([u8; 32]),
    Accepted([u8; 32]),
    Missing,
    Busy,
    Claimed(u64),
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
    Want,
    Link,
    Borrow,
    Offer,
}

pub(super) struct Requests {
    places: Mutex<BTreeMap<(EndpointId, Place), Weak<Semaphore>>>,
    pub(super) openings: Semaphore,
    pub(super) pool: ConnectionPool,
    #[cfg(test)]
    pub(super) report_bytes: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    pub(super) fleet_attempts: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    pub(super) coverage_ids: std::sync::atomic::AtomicUsize,
    hints: MemoryLookup,
    recent: Mutex<VecDeque<EndpointId>>,
    pub(super) sessions: Semaphore,
    pub(super) streams: Arc<Semaphore>,
}

impl Requests {
    pub(super) fn new(
        endpoint: &Endpoint,
        fleets: Arc<Fleets>,
        secret: [u8; 32],
        dir: &Path,
    ) -> Result<Self> {
        let hints = MemoryLookup::new();
        endpoint.address_lookup()?.add(hints.clone());
        let dir = dir.to_owned();
        let mut options = Options::default().with_on_connected(move |_, conn| {
            let fleets = fleets.clone();
            let dir = dir.clone();
            async move {
                let mut rx = start(&conn, &fleets, &secret, &dir, &Session::Requests)
                    .await
                    .map_err(std::io::Error::other)?;
                let bytes = rx.read_to_end(32).await.map_err(std::io::Error::other)?;
                if !matches!(serde_json::from_slice(&bytes)?, Reply::Ready) {
                    return Err(std::io::Error::other("peer refused requests"));
                }
                Ok(())
            }
        });
        options.connect_timeout = HANDSHAKE;
        options.max_connections = routes::MAX_ROOTS;
        options.max_pending_connections = routes::CONTACTS;
        Ok(Self {
            places: Mutex::default(),
            openings: Semaphore::new(routes::FANOUT),
            pool: ConnectionPool::new(endpoint.clone(), ALPN, options),
            #[cfg(test)]
            report_bytes: Default::default(),
            #[cfg(test)]
            fleet_attempts: Default::default(),
            #[cfg(test)]
            coverage_ids: Default::default(),
            hints,
            recent: Mutex::default(),
            sessions: Semaphore::new(routes::MAX_ROOTS),
            streams: Arc::new(Semaphore::new(routes::CONTACTS * routes::FANOUT)),
        })
    }

    pub(super) async fn place(&self, id: EndpointId, kind: Place) -> OwnedSemaphorePermit {
        let queue = {
            let mut places = self.places.lock().unwrap();
            places.retain(|_, q| q.strong_count() > 0);
            let entry = places.entry((id, kind)).or_default();
            entry.upgrade().unwrap_or_else(|| {
                let count = if kind == Place::Opening {
                    1
                } else {
                    routes::FANOUT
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
    ) -> (OwnedSemaphorePermit, tokio::sync::SemaphorePermit<'_>) {
        let peer = self.place(id, Place::Opening).await;
        (peer, self.openings.acquire().await.unwrap())
    }

    fn hint(&self, peer: EndpointAddr) -> bool {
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
    dir: &Path,
    request: &Session,
) -> Result<RecvStream> {
    let (mut tx, mut rx) = conn.open_bi().await?;
    fleets.authenticate(conn, &mut tx, &mut rx, secret).await?;
    Replication::mark_shared(dir)?;
    send(&mut tx, request).await?;
    Ok(rx)
}

impl Request {
    fn decode_reply(&self, bytes: &[u8]) -> Result<Reply> {
        let reply = serde_json::from_slice(bytes)?;
        if matches!(self, Self::ContributionReports(..)) {
            ensure!(serde_json::to_vec(&reply)? == bytes);
        }
        Ok(reply)
    }

    fn wait(&self) -> Duration {
        match self {
            Self::Confirm(..) | Self::ConfirmForV1(..) => super::capture::CAPTURE,
            Self::CheckCrawls(..) => Duration::from_secs(120),
            _ => HANDSHAKE,
        }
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

impl Replication {
    async fn request_connection(
        &self,
        peer: EndpointAddr,
        deadline: Instant,
        mut remember_failure: bool,
    ) -> Result<ConnectionRef> {
        let id = peer.id;
        let fresh = self.requests.hint(peer);
        let mut refreshed = false;
        let mut backoff = Duration::from_millis(5);
        loop {
            let opening = timeout_at(deadline, self.requests.pool.get_or_connect(id)).await;
            match &opening {
                Ok(Err(PoolConnectError::TooManyPendingConnections { .. })) => {
                    remember_failure = false;
                    timeout_at(deadline, retry_opening(&mut backoff)).await?;
                    continue;
                }
                Ok(Err(PoolConnectError::Timeout { .. }))
                    if fresh && !refreshed && Instant::now() < deadline =>
                {
                    refreshed = true;
                    continue;
                }
                Ok(Ok(_)) if refreshed => {
                    self.unreachable.lock().unwrap().remove(&id);
                }
                Ok(Err(PoolConnectError::ConnectError { source, .. }))
                    if matches!(
                        source.as_ref(),
                        ConnectError::Connect {
                            source: ConnectWithOptsError::NoAddress { .. },
                            ..
                        }
                    ) =>
                {
                    if !refreshed && self.requests.hints.get_endpoint_info(id).is_some() {
                        refreshed = true;
                        continue;
                    }
                }
                Err(_)
                | Ok(Err(
                    PoolConnectError::ConnectError { .. } | PoolConnectError::Timeout { .. },
                )) if remember_failure => {
                    self.unreachable.lock().unwrap().insert(id);
                }
                _ => (),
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
        if matches!(request, Request::CanAnswer(_) | Request::Length(..)) {
            ensure!(self.same_version(id), "peer on another version");
        }
        let fleet = matches!(
            request,
            Request::CheckFleetUpdates(..) | Request::FleetUpdates(..)
        );
        #[cfg(test)]
        if fleet {
            self.requests
                .fleet_attempts
                .fetch_add(1, super::Ordering::Relaxed);
        }
        let discovery = fleet
            || matches!(
                request,
                Request::Length(..)
                    | Request::CanAnswer(_)
                    | Request::AdmitGossip
                    | Request::ConfirmGossip(..)
                    | Request::BoardDigest(..)
                    | Request::ContributionReports(..)
            );
        ensure!(
            discovery
                || matches!(request, Request::Confirm(..) | Request::ConfirmForV1(..))
                || !self.unreachable.lock().unwrap().contains(&id),
            "peer unreachable this round"
        );
        let deadline = Instant::now() + HANDSHAKE;
        let conn = self
            .request_connection(
                peer,
                deadline,
                !discovery && !matches!(request, Request::RecommendV1(..)),
            )
            .await?;
        let mut rx = timeout_at(deadline, async {
            let (mut tx, rx) = conn.open_bi().await?;
            ensure!(!self.fleets.removed(id), "removed peer ID");
            if matches!(
                request,
                Request::BoardDigest(..) | Request::ContributionReports(..)
            ) {
                ensure!(self.report_neighbour(id));
            }
            send(&mut tx, &request).await?;
            Ok::<_, anyhow::Error>(rx)
        })
        .await??;
        let bytes = timeout(request.wait(), read_reply(&mut rx, remaining)).await??;
        #[cfg(test)]
        if matches!(request, Request::RecommendV1(..)) {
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
            Request::BoardDigest(..) | Request::ContributionReports(..)
        ) {
            self.requests.report_bytes.fetch_add(
                (serde_json::to_vec(&request)?.len() + bytes.len()) as u64,
                super::Ordering::Relaxed,
            );
        }
        let reply = request.decode_reply(&bytes)?;
        #[cfg(test)]
        {
            let ids = match (&request, &reply) {
                (_, Reply::Members(ids)) => ids.len(),
                (Request::Membership(_, _, _, super::records::Membership::Candidates(ids)), _) => {
                    ids.len()
                }
                (Request::ParsedV1(op), _) => match op.as_ref() {
                    super::parsed::Operation::SnapshotOutcomes(_, _, _, ids) => ids.len(),
                    _ => 0,
                },
                _ => 0,
            };
            self.requests
                .coverage_ids
                .fetch_add(ids, super::Ordering::Relaxed);
        }
        Ok(reply)
    }

    pub(super) async fn frontier_stream(
        &self,
        peer: EndpointAddr,
    ) -> Result<(ConnectionRef, SendStream, RecvStream)> {
        let id = peer.id;
        self.requests.hint(peer);
        let mut backoff = Duration::from_millis(5);
        let mut searched = false;
        loop {
            let opening = self.requests.opening(id).await;
            ensure!(
                !self.fleets.removed(id) && self.same_version(id),
                "unavailable frontier peer"
            );
            let deadline = Instant::now() + HANDSHAKE;
            let conn = match self.requests.pool.get_or_connect(id).await {
                Err(
                    PoolConnectError::TooManyPendingConnections { .. }
                    | PoolConnectError::TooManyConnections { .. },
                ) => {
                    drop(opening);
                    retry_opening(&mut backoff).await;
                    continue;
                }
                Err(PoolConnectError::ConnectError { source, .. })
                    if !searched
                        && matches!(
                            source.as_ref(),
                            ConnectError::Connect {
                                source: ConnectWithOptsError::NoAddress { .. },
                                ..
                            }
                        ) =>
                {
                    searched = true;
                    let Some(addr) = timeout_at(deadline, self.holder_address(id)).await? else {
                        return Err(anyhow::anyhow!(source));
                    };
                    self.requests.hint(addr);
                    continue;
                }
                result => result?,
            };
            let (tx, rx) = timeout_at(deadline, conn.open_bi()).await??;
            ensure!(
                !self.fleets.removed(id) && self.same_version(id),
                "unavailable frontier peer"
            );
            return Ok((conn, tx, rx));
        }
    }

    pub(super) async fn frontier_request(
        &self,
        peer: EndpointAddr,
        request: FrontierRequest,
    ) -> Result<(ConnectionRef, RecvStream)> {
        let (conn, mut tx, mut rx) = self.frontier_stream(peer).await?;
        let want = matches!(request, FrontierRequest::Want(_));
        timeout(HANDSHAKE, async {
            send(&mut tx, &Request::Frontier(Box::new(request))).await?;
            if want {
                let mut ready = [0];
                rx.read_exact(&mut ready).await?;
                ensure!(ready == [1], "keeper refused want");
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        Ok((conn, rx))
    }

    pub(super) async fn begin(
        &self,
        peer: EndpointAddr,
        request: &Session,
    ) -> Result<(Connection, RecvStream)> {
        let _opening =
            if self.keep.is_some() && matches!(request, Session::Follow(..) | Session::End(..)) {
                Some(self.requests.opening(peer.id).await)
            } else {
                None
            };
        timeout(HANDSHAKE, async {
            ensure!(!self.fleets.removed(peer.id), "removed peer ID");
            let id = peer.id;
            ensure!(self.same_version(id), "peer on another version");
            let conn = match self.endpoint.connect(peer, ALPN).await {
                Err(
                    error @ ConnectError::Connect {
                        source: ConnectWithOptsError::NoAddress { .. },
                        ..
                    },
                ) if self.keep.is_some()
                    && matches!(request, Session::End(..) | Session::Follow(..)) =>
                {
                    let addr = self.holder_address(id).await.ok_or(error)?;
                    self.endpoint.connect(addr, ALPN).await?
                }
                result => result?,
            };
            let rx = start(&conn, &self.fleets, &self.secret, &self.dir, request).await?;
            Ok((conn, rx))
        })
        .await?
    }

    pub(super) async fn exchange(&self, peer: EndpointAddr, request: Session) -> Result<Reply> {
        let mut remaining = MAX_METADATA;
        Ok(self.ask_connected(peer, request, &mut remaining).await?.0)
    }

    pub(super) async fn ask_connected(
        &self,
        peer: EndpointAddr,
        request: Session,
        remaining: &mut usize,
    ) -> Result<(Reply, Connection)> {
        let id = peer.id;
        ensure!(
            !self.unreachable.lock().unwrap().contains(&id),
            "peer unreachable this round"
        );
        let (conn, mut rx) = self.begin(peer, &request).await.inspect_err(|_| {
            self.unreachable.lock().unwrap().insert(id);
        })?;
        let read = read_reply(&mut rx, remaining);
        tokio::pin!(read);
        let bytes = if matches!(
            request,
            Session::Keep(..) | Session::KeepPart(..) | Session::KeepRecord(..)
        ) {
            let serving = async {
                match &request {
                    Session::KeepRecord(signed, ..) => self.provide_record(&conn, signed).await,
                    Session::Keep(segment, ..) => self.provide(&conn, *segment).await,
                    Session::KeepPart(key, ..) => self.provide_part(&conn, *key).await,
                    _ => unreachable!(),
                }
            };
            tokio::select! {
                result = timeout(TRANSFER, serving) => {
                    result??;
                    timeout(TRANSFER, read).await??
                },
                bytes = &mut read => bytes?,
            }
        } else {
            timeout(HANDSHAKE, read).await??
        };
        #[cfg(test)]
        self.traffic
            .lock()
            .unwrap()
            .push((id, serde_json::to_vec(&request)?.len() + bytes.len()));
        Ok((serde_json::from_slice(&bytes)?, conn))
    }

    async fn serve_requests(&self, conn: Connection, mut tx: SendStream) -> Result<()> {
        let session = self.requests.sessions.try_acquire()?;
        timeout(HANDSHAKE, send(&mut tx, &Reply::Ready)).await??;
        drop(tx);
        let mut active = FuturesUnordered::new();
        let mut wants = FuturesUnordered::new();
        let mut loans = FuturesUnordered::new();
        let mut following = FuturesUnordered::new();
        loop {
            tokio::select! {
                _ = conn.closed() => break,
                Some(result) = active.next() => match result {
                    Some((FrontierRequest::Offer(site, file), tx)) if following.len() < routes::MAX_ROOTS => {
                        following.push(self.offer(conn.clone(), tx, site, file));
                    }
                    Some((FrontierRequest::Want(want), tx)) if wants.len() < routes::CONTACTS => {
                        wants.push(self.serve_want(tx, want));
                    }
                    Some((FrontierRequest::Borrow(job), tx)) if loans.len() < routes::CONTACTS => {
                        loans.push(self.borrow(conn.clone(), tx, *job));
                    }
                    Some((_,mut tx)) => { let _ = tx.reset(1u8.into()); }
                    None => (),
                },
                Some(_) = wants.next() => (),
                Some(_) = loans.next() => (),
                Some(_) = following.next() => (),
                incoming = conn.accept_bi(), if active.len() <= routes::CONTACTS => {
                    let Ok((tx, rx)) = incoming else { break };
                    let slot = if active.len() == routes::CONTACTS {
                        None
                    } else {
                        self.requests.streams.clone().try_acquire_owned().ok()
                    };
                    active.push(self.serve_request(&conn, tx, rx, slot));
                }
                _ = tokio::time::sleep(HANDSHAKE * 2), if active.is_empty() && wants.is_empty() && loans.is_empty() && following.is_empty() => return Ok(()),
            }
        }
        drop(active);
        drop(wants);
        drop(loans);
        drop(session);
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
                None if self.keep.is_some() => {
                    self.requests.streams.clone().acquire_owned().await?
                }
                None => {
                    timeout(HANDSHAKE, send(&mut tx, &Reply::Busy)).await??;
                    return Ok(None);
                }
            };
            let slot = Arc::new(slot);
            let bytes = timeout(HANDSHAKE, rx.read_to_end(MAX_METADATA)).await??;
            let request: Request = serde_json::from_slice(&bytes)?;
            drop(bytes);
            let peer = conn.remote_id();
            ensure!(!self.fleets.removed(peer), "removed peer ID");
            if let Request::Frontier(request) = request {
                ensure!(self.keep.is_some() && self.same_version(peer));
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
            Request::FleetUpdates(..) | Request::ContributionReports(..)
        ) {
            self.reached_gate.notify_one();
            drop(self.reply_gate.lock().await);
        }
        #[cfg(test)]
        let head = matches!(&request, Request::ParsedV1(op) if matches!(**op, super::parsed::Operation::Put(super::parsed::Update::Head(_))));
        let reply = timeout(request.wait(), self.reply(peer, request)).await??;
        #[cfg(test)]
        let reply = self.before_reply(conn, reply, head).await;
        Ok(reply)
    }

    async fn reply(&self, peer: EndpointId, request: Request) -> Result<Reply> {
        if matches!(request, Request::CanAnswer(_) | Request::Length(..))
            && !self.same_version(peer)
        {
            return Ok(Reply::Refused);
        }
        if self.keep.is_some()
            && !matches!(
                request,
                Request::Length(..)
                    | Request::CanAnswer(_)
                    | Request::AdmitGossip
                    | Request::ConfirmGossip(..)
                    | Request::BoardDigest(..)
                    | Request::ContributionReports(..)
                    | Request::CheckFleetUpdates(..)
                    | Request::FleetUpdates(..)
                    | Request::Routes
                    | Request::RecommendV1(_)
            )
        {
            return Ok(Reply::Refused);
        }
        Ok(match request {
            Request::Frontier(_) => Reply::Refused,
            Request::BoardDigest(known) => self.board_digest(peer, known)?,
            Request::Length(site, id) => self.archive_length(peer, &site, id)?,
            Request::CanAnswer(sites) => self.can_answer(sites),
            Request::ContributionReports(entries) => self.report_reply(peer, entries)?,
            Request::CheckFleetUpdates(entries) => {
                ensure!(self.neighbours.lock().unwrap().direct(&peer));
                Reply::MissingFleetUpdates(self.fleets.missing(entries)?)
            }
            Request::FleetUpdates(entries) => {
                ensure!(self.neighbours.lock().unwrap().direct(&peer));
                self.fleets.receive(peer, entries).await?
            }
            Request::AdmitGossip => self.fleets.approve(peer)?,
            Request::ConfirmGossip(code, binding) => {
                self.fleets.confirm_gossip(peer, code, binding).await?
            }
            Request::FindArchive(bytes) => {
                if self.admits(super::ARCHIVE, bytes) {
                    Reply::Candidate(self.endpoint.addr())
                } else if let Some(id) = self.preferred(peer, bytes) {
                    Reply::Candidate(self.address(id).await)
                } else {
                    Reply::Refused
                }
            }
            Request::RecommendV1(role) => self.recommend(peer, &role).await,
            Request::ConfirmForV1(site, id, fetcher, permission) => {
                self.check_for(peer, site, id, fetcher, permission).await?
            }
            Request::Confirm(site, id) => self.confirm(peer, site, id).await?,
            Request::ParsedV1(op) => self
                .parsed_request(peer, *op)
                .await
                .unwrap_or(Reply::Refused),
            Request::Routes => Reply::Routes(self.roots()),
            Request::Index(segment, statements) => match self.index(segment, statements) {
                Ok(found) => Reply::Index(self.endpoint.addr(), found),
                Err(_) => Reply::Refused,
            },
            Request::CheckPart(key) => self.check_part(key).await,
            Request::CheckCrawls(site, work, expected) => self
                .record_scope(site, work, None, expected)
                .await
                .unwrap_or(Reply::Refused),
            Request::Membership(crawl, digest, count, check) => self
                .membership(crawl, digest, count, check, false)
                .await
                .unwrap_or(Reply::Refused),
            Request::ListRecords(query) => self.serve_records(&query).unwrap_or(Reply::Refused),
            Request::ReadMembers(crawl, digest, through, from) => self
                .read_members(&crawl, digest, through, from)
                .unwrap_or(Reply::Refused),
            Request::AnnounceRecord(n) => self.announce(peer, *n).await.unwrap_or(Reply::Refused),
            Request::CheckRecord(signed) => {
                self.check_record(&signed).await.unwrap_or(Reply::Refused)
            }
            Request::Check(segment) => {
                let stored = self.local(segment).await.is_ok();
                Reply::State(self.statement(segment, stored))
            }
        })
    }

    #[cfg(test)]
    async fn before_reply(&self, conn: &Connection, reply: Reply, head: bool) -> Reply {
        let reply = match reply {
            Reply::Sketch(_, ready)
                if self.oversized_sketch.swap(false, super::Ordering::Relaxed) =>
            {
                Reply::Sketch("A".repeat(8193), ready)
            }
            Reply::Sketch(mut bytes, ready)
                if self.short_reply.swap(false, super::Ordering::Relaxed) =>
            {
                bytes.pop();
                Reply::Sketch(bytes, ready)
            }
            Reply::Outcomes(mut statuses)
                if self.short_reply.swap(false, super::Ordering::Relaxed) =>
            {
                statuses.pop();
                Reply::Outcomes(statuses)
            }
            reply => reply,
        };
        if (head
            || matches!(
                reply,
                Reply::Accepted(_) | Reply::State(_) | Reply::Saved(_) | Reply::FleetUpdated
            ))
            && self.lose_acceptance.swap(false, super::Ordering::Relaxed)
        {
            conn.close(1u8.into(), b"lost acceptance");
            return reply;
        }
        if matches!(
            reply,
            Reply::ParsedHeads { .. }
                | Reply::Accepted(_)
                | Reply::Recommendations(_)
                | Reply::CrawlCoverage(..)
        ) {
            self.reached_gate.notify_one();
            drop(self.reply_gate.lock().await);
        }
        reply
    }

    async fn respond(&self, conn: Connection) -> Result<()> {
        let (mut tx, request, size) = timeout(HANDSHAKE, async {
            let (mut tx, mut rx) = conn.accept_bi().await?;
            self.fleets
                .authenticate(&conn, &mut tx, &mut rx, &self.secret)
                .await?;
            Self::mark_shared(&self.dir)?;
            let bytes = rx.read_to_end(MAX_METADATA).await?;
            let request = serde_json::from_slice(&bytes)?;
            Ok::<_, anyhow::Error>((tx, request, bytes.len()))
        })
        .await??;
        ensure!(!self.fleets.removed(conn.remote_id()), "removed peer ID");
        if self.keep.is_some() {
            ensure!(
                matches!(request, Session::Requests) || self.same_version(conn.remote_id()),
                "peer on another version"
            );
            ensure!(
                matches!(
                    request,
                    Session::End(..) | Session::Follow(..) | Session::Requests | Session::SqlV2(_)
                ),
                "old placement disabled"
            );
        }
        let reply = match request {
            Session::End(site, id, offset, decide) => {
                return self.serve_end(conn, tx, site, id, offset, decide).await;
            }
            Session::Follow(site, offered, known, offset) => {
                return self
                    .serve_follow(conn, tx, site, offered, known, offset)
                    .await;
            }
            Session::Requests => return self.serve_requests(conn, tx).await,
            Session::PinViews(views) => return self.hold_views(conn, tx, views, size).await,
            Session::SqlV2(job) => return self.serve_sql(conn, tx, job, size).await,
            Session::Capture(record, body) => {
                self.receive_capture(&conn, &mut tx, record, body, None, None)
                    .await?
            }
            Session::LiveV2(record, body, live) => {
                self.receive_capture(&conn, &mut tx, record, body, Some(live), None)
                    .await?
            }
            Session::ForwardV1(record, body, job, signer) => {
                self.receive_capture(&conn, &mut tx, record, body, Some(job), Some(signer))
                    .await?
            }
            Session::CrawlV1(site) => return self.help(&conn, &mut tx, site).await,
            Session::RefreshPart(source, generation, lower) => {
                match self.replacement(source, generation, lower)? {
                    Some(key) => match self.check_part(key).await {
                        Reply::State(receipt) if receipt.stored => Reply::Replacement(key, receipt),
                        other => other,
                    },
                    None => Reply::Missing,
                }
            }
            Session::KeepPart(key, statements) => {
                ensure!(statements.get(&conn.remote_id()).is_some_and(|s| s.stored));
                self.verify(key, &statements)?;
                match timeout(TRANSFER, self.receive_part(&conn, key, statements, None)).await? {
                    Ok(reply) => reply,
                    Err(error) => {
                        eprintln!("owc: refusing parsed part: {error:#}");
                        Reply::Refused
                    }
                }
            }
            Session::KeepRecord(signed, statements) => {
                timeout(TRANSFER, self.receive_record(&conn, *signed, statements))
                    .await?
                    .unwrap_or(Reply::Refused)
            }
            Session::Keep(segment, size, statements, servers) => {
                ensure!(
                    servers.len() <= super::INDEX_COPIES
                        && servers.iter().all(|(id, addr)| *id == addr.id)
                );
                ensure!(statements.get(&conn.remote_id()).is_some_and(|s| s.stored));
                self.verify(segment, &statements)?;
                if self.local(segment).await.is_ok() {
                    Reply::State(self.statement(segment, true))
                } else {
                    match timeout(
                        TRANSFER,
                        self.receive(conn.clone(), segment, size, statements, servers),
                    )
                    .await?
                    {
                        Ok(()) => Reply::State(self.statement(segment, true)),
                        Err(_) => Reply::Refused,
                    }
                }
            }
        };
        #[cfg(test)]
        let reply = self.before_reply(&conn, reply, false).await;
        send(&mut tx, &reply).await?;
        timeout(HANDSHAKE, tx.stopped()).await??;
        if let Reply::Replacement(key, _) = reply {
            tokio::select! {
                result = timeout(TRANSFER, self.provide_part(&conn, key)) => result??,
                _ = conn.closed() => (),
            }
        }
        Ok(())
    }
}

impl ProtocolHandler for Replication {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        self.respond(connection)
            .await
            .map_err(|e| AcceptError::from_boxed(e.into_boxed_dyn_error()))
    }

    async fn shutdown(&self) {
        if let Some(cache) = self.cache.get() {
            let _ = cache.shutdown().await;
        }
    }
}

#[test]
fn a_contribution_report_reply_cannot_carry_extra_bytes() {
    let request = Request::ContributionReports(vec![]);
    let mut bytes = serde_json::to_vec(&Reply::ContributionReports(vec![], false)).unwrap();
    assert!(request.decode_reply(&bytes).is_ok());
    bytes.push(b' ');
    assert!(request.decode_reply(&bytes).is_err());
}
