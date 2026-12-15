use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock, Weak},
};

use anyhow::{Context, Result, ensure};
use iroh::{
    EndpointAddr, EndpointId,
    endpoint::{AfterHandshakeOutcome, BeforeConnectOutcome, Connection, EndpointHooks, Side},
};
use tokio::{
    sync::{oneshot, watch},
    time::{Instant, timeout_at},
};

use super::{Fleets, GOSSIP_ALPN};
use crate::replication::{Replication, Reply, Request, protocol::HANDSHAKE, routes};

#[derive(Clone, Default, Debug)]
pub(crate) struct Admission(Arc<OnceLock<Weak<Replication>>>);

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
}

impl Fleets {
    fn approvals<T>(
        &self,
        peer: EndpointId,
        f: impl FnOnce(&mut Approvals) -> Result<T>,
    ) -> Result<T> {
        let mut state = self.state.lock().unwrap();
        ensure!(
            state
                .known
                .get(&peer)
                .is_some_and(|entry| entry.removal.is_none())
        );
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

    pub(in crate::replication) fn approve(&self, peer: EndpointId) -> Result<Reply> {
        self.approvals(peer, |pending| {
            ensure!(pending.incoming.len() < routes::MAX_ROOTS);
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

    pub(in crate::replication) async fn confirm_gossip(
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
            ensure!(entry.binding.receiver_count() < routes::FANOUT);
            Ok((entry.approval, entry.binding.subscribe()))
        })?;
        let expected = *timeout_at(approval.expires, expected.wait_for(Option::is_some)).await??;
        ensure!(expected == Some(binding), "wrong Gossip connection");
        self.approvals(peer, |pending| {
            ensure!(
                pending
                    .incoming
                    .get(&peer)
                    .is_some_and(|e| e.approval.code == approval.code)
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
    pub fn attach(&self, replication: &Arc<Replication>) {
        self.0.set(Arc::downgrade(replication)).unwrap();
    }

    fn replication(&self) -> Result<Arc<Replication>> {
        self.0
            .get()
            .and_then(Weak::upgrade)
            .context("peer not running")
    }

    async fn prepare(&self, addr: &EndpointAddr) -> Result<()> {
        let replication = self.replication()?;
        let Reply::GossipApproval(code) =
            replication.ask(addr.clone(), Request::AdmitGossip).await?
        else {
            anyhow::bail!("admission refused");
        };
        replication.fleets.approvals(addr.id, |pending| {
            ensure!(pending.outgoing.len() < routes::MAX_ROOTS);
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

    async fn admit(replication: &Replication, conn: &Connection) -> Result<()> {
        let peer = conn.remote_id();
        let fleets = &replication.fleets;
        let mut binding = [0; 32];
        conn.export_keying_material(&mut binding, GOSSIP_ALPN, &fleets.own.binding.network_id)
            .map_err(|_| anyhow::anyhow!("missing connection binding"))?;
        if conn.side() == Side::Client {
            let approval = fleets.approvals(peer, |pending| {
                pending.outgoing.remove(&peer).context("missing approval")
            })?;
            let request = Request::ConfirmGossip(approval.code, binding);
            let reply =
                timeout_at(approval.expires, replication.ask(peer.into(), request)).await??;
            ensure!(matches!(reply, Reply::Ready) && Instant::now() < approval.expires);
        } else {
            fleets.accept_gossip(peer, binding).await?;
        }
        ensure!(!fleets.removed(peer));
        Ok(())
    }
}

impl EndpointHooks for Admission {
    async fn before_connect(&self, addr: &EndpointAddr, alpn: &[u8]) -> BeforeConnectOutcome {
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
        let Ok(replication) = self.replication() else {
            return reject(b"peer not running");
        };
        {
            let mut state = replication.fleets.state.lock().unwrap();
            if state
                .known
                .get(&conn.remote_id())
                .is_some_and(|e| e.removal.is_some())
            {
                return reject(b"removed peer ID");
            }
            state.connections.retain(|c| c.upgrade().is_some());
            state.connections.push(conn.weak_handle());
        }
        if conn.alpn() == GOSSIP_ALPN && Self::admit(&replication, conn).await.is_err() {
            return reject(b"invalid gossip approval");
        }
        AfterHandshakeOutcome::Accept
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replication::fleet::SignedFleetBinding;
    use iroh::SecretKey;
    use owc_keys::FleetSecret;

    #[tokio::test(start_paused = true)]
    async fn pending_approvals_are_bounded_and_do_not_survive_restart_or_removal() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let secret = FleetSecret::generate([1; 32]);
        let key = owc_keys::create(dir.path(), &secret)?;
        let open = || Fleets::open(dir.path(), secret.network_id, &key);
        let fleets = open()?;
        let mut ids = Vec::new();
        for _ in 0..=routes::MAX_ROOTS {
            let signed = SignedFleetBinding::new(&SecretKey::generate(), &secret);
            fleets.admit(signed.peer, signed)?;
            ids.push(signed.peer);
        }
        for &id in &ids[1..] {
            fleets.approve(id)?;
        }
        let peer = ids[0];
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
