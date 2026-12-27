use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock, Weak},
};

use anyhow::{Context, Result, ensure};
use iroh::{
    EndpointAddr, EndpointId,
    endpoint::{
        AfterHandshakeOutcome, BeforeConnectOutcome, Connection, ConnectionError, EndpointHooks,
        Side,
    },
};
use tokio::{
    sync::{oneshot, watch},
    time::{Instant, timeout_at},
};

use super::{Fleets, GOSSIP_ALPN, removal_close_reason};
use crate::running_peer::{Reply, Request, RunningPeer, protocol::HANDSHAKE};

const PENDING_PER_DIRECTION: usize = 128;
const HANDSHAKES_PER_APPROVAL: usize = 4;

#[derive(Clone, Default, Debug)]
pub(crate) struct Admission(Arc<OnceLock<Weak<RunningPeer>>>);

#[derive(Default)]
pub(super) struct Approvals {
    incoming: BTreeMap<EndpointId, Incoming>,
    outgoing: BTreeMap<EndpointId, Approval>,
}

#[derive(Clone, Copy)]
struct Approval {
    code: [u8; 16],
    expires: Instant,
}

struct Incoming {
    approval: Approval,
    binding: watch::Sender<Option<[u8; 32]>>,
    confirmed: Option<oneshot::Sender<()>>,
}

impl Approvals {
    pub(super) fn clear(&mut self, peer: EndpointId) {
        self.incoming.remove(&peer);
        self.outgoing.remove(&peer);
    }

    pub(super) fn clear_all(&mut self) {
        self.incoming.clear();
        self.outgoing.clear();
    }
}

impl Fleets {
    fn approvals<T>(
        &self,
        peer: EndpointId,
        f: impl FnOnce(&mut Approvals) -> Result<T>,
    ) -> Result<T> {
        let mut state = self.state.lock().unwrap();
        let Some(entry) = state.known.get(&peer) else {
            anyhow::bail!("unknown peer ID");
        };
        ensure!(entry.removal.is_none(), "removed peer ID");
        let now = Instant::now();
        let pending = &mut state.approvals;
        pending
            .incoming
            .retain(|_, entry| entry.approval.expires > now);
        pending
            .outgoing
            .retain(|_, approval| approval.expires > now);
        f(pending)
    }

    pub(in crate::running_peer) fn approve(&self, peer: EndpointId) -> Result<Reply> {
        self.approvals(peer, |pending| {
            ensure!(
                pending.incoming.len() < PENDING_PER_DIRECTION
                    || pending.incoming.contains_key(&peer)
            );
            let code = rand::random();
            pending.incoming.insert(
                peer,
                Incoming {
                    approval: Approval {
                        code,
                        expires: Instant::now() + HANDSHAKE,
                    },
                    binding: watch::Sender::new(None),
                    confirmed: None,
                },
            );
            Ok(Reply::GossipApproval(code))
        })
    }

    pub(in crate::running_peer) async fn confirm_gossip(
        &self,
        peer: EndpointId,
        code: [u8; 16],
        binding: [u8; 32],
    ) -> Result<Reply> {
        let (confirmed, ack) = oneshot::channel();
        let deadline = self.approvals(peer, |pending| {
            let entry = pending
                .incoming
                .get_mut(&peer)
                .context("missing approval")?;
            ensure!(entry.approval.code == code && entry.confirmed.is_none());
            entry.confirmed = Some(confirmed);
            entry.binding.send_replace(Some(binding));
            Ok(entry.approval.expires)
        })?;
        timeout_at(deadline, ack).await??;
        Ok(Reply::Ready)
    }

    async fn accept_gossip(&self, peer: EndpointId, binding: [u8; 32]) -> Result<()> {
        let (approval, mut expected) = self.approvals(peer, |pending| {
            let entry = pending.incoming.get(&peer).context("missing approval")?;
            ensure!(
                entry.binding.receiver_count() < HANDSHAKES_PER_APPROVAL,
                "too many pending gossip handshakes"
            );
            Ok((entry.approval, entry.binding.subscribe()))
        })?;
        let expected = *timeout_at(approval.expires, expected.wait_for(Option::is_some)).await??;
        ensure!(expected == Some(binding), "wrong Gossip connection");
        self.approvals(peer, |pending| {
            ensure!(
                pending
                    .incoming
                    .get(&peer)
                    .is_some_and(|e| e.approval.code == approval.code),
                "superseded gossip approval"
            );
            pending
                .incoming
                .remove(&peer)
                .unwrap()
                .confirmed
                .context("missing confirmation")?
                .send(())
                .map_err(|_| anyhow::anyhow!("cancelled admission"))
        })
    }
}

impl Admission {
    pub fn attach(&self, running_peer: &Arc<RunningPeer>) {
        self.0.set(Arc::downgrade(running_peer)).unwrap();
    }

    fn running_peer(&self) -> Result<Arc<RunningPeer>> {
        self.0
            .get()
            .and_then(Weak::upgrade)
            .context("peer not running")
    }

    async fn prepare(&self, addr: &EndpointAddr) -> Result<()> {
        let running_peer = self.running_peer()?;
        let Reply::GossipApproval(code) =
            running_peer.ask(addr.clone(), Request::AdmitGossip).await?
        else {
            anyhow::bail!("admission refused");
        };
        running_peer.fleets.approvals(addr.id, |pending| {
            ensure!(
                pending.outgoing.len() < PENDING_PER_DIRECTION
                    || pending.outgoing.contains_key(&addr.id)
            );
            pending.outgoing.insert(
                addr.id,
                Approval {
                    code,
                    expires: Instant::now() + HANDSHAKE,
                },
            );
            Ok(())
        })
    }

    async fn admit(running_peer: &RunningPeer, conn: &Connection) -> Result<()> {
        let peer = conn.remote_id();
        let fleets = &running_peer.fleets;
        let mut binding = [0; 32];
        conn.export_keying_material(&mut binding, GOSSIP_ALPN, &fleets.own.binding.network_id)
            .map_err(|_| anyhow::anyhow!("missing connection binding"))?;
        if conn.side() == Side::Client {
            let approval = fleets.approvals(peer, |pending| {
                pending.outgoing.remove(&peer).context("missing approval")
            })?;
            let request = Request::ConfirmGossip(approval.code, binding);
            let reply =
                timeout_at(approval.expires, running_peer.ask(peer.into(), request)).await??;
            ensure!(matches!(reply, Reply::Ready) && Instant::now() < approval.expires);
        } else {
            fleets.accept_gossip(peer, binding).await?;
        }
        ensure!(!fleets.removed(peer), "removed peer ID");
        Ok(())
    }
}

impl EndpointHooks for Admission {
    async fn before_connect(&self, addr: &EndpointAddr, alpn: &[u8]) -> BeforeConnectOutcome {
        if let Ok(running_peer) = self.running_peer()
            && running_peer.fleets.removed(running_peer.fleets.own.peer)
            && !running_peer.is_leaving()
        {
            return BeforeConnectOutcome::Reject;
        }
        if alpn == GOSSIP_ALPN && self.prepare(addr).await.is_err() {
            return BeforeConnectOutcome::Reject;
        }
        BeforeConnectOutcome::Accept
    }

    async fn after_handshake(&self, conn: &Connection) -> AfterHandshakeOutcome {
        let reject = |reason: &[u8]| AfterHandshakeOutcome::Reject {
            error_code: 1u8.into(),
            reason: reason.to_vec(),
        };
        let Ok(running_peer) = self.running_peer() else {
            return reject(b"peer not running");
        };
        let weak = conn.weak_handle();
        {
            let mut state = running_peer.fleets.state.lock().unwrap();
            if state
                .known
                .get(&running_peer.fleets.own.peer)
                .is_some_and(|e| e.removal.is_some())
                && !running_peer.is_leaving()
            {
                return reject(b"removed peer ID");
            }
            if let Some(removal) = state.known.get(&conn.remote_id()).and_then(|e| e.removal) {
                if conn.side() == Side::Server {
                    tracing::warn!(
                        peer = %conn.remote_id(),
                        reason = "removed peer ID",
                        "connection rejected"
                    );
                }
                return reject(&removal_close_reason(removal));
            }
            state.connections.retain(|c| c.upgrade().is_some());
            state.connections.push(weak.clone());
        }
        let closed = weak.closed();
        let fleets = running_peer.fleets.clone();
        tokio::spawn(async move {
            if let Some(closed) = closed.await
                && let ConnectionError::ApplicationClosed(close) = closed.reason
            {
                fleets.observe_removal_close(&close.reason).await;
            }
        });
        if conn.alpn() == GOSSIP_ALPN
            && let Err(error) = Self::admit(&running_peer, conn).await
        {
            if let Some(removal) = running_peer.fleets.removal_signature(conn.remote_id()) {
                return reject(&removal_close_reason(removal));
            }
            if conn.side() == Side::Server {
                tracing::warn!(
                    peer = %conn.remote_id(),
                    reason = format!("{error:#}"),
                    "admission rejected"
                );
            }
            return reject(b"invalid gossip approval");
        }
        AfterHandshakeOutcome::Accept
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{discovery::Discovery, network::Network, running_peer::fleet::SignedFleetBinding};
    use iroh::SecretKey;
    use owc_keys::FleetSecret;

    #[tokio::test]
    async fn removal_on_either_side_stops_a_gossip_handshake_awaiting_confirmation() -> Result<()> {
        use iroh::{Endpoint, endpoint::presets};
        use tokio::sync::Notify;

        #[derive(Debug)]
        struct Pause(Arc<Notify>);
        impl EndpointHooks for Pause {
            async fn after_handshake(&self, conn: &Connection) -> AfterHandshakeOutcome {
                if conn.alpn() == GOSSIP_ALPN {
                    self.0.notified().await;
                }
                AfterHandshakeOutcome::Accept
            }
        }

        for local in [true, false] {
            let a = tempfile::tempdir()?;
            let b = tempfile::tempdir()?;
            let saved = Network::new(None).unwrap().initialise(a.path())?;
            let server = Discovery::with_builder(
                a.path(),
                saved.network,
                Endpoint::builder(presets::Minimal),
            )
            .await
            .unwrap();
            let joined = Network::join(&server.invite())
                .unwrap()
                .network
                .initialise_fleet(b.path(), FleetSecret::load(a.path())?)?;
            let resume = Arc::new(Notify::new());
            let client = Discovery::with_builder(
                b.path(),
                joined.network,
                Endpoint::builder(presets::Minimal).hooks(Pause(resume.clone())),
            )
            .await
            .unwrap();
            let incoming = &server.running_peer.fleets;
            let outgoing = &client.running_peer.fleets;
            let from = outgoing.own.peer;
            let to = incoming.own.peer;
            let remove = async {
                while !incoming
                    .state
                    .lock()
                    .unwrap()
                    .approvals
                    .incoming
                    .get(&from)
                    .is_some_and(|e| e.binding.receiver_count() != 0)
                {
                    tokio::task::yield_now().await;
                }
                assert!(
                    outgoing
                        .state
                        .lock()
                        .unwrap()
                        .approvals
                        .outgoing
                        .contains_key(&to)
                );
                if local {
                    outgoing.remove(to)?;
                    assert!(outgoing.state.lock().unwrap().approvals.outgoing.is_empty());
                } else {
                    incoming.remove(from)?;
                    assert!(incoming.state.lock().unwrap().approvals.incoming.is_empty());
                }
                resume.notify_one();
                Ok::<_, anyhow::Error>(())
            };
            let dial = client
                .running_peer
                .endpoint
                .connect(server.running_peer.endpoint.addr(), GOSSIP_ALPN);
            let (result, removed) =
                tokio::time::timeout(HANDSHAKE, async { tokio::join!(dial, remove) }).await?;
            removed?;
            assert!(result.is_err());
            assert!(server.status(0).neighbours.is_empty());
            assert!(client.status(0).neighbours.is_empty());
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn pending_approvals_are_bounded_and_do_not_survive_restart_or_removal() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let secret = FleetSecret::generate([1; 32]);
        let key = owc_keys::create(dir.path(), &secret)?;
        let open = || Fleets::open(dir.path(), secret.network_id, &key);
        let fleets = open()?;
        let mut ids = Vec::new();
        for _ in 0..=PENDING_PER_DIRECTION {
            let signed = SignedFleetBinding::new(&SecretKey::generate(), &secret);
            fleets.admit(signed.peer, signed)?;
            ids.push(signed.peer);
        }
        for &id in &ids[1..] {
            fleets.approve(id)?;
        }
        let peer = ids[0];
        fleets.approve(ids[1])?;
        assert!(fleets.approve(peer).is_err());
        tokio::time::advance(HANDSHAKE).await;
        fleets.approve(peer)?;
        drop(fleets);
        let fleets = open()?;
        assert!(fleets.state.lock().unwrap().approvals.incoming.is_empty());
        let Reply::GossipApproval(code) = fleets.approve(peer)? else {
            unreachable!()
        };
        let mut pending = std::pin::pin!(fleets.accept_gossip(peer, [1; 32]));
        assert!(futures::poll!(&mut pending).is_pending());
        fleets.remove(peer)?;
        assert!(fleets.state.lock().unwrap().approvals.incoming.is_empty());
        assert!(pending.await.is_err());
        assert!(fleets.confirm_gossip(peer, code, [1; 32]).await.is_err());
        assert!(fleets.approve(peer).is_err());
        Ok(())
    }
}
