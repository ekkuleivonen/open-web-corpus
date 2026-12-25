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
use owc_control::fleet::{Details, Operation, Profile, Reply};
use tokio::time::timeout;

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

impl ProtocolHandler for Management {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        timeout(DEADLINE, self.0.answer_fleet(conn))
            .await
            .map_err(AcceptError::from_err)?
            .map_err(|e| AcceptError::from_boxed(e.into_boxed_dyn_error()))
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
    async fn answer_fleet(self: &Arc<Self>, conn: Connection) -> Result<()> {
        let peer = conn.remote_id();
        let (mut tx, mut rx) = conn.accept_bi().await?;
        self.fleets
            .authenticate(&conn, &mut tx, &mut rx, &self.secret)
            .await?;
        ensure!(self.fleets.in_my_fleet(peer));
        tx.write_all(b"+").await?;
        let mut tag = [0];
        rx.read_exact(&mut tag).await?;
        if tag == *b"C" {
            let _permit = self.inspections.try_acquire()?;
            let bytes = rx.read_to_end(MAX_METADATA).await?;
            self.merge_crawls(peer, serde_json::from_slice(&bytes)?)
                .await?;
            let entries = self.list_crawls()?;
            ensure!(self.fleets.in_my_fleet(peer));
            return self.send_fleet_reply(tx, &entries).await;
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

    pub(super) async fn sync_crawls(&self, peer: EndpointId) -> Result<()> {
        ensure!(self.fleets.in_my_fleet(peer));
        timeout(DEADLINE, async {
            let conn = self
                .endpoint
                .connect(self.fleet_address(peer), ALPN)
                .await?;
            ensure!(conn.remote_id() == peer);
            let (mut tx, mut rx) = self.open_fleet(&conn).await?;
            let entries = self.list_crawls()?;
            ensure!(self.fleets.in_my_fleet(peer));
            tx.write_all(b"C").await?;
            protocol::send(&mut tx, &entries).await?;
            let bytes = rx.read_to_end(MAX_METADATA).await?;
            self.merge_crawls(peer, serde_json::from_slice(&bytes)?)
                .await
        })
        .await?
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
                    limits.disk_bytes = Some(0);
                    self.save_limits(&limits)?;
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
        let contribution = self.contribution_from(&measured, &limits, None);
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
            sites_held: self.sites_held(),
        })
    }
}
