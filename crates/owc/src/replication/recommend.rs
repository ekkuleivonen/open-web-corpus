use std::{collections::BTreeSet, time::Duration};

use futures::future::BoxFuture;
use iroh::{EndpointAddr, EndpointId};
use rand::seq::IteratorRandom;
use serde::{Deserialize, Serialize};
use tokio::time::{Instant, timeout_at};

use super::{
    Replication, Reply, Request,
    protocol::{HANDSHAKE, MAX_METADATA},
    routes::MAX_ADDRESS,
};
use crate::{
    contribution,
    discovery::{Candidate, LIFETIME, Neighbours},
};

const SHORTLIST: usize = 8;
const MAX_REPLY: usize = 32 << 10;
const SEARCH_BUDGET: usize = MAX_METADATA / MAX_REPLY;
const CACHE_BUDGET: usize = MAX_METADATA / MAX_ADDRESS;

#[derive(Serialize, Deserialize)]
pub(super) struct Suggestion {
    addr: EndpointAddr,
    contribution: Vec<u8>,
    remaining_ms: u32,
}

impl Suggestion {
    fn from(candidate: Candidate, now: Instant) -> Option<Self> {
        let remaining_ms = candidate.expires.saturating_duration_since(now).as_millis() as u32;
        (remaining_ms > 0 && serde_json::to_vec(&candidate.addr).ok()?.len() <= MAX_ADDRESS).then(
            || Self {
                addr: candidate.addr,
                contribution: contribution::encode(&candidate.contribution),
                remaining_ms,
            },
        )
    }

    fn remember(self, peers: &mut Neighbours, own: EndpointId, sent: Instant) {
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
        let Some(contribution) = contribution::decode(&self.contribution) else {
            return;
        };
        let expires = sent + ttl;
        let cache = &mut peers.recommended;
        if cache.get(&id).is_some_and(|c| c.expires >= expires) {
            return;
        }
        cache.insert(
            id,
            Candidate {
                addr: self.addr,
                contribution,
                expires,
            },
        );
        if cache.len() > CACHE_BUDGET {
            let oldest = *cache.iter().min_by_key(|(_, c)| c.expires).unwrap().0;
            cache.remove(&oldest);
        }
    }
}

impl Replication {
    pub(super) async fn holder_address(&self, id: EndpointId) -> Option<EndpointAddr> {
        let mut search = Search::default();
        loop {
            if let Some(found) = self
                .neighbours
                .lock()
                .unwrap()
                .candidates()
                .find(|c| c.addr.id == id && !c.addr.is_empty())
            {
                return Some(found.addr);
            }
            let elapsed = search.next(self)?.await;
            search.spent += elapsed;
        }
    }

    pub(super) async fn recommend(&self, requester: EndpointId) -> Reply {
        let mut selected: Vec<_> = self
            .neighbours
            .lock()
            .unwrap()
            .candidates()
            .filter(|c| c.addr.id != requester && c.addr.id != self.endpoint.id())
            .sample(&mut rand::rng(), SHORTLIST);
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
    spent: Duration,
    tried: BTreeSet<EndpointId>,
}

impl Search {
    fn next<'a>(
        &mut self,
        service: impl std::ops::Deref<Target = Replication> + Send + 'a,
    ) -> Option<BoxFuture<'a, Duration>> {
        if self.started.is_some_and(|at| at.elapsed() >= LIFETIME) {
            *self = Self::default();
        }
        let own = service.endpoint.id();
        let budget = HANDSHAKE.saturating_sub(self.spent);
        if self.tried.len() >= SEARCH_BUDGET || budget.is_zero() {
            return None;
        }
        let dial = service.dials.clone().try_acquire_owned().ok()?;
        let (addr, wait) = {
            let mut peers = service.neighbours.lock().unwrap();
            let mut contacts = peers
                .contacts()
                .filter(|peer| peer.id != own && !self.tried.contains(&peer.id));
            let addr = contacts.next()?;
            let wait = if contacts.next().is_some() {
                budget.min(Duration::from_secs(1))
            } else {
                budget
            };
            (addr, wait)
        };
        self.started.get_or_insert_with(Instant::now);
        self.tried.insert(addr.id);
        Some(Box::pin(async move {
            let _dial = dial;
            let sent = Instant::now();
            let deadline = sent + wait;
            let mut remaining = MAX_REPLY;
            let request = Request::Recommend;
            if let Ok(Ok(Reply::Recommendations(list))) =
                timeout_at(deadline, service.ask_bounded(addr, request, &mut remaining)).await
                && list.len() <= SHORTLIST
            {
                let mut peers = service.neighbours.lock().unwrap();
                for hint in list {
                    hint.remember(&mut peers, own, sent);
                }
            }
            sent.elapsed()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;
    use owc_control::Contribution;
    use tokio::time::advance;

    #[tokio::test(start_paused = true)]
    async fn forwarding_a_contribution_charges_transit_time_and_never_renews_it() {
        let own = SecretKey::generate().public();
        let id = SecretKey::generate().public();
        let mut source = Neighbours::default();
        let mut next = Neighbours::default();
        let mut last = Neighbours::default();
        let contribution = Contribution {
            cpu_millicores: Some(1),
            ..Default::default()
        };
        let start = Instant::now();
        source.set_contribution(id, contribution.clone());
        let hint = |peers: &mut Neighbours| {
            Suggestion::from(peers.candidates().next().unwrap(), Instant::now()).unwrap()
        };
        advance(Duration::from_secs(179)).await;
        let sent = Instant::now();
        advance(Duration::from_millis(100)).await;
        hint(&mut source).remember(&mut next, own, sent);
        assert_eq!(
            next.recommended[&id].expires,
            start + Duration::from_millis(179900)
        );
        for _ in 0..3 {
            advance(Duration::from_millis(200)).await;
            hint(&mut next).remember(&mut last, own, Instant::now());
            assert_eq!(last.recommended[&id].expires, next.recommended[&id].expires);
            assert!(last.contributions().is_empty());
        }
        last.set_contribution(id, Contribution::default());
        hint(&mut next).remember(&mut last, own, Instant::now());
        assert_eq!(
            last.candidates().next().unwrap().contribution,
            Contribution::default()
        );
        advance(Duration::from_millis(200)).await;
        assert!(next.candidates().next().is_none());
        assert_eq!(
            source.candidates().next().unwrap().contribution,
            contribution
        );
        advance(Duration::from_millis(100)).await;
        assert!(source.candidates().next().is_none());
    }
}
