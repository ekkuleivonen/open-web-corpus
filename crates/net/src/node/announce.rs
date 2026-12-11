use std::time::{SystemTime, UNIX_EPOCH};

use libp2p::PeerId;
use libp2p::swarm::Swarm;
use minicbor::bytes::ByteArray;
use owc_diary::Line;
use owc_membership::{
    AnnouncedHolder, AnnouncedOffer, AnnouncementPayload, HowToReach, MAX_ANNOUNCED_ADDRS,
    MAX_ANNOUNCED_HOLDERS, MAX_ANNOUNCEMENTS, PeerKey, SignedAnnouncement, SignedEnvelope,
};
use tokio::time::Instant;

use super::{Behaviour, LoopState, NetConfig, push_state_to_peers, send_state_request};
use crate::membership::{PendingStateOp, PersistHandle};
use crate::reach::Reach;
use crate::state_proto::{MAX_NUMBERS_PAGE, MAX_PUSH_ITEMS, News, StateRequest, StateResponse};

pub(super) struct Herald {
    key: PeerKey,
    offer: AnnouncedOffer,
    storage_used: u64,
    signed_at: Option<Instant>,
}

impl Herald {
    pub(super) fn new(secret: [u8; 32], offer: AnnouncedOffer) -> Herald {
        Herald {
            key: PeerKey::from_secret(secret),
            offer,
            storage_used: 0,
            signed_at: None,
        }
    }

    pub(super) fn set(&mut self, offer: AnnouncedOffer, storage_used: u64) {
        self.offer = offer;
        self.storage_used = storage_used;
    }
}

impl LoopState {
    fn how_to_reach(&self) -> HowToReach {
        if self.reach == Reach::Open {
            let mut addrs = self.verified_external_strings();
            addrs.sort();
            addrs.truncate(MAX_ANNOUNCED_ADDRS);
            return HowToReach {
                reach: self.reach.as_str().to_owned(),
                addrs,
                holders: Vec::new(),
            };
        }
        let holders = self
            .announced_holders()
            .into_iter()
            .take(MAX_ANNOUNCED_HOLDERS)
            .map(|holder| AnnouncedHolder {
                peer_id: ByteArray::from(holder.peer_id),
                addrs: holder.addrs.into_iter().take(MAX_ANNOUNCED_ADDRS).collect(),
            })
            .collect();
        HowToReach {
            reach: self.reach.as_str().to_owned(),
            addrs: Vec::new(),
            holders,
        }
    }
}

fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

pub(super) fn refresh(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    persist: &PersistHandle,
    now: Instant,
) {
    if state.membership.self_removed {
        return;
    }
    let Some(pass) = state.membership.pass.clone() else {
        return;
    };
    let how = state.how_to_reach();
    let member = state.membership.local_member_id();
    let held = state
        .membership
        .announcements
        .get(&state.local_owc_id)
        .map(|own| own.payload().clone());
    let changed = held.as_ref().is_none_or(|own| {
        own.how_to_reach() != how
            || own.offer != state.herald.offer
            || own.pass != pass
            || *own.member_id != member
    });
    let storage_due = held
        .as_ref()
        .is_some_and(|own| own.storage_used != state.herald.storage_used)
        && state
            .herald
            .signed_at
            .is_none_or(|at| now >= at + config.shift);
    if !changed && !storage_due {
        return;
    }
    let number = held
        .as_ref()
        .map_or(0, |own| own.number.saturating_add(1))
        .max(unix_millis());
    let payload = AnnouncementPayload {
        network_id: ByteArray::from(state.membership.state.network_id()),
        peer_id: ByteArray::from(state.local_owc_id),
        member_id: ByteArray::from(member),
        number,
        reach: how.reach,
        addrs: how.addrs,
        holders: how.holders,
        offer: state.herald.offer.clone(),
        storage_used: state.herald.storage_used,
        pass,
    };
    let Ok(signed) = SignedAnnouncement::sign(payload, &state.herald.key) else {
        return;
    };
    let envelope = signed.envelope().clone();
    if state
        .membership
        .announcements
        .keep(signed.clone(), &state.membership.state)
        .is_err()
    {
        return;
    }
    state.herald.signed_at = Some(now);
    persist.persist_announcements(&state.membership.announcements);
    config.diary.write(
        Line::new("announcement_signed")
            .number("number", number)
            .text("reach", &signed.payload().reach),
    );
    push_state_to_peers(
        swarm,
        state,
        None,
        News {
            announcements: vec![envelope],
            ..News::default()
        },
    );
}

pub(super) fn take_in(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    persist: &PersistHandle,
    from: PeerId,
    envelopes: &[SignedEnvelope],
) -> usize {
    let (newer, refused) = state.membership.keep_announcements(envelopes);
    if !newer.is_empty() {
        persist.persist_announcements(&state.membership.announcements);
        push_state_to_peers(
            swarm,
            state,
            Some(from),
            News {
                announcements: newer,
                ..News::default()
            },
        );
    }
    refused
}

pub(super) fn numbers_answer(state: &LoopState, after: Option<[u8; 32]>) -> StateResponse {
    let (numbers, has_more) = state
        .membership
        .announcements
        .numbers_after(after, MAX_NUMBERS_PAGE);
    StateResponse::numbers(numbers, has_more)
}

pub(super) fn fetch_answer(state: &LoopState, peers: &[ByteArray<32>]) -> StateResponse {
    let items = peers
        .iter()
        .take(MAX_PUSH_ITEMS)
        .filter_map(|peer| state.membership.announcements.get(peer))
        .map(|announcement| announcement.envelope().clone())
        .collect();
    StateResponse::items(items, false)
}

fn most_pages() -> u32 {
    (MAX_ANNOUNCEMENTS / MAX_NUMBERS_PAGE) as u32 + 1
}

pub(super) fn start_pull(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, peer: PeerId) {
    send_state_request(
        swarm,
        state,
        peer,
        StateRequest::announcement_numbers(None),
        PendingStateOp::Numbers { peer, pages: 1 },
        0,
    );
}

pub(super) fn on_numbers(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer: PeerId,
    pages: u32,
    after: Option<[u8; 32]>,
    response: &StateResponse,
) {
    let mut numbers = Vec::with_capacity(response.numbers.len());
    let mut last = after;
    for entry in response.numbers.iter().take(MAX_NUMBERS_PAGE) {
        if last.is_some_and(|last| *entry.peer <= last) {
            return;
        }
        last = Some(*entry.peer);
        numbers.push((*entry.peer, entry.number));
    }
    let next = (response.has_more && pages < most_pages())
        .then_some(last)
        .flatten();
    let wanted = state.membership.announcements.wanted(&numbers);
    fetch_next(swarm, state, peer, wanted, next, pages);
}

pub(super) fn fetch_next(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer: PeerId,
    mut wanted: Vec<[u8; 32]>,
    next: Option<[u8; 32]>,
    pages: u32,
) {
    if wanted.is_empty() {
        if let Some(after) = next {
            send_state_request(
                swarm,
                state,
                peer,
                StateRequest::announcement_numbers(Some(after)),
                PendingStateOp::Numbers {
                    peer,
                    pages: pages + 1,
                },
                0,
            );
        }
        return;
    }
    let rest = wanted.split_off(wanted.len().min(MAX_PUSH_ITEMS));
    send_state_request(
        swarm,
        state,
        peer,
        StateRequest::announcements(wanted),
        PendingStateOp::Fetch {
            peer,
            rest,
            next,
            pages,
        },
        0,
    );
}

pub(super) fn after_of(op_after: &StateRequest) -> Option<[u8; 32]> {
    op_after.after_member.map(|after| *after)
}
