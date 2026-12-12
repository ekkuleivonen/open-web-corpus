use std::collections::HashMap;
use std::path::PathBuf;

use libp2p::swarm::Swarm;
use libp2p::{Multiaddr, PeerId};
use minicbor::bytes::ByteArray;
use owc_diary::Line;
use owc_membership::{
    ListMark, ListSettings, Lists, MemberKey, NoteId, NotePayload, Ranked, Ranking, RestartPayload,
    Seen, SignedEnvelope, SignedNote, SignedRestart, Taken, encode_cbor, format_id, librarians,
    load_lists, save_lists, unix_millis,
};
use tokio::sync::oneshot;

use futures::{StreamExt, stream};

use super::watching::check;
use super::{
    Behaviour, Command, LoopState, NetClient, NetConfig, push_state_to_peers, send_state_request,
    strip_p2p,
};
use crate::membership::{PendingStateOp, PersistHandle};
use crate::state_proto::{
    HandedBase, News, STATE_ITEMS_BUDGET_BYTES, StateRequest, StateResponse, StateSummary,
};

const MOST_NOTES_ASKED_AT_ONCE: usize = 1;

pub(super) struct Keeper {
    lists: Lists,
    marks: HashMap<PeerId, ListMark>,
    shown: Option<(ListMark, bool)>,
    unsaved: bool,
    next_waiter: u64,
    there: HashMap<u64, (PeerId, [u8; 32], oneshot::Sender<There>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListView {
    pub mark: ListMark,
    pub fixed: bool,
    pub watchers: Vec<[u8; 32]>,
    pub notes: usize,
    pub ranked: usize,
    pub reliable: Vec<Ranked>,
    pub shelf: String,
    pub librarians: Vec<[u8; 32]>,
}

#[derive(Clone, Debug)]
pub(crate) struct PlanPeer {
    pub(crate) peer: [u8; 32],
    pub(crate) member: [u8; 32],
    pub(crate) bandwidth: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct There {
    pub(crate) answered: bool,
    pub(crate) open: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct WatchPlan {
    pub(crate) shift: u64,
    pub(crate) shift_secs: u64,
    pub(crate) watcher: bool,
    pub(crate) list: [u8; 32],
    pub(crate) peers: Vec<PlanPeer>,
}

impl Keeper {
    pub(super) fn open(dir: Option<&PathBuf>, config: &NetConfig) -> Keeper {
        let lists = match dir.map(|dir| load_lists(dir)) {
            Some(Ok(lists)) => lists,
            Some(Err(problem)) => {
                config
                    .diary
                    .write(Line::new("list_not_read").text("problem", problem));
                Lists::default()
            }
            None => Lists::default(),
        };
        Keeper {
            lists,
            marks: HashMap::new(),
            shown: None,
            unsaved: false,
            next_waiter: 0,
            there: HashMap::new(),
        }
    }

    pub(super) fn fill(&self, summary: &mut StateSummary) {
        summary.notes_fingerprint = ByteArray::from(self.lists.notes_fingerprint());
        summary.list = self.lists.base_mark();
        summary.restart_number = self.lists.restart_number();
        summary.restart_fingerprint = self
            .lists
            .restart()
            .map(|restart| ByteArray::from(restart.fingerprint()));
    }
}

fn settings(state: &LoopState) -> ListSettings {
    state
        .membership
        .state
        .latest_record()
        .map(|record| record.payload().settings.list.clone())
        .unwrap_or_default()
}

pub(super) fn tick(state: &mut LoopState, config: &NetConfig, persist: &PersistHandle) {
    let settings = settings(state);
    let now = settings.shift_at(unix_millis());
    state.reliable.lists.advance(now, &settings);
    state
        .reliable
        .there
        .retain(|_, (_, _, reply)| !reply.is_closed());
    let shown = state
        .reliable
        .lists
        .in_force()
        .map(|in_force| (in_force.mark, in_force.fixed));
    if shown != state.reliable.shown {
        if let Some(in_force) = state.reliable.lists.in_force() {
            config.diary.write(
                Line::new("list_in_force")
                    .number("shift", in_force.mark.shift)
                    .number("restart", in_force.mark.restart)
                    .text("fingerprint", format_id(&in_force.mark.fingerprint))
                    .text("fixed", if in_force.fixed { "yes" } else { "no" })
                    .number(
                        "reliable",
                        in_force.ranking.reliable(&settings).len() as u64,
                    )
                    .number("ranked", in_force.ranking.peers.len() as u64)
                    .number("notes", in_force.notes as u64),
            );
        }
        state.reliable.shown = shown;
        state.reliable.unsaved = true;
    }
    if state.reliable.unsaved {
        state.reliable.unsaved = false;
        persist.persist_lists(state.reliable.lists.to_bytes());
    }
}

pub(super) fn view(state: &LoopState, shelf: String) -> Option<ListView> {
    let settings = settings(state);
    let in_force = state.reliable.lists.in_force()?;
    let reliable: Vec<Ranked> = in_force
        .ranking
        .reliable(&settings)
        .into_iter()
        .cloned()
        .collect();
    Some(ListView {
        mark: in_force.mark,
        fixed: in_force.fixed,
        watchers: in_force.watchers.to_vec(),
        notes: in_force.notes,
        ranked: in_force.ranking.peers.len(),
        librarians: librarians(
            &shelf,
            &in_force.ranking.reliable(&settings),
            settings.bandwidth_cap,
        ),
        reliable,
        shelf,
    })
}

pub(super) fn plan(state: &LoopState) -> Option<WatchPlan> {
    let settings = settings(state);
    let in_force = state.reliable.lists.in_force()?;
    let me = state.local_owc_id;
    let peers = state
        .membership
        .announcements
        .iter()
        .filter(|announcement| announcement.peer_id() != me)
        .map(|announcement| PlanPeer {
            peer: announcement.peer_id(),
            member: announcement.member_id(),
            bandwidth: announcement
                .payload()
                .offer
                .bandwidth_bytes_per_day
                .unwrap_or(0),
        })
        .collect();
    Some(WatchPlan {
        shift: in_force.mark.shift,
        shift_secs: settings.shift_secs,
        watcher: in_force.watchers.contains(&me)
            && !state
                .reliable
                .lists
                .holds_note_from(in_force.mark.shift, &me),
        list: *in_force.mark.fingerprint,
        peers,
    })
}

fn push_each(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    from: Option<PeerId>,
    notes: Vec<SignedEnvelope>,
    restarts: Vec<SignedEnvelope>,
) {
    for restart in restarts {
        push_state_to_peers(
            swarm,
            state,
            from,
            News {
                restarts: vec![restart],
                ..News::default()
            },
        );
    }
    for note in notes {
        push_state_to_peers(
            swarm,
            state,
            from,
            News {
                notes: vec![note],
                ..News::default()
            },
        );
    }
}

pub(super) fn take_in(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    from: Option<PeerId>,
    notes: &[SignedEnvelope],
    restarts: &[SignedEnvelope],
) -> usize {
    let settings = settings(state);
    let now = settings.shift_at(unix_millis());
    state.reliable.lists.advance(now, &settings);
    let mut refused = 0;
    let mut kept_restarts = Vec::new();
    for envelope in restarts {
        let taken = SignedRestart::from_envelope(envelope.clone()).and_then(|restart| {
            state
                .reliable
                .lists
                .take_restart(restart, &state.membership.state, &settings)
        });
        match taken {
            Ok(Taken::Kept) => kept_restarts.push(envelope.clone()),
            Ok(Taken::Held) => {}
            Err(_) => refused += 1,
        }
    }
    let mut kept_notes = Vec::new();
    for envelope in notes {
        let taken = SignedNote::from_envelope(envelope.clone()).and_then(|note| {
            state
                .reliable
                .lists
                .take_note(note, &state.membership.state, &settings)
        });
        match taken {
            Ok(Taken::Kept) => kept_notes.push(envelope.clone()),
            Ok(Taken::Held) => {}
            Err(_) => refused += 1,
        }
    }
    if !kept_notes.is_empty() || !kept_restarts.is_empty() {
        state.reliable.unsaved = true;
        push_each(swarm, state, from, kept_notes, kept_restarts);
    }
    refused
}

pub(super) fn publish_note(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    shift: u64,
    list: [u8; 32],
    mut seen: Vec<Seen>,
) -> Result<(), String> {
    let me = state.local_owc_id;
    if state.reliable.lists.holds_note_from(shift, &me) {
        return Err("this peer already published its note for that shift".to_owned());
    }
    seen.sort_by_key(|ranked| ranked.peer);
    seen.dedup_by(|a, b| a.peer == b.peer);
    let count = seen.len();
    let payload = NotePayload {
        network_id: ByteArray::from(state.membership.state.network_id()),
        shift,
        watcher: ByteArray::from(me),
        list: ByteArray::from(list),
        seen,
    };
    let note = SignedNote::sign(payload, state.herald.key()).map_err(|error| error.to_string())?;
    let envelope = note.envelope().clone();
    let settings = settings(state);
    state
        .reliable
        .lists
        .take_note(note, &state.membership.state, &settings)
        .map_err(|error| error.to_string())?;
    if let Some(dir) = config.membership.dir.as_ref() {
        save_lists(dir, &state.reliable.lists)?;
    }
    config.diary.write(
        Line::new("note_published")
            .number("shift", shift)
            .number("peers", count as u64),
    );
    push_each(swarm, state, None, vec![envelope], Vec::new());
    Ok(())
}

pub(super) fn sign_restart(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    key: &MemberKey,
    answered: &[[u8; 32]],
) -> Result<(), String> {
    let settings = settings(state);
    let shift = settings.shift_at(unix_millis());
    let me = state.local_owc_id;
    let held = state
        .reliable
        .lists
        .in_force()
        .map(|in_force| in_force.ranking.clone());
    let mut peers: Vec<Ranked> = Vec::new();
    for peer in answered.iter().chain(std::iter::once(&me)) {
        if peers.iter().any(|ranked| *ranked.peer == *peer) {
            continue;
        }
        if let Some(ranked) = held.as_ref().and_then(|held| held.get(peer)) {
            peers.push(ranked.clone());
            continue;
        }
        let Some(announcement) = state.membership.announcements.get(peer) else {
            continue;
        };
        peers.push(Ranked {
            peer: ByteArray::from(*peer),
            member: ByteArray::from(announcement.member_id()),
            long: 0,
            short: 0,
            bandwidth: announcement
                .payload()
                .offer
                .bandwidth_bytes_per_day
                .unwrap_or(0),
            open: announcement.payload().reach == "open",
        });
    }
    peers.sort_by_key(|ranked| ranked.peer);
    let ranking = Ranking {
        restart: state.reliable.lists.restart_number() + 1,
        peers,
    };
    let restart = SignedRestart::sign(
        RestartPayload {
            network_id: ByteArray::from(state.membership.state.network_id()),
            shift,
            signed_by: ByteArray::from(key.public()),
            ranking,
        },
        key,
    )
    .map_err(|error| error.to_string())?;
    let envelope = restart.envelope().clone();
    let number = restart.number();
    let count = restart.payload().ranking.peers.len();
    state
        .reliable
        .lists
        .take_restart(restart, &state.membership.state, &settings)
        .map_err(|error| error.to_string())?;
    if let Some(dir) = config.membership.dir.as_ref() {
        save_lists(dir, &state.reliable.lists)?;
    }
    config.diary.write(
        Line::new("restart_signed")
            .number("restart", number)
            .number("shift", shift)
            .number("peers", count as u64),
    );
    push_each(swarm, state, None, Vec::new(), vec![envelope]);
    Ok(())
}

fn majority_disagrees(state: &LoopState) -> bool {
    let neighbours = state.neighbours();
    state.reliable.lists.most_disagree(
        state
            .reliable
            .marks
            .iter()
            .filter(|(peer, _)| neighbours.contains(peer))
            .map(|(_, mark)| mark),
    )
}

pub(super) fn on_summary(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer: PeerId,
    summary: &StateSummary,
) {
    if state.membership.pass.is_none() {
        return;
    }
    let settings = settings(state);
    state
        .reliable
        .lists
        .advance(settings.shift_at(unix_millis()), &settings);
    if let Some(mark) = summary.list {
        state.reliable.marks.insert(peer, mark);
    }
    let ours = state.reliable.lists.restart();
    let restart_newer = match (ours, &summary.restart_fingerprint) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(ours), Some(theirs)) => {
            (summary.restart_number, std::cmp::Reverse(**theirs))
                > (ours.number(), std::cmp::Reverse(ours.fingerprint()))
        }
    };
    if restart_newer {
        send_state_request(
            swarm,
            state,
            peer,
            StateRequest::restart(),
            PendingStateOp::Restart { peer },
            0,
        );
        return;
    }
    let Some(mark) = summary.list else {
        return;
    };
    if mark.restart != state.reliable.lists.restart_number() {
        return;
    }
    let takes_base = !state.reliable.lists.has_base()
        || (state.reliable.lists.agrees(&mark) == Some(false) && majority_disagrees(state));
    if takes_base {
        send_state_request(
            swarm,
            state,
            peer,
            StateRequest::base(),
            PendingStateOp::Base { peer },
            0,
        );
        return;
    }
    if summary.notes_fingerprint[..] != state.reliable.lists.notes_fingerprint() {
        send_state_request(
            swarm,
            state,
            peer,
            StateRequest::note_ids(),
            PendingStateOp::NoteIds { peer },
            0,
        );
    }
}

pub(super) fn answer_note_ids(state: &LoopState) -> StateResponse {
    StateResponse::note_ids(state.reliable.lists.note_ids())
}

pub(super) fn answer_notes(state: &LoopState, wanted: &[ByteArray<32>]) -> StateResponse {
    let mut items = Vec::new();
    let mut size = 0;
    for fingerprint in wanted {
        let Some(note) = state.reliable.lists.note(fingerprint) else {
            continue;
        };
        let bytes = encode_cbor(note.envelope()).len();
        if !items.is_empty() && size + bytes > STATE_ITEMS_BUDGET_BYTES {
            break;
        }
        size += bytes;
        items.push(note.envelope().clone());
    }
    StateResponse::items(items, false)
}

pub(super) fn answer_restart(state: &LoopState) -> StateResponse {
    let items = state
        .reliable
        .lists
        .restart()
        .map(|restart| vec![restart.envelope().clone()])
        .unwrap_or_default();
    StateResponse::items(items, false)
}

pub(super) fn answer_base(state: &LoopState) -> StateResponse {
    StateResponse::base(
        state
            .reliable
            .lists
            .base()
            .map(|(shift, ranking)| HandedBase {
                shift,
                ranking: ranking.clone(),
            }),
    )
}

pub(super) fn on_note_ids(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer: PeerId,
    ids: &[NoteId],
) {
    let wanted = state.reliable.lists.wanted(ids);
    ask_notes(swarm, state, peer, wanted);
}

fn ask_notes(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer: PeerId,
    mut wanted: Vec<[u8; 32]>,
) {
    if wanted.is_empty() {
        return;
    }
    let rest = wanted.split_off(wanted.len().min(MOST_NOTES_ASKED_AT_ONCE));
    send_state_request(
        swarm,
        state,
        peer,
        StateRequest::notes(wanted),
        PendingStateOp::Notes { peer, rest },
        0,
    );
}

pub(super) fn on_notes(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer: PeerId,
    items: &[SignedEnvelope],
    rest: Vec<[u8; 32]>,
) -> usize {
    let refused = take_in(swarm, state, Some(peer), items, &[]);
    ask_notes(swarm, state, peer, rest);
    refused
}

pub(super) fn on_base(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    peer: PeerId,
    base: Option<HandedBase>,
) {
    let Some(base) = base else {
        return;
    };
    let settings = settings(state);
    if state
        .reliable
        .lists
        .take_base(base.shift, base.ranking, &settings)
        .is_err()
    {
        return;
    }
    state.reliable.unsaved = true;
    if let Some(mark) = state.reliable.lists.base_mark() {
        config.diary.write(
            Line::new("list_handed")
                .text("peer", super::diary::peer_text(&peer))
                .number("shift", mark.shift)
                .text("fingerprint", format_id(&mark.fingerprint)),
        );
    }
    send_state_request(
        swarm,
        state,
        peer,
        StateRequest::note_ids(),
        PendingStateOp::NoteIds { peer },
        0,
    );
}

pub(super) fn ask_there(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer: PeerId,
    target: [u8; 32],
    reply: oneshot::Sender<There>,
) {
    let waiter = state.reliable.next_waiter;
    state.reliable.next_waiter += 1;
    state.reliable.there.insert(waiter, (peer, target, reply));
    send_state_request(
        swarm,
        state,
        peer,
        StateRequest::there(),
        PendingStateOp::There { waiter },
        0,
    );
}

fn seen_open(state: &LoopState, peer: &PeerId, target: &[u8; 32]) -> bool {
    let announced: Vec<Multiaddr> = state.announced_open(target).iter().map(strip_p2p).collect();
    state.peer_addrs.get(peer).is_some_and(|connections| {
        connections
            .values()
            .any(|addr| announced.contains(&strip_p2p(addr)))
    })
}

pub(super) fn answered_there(state: &mut LoopState, waiter: u64) {
    if let Some((peer, target, reply)) = state.reliable.there.remove(&waiter) {
        let open = seen_open(state, &peer, &target);
        let _ = reply.send(There {
            answered: true,
            open,
        });
    }
}

pub(super) fn forget(state: &mut LoopState, peer: &PeerId) {
    state.reliable.marks.remove(peer);
}

const MOST_RESTART_CHECKS_AT_ONCE: usize = 32;

impl NetClient {
    async fn ask_loop<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<T>) -> Command,
    ) -> Result<T, String> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(command(tx))
            .map_err(|_| "network task is stopped".to_owned())?;
        rx.await
            .map_err(|_| "network task stopped before it answered".to_owned())
    }

    pub(crate) async fn watch_plan(&self) -> Result<Option<WatchPlan>, String> {
        self.ask_loop(|reply| Command::WatchPlan { reply }).await
    }

    pub(crate) async fn ask_there(&self, target: [u8; 32]) -> There {
        self.ask_loop(|reply| Command::AskThere { target, reply })
            .await
            .unwrap_or_default()
    }

    pub(crate) async fn publish_note(
        &self,
        shift: u64,
        list: [u8; 32],
        seen: Vec<Seen>,
    ) -> Result<(), String> {
        self.ask_loop(|reply| Command::PublishNote {
            shift,
            list,
            seen,
            reply,
        })
        .await?
    }

    pub async fn reliable_list(&self, shelf: String) -> Result<Option<ListView>, String> {
        self.ask_loop(|reply| Command::ListView { shelf, reply })
            .await
    }

    pub async fn restart_list(&self) -> Result<(), String> {
        let plan = self
            .watch_plan()
            .await?
            .ok_or_else(|| "this peer holds no list of reliable peers yet".to_owned())?;
        let answered: Vec<[u8; 32]> = stream::iter(plan.peers)
            .map(|peer| async move { (peer.peer, check(self, peer.peer).await) })
            .buffer_unordered(MOST_RESTART_CHECKS_AT_ONCE)
            .filter_map(|(peer, there)| async move { there.answered.then_some(peer) })
            .collect()
            .await;
        self.ask_loop(|reply| Command::SignRestart { answered, reply })
            .await?
    }
}
