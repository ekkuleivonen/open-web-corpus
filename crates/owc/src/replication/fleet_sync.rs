use super::{
    Replication,
    fleet::updates::{MAX_RETRY, PACE},
};
use anyhow::Result;
use futures::{StreamExt, stream};
use iroh::EndpointId;
use std::collections::BTreeSet;
use tokio::sync::Notify;

impl Replication {
    pub(crate) fn fleet_neighbour_changed(&self, peer: EndpointId) {
        if self.fleets.in_my_fleet(peer) {
            self.fleet_views.changed.notify_one();
        }
    }

    fn own_fleet_peers(&self) -> BTreeSet<EndpointId> {
        self.fleets
            .known_peers()
            .into_iter()
            .filter_map(|(peer, fleet, removed)| {
                (!removed
                    && fleet == self.fleets.own.binding.fleet_id
                    && peer != self.endpoint.id())
                .then_some(peer)
            })
            .collect()
    }

    pub(super) async fn sync_fleet_state<F, Fut>(
        &self,
        kind: &'static str,
        changed: &Notify,
        mut sync: F,
    ) where
        F: FnMut(EndpointId) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        let mut membership = self.fleets.updates.subscribe();
        'refresh: while !self.fleets.removed(self.endpoint.id()) {
            let _ = membership.borrow_and_update();
            let mut known_fleet_peers = self.own_fleet_peers();
            let mut peers: Vec<_> = known_fleet_peers.iter().copied().collect();
            let mut delay = PACE;
            let mut logged_failure = false;
            while !peers.is_empty() {
                let results: Vec<(EndpointId, Option<anyhow::Error>)> = stream::iter(peers)
                    .map(|peer| {
                        let fut = sync(peer);
                        async move { (peer, fut.await.err()) }
                    })
                    .buffer_unordered(super::routes::FANOUT)
                    .collect()
                    .await;
                let mut retry = Vec::new();
                for (peer, err) in results {
                    if let Some(err) = err {
                        let msg = err.to_string();
                        if !logged_failure || msg.contains("full") {
                            tracing::warn!(
                                kind = %kind,
                                peer = %peer,
                                reason = %msg,
                                "fleet sync failed"
                            );
                            logged_failure = true;
                        }
                        retry.push(peer);
                    }
                }
                peers = retry;
                let deadline = tokio::time::Instant::now() + delay;
                while !peers.is_empty() {
                    tokio::select! {
                        _ = changed.notified() => continue 'refresh,
                        _ = membership.changed() => {
                            peers.retain(|&peer| self.fleets.in_my_fleet(peer));
                            let current = self.own_fleet_peers();
                            if current.iter().any(|peer| !known_fleet_peers.contains(peer)) {
                                continue 'refresh;
                            }
                            known_fleet_peers = current;
                        }
                        _ = tokio::time::sleep_until(deadline) => break,
                    }
                }
                delay = (delay * 2).min(MAX_RETRY);
            }
            loop {
                tokio::select! {
                    _ = changed.notified() => break,
                    _ = membership.changed() => {
                        if self.fleets.removed(self.endpoint.id()) {
                            break;
                        }
                        let current = self.own_fleet_peers();
                        if current.iter().any(|peer| !known_fleet_peers.contains(peer)) {
                            break;
                        }
                        known_fleet_peers = current;
                    }
                }
            }
        }
    }
}
