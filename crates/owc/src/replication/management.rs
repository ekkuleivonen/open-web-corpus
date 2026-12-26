use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Result, ensure};
use iroh::{
    EndpointId,
    endpoint::{
        ConnectError, ConnectWithOptsError, ConnectingError, Connection, ConnectionError,
        RecvStream, SendStream, TransportErrorCode,
    },
    protocol::{AcceptError, ProtocolHandler},
};
use owc_control::fleet::{Details, HandoverRequest, Operation, Profile, Reply};
use tokio::time::timeout;

use super::Ordering;
use super::{
    Capacity, Replication, disk,
    protocol::{self, MAX_METADATA},
};

pub(crate) const ALPN: &[u8] = b"owc/fleet/1";
const NO_APPLICATION_PROTOCOL: u8 = 120;
const REQUEST_BYTES: usize = 1024;
const DEADLINE: Duration = Duration::from_secs(4);
const LOST: &str = "The reply was lost. Check the peer before making another change.";
const SETTINGS: &str = "Could not read or save the peer’s settings. Check them on that computer.";

pub(crate) type ActiveCrawls = Arc<Mutex<Vec<Arc<str>>>>;

#[derive(Debug)]
pub(crate) struct Management(pub Arc<Replication>);

pub(crate) struct Leaving {
    owner: Arc<Replication>,
    peer: EndpointId,
    remote: Option<(SendStream, RecvStream)>,
    deleting: bool,
}

impl Drop for Leaving {
    fn drop(&mut self) {
        if self.remote.is_none() {
            self.owner.moving_away.store(false, Ordering::Release);
        }
        if self.deleting {
            self.owner.deletion.notify_one();
        } else if self.remote.is_none() {
            self.owner.leaving.store(false, Ordering::Release);
            self.owner.revise_report();
        }
    }
}

impl Leaving {
    #[cfg(test)]
    pub(crate) async fn progress(&mut self) -> Reply {
        self.request(HandoverRequest::Progress).await
    }

    #[cfg(test)]
    pub(crate) async fn request(&mut self, request: HandoverRequest) -> Reply {
        self.request_on(request, std::future::pending::<()>()).await
    }

    pub(crate) async fn request_on<T>(
        &mut self,
        request: HandoverRequest,
        closed: impl Future<Output = T>,
    ) -> Reply {
        if !self.owner.fleets.in_my_fleet(self.peer) {
            return Reply::Rejected;
        }
        if let Some((tx, rx)) = &mut self.remote {
            let exchange = async {
                owc_control::write_frame(tx, &request).await?;
                Ok::<_, anyhow::Error>(owc_control::read_frame_with_limit(rx, MAX_METADATA).await?)
            };
            let limit = if request == HandoverRequest::Progress {
                DEADLINE
            } else {
                protocol::TRANSFER
            };
            let response = tokio::select! {
                biased;
                _ = closed => return Reply::Failed(LOST.into()),
                result = timeout(limit, exchange) => result,
            };
            return match response {
                Ok(Ok(Some(Reply::Details(details))))
                    if details.peer_id == self.peer.to_string() && details.profile.valid() =>
                {
                    Reply::Details(details)
                }
                Ok(Ok(Some(
                    reply @ (Reply::Failed(_)
                    | Reply::Rejected
                    | Reply::Deleting(..)
                    | Reply::Unconfirmed(_)),
                ))) => reply,
                _ => Reply::Failed(LOST.into()),
            };
        }
        let mut closed = std::pin::pin!(closed);
        if request == HandoverRequest::Move {
            let read = tokio::select! {
                biased;
                _ = &mut closed => return Reply::Failed(LOST.into()),
                read = self.owner.find_own_files() => read,
            };
            if let Err(error) = read {
                return Reply::Failed(format!("Could not check the saved pages. {error}"));
            }
        }
        if matches!(request, HandoverRequest::Progress | HandoverRequest::Move) {
            return tokio::select! {
                biased;
                _ = closed => Reply::Failed(LOST.into()),
                reply = self.owner.local_details(self.peer, Operation::Inspect) => reply,
            };
        }
        match self
            .owner
            .keep
            .check_deletion(
                &self.owner,
                self.peer,
                request == HandoverRequest::Discard,
                closed,
            )
            .await
        {
            Ok(progress) if progress.without_copy > 0 => Reply::Unconfirmed(Box::new(progress)),
            Ok(progress) => {
                self.deleting = true;
                Reply::Deleting(Box::new(progress), false)
            }
            Err(e) => Reply::Failed(format!(
                "Could not finish checking the pages. {e} Nothing was deleted."
            )),
        }
    }

    pub(crate) async fn announce(&self) -> bool {
        if !self.deleting {
            return false;
        }
        if self.owner.moving_away() {
            return true;
        }
        let id = self.owner.endpoint.id();
        let alone = self
            .owner
            .fleets
            .known_peers()
            .iter()
            .all(|(peer, _, removed)| *peer == id || *removed);
        self.owner.fleets.announce_removal().await.unwrap_or(false) || alone
    }
}

impl ProtocolHandler for Management {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let peer = conn.remote_id();
        let mut handover = None;
        timeout(DEADLINE, self.0.answer_fleet(conn, &mut handover))
            .await
            .map_err(AcceptError::from_err)?
            .map_err(|e| AcceptError::from_boxed(e.into_boxed_dyn_error()))?;
        if let Some((mut tx, mut rx)) = handover {
            let mut leaving = self.0.leave_here(peer);
            while let Ok(Some(request)) =
                owc_control::read_frame_with_limit(&mut rx, REQUEST_BYTES).await
            {
                let mut byte = [0];
                let reply = match &mut leaving {
                    Ok(guard) => guard.request_on(request, rx.read(&mut byte)).await,
                    Err(reply) => reply.clone(),
                };
                let sent = timeout(DEADLINE, async {
                    owc_control::write_frame(&mut tx, &reply).await?;
                    if matches!(reply, Reply::Deleting(..)) {
                        tx.finish()?;
                        tx.stopped().await?;
                    }
                    Ok::<_, anyhow::Error>(())
                })
                .await;
                if matches!(reply, Reply::Deleting(..))
                    && let Ok(guard) = &leaving
                {
                    guard.announce().await;
                }
                if !matches!(sent, Ok(Ok(()))) || !matches!(reply, Reply::Details(_)) {
                    break;
                }
            }
        }
        Ok(())
    }
}

fn computer_name() -> String {
    let system = rustix::system::uname();
    let name = system.nodename().to_string_lossy();
    let name = name.strip_suffix(".local").unwrap_or(&name);
    let profile = Profile {
        name: name.to_owned(),
        ..Profile::default()
    };
    if profile.valid() {
        profile.name
    } else {
        String::new()
    }
}

impl Replication {
    async fn answer_fleet(
        self: &Arc<Self>,
        conn: Connection,
        handover: &mut Option<(SendStream, RecvStream)>,
    ) -> Result<()> {
        let peer = conn.remote_id();
        let (mut tx, mut rx) = conn.accept_bi().await?;
        self.fleets
            .authenticate(&conn, &mut tx, &mut rx, &self.secret)
            .await?;
        ensure!(self.fleets.in_my_fleet(peer));
        tx.write_all(b"+").await?;
        let mut tag = [0];
        rx.read_exact(&mut tag).await?;
        if tag == *b"D" {
            *handover = Some((tx, rx));
            return Ok(());
        }
        if tag == *b"V" {
            let _permit = self.inspections.try_acquire()?;
            let bytes = rx.read_to_end(MAX_METADATA).await?;
            self.merge_views(peer, serde_json::from_slice(&bytes)?)
                .await?;
            let entries = self.raw_views()?;
            ensure!(self.fleets.in_my_fleet(peer));
            return self.send_fleet_reply(tx, &entries).await;
        }
        let mut bytes = tag.to_vec();
        bytes.extend(rx.read_to_end(REQUEST_BYTES - 1).await?);
        let operation = serde_json::from_slice(&bytes)?;
        let reply = self.local_details(peer, operation).await;
        ensure!(self.fleets.in_my_fleet(peer));
        self.send_fleet_reply(tx, &reply).await
    }

    async fn send_fleet_reply(
        &self,
        mut tx: SendStream,
        reply: &impl serde::Serialize,
    ) -> Result<()> {
        #[cfg(test)]
        if self.lose_acceptance.swap(false, super::Ordering::Relaxed) {
            anyhow::bail!("lost fleet reply");
        }
        protocol::send(&mut tx, reply).await?;
        tx.stopped().await?;
        Ok(())
    }

    fn fleet_address(&self, peer: EndpointId) -> iroh::EndpointAddr {
        self.neighbours
            .lock()
            .unwrap()
            .recommended
            .get(&peer)
            .map(|c| c.addr.clone())
            .or_else(|| self.inviter.clone().filter(|addr| addr.id == peer))
            .unwrap_or_else(|| peer.into())
    }

    async fn open_fleet(&self, conn: &Connection) -> Result<(SendStream, RecvStream)> {
        let (mut tx, mut rx) = conn.open_bi().await?;
        self.fleets
            .authenticate(conn, &mut tx, &mut rx, &self.secret)
            .await?;
        let mut ready = [0];
        rx.read_exact(&mut ready).await?;
        ensure!(&ready == b"+" && self.fleets.in_my_fleet(conn.remote_id()));
        Ok((tx, rx))
    }

    pub(super) async fn sync_views(&self, peer: EndpointId) -> Result<()> {
        ensure!(self.fleets.in_my_fleet(peer));
        timeout(DEADLINE, async {
            let conn = self
                .endpoint
                .connect(self.fleet_address(peer), ALPN)
                .await?;
            ensure!(conn.remote_id() == peer);
            let (mut tx, mut rx) = self.open_fleet(&conn).await?;
            let entries = self.raw_views()?;
            ensure!(self.fleets.in_my_fleet(peer));
            tx.write_all(b"V").await?;
            protocol::send(&mut tx, &entries).await?;
            let bytes = rx.read_to_end(MAX_METADATA).await?;
            self.merge_views(peer, serde_json::from_slice(&bytes)?)
                .await
        })
        .await?
    }

    pub(super) fn moving_away(&self) -> bool {
        self.moving_away.load(Ordering::Acquire)
    }

    pub(super) fn comes_along(&self, file: &[u8; 32]) -> bool {
        let hash = super::Hash::from_bytes(*file);
        self.moving_away() && self.own_files.lock().unwrap().get(&hash) == Some(&true)
    }

    async fn find_own_files(self: &Arc<Self>) -> anyhow::Result<()> {
        let peer = self.clone();
        let own = self.endpoint.id();
        let mut view = self.keep.board_view();
        let stopped = view.wait_for(|view| !view.accepts_pages(own));
        drop(timeout(protocol::HANDSHAKE, stopped).await??);
        let writer = self.archive_writer()?;
        let wanted = Arc::new(());
        let waiting = Arc::downgrade(&wanted);
        let closed = move || waiting.strong_count() == 0;
        protocol::blocking(move || {
            let fleet = peer.fleets.own.binding.fleet_id;
            for segment in writer.with_store(|s| s.segments()) {
                let files = writer.with_store(|s| {
                    let _ = s.seal_open(&segment.site);
                    s.sealed_files(&segment.site)
                })?;
                for path in files {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    let hash = blake3::Hash::from_hex(name.trim_end_matches(".warc.gz"))?.into();
                    if peer.own_files.lock().unwrap().contains_key(&hash) {
                        continue;
                    }
                    let mut mine = true;
                    let read =
                        owc_store::scan_warc(&path, 0, owc_store::Bodies::None, |capture, _| {
                            mine = *capture.record.fleet_id == *fleet.as_bytes();
                            Ok(mine && !closed())
                        });
                    if closed() {
                        return Ok(());
                    }
                    if read.is_ok() || !mine {
                        peer.own_files.lock().unwrap().insert(hash, mine);
                    }
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        drop(wanted);
        self.moving_away.store(true, Ordering::Release);
        Ok(())
    }

    fn leave_here(self: &Arc<Self>, peer: EndpointId) -> Result<Leaving, Reply> {
        if !self.fleets.in_my_fleet(peer) {
            return Err(Reply::Rejected);
        }
        if self.leaving.swap(true, Ordering::AcqRel) {
            return Err(Reply::Failed(
                "This computer is already handing over its pages.".into(),
            ));
        }
        self.revise_report();
        Ok(Leaving {
            owner: self.clone(),
            peer,
            remote: None,
            deleting: false,
        })
    }

    pub(crate) async fn leave(self: &Arc<Self>, peer: EndpointId) -> Result<Leaving, Reply> {
        if peer == self.endpoint.id() {
            return self.leave_here(peer);
        }
        if !self.fleets.in_my_fleet(peer) {
            return Err(Reply::Rejected);
        }
        let open = async {
            let conn = self
                .endpoint
                .connect(self.fleet_address(peer), ALPN)
                .await?;
            let (mut tx, rx) = self.open_fleet(&conn).await?;
            tx.write_all(b"D").await?;
            Ok::<_, anyhow::Error>((tx, rx))
        };
        let Ok(Ok(remote)) = timeout(DEADLINE, open).await else {
            return Err(Reply::Unreachable);
        };
        Ok(Leaving {
            owner: self.clone(),
            peer,
            remote: Some(remote),
            deleting: false,
        })
    }

    pub(crate) async fn manage(self: &Arc<Self>, peer: EndpointId, operation: Operation) -> Reply {
        if !self.fleets.in_my_fleet(peer) {
            return Reply::Rejected;
        }
        if peer == self.endpoint.id() {
            return self.local_details(peer, operation).await;
        }
        let addr = self.fleet_address(peer);
        let mut sent = false;
        let request = async {
            let conn = match self.endpoint.connect(addr, ALPN).await {
                Ok(conn) if conn.remote_id() == peer => conn,
                Err(ConnectError::Connect {
                    source: ConnectWithOptsError::NoAddress { .. },
                    ..
                }) => return Ok(Reply::Unreachable),
                Err(ConnectError::Connecting {
                    source: ConnectingError::ConnectionError { source, .. },
                    ..
                }) => {
                    return Ok(match source {
                        ConnectionError::Reset | ConnectionError::TimedOut => Reply::Unreachable,
                        ConnectionError::ConnectionClosed(close)
                            if close.error_code
                                == TransportErrorCode::crypto(NO_APPLICATION_PROTOCOL) =>
                        {
                            Reply::UnsupportedProtocol
                        }
                        ConnectionError::ConnectionClosed(_) => Reply::Failed(
                            "The connection closed before the fleet could be verified.".into(),
                        ),
                        _ => Reply::Rejected,
                    });
                }
                _ => return Ok(Reply::Rejected),
            };
            let (mut tx, mut rx) = self.open_fleet(&conn).await?;
            sent = true;
            protocol::send(&mut tx, &operation).await?;
            let bytes = rx.read_to_end(MAX_METADATA).await?;
            let reply = match serde_json::from_slice(&bytes) {
                Ok(Reply::Details(details))
                    if details.peer_id == peer.to_string() && details.profile.valid() =>
                {
                    Reply::Details(details)
                }
                Ok(reply @ (Reply::Failed(_) | Reply::Rejected)) => reply,
                _ if operation == Operation::Inspect => Reply::Rejected,
                _ => Reply::Failed(LOST.into()),
            };
            Ok::<_, anyhow::Error>(reply)
        };
        let reply = timeout(DEADLINE, request).await;
        if !self.fleets.in_my_fleet(peer) {
            return Reply::Rejected;
        }
        match reply {
            Ok(Ok(reply)) => reply,
            _ if sent && operation != Operation::Inspect => Reply::Failed(LOST.into()),
            Ok(Err(_)) if !sent => Reply::Rejected,
            _ => Reply::Unreachable,
        }
    }

    async fn local_details(self: &Arc<Self>, peer: EndpointId, operation: Operation) -> Reply {
        if !self.fleets.in_my_fleet(peer) {
            return Reply::Rejected;
        }
        let Ok(permit) = self.inspections.clone().try_acquire_owned() else {
            return Reply::Failed("The peer is busy.".into());
        };
        let this = self.clone();
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            this.details(peer, operation)
        })
        .await;
        if !self.fleets.in_my_fleet(peer) {
            return Reply::Rejected;
        }
        match result {
            Ok(Ok(details)) => Reply::Details(Box::new(details)),
            Ok(Err(message)) => Reply::Failed(message),
            Err(_) => Reply::Failed(LOST.into()),
        }
    }

    fn save_limits(&self, limits: &crate::Limits) -> Result<(), String> {
        disk::save(&self.dir.join("contribution.json"), limits).map_err(|_| SETTINGS)?;
        self.limits_changed.notify_one();
        Ok(())
    }

    pub(super) fn sites_held(&self) -> Option<u64> {
        if self.leaving.load(Ordering::Acquire) {
            return self.keep.handover(self).ok().map(|h| h.waiting);
        }
        self.archive_writer()
            .ok()
            .map(|writer| writer.with_store(|store| store.sites_held() as u64))
    }

    fn details(&self, peer: EndpointId, operation: Operation) -> Result<Details, String> {
        let profile = self.dir.join("peer-profile.json");
        let measured = Capacity::measure(&self.dir);
        let stored_bytes = self.used();
        let recommended = measured.recommended(stored_bytes);
        let (profile, limits) = self.fleets.while_member(peer, || {
            let mut limits = self.settings.read().map_err(|_| SETTINGS)?;
            match operation {
                Operation::Inspect => (),
                Operation::Rename(mut value) => {
                    value.name = value.name.trim().to_owned();
                    if !value.valid() {
                        return Err(
                            "Use a peer name of up to 128 bytes without control characters.".into(),
                        );
                    }
                    disk::save(&profile, &value).map_err(|_| SETTINGS)?;
                }
                Operation::Edit {
                    cpu_millicores,
                    memory_bytes,
                    disk_bytes,
                } => {
                    limits.edit(&recommended, cpu_millicores, memory_bytes, disk_bytes)?;
                    self.save_limits(&limits)?;
                }
                Operation::Leave => {
                    return Err("Use a connection that stays open for the handover.".into());
                }
            }
            let mut value = disk::read::<Profile>(&profile).map_err(|_| SETTINGS)?;
            if value.name.is_empty() {
                value.name = computer_name();
            }
            if !value.valid() {
                return Err(SETTINGS.into());
            }
            Ok((value, limits))
        })?;
        let mut contribution = self.contribution_from(&measured, &limits, None);
        if self.leaving.load(Ordering::Acquire) {
            contribution.disk_bytes = Some(0);
        }
        let (capacity, available) = measured.readings();
        let logs = owc_logs::recent(&self.dir, 20, tracing::Level::TRACE)
            .ok()
            .map(|entries| {
                let mut remaining: usize = 128 << 10;
                entries
                    .into_iter()
                    .map_while(|entry| {
                        remaining = remaining.checked_sub(entry.line.len())?;
                        Some(entry.line)
                    })
                    .collect()
            });
        let handover = if self.leaving.load(Ordering::Acquire) && self.archive_writer().is_ok() {
            Some(
                self.keep
                    .handover(self)
                    .map_err(|e| format!("Could not check the saved pages. {e}"))?,
            )
        } else {
            None
        };
        let active = self.active_crawls.lock().unwrap();
        Ok(Details {
            peer_id: self.endpoint.id().to_string(),
            version: env!("CARGO_PKG_VERSION").into(),
            profile,
            capacity,
            available,
            limits: Some(limits.amounts()),
            recommended,
            contribution,
            active_crawls: active.len() as u32,
            patterns: active
                .iter()
                .take(20)
                .map(|p| p.chars().take(512).collect())
                .collect(),
            logs,
            stored_bytes,
            sites_held: handover
                .as_ref()
                .map(|h| h.waiting)
                .or_else(|| self.sites_held()),
            handover,
        })
    }
}
