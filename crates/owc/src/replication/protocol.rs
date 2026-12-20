use std::{
    collections::{BTreeMap, VecDeque},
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

use super::{Replication, fleet::Fleets, routes};

pub(crate) const ALPN: &[u8] = b"owc/archive/3";
pub(super) const MAX_METADATA: usize = 512 << 10;
pub(super) const HANDSHAKE: Duration = Duration::from_secs(5);
pub(super) const TRANSFER: Duration = Duration::from_secs(3600);

#[derive(Serialize, Deserialize)]
pub(super) enum FrontierRequest {
    Want(super::dispatcher::Want),
    Borrow(Box<owc_crawl::work::Job>, i64),
    Offer(String),
    ArchiveOffer(String),
    Handback(String),
}

#[derive(Serialize, Deserialize)]
pub(super) enum Session {
    #[serde(skip)]
    Feed,
    Follow(String, super::Hash, Option<owc_store::ArchiveFile>, bool),
    Requests,
    Progress(owc_store::SavedWant, Option<i64>),
    SqlV2(super::sql::Job),
}

#[derive(Serialize, Deserialize)]
pub(super) enum Request {
    Dispatch(Box<super::dispatch::Message>),
    Frontier(Box<FrontierRequest>),
    FindWant(String, String),
    Resume(String, Option<(String, i64)>),
    CanAnswer(Vec<String>),
    CanDispatch(String),
    AdmitGossip,
    ConfirmGossip([u8; 16], [u8; 32]),
    BoardDigest(Option<u64>),
    PeerReports(Vec<(EndpointId, u64)>),
    CheckFleetUpdates(Vec<(EndpointId, EndpointId, bool)>),
    FleetUpdates(Vec<super::fleet::FleetUpdate>),
    Recommend,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Reply {
    DispatchHead(u64, super::Hash),
    Saved,
    Want(owc_store::SavedWant, Option<owc_store::EndNote>),
    Available(Vec<String>),
    Answering(super::sql::Progress),
    GossipApproval([u8; 16]),
    BoardDigest(String, Option<Vec<u8>>),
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
    Want,
    Link,
    Borrow,
    Offer,
}

pub(super) struct Requests {
    #[cfg(test)]
    pub(super) other_version: std::sync::atomic::AtomicBool,
    places: Mutex<BTreeMap<(EndpointId, Place), Weak<Semaphore>>>,
    pub(super) openings: Semaphore,
    pub(super) pool: ConnectionPool,
    #[cfg(test)]
    pub(super) report_bytes: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    pub(super) fleet_attempts: std::sync::atomic::AtomicU64,
    hints: MemoryLookup,
    recent: Mutex<VecDeque<EndpointId>>,
    pub(super) sessions: Semaphore,
    pub(super) streams: Arc<Semaphore>,
}

impl Requests {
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
                let (_, mut rx) = start(&conn, &fleets, &secret, &Session::Requests, &[])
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
            #[cfg(test)]
            other_version: Default::default(),
            openings: Semaphore::new(routes::FANOUT),
            pool: ConnectionPool::new(endpoint.clone(), ALPN, options),
            #[cfg(test)]
            report_bytes: Default::default(),
            #[cfg(test)]
            fleet_attempts: Default::default(),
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
        if matches!(self,Self::Dispatch(msg) if matches!(**msg,super::dispatch::Message::Start(_)))
        {
            HANDSHAKE * 5
        } else {
            HANDSHAKE
        }
    }

    fn work(&self) -> bool {
        matches!(
            self,
            Self::Frontier(_)
                | Self::Dispatch(_)
                | Self::FindWant(..)
                | Self::Resume(..)
                | Self::CanDispatch(_)
                | Self::CanAnswer(_)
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
                Request::Dispatch(_)
                    | Request::FindWant(..)
                    | Request::Resume(..)
                    | Request::CanDispatch(_)
                    | Request::CanAnswer(_)
                    | Request::AdmitGossip
                    | Request::ConfirmGossip(..)
                    | Request::BoardDigest(..)
                    | Request::PeerReports(..)
            );
        ensure!(
            discovery || !self.unreachable.lock().unwrap().contains(&id),
            "peer unreachable this round"
        );
        let deadline = Instant::now() + HANDSHAKE;
        let conn = self
            .request_connection(
                peer,
                deadline,
                !discovery && !matches!(request, Request::Recommend),
            )
            .await?;
        let mut rx = timeout_at(deadline, async {
            let (mut tx, rx) = conn.open_bi().await?;
            ensure!(!self.fleets.removed(id), "removed peer ID");
            if matches!(request, Request::BoardDigest(..) | Request::PeerReports(..)) {
                ensure!(self.report_neighbour(id));
            }
            self.requests.send_request(&mut tx, &request).await?;
            Ok::<_, anyhow::Error>(rx)
        })
        .await??;
        let bytes = timeout(request.reply_timeout(), read_reply(&mut rx, remaining)).await??;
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
        if matches!(request, Request::BoardDigest(..) | Request::PeerReports(..)) {
            self.requests.report_bytes.fetch_add(
                (serde_json::to_vec(&request)?.len() + bytes.len()) as u64,
                super::Ordering::Relaxed,
            );
        }
        let reply = request.decode_reply(&bytes)?;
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
            ensure!(!self.fleets.removed(id), "unavailable frontier peer");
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
            ensure!(!self.fleets.removed(id), "unavailable frontier peer");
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
            self.requests
                .send_request(&mut tx, &Request::Frontier(Box::new(request)))
                .await?;
            if want {
                let mut ready = [0];
                rx.read_exact(&mut ready).await?;
                ensure!(ready == [1], "dispatcher refused want");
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
        let (conn, _, rx) = self.open_session(peer, request).await?;
        Ok((conn, rx))
    }

    pub(super) async fn open_session(
        &self,
        peer: EndpointAddr,
        request: &Session,
    ) -> Result<(Connection, SendStream, RecvStream)> {
        let _opening = if matches!(request, Session::Feed | Session::Follow(..)) {
            Some(self.requests.opening(peer.id).await)
        } else {
            None
        };
        timeout(HANDSHAKE, async {
            ensure!(!self.fleets.removed(peer.id), "removed peer ID");
            let id = peer.id;
            let conn = match self.endpoint.connect(peer, ALPN).await {
                Err(
                    error @ ConnectError::Connect {
                        source: ConnectWithOptsError::NoAddress { .. },
                        ..
                    },
                ) if matches!(request, Session::Feed | Session::Follow(..)) => {
                    let addr = self.holder_address(id).await.ok_or(error)?;
                    self.endpoint.connect(addr, ALPN).await?
                }
                result => result?,
            };
            let (tx, rx) = start(
                &conn,
                &self.fleets,
                &self.secret,
                request,
                self.requests.version(),
            )
            .await?;
            Ok((conn, tx, rx))
        })
        .await?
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
                    Some((FrontierRequest::ArchiveOffer(site),tx)) if following.len()<routes::MAX_ROOTS => {
                        if self.keep.archive_holders(&site).contains(&self.endpoint.id()) && self.select_archive(&site).is_ok() {
                            following.push(self.offer(conn.clone(),tx,site,false));
                        }
                    }
                    Some((FrontierRequest::Offer(site), tx)) if following.len() < routes::MAX_ROOTS => {
                        following.push(self.offer(conn.clone(), tx, site, false));
                    }
                    Some((FrontierRequest::Handback(site), tx)) if following.len() < routes::MAX_ROOTS => {
                        following.push(self.offer(conn.clone(), tx, site, true));
                    }
                    Some((FrontierRequest::Want(want), tx)) if wants.len() < routes::CONTACTS => {
                        wants.push(self.serve_want(tx, want));
                    }
                    Some((FrontierRequest::Borrow(job,lent), tx)) if loans.len() < routes::CONTACTS => {
                        loans.push(self.borrow(conn.clone(), tx, *job,lent,Instant::now()));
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

    async fn reply(&self, peer: EndpointId, request: Request) -> Result<Reply> {
        Ok(match request {
            Request::Dispatch(msg) => self.receive_dispatch(*msg).await?,
            Request::Frontier(_) => Reply::Refused,
            Request::Resume(site, missing) => {
                if self.accept_site(peer, &site, missing).await? {
                    Reply::Ready
                } else {
                    Reply::Refused
                }
            }
            Request::FindWant(site, name) => self.read_want(site, name).await?,
            Request::BoardDigest(known) => self.board_digest(peer, known)?,
            Request::CanDispatch(site) => {
                if self.keep.holders(&site).contains(&self.endpoint.id()) && self.can_dispatch()? {
                    Reply::Ready
                } else {
                    Reply::Refused
                }
            }
            Request::CanAnswer(sites) => self.can_answer(sites),
            Request::PeerReports(entries) => self.report_reply(peer, entries)?,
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
        if matches!(reply, Reply::Recommendations(_)) {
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
            Session::Follow(site, known, prefix, handback) => {
                self.serve_follow(conn, tx, site, known, prefix, handback)
                    .await
            }
            Session::Progress(want, end) => self.serve_progress(tx, want, end).await,
            Session::Requests => self.serve_requests(conn, tx).await,
            Session::SqlV2(job) => self.serve_sql(conn, tx, job, size).await,
        }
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
fn a_peer_report_reply_cannot_carry_extra_bytes() {
    let request = Request::PeerReports(vec![]);
    let mut bytes = serde_json::to_vec(&Reply::PeerReports(vec![], false)).unwrap();
    assert!(request.decode_reply(&bytes).is_ok());
    bytes.push(b' ');
    assert!(request.decode_reply(&bytes).is_err());
}
