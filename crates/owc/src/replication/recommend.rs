use std::{collections::BTreeSet, sync::Arc, time::Duration};

use futures::future::BoxFuture;
use iroh::{EndpointAddr, EndpointId};
use serde::{Deserialize, Serialize};
use tokio::time::{Instant, timeout_at};

use super::{
    Replication, Reply, Request,
    protocol::{HANDSHAKE, MAX_METADATA},
    routes::MAX_ADDRESS,
};
use crate::{
    discovery::{Candidate, LIFETIME, Neighbours},
    offer,
};

const SHORTLIST: usize = 8;
const MAX_REPLY: usize = 32 << 10;

#[derive(Serialize, Deserialize)]
pub(super) struct Suggestion {
    addr: EndpointAddr,
    offer: Vec<u8>,
    remaining_ms: u32,
}

impl Suggestion {
    fn from(candidate: Candidate, now: Instant) -> Option<Self> {
        let remaining_ms = candidate.expires.saturating_duration_since(now).as_millis() as u32;
        (remaining_ms > 0 && serde_json::to_vec(&candidate.addr).ok()?.len() <= MAX_ADDRESS).then(
            || Self {
                addr: candidate.addr,
                offer: offer::encode(&candidate.offer),
                remaining_ms,
            },
        )
    }

    fn remember(self, peers: &mut Neighbours, own: EndpointId, role: &str, sent: Instant) {
        let id = self.addr.id;
        let ttl = Duration::from_millis(self.remaining_ms.into());
        if id == own
            || peers.direct(&id)
            || ttl > LIFETIME
            || sent + ttl <= Instant::now()
            || serde_json::to_vec(&self.addr).unwrap().len() > MAX_ADDRESS
        {
            return;
        }
        let Some(offer) = offer::decode(&self.offer) else {
            return;
        };
        if !offer.offered_roles.iter().any(|s| s == role) {
            return;
        }
        let expires = sent + ttl;
        let cache = &mut peers.recommended;
        if cache.get(&id).is_some_and(|c| c.expires >= expires) {
            return;
        }
        cache.insert(
            id,
            Candidate {
                addr: self.addr,
                offer,
                expires,
            },
        );
        if cache.len() > MAX_METADATA / MAX_ADDRESS {
            let oldest = *cache.iter().min_by_key(|(_, c)| c.expires).unwrap().0;
            cache.remove(&oldest);
        }
    }
}

impl Replication {
    pub(super) async fn recommend(&self, requester: EndpointId, role: &str) -> Reply {
        let mut selected: Vec<_> = self
            .neighbours
            .lock()
            .unwrap()
            .candidates(role)
            .filter(|c| c.addr.id != requester && c.addr.id != self.endpoint.id())
            .take(SHORTLIST)
            .collect();
        for candidate in &mut selected {
            if candidate.addr.addrs.is_empty() {
                candidate.addr = self.address(candidate.addr.id).await;
            }
        }
        let now = Instant::now();
        Reply::Recommendations(
            selected
                .into_iter()
                .filter_map(|c| Suggestion::from(c, now))
                .collect(),
        )
    }
}

#[derive(Default)]
pub(super) struct Search {
    started: Option<Instant>,
    tried: BTreeSet<EndpointId>,
}

impl Search {
    pub(super) fn next(
        &mut self,
        service: &Arc<Replication>,
        role: &'static str,
    ) -> Option<BoxFuture<'static, ()>> {
        if self.started.is_some_and(|at| at.elapsed() >= LIFETIME) {
            *self = Self::default();
        }
        let own = service.endpoint.id();
        if self.tried.len() >= MAX_METADATA / MAX_REPLY {
            return None;
        }
        let deadline = *self.started.get_or_insert_with(Instant::now) + HANDSHAKE;
        if deadline <= Instant::now() {
            return None;
        }
        let dial = service.dials.clone().try_acquire_owned().ok()?;
        let addr = service
            .neighbours
            .lock()
            .unwrap()
            .contacts()
            .find(|peer| peer.id != own && !self.tried.contains(&peer.id))?;
        self.tried.insert(addr.id);
        let service = service.clone();
        Some(Box::pin(async move {
            let _dial = dial;
            let sent = Instant::now();
            let deadline = deadline.min(sent + Duration::from_secs(1));
            let mut remaining = MAX_REPLY;
            let request = Request::RecommendV1(role.into());
            if let Ok(Ok(Reply::Recommendations(list))) =
                timeout_at(deadline, service.ask_bounded(addr, request, &mut remaining)).await
                && list.len() <= SHORTLIST
            {
                let mut peers = service.neighbours.lock().unwrap();
                for hint in list {
                    hint.remember(&mut peers, own, role, sent);
                }
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;
    use owc_control::Offer;
    use tokio::time::advance;

    #[tokio::test(start_paused = true)]
    async fn forwarding_an_offer_charges_transit_time_and_never_renews_it() {
        let own = SecretKey::generate().public();
        let id = SecretKey::generate().public();
        let mut source = Neighbours::default();
        let mut next = Neighbours::default();
        let mut last = Neighbours::default();
        let role = "compute:sql";
        let offer = Offer {
            offered_roles: vec![role.into()],
            ..Default::default()
        };
        let start = Instant::now();
        source.offer(id, offer.clone());
        let hint = |peers: &mut Neighbours| {
            Suggestion::from(peers.candidates(role).next().unwrap(), Instant::now()).unwrap()
        };
        advance(Duration::from_secs(179)).await;
        let sent = Instant::now();
        advance(Duration::from_millis(100)).await;
        hint(&mut source).remember(&mut next, own, role, sent);
        assert_eq!(
            next.recommended[&id].expires,
            start + Duration::from_millis(179900)
        );
        for _ in 0..3 {
            advance(Duration::from_millis(200)).await;
            hint(&mut next).remember(&mut last, own, role, Instant::now());
            assert_eq!(last.recommended[&id].expires, next.recommended[&id].expires);
            assert!(last.offers().is_empty());
            assert!(last.candidates("compute:crawl").next().is_none());
        }
        last.offer(id, Offer::default());
        hint(&mut next).remember(&mut last, own, role, Instant::now());
        assert!(last.candidates(role).next().is_none());
        advance(Duration::from_millis(200)).await;
        assert!(next.candidates(role).next().is_none());
        assert_eq!(source.candidates(role).next().unwrap().offer, offer);
        advance(Duration::from_millis(100)).await;
        assert!(source.candidates(role).next().is_none());
    }
}
