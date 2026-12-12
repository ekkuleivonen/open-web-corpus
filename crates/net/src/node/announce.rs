use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use libp2p::PeerId;
use libp2p::swarm::Swarm;
use minicbor::bytes::ByteArray;
use owc_diary::Line;
use owc_membership::{
    AnnouncedHolder, AnnouncedOffer, AnnouncementPayload, HowToReach, Kept, MAX_ANNOUNCED_ADDRS,
    MAX_ANNOUNCED_HOLDER_ADDRS, MAX_ANNOUNCED_HOLDERS, MAX_ANNOUNCEMENTS, PeerKey,
    SignedAnnouncement, SignedEnvelope, next_number, unix_millis,
};
use tokio::time::Instant;

use super::{Behaviour, LoopState, NetConfig, push_state_to_peers, send_state_request};
use crate::membership::PendingStateOp;
use crate::reach::Reach;
use crate::state_proto::{MAX_NUMBERS_PAGE, MAX_PUSH_ITEMS, News, StateRequest, StateResponse};

const PULL_PAUSE: Duration = Duration::from_secs(1);
const SLOW_DOWNS_IN_A_ROW: u32 = 10;
const FIRST_PULL_REST: Duration = Duration::from_secs(2);
const LONGEST_PULL_REST: Duration = Duration::from_secs(10 * 60);

pub(super) struct Herald {
    key: PeerKey,
    offer: AnnouncedOffer,
    storage_used: Option<u64>,
    storage_signed: bool,
    signed_at: Option<Instant>,
    first_pull: Option<PeerId>,
    caught_up: bool,
    pulling: BTreeSet<PeerId>,
    paused: Vec<Paused>,
    slowed: HashMap<PeerId, u32>,
    rests: HashMap<PeerId, PullRest>,
    reach_checked: bool,
}

struct PullRest {
    failures: u32,
    until: Instant,
}

struct Paused {
    until: Instant,
    peer: PeerId,
    request: StateRequest,
    op: PendingStateOp,
}

impl Herald {
    pub(super) fn new(secret: [u8; 32], offer: AnnouncedOffer) -> Herald {
        Herald {
            key: PeerKey::from_secret(secret),
            offer,
            storage_used: None,
            storage_signed: false,
            signed_at: None,
            first_pull: None,
            caught_up: false,
            pulling: BTreeSet::new(),
            paused: Vec::new(),
            slowed: HashMap::new(),
            rests: HashMap::new(),
            reach_checked: false,
        }
    }

    pub(super) fn key(&self) -> &PeerKey {
        &self.key
    }

    pub(super) fn set(&mut self, offer: AnnouncedOffer, storage_used: u64) {
        self.offer = offer;
        self.storage_used = Some(storage_used);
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
                addrs: one_of_each_family_first(holder.addrs),
            })
            .collect();
        HowToReach {
            reach: self.reach.as_str().to_owned(),
            addrs: Vec::new(),
            holders,
        }
    }
}

fn one_of_each_family_first(addrs: Vec<String>) -> Vec<String> {
    let mut chosen: Vec<String> = ["/ip4/", "/ip6/"]
        .into_iter()
        .filter_map(|family| addrs.iter().find(|addr| addr.starts_with(family)).cloned())
        .collect();
    for addr in addrs {
        if !chosen.contains(&addr) {
            chosen.push(addr);
        }
    }
    chosen.truncate(MAX_ANNOUNCED_HOLDER_ADDRS);
    chosen
}

fn shift_of(state: &LoopState, config: &NetConfig) -> Duration {
    #[cfg(test)]
    if let Some(shift) = config.shift_override {
        return shift;
    }
    #[cfg(not(test))]
    let _ = config;
    state
        .membership
        .state
        .latest_record()
        .map_or(Duration::from_secs(6 * 60 * 60), |record| {
            Duration::from_secs(record.payload().settings.list.shift_secs)
        })
}

pub(super) fn refresh(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    now: Instant,
) -> bool {
    if state.membership.self_removed {
        return false;
    }
    let Some(pass) = state.membership.pass.clone() else {
        return false;
    };
    let member = state.membership.local_member_id();
    let held = state
        .membership
        .announcements
        .get(&state.local_owc_id)
        .map(|own| own.payload().clone());
    if state.reach != Reach::Unknown {
        state.herald.reach_checked = true;
    }
    let how = match &held {
        Some(own) if !state.herald.reach_checked => own.how_to_reach(),
        _ => state.how_to_reach(),
    };
    let changed = held.as_ref().is_none_or(|own| {
        own.how_to_reach() != how
            || own.offer != state.herald.offer
            || own.pass != pass
            || *own.member_id != member
    });
    let storage_used = state
        .herald
        .storage_used
        .or(held.as_ref().map(|own| own.storage_used))
        .unwrap_or(0);
    let storage_differs = held
        .as_ref()
        .is_some_and(|own| own.storage_used != storage_used);
    state.herald.storage_signed |= state.herald.storage_used.is_some() && !storage_differs;
    let storage_due = storage_differs
        && (!state.herald.storage_signed
            || state
                .herald
                .signed_at
                .is_none_or(|at| now >= at + shift_of(state, config)));
    if !changed && !storage_due {
        return false;
    }
    let held_number = held.as_ref().map(|own| own.number);
    let number = next_number(held_number, unix_millis());
    if held_number.is_some_and(|held| held >= number) {
        state.membership.announcements.forget(&state.local_owc_id);
    }
    let payload = AnnouncementPayload {
        network_id: ByteArray::from(state.membership.state.network_id()),
        peer_id: ByteArray::from(state.local_owc_id),
        member_id: ByteArray::from(member),
        number,
        reach: how.reach,
        addrs: how.addrs,
        holders: how.holders,
        offer: state.herald.offer.clone(),
        storage_used,
        pass,
    };
    let Ok(signed) = SignedAnnouncement::sign(payload, &state.herald.key) else {
        return false;
    };
    let envelope = signed.envelope().clone();
    let kept = state
        .membership
        .announcements
        .keep(signed.clone(), &state.membership.state);
    if kept != Ok(Kept::Newer) {
        return false;
    }
    state.herald.signed_at = Some(now);
    state.herald.storage_signed |= state.herald.storage_used.is_some();
    config.diary.write(
        Line::new("announcement_signed")
            .number("number", number)
            .text("reach", &signed.payload().reach)
            .text("addresses", signed.payload().addrs.join(" ")),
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
    true
}

pub(super) fn take_in(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    from: PeerId,
    envelopes: &[SignedEnvelope],
) -> usize {
    let (newer, refused) = state.membership.keep_announcements(envelopes);
    if !newer.is_empty() {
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

fn is_resting(state: &LoopState, peer: &PeerId, now: Instant) -> bool {
    state
        .herald
        .rests
        .get(peer)
        .is_some_and(|rest| now < rest.until)
}

pub(super) fn catch_up(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    reached: Option<PeerId>,
) {
    if state.herald.caught_up
        || state.herald.first_pull.is_some()
        || state.membership.pass.is_none()
        || state.membership.self_removed
    {
        return;
    }
    let now = Instant::now();
    let peer = reached
        .filter(|peer| !is_resting(state, peer, now))
        .or_else(|| {
            state
                .membership
                .authenticated_peers
                .keys()
                .copied()
                .find(|peer| state.has_normal_connection(peer) && !is_resting(state, peer, now))
        });
    if let Some(peer) = peer {
        state.herald.first_pull = Some(peer);
        start_pull(swarm, state, peer);
    }
}

fn pull_ended(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, peer: PeerId, finished: bool) {
    state.herald.pulling.remove(&peer);
    state.herald.paused.retain(|paused| paused.peer != peer);
    state.herald.slowed.remove(&peer);
    if finished {
        state.herald.rests.remove(&peer);
    }
    if state.herald.first_pull != Some(peer) {
        return;
    }
    state.herald.first_pull = None;
    if finished {
        state.herald.caught_up = true;
    } else {
        catch_up(swarm, state, None);
    }
}

pub(super) fn pull_failed(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, peer: PeerId) {
    let now = Instant::now();
    let failures = state
        .herald
        .rests
        .get(&peer)
        .map_or(1, |rest| rest.failures.saturating_add(1));
    let rest = FIRST_PULL_REST
        .saturating_mul(1 << (failures - 1).min(16))
        .min(LONGEST_PULL_REST);
    state.herald.rests.insert(
        peer,
        PullRest {
            failures,
            until: now + rest,
        },
    );
    pull_ended(swarm, state, peer, false);
}

pub(super) fn pause_pull(
    state: &mut LoopState,
    peer: PeerId,
    request: StateRequest,
    op: PendingStateOp,
    now: Instant,
) -> bool {
    let slowed = state.herald.slowed.entry(peer).or_default();
    *slowed += 1;
    if *slowed > SLOW_DOWNS_IN_A_ROW {
        return false;
    }
    state.herald.paused.push(Paused {
        until: now + PULL_PAUSE,
        peer,
        request,
        op,
    });
    true
}

pub(super) fn went_on(state: &mut LoopState, peer: &PeerId) {
    state.herald.slowed.remove(peer);
}

pub(super) fn resume_pulls(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, now: Instant) {
    state
        .herald
        .rests
        .retain(|_, rest| now < rest.until + LONGEST_PULL_REST);
    if !state.herald.caught_up && state.herald.first_pull.is_none() {
        catch_up(swarm, state, None);
    }
    if state.herald.paused.iter().all(|paused| now < paused.until) {
        return;
    }
    let (due, waiting): (Vec<Paused>, Vec<Paused>) = std::mem::take(&mut state.herald.paused)
        .into_iter()
        .partition(|paused| now >= paused.until);
    state.herald.paused = waiting;
    for paused in due {
        if state.has_normal_connection(&paused.peer) {
            send_state_request(swarm, state, paused.peer, paused.request, paused.op, 0);
        } else {
            pull_failed(swarm, state, paused.peer);
        }
    }
}

pub(super) fn on_disconnected(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, peer: PeerId) {
    if state.herald.first_pull == Some(peer) || state.herald.pulling.contains(&peer) {
        pull_failed(swarm, state, peer);
    }
}

pub(super) fn start_pull(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, peer: PeerId) {
    if is_resting(state, &peer, Instant::now()) || !state.herald.pulling.insert(peer) {
        return;
    }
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
    went_on(state, &peer);
    let mut numbers = Vec::with_capacity(response.numbers.len().min(MAX_NUMBERS_PAGE));
    let mut last = after;
    for entry in response.numbers.iter().take(MAX_NUMBERS_PAGE) {
        if last.is_some_and(|last| *entry.peer <= last) {
            pull_failed(swarm, state, peer);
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
        match next {
            Some(after) => send_state_request(
                swarm,
                state,
                peer,
                StateRequest::announcement_numbers(Some(after)),
                PendingStateOp::Numbers {
                    peer,
                    pages: pages + 1,
                },
                0,
            ),
            None => pull_ended(swarm, state, peer, true),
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
