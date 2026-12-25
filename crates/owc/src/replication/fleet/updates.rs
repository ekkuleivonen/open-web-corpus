use std::{sync::Arc, time::Duration};

use anyhow::{Result, ensure};
use iroh::{EndpointId, endpoint::ConnectionError};
use tokio::{
    sync::watch,
    time::{Instant, sleep, timeout, timeout_at},
};

use super::{BATCH, FleetUpdate, Fleets};
use crate::replication::{Replication, Reply, Request, protocol};

pub(in crate::replication) const PACE: Duration = Duration::from_millis(250);
pub(in crate::replication) const MAX_RETRY: Duration = Duration::from_secs(60);

async fn retry(delay: Duration, changes: &mut watch::Receiver<()>) -> Duration {
    let deadline = Instant::now() + delay;
    sleep(PACE).await;
    if timeout_at(deadline, changes.changed()).await.is_ok() {
        PACE
    } else {
        (delay * 2).min(MAX_RETRY)
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Cursor {
    bindings: usize,
    removals: usize,
}

const TELL: Duration = Duration::from_secs(2);

impl Fleets {
    pub(crate) async fn announce_removal(&self, peer: EndpointId) -> Result<bool> {
        if peer != self.own.peer {
            self.remove(peer)?;
            return Ok(true);
        }
        let neighbour = self
            .state
            .lock()
            .unwrap()
            .connections
            .iter()
            .filter_map(|c| c.upgrade())
            .find(|c| c.alpn() == super::GOSSIP_ALPN && c.close_reason().is_none());
        self.remove(peer)?;
        let Some(conn) = neighbour else {
            return Ok(false);
        };
        Ok(matches!(timeout(TELL, conn.closed()).await,
            Ok(ConnectionError::ApplicationClosed(close)) if close.reason == b"removed peer ID"[..]))
    }

    pub(super) fn next_batch(
        &self,
        neighbour: EndpointId,
        cursor: &mut Cursor,
    ) -> Vec<FleetUpdate> {
        let state = self.state.lock().unwrap();
        let mut batch = Vec::new();
        for (ids, offset, removed) in [
            (&state.removals, &mut cursor.removals, true),
            (&state.bindings, &mut cursor.bindings, false),
        ] {
            for peer in &ids[*offset..] {
                *offset += 1;
                let entry = &state.known[peer];
                if *peer != neighbour
                    && (*peer != self.own.peer || removed)
                    && entry.removal.is_some() == removed
                {
                    batch.push(*entry);
                    if batch.len() == BATCH {
                        return batch;
                    }
                }
            }
        }
        batch
    }

    pub(in crate::replication) fn missing(
        &self,
        entries: Vec<(EndpointId, EndpointId, bool)>,
    ) -> Result<Vec<EndpointId>> {
        ensure!(entries.len() <= BATCH);
        self.state
            .lock()
            .unwrap()
            .missing(entries.into_iter(), self.own.binding.fleet_id, false)
    }

    pub(in crate::replication) async fn receive(
        self: &Arc<Self>,
        peer: EndpointId,
        entries: Vec<FleetUpdate>,
    ) -> Result<Reply> {
        ensure!(entries.len() <= BATCH);
        {
            let mut state = self.state.lock().unwrap();
            let now = Instant::now();
            state.received.retain(|_, next| *next > now);
            if state.received.contains_key(&peer) {
                return Ok(Reply::Busy);
            }
            state.received.insert(peer, now + PACE);
        }
        let fleets = self.clone();
        protocol::blocking(move || fleets.learn(&entries, false)).await??;
        Ok(Reply::FleetUpdated)
    }
}

impl Replication {
    async fn send_batch(&self, peer: EndpointId, mut batch: Vec<FleetUpdate>) -> Result<()> {
        let entries = batch.iter().map(FleetUpdate::summary).collect();
        let Reply::MissingFleetUpdates(missing) = self
            .ask(peer.into(), Request::CheckFleetUpdates(entries))
            .await?
        else {
            anyhow::bail!("fleet updates unavailable");
        };
        ensure!(missing.len() <= batch.len());
        batch.retain(|entry| missing.contains(&entry.signed.peer));
        if !batch.is_empty() {
            let reply = self.ask(peer.into(), Request::FleetUpdates(batch)).await?;
            ensure!(matches!(reply, Reply::FleetUpdated));
        }
        Ok(())
    }

    pub(crate) async fn share_fleets(self: Arc<Self>, peer: EndpointId) {
        let mut changes = self.fleets.updates.subscribe();
        let mut cursor = Cursor::default();
        let mut delay = PACE;
        while !self.fleets.removed(peer) {
            changes.mark_unchanged();
            let mut next = cursor;
            let batch = self.fleets.next_batch(peer, &mut next);
            if batch.is_empty() {
                cursor = next;
                if changes.changed().await.is_err() {
                    break;
                }
            } else if self.send_batch(peer, batch).await.is_ok() {
                cursor = next;
                delay = PACE;
                sleep(PACE).await;
            } else {
                let next = retry(delay, &mut changes).await;
                if delay < protocol::HANDSHAKE && next >= protocol::HANDSHAKE {
                    tracing::warn!(%peer, "fleet updates delayed; retrying");
                }
                delay = next;
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_new_fleet_update_interrupts_a_long_retry_without_skipping_the_pace() {
    let (updates, mut changes) = watch::channel(());
    let mut delay = PACE;
    for _ in 0..10 {
        let start = Instant::now();
        let next = retry(delay, &mut changes).await;
        assert_eq!(start.elapsed(), delay);
        delay = next;
    }
    assert_eq!(delay, Duration::from_secs(60));
    let start = Instant::now();
    let waiting = retry(delay, &mut changes);
    let removal = async {
        sleep(Duration::from_secs(1)).await;
        updates.send_replace(());
    };
    assert_eq!(tokio::join!(waiting, removal).0, PACE);
    assert_eq!(start.elapsed(), Duration::from_secs(1));
    updates.send_replace(());
    let start = Instant::now();
    assert_eq!(retry(delay, &mut changes).await, PACE);
    assert_eq!(start.elapsed(), PACE);
}
