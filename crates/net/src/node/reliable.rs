use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use libp2p::swarm::Swarm;
use libp2p::{Multiaddr, PeerId};
use minicbor::bytes::ByteArray;
use owc_catalogue::{FixedList, ListName, Lists as ShelfLists};
use owc_diary::Line;
use owc_membership::{
    KEPT_SHIFTS, ListMark, ListSettings, Lists, MemberKey, MemberRole, NoteId, NotePayload, Ranked,
    RestartPayload, Seen, SignedEnvelope, SignedNote, SignedRestart, Taken, encode_cbor, format_id,
    librarians, load_lists, restart_ranking, unix_millis,
};
use tokio::sync::{mpsc, oneshot};

use futures::{StreamExt, stream};

use super::watching::check;
use super::{
    Behaviour, Command, LocalMutationCommit, LoopState, NetClient, NetConfig, push_state_to_peers,
    send_state_request, strip_p2p,
};
use crate::membership::{MembershipRuntime, PendingStateOp, PersistHandle};
use crate::state_proto::{
    HandedBase, News, STATE_ITEMS_BUDGET_BYTES, StateRequest, StateResponse, StateSummary,
};

const MOST_NOTES_ASKED_AT_ONCE: usize = 1;
const MOST_FIXED_LISTS_NAMED: usize = KEPT_SHIFTS as usize + 2;

#[derive(Default)]
pub(super) struct Keeper {
    lists: Lists,
    shelves: Option<mpsc::UnboundedSender<ShelfLists>>,
    handed: Option<Held>,
    marks: HashMap<PeerId, Named>,
    marks_shift: u64,
    failed: BTreeSet<(PeerId, ListMark)>,
    shown: Option<(ListMark, bool)>,
    unsaved: bool,
    saving: Option<Own>,
    next_waiter: u64,
    there: HashMap<u64, (PeerId, [u8; 32], oneshot::Sender<There>)>,
}

#[derive(Clone, Debug)]
struct Named {
    list: Option<(ListMark, u64)>,
    fixed: Vec<ListMark>,
}

#[derive(Clone, Debug)]
pub(super) enum Own {
    Note(SignedNote),
    Restart(SignedRestart),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListView {
    pub mark: ListMark,
    pub fixed: bool,
    pub fixed_lists: Vec<ListMark>,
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

fn member_of(membership: &MembershipRuntime, peer: &[u8; 32]) -> Option<[u8; 32]> {
    membership
        .announcements
        .get(peer)
        .map(|announcement| announcement.member_id())
        .filter(|member| !membership.state.is_removed(member))
}

fn settings(state: &LoopState) -> ListSettings {
    state
        .membership
        .state
        .latest_record()
        .map(|record| record.payload().settings.list.clone())
        .unwrap_or_default()
}

fn advance(state: &mut LoopState) -> ListSettings {
    let settings = settings(state);
    let now = settings.shift_at(unix_millis());
    state.reliable.lists.advance(now, &settings);
    state.reliable.hand_over(&settings);
    settings
}

pub(super) fn open(state: &mut LoopState, config: &NetConfig) {
    let settings = settings(state);
    let now = settings.shift_at(unix_millis());
    let dir: Option<&PathBuf> = config.membership.dir.as_ref();
    if let Some(dir) = dir {
        match load_lists(dir, now, &state.membership.state, &settings) {
            Ok(lists) => state.reliable.lists = lists,
            Err(problem) => config
                .diary
                .write(Line::new("list_not_read").text("problem", problem)),
        }
    }
    state.reliable.shelves = config.shelf_lists.clone();
    state.reliable.marks_shift = now;
    advance(state);
}

#[derive(PartialEq, Eq)]
struct Held {
    fixed: Vec<ListMark>,
    kept_from: u64,
    complete_from: Option<u64>,
    restart: u64,
}

fn roles(
    shelf: &str,
    ranking: &owc_membership::Ranking,
    settings: &ListSettings,
) -> (Vec<Ranked>, Vec<[u8; 32]>) {
    let reliable = ranking.reliable(settings);
    let chosen = librarians(shelf, &reliable, settings.bandwidth_cap);
    (reliable.into_iter().cloned().collect(), chosen)
}

impl Held {
    fn from(lists: &Lists) -> Self {
        Self {
            fixed: lists.fixed_lists(),
            kept_from: lists.kept_from(),
            complete_from: lists.complete_from(),
            restart: lists.restart_number(),
        }
    }

    fn for_shelf(&self, lists: &Lists, settings: &ListSettings) -> ShelfLists {
        let name = |shift| ListName {
            restarts: self.restart,
            shift,
        };
        let fixed = self
            .fixed
            .iter()
            .map(|mark| {
                let ranking = lists.fixed_ranking(mark).expect("the fixed list is held");
                let (reliable, librarians) = roles("", ranking, settings);
                FixedList {
                    name: name(mark.shift),
                    fingerprint: *mark.fingerprint,
                    librarians,
                    reliable: reliable.into_iter().map(|ranked| *ranked.peer).collect(),
                }
            })
            .collect();
        ShelfLists {
            fixed,
            kept_from: name(self.kept_from),
            complete_from: self.complete_from.map(name),
        }
    }
}

impl Keeper {
    fn hand_over(&mut self, settings: &ListSettings) {
        let Some(shelves) = &self.shelves else { return };
        let held = Held::from(&self.lists);
        if self.handed.as_ref() != Some(&held) {
            let _ = shelves.send(held.for_shelf(&self.lists, settings));
            self.handed = Some(held);
        }
    }

    fn count_for(&mut self, shift: u64) {
        if self.marks_shift != shift {
            self.marks.clear();
            self.failed.clear();
        }
        self.marks_shift = shift;
    }

    pub(super) fn fill(&self, summary: &mut StateSummary) {
        summary.notes_fingerprint = ByteArray::from(self.lists.notes_fingerprint());
        summary.list = self.lists.last_fixed();
        summary.restart_number = self.lists.restart_number();
        summary.restart_fingerprint = self
            .lists
            .restart()
            .map(|restart| ByteArray::from(restart.fingerprint()));
        summary.fixed = self.lists.fixed_lists();
        summary.list_made = self.lists.last_fixed_made().unwrap_or_default();
    }
}

fn voices(state: &LoopState) -> Vec<(PeerId, [u8; 32])> {
    state
        .voices()
        .into_iter()
        .filter_map(|peer| {
            let member = state.membership.authenticated_peers.get(&peer)?.member_id;
            (!state.membership.state.is_removed(&member)).then_some((peer, member))
        })
        .collect()
}

fn bytes(state: &LoopState, settings: &ListSettings) -> Vec<u8> {
    let Some(own) = state.reliable.saving.clone() else {
        return state.reliable.lists.to_bytes();
    };
    let mut lists = state.reliable.lists.clone();
    let _ = match own {
        Own::Note(note) => lists.take_note(note, &state.membership.state, settings),
        Own::Restart(restart) => lists.take_restart(restart, &state.membership.state, settings),
    };
    lists.to_bytes()
}

pub(super) fn tick(state: &mut LoopState, config: &NetConfig, persist: &PersistHandle) {
    let settings = advance(state);
    state
        .reliable
        .there
        .retain(|_, (_, _, reply)| !reply.is_closed());
    let shown = state
        .reliable
        .lists
        .in_force()
        .map(|in_force| (in_force.mark, in_force.fixed));
    state.reliable.count_for(settings.shift_at(unix_millis()));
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
        persist.persist_lists(bytes(state, &settings));
    }
}

pub(super) fn view(state: &LoopState, shelf: String) -> Option<ListView> {
    let settings = settings(state);
    let in_force = state.reliable.lists.in_force()?;
    let (reliable, librarians) = roles(&shelf, in_force.ranking, &settings);
    Some(ListView {
        mark: in_force.mark,
        fixed: in_force.fixed,
        fixed_lists: state.reliable.lists.fixed_lists(),
        watchers: in_force.watchers.to_vec(),
        notes: in_force.notes,
        ranked: in_force.ranking.peers.len(),
        librarians,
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
        .filter_map(|announcement| {
            Some(PlanPeer {
                peer: announcement.peer_id(),
                member: member_of(&state.membership, &announcement.peer_id())?,
                bandwidth: announcement
                    .payload()
                    .offer
                    .bandwidth_bytes_per_day
                    .unwrap_or(0),
            })
        })
        .collect();
    let saving = matches!(&state.reliable.saving, Some(Own::Note(note)) if note.payload().shift == in_force.mark.shift);
    Some(WatchPlan {
        shift: in_force.mark.shift,
        shift_secs: settings.shift_secs,
        watcher: in_force.watchers.contains(&me)
            && !saving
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
    let settings = advance(state);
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
            Ok(Taken::Kept) => {
                state.reliable.hand_over(&settings);
                kept_restarts.push(envelope.clone());
            }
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
            Ok(Taken::Kept) => {
                state.reliable.hand_over(&settings);
                kept_notes.push(envelope.clone());
            }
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

fn save_own(
    state: &mut LoopState,
    persist: &PersistHandle,
    commit: &mpsc::UnboundedSender<LocalMutationCommit>,
    own: Own,
    reply: oneshot::Sender<Result<(), String>>,
) {
    let settings = advance(state);
    let mut trial = state.reliable.lists.clone();
    let tried = match &own {
        Own::Note(note) => trial.take_note(note.clone(), &state.membership.state, &settings),
        Own::Restart(restart) => {
            trial.take_restart(restart.clone(), &state.membership.state, &settings)
        }
    };
    if let Err(error) = tried {
        let _ = reply.send(Err(error.to_string()));
        return;
    }
    state.reliable.saving = Some(own.clone());
    state.reliable.unsaved = false;
    let saved = persist.persist_lists_checked(bytes(state, &settings));
    let commit = commit.clone();
    tokio::spawn(async move {
        let outcome = saved
            .await
            .unwrap_or_else(|_| Err("persist worker stopped".to_owned()));
        let _ = commit.send(LocalMutationCommit::List {
            outcome,
            own,
            reply,
        });
    });
}

pub(super) fn saved(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    config: &NetConfig,
    outcome: Result<(), String>,
    own: Own,
    reply: oneshot::Sender<Result<(), String>>,
) {
    state.reliable.saving = None;
    if let Err(error) = outcome {
        state.reliable.unsaved = true;
        let _ = reply.send(Err(format!("saving the list failed: {error}")));
        return;
    }
    let settings = advance(state);
    let taken = match &own {
        Own::Note(note) => {
            state
                .reliable
                .lists
                .take_note(note.clone(), &state.membership.state, &settings)
        }
        Own::Restart(restart) => {
            state
                .reliable
                .lists
                .take_restart(restart.clone(), &state.membership.state, &settings)
        }
    };
    if let Err(error) = taken {
        state.reliable.unsaved = true;
        let _ = reply.send(Err(error.to_string()));
        return;
    }
    state.reliable.hand_over(&settings);
    match own {
        Own::Note(note) => {
            config.diary.write(
                Line::new("note_published")
                    .number("shift", note.payload().shift)
                    .number("peers", note.payload().seen.len() as u64),
            );
            push_each(
                swarm,
                state,
                None,
                vec![note.envelope().clone()],
                Vec::new(),
            );
        }
        Own::Restart(restart) => {
            config.diary.write(
                Line::new("restart_signed")
                    .number("restart", restart.number())
                    .number("shift", restart.payload().shift)
                    .number("peers", restart.payload().ranking.peers.len() as u64),
            );
            push_each(
                swarm,
                state,
                None,
                Vec::new(),
                vec![restart.envelope().clone()],
            );
        }
    }
    let _ = reply.send(Ok(()));
}

pub(super) struct NoteToPublish {
    pub(super) shift: u64,
    pub(super) list: [u8; 32],
    pub(super) seen: Vec<Seen>,
}

pub(super) fn publish_note(
    state: &mut LoopState,
    persist: &PersistHandle,
    commit: &mpsc::UnboundedSender<LocalMutationCommit>,
    note: NoteToPublish,
    reply: oneshot::Sender<Result<(), String>>,
) {
    let me = state.local_owc_id;
    let NoteToPublish {
        shift,
        list,
        mut seen,
    } = note;
    if state.reliable.saving.is_some() || state.reliable.lists.holds_note_from(shift, &me) {
        let _ = reply.send(Err(
            "this peer already published its note for that shift".to_owned()
        ));
        return;
    }
    seen.retain(|line| member_of(&state.membership, &line.peer) == Some(*line.member));
    seen.sort_by_key(|line| line.peer);
    seen.dedup_by(|a, b| a.peer == b.peer);
    let payload = NotePayload {
        network_id: ByteArray::from(state.membership.state.network_id()),
        restart: state.reliable.lists.restart_number(),
        shift,
        watcher: ByteArray::from(me),
        list: ByteArray::from(list),
        seen,
    };
    match SignedNote::sign(payload, state.herald.key()) {
        Ok(note) => save_own(state, persist, commit, Own::Note(note), reply),
        Err(error) => {
            let _ = reply.send(Err(error.to_string()));
        }
    }
}

fn is_owner(state: &LoopState) -> Result<(), String> {
    if state
        .membership
        .state
        .role_of(&state.membership.local_member_id())
        == MemberRole::Owner
    {
        Ok(())
    } else {
        Err("only an owner can restart the list".to_owned())
    }
}

pub(super) fn restart_peers(state: &LoopState) -> Result<Vec<[u8; 32]>, String> {
    is_owner(state)?;
    let me = state.local_owc_id;
    Ok(state
        .membership
        .announcements
        .iter()
        .map(|announcement| announcement.peer_id())
        .filter(|peer| *peer != me)
        .collect())
}

pub(super) fn sign_restart(
    state: &mut LoopState,
    persist: &PersistHandle,
    commit: &mpsc::UnboundedSender<LocalMutationCommit>,
    answered: &[[u8; 32]],
    reply: oneshot::Sender<Result<(), String>>,
) {
    if let Err(error) = is_owner(state) {
        let _ = reply.send(Err(error));
        return;
    }
    if state.reliable.saving.is_some() {
        let _ = reply.send(Err("this peer is still saving what it signed".to_owned()));
        return;
    }
    let key: MemberKey = state.membership.member_key.clone();
    let settings = settings(state);
    let shift = settings.shift_at(unix_millis());
    let me = state.local_owc_id;
    let held = state
        .reliable
        .lists
        .in_force()
        .map(|in_force| in_force.ranking.clone());
    let mut peers: Vec<Ranked> = Vec::new();
    for peer in std::iter::once(&me).chain(answered) {
        if peers.iter().any(|ranked| *ranked.peer == *peer) {
            continue;
        }
        let Some(announcement) = state.membership.announcements.get(peer) else {
            continue;
        };
        let Some(member) = member_of(&state.membership, peer) else {
            continue;
        };
        let place = held.as_ref().and_then(|held| held.get(peer));
        peers.push(Ranked {
            peer: ByteArray::from(*peer),
            member: ByteArray::from(member),
            long: place.map_or(0, |place| place.long),
            short: place.map_or(0, |place| place.short),
            bandwidth: announcement
                .payload()
                .offer
                .bandwidth_bytes_per_day
                .unwrap_or(0),
            open: announcement.payload().reach == "open",
        });
    }
    if peers.first().is_none_or(|first| *first.peer != me) {
        let _ = reply.send(Err(
            "this peer has not announced itself yet, so it cannot sign a restart list".to_owned(),
        ));
        return;
    }
    let own = peers.remove(0);
    let ranking = restart_ranking(state.reliable.lists.restart_number() + 1, own, peers);
    let signed = SignedRestart::sign(
        RestartPayload {
            network_id: ByteArray::from(state.membership.state.network_id()),
            shift,
            signed_by: ByteArray::from(key.public()),
            ranking,
        },
        &key,
    );
    match signed {
        Ok(restart) => save_own(state, persist, commit, Own::Restart(restart), reply),
        Err(error) => {
            let _ = reply.send(Err(error.to_string()));
        }
    }
}

fn list_wanted(state: &LoopState) -> Option<ListMark> {
    let named: Vec<_> = voices(state)
        .into_iter()
        .map(|(held, member)| {
            (
                member,
                state.reliable.marks.get(&held).and_then(|named| named.list),
            )
        })
        .collect();
    state.reliable.lists.list_to_take(named)
}

fn ask_list(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    offered: Option<(PeerId, ListMark)>,
) {
    let asking = state
        .membership
        .pending_state_ops
        .values()
        .any(|pending| matches!(pending.op, PendingStateOp::Base { .. }));
    if asking {
        return;
    }
    let asked = if state.reliable.lists.has_base() {
        list_wanted(state).and_then(|mark| {
            voices(state)
                .into_iter()
                .map(|(peer, _)| peer)
                .find(|peer| {
                    !state.reliable.failed.contains(&(*peer, mark))
                        && state
                            .reliable
                            .marks
                            .get(peer)
                            .and_then(|named| named.list)
                            .is_some_and(|(named, _)| named == mark)
                })
                .map(|peer| (peer, mark))
        })
    } else {
        first_list_offered(state, offered)
    };
    let Some((peer, mark)) = asked else {
        return;
    };
    send_state_request(
        swarm,
        state,
        peer,
        StateRequest::base(mark),
        PendingStateOp::Base { peer, mark },
        0,
    );
}

fn first_list_offered(
    state: &LoopState,
    offered: Option<(PeerId, ListMark)>,
) -> Option<(PeerId, ListMark)> {
    let restart = state.reliable.lists.restart_number();
    offered
        .into_iter()
        .chain(voices(state).into_iter().filter_map(|(peer, _)| {
            let (mark, _) = state.reliable.marks.get(&peer)?.list?;
            Some((peer, mark))
        }))
        .filter(|(_, mark)| mark.restart == restart)
        .find(|offer| !state.reliable.failed.contains(offer))
        .or(offered)
}

pub(super) fn hear(state: &mut LoopState, peer: PeerId, summary: &StateSummary) {
    if state.voices().contains(&peer) {
        state.reliable.marks.insert(
            peer,
            Named {
                list: summary.list.map(|mark| (mark, summary.list_made)),
                fixed: summary
                    .fixed
                    .iter()
                    .take(MOST_FIXED_LISTS_NAMED)
                    .copied()
                    .collect(),
            },
        );
    }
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
    advance(state);
    hear(state, peer, summary);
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
    let to_take = if state.reliable.lists.has_base() {
        list_wanted(state)
    } else {
        Some(mark)
    };
    if to_take == Some(mark) {
        ask_list(swarm, state, Some((peer, mark)));
        return;
    }
    ask_next_fixed(swarm, state);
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

pub(super) fn answer_base(state: &LoopState, wanted: Option<&ListMark>) -> StateResponse {
    StateResponse::base(wanted.and_then(|mark| {
        let lists = &state.reliable.lists;
        Some(HandedBase {
            shift: mark.shift,
            ranking: lists.fixed_ranking(mark)?.clone(),
            made: lists.fixed_made(mark)?,
        })
    }))
}

pub(super) fn compare_notes(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, peer: PeerId) {
    let mut request = StateRequest::note_ids();
    request.offered_notes = state.reliable.lists.note_ids();
    send_state_request(
        swarm,
        state,
        peer,
        request,
        PendingStateOp::NoteIds { peer },
        0,
    );
}

pub(super) fn ask_note_ids(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, peer: PeerId) {
    send_state_request(
        swarm,
        state,
        peer,
        StateRequest::note_ids(),
        PendingStateOp::NoteIds { peer },
        0,
    );
}

fn ask_next_fixed(swarm: &mut Swarm<Behaviour>, state: &mut LoopState) {
    let asking = state
        .membership
        .pending_state_ops
        .values()
        .any(|pending| matches!(pending.op, PendingStateOp::Fixed { .. }));
    if asking {
        return;
    }
    let voices = voices(state);
    let named: Vec<([u8; 32], &[ListMark])> = voices
        .iter()
        .map(|(peer, member)| {
            (
                *member,
                state
                    .reliable
                    .marks
                    .get(peer)
                    .map_or(&[][..], |named| named.fixed.as_slice()),
            )
        })
        .collect();
    let asked = state
        .reliable
        .lists
        .fixed_to_take(named)
        .into_iter()
        .find_map(|mark| {
            voices
                .iter()
                .map(|(peer, _)| *peer)
                .find(|peer| {
                    !state.reliable.failed.contains(&(*peer, mark))
                        && state
                            .reliable
                            .marks
                            .get(peer)
                            .is_some_and(|named| named.fixed.contains(&mark))
                })
                .map(|peer| (peer, mark))
        });
    let Some((peer, mark)) = asked else {
        return;
    };
    send_state_request(
        swarm,
        state,
        peer,
        StateRequest::base(mark),
        PendingStateOp::Fixed { peer, mark },
        0,
    );
}

pub(super) fn on_fixed(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer: PeerId,
    mark: ListMark,
    fixed: Option<HandedBase>,
) -> Option<String> {
    let problem = take_fixed(state, mark, fixed);
    if problem.is_some() {
        state.reliable.failed.insert((peer, mark));
    }
    ask_next_fixed(swarm, state);
    problem
}

fn take_fixed(state: &mut LoopState, mark: ListMark, fixed: Option<HandedBase>) -> Option<String> {
    let Some(fixed) = fixed else {
        return Some("no fixed list was handed".to_owned());
    };
    let settings = advance(state);
    if fixed.shift != mark.shift {
        return Some("the handed fixed list is not for the shift asked for".to_owned());
    }
    if let Err(error) = state
        .reliable
        .lists
        .take_fixed(&mark, fixed.ranking, &settings)
    {
        return Some(error.to_string());
    }
    state.reliable.hand_over(&settings);
    state.reliable.unsaved = true;
    None
}

pub(super) fn ask_failed(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, op: &PendingStateOp) {
    match *op {
        PendingStateOp::Fixed { peer, mark } => {
            state.reliable.failed.insert((peer, mark));
            ask_next_fixed(swarm, state);
        }
        PendingStateOp::Base { peer, mark } => list_failed(swarm, state, peer, mark),
        _ => {}
    }
}

fn list_failed(swarm: &mut Swarm<Behaviour>, state: &mut LoopState, peer: PeerId, mark: ListMark) {
    state.reliable.failed.insert((peer, mark));
    ask_list(swarm, state, None);
}

pub(super) fn on_note_ids(
    swarm: &mut Swarm<Behaviour>,
    state: &mut LoopState,
    peer: PeerId,
    ids: &[NoteId],
) {
    let settings = advance(state);
    let wanted = state.reliable.lists.wanted(ids, &settings);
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
    wanted: ListMark,
    base: Option<HandedBase>,
) -> Option<String> {
    let settings = advance(state);
    if state.reliable.lists.has_base() && list_wanted(state) != Some(wanted) {
        ask_list(swarm, state, None);
        return None;
    }
    let Some(base) = base else {
        list_failed(swarm, state, peer, wanted);
        return Some("no list was handed".to_owned());
    };
    if let Err(error) =
        state
            .reliable
            .lists
            .take_base(&wanted, base.shift, base.made, base.ranking, &settings)
    {
        list_failed(swarm, state, peer, wanted);
        return Some(error.to_string());
    }
    state.reliable.hand_over(&settings);
    state.reliable.unsaved = true;
    config.diary.write(
        Line::new("list_handed")
            .text("peer", super::diary::peer_text(&peer))
            .number("restart", wanted.restart)
            .number("shift", wanted.shift)
            .text("fingerprint", format_id(&wanted.fingerprint)),
    );
    ask_note_ids(swarm, state, peer);
    ask_next_fixed(swarm, state);
    None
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

pub(super) fn failed_there(state: &mut LoopState, waiter: u64) {
    if let Some((_, _, reply)) = state.reliable.there.remove(&waiter) {
        let _ = reply.send(There::default());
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
        let peers = self
            .ask_loop(|reply| Command::RestartPeers { reply })
            .await??;
        let answered: Vec<[u8; 32]> = stream::iter(peers)
            .map(|peer| async move { (peer, check(self, peer).await) })
            .buffer_unordered(MOST_RESTART_CHECKS_AT_ONCE)
            .filter_map(|(peer, there)| async move { there.answered.then_some(peer) })
            .collect()
            .await;
        self.ask_loop(|reply| Command::SignRestart { answered, reply })
            .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_voices_said_is_kept_until_the_clock_moves_to_another_shift() {
        let mut keeper = Keeper {
            marks_shift: 7,
            ..Keeper::default()
        };
        let said = |keeper: &mut Keeper| {
            let peer = PeerId::random();
            keeper.marks.insert(
                peer,
                Named {
                    list: None,
                    fixed: Vec::new(),
                },
            );
            keeper.failed.insert((
                peer,
                ListMark {
                    restart: 0,
                    shift: 7,
                    fingerprint: ByteArray::from([0; 32]),
                },
            ));
        };
        said(&mut keeper);
        keeper.count_for(7);
        assert_eq!((keeper.marks.len(), keeper.failed.len()), (1, 1));
        said(&mut keeper);
        keeper.count_for(7);
        assert_eq!((keeper.marks.len(), keeper.failed.len()), (2, 2));
        keeper.count_for(8);
        assert!(keeper.marks.is_empty());
        assert!(keeper.failed.is_empty());
    }
}

#[cfg(test)]
mod shelf_tests {
    use super::*;
    use owc_catalogue::Settings;
    use owc_catalogue::disk::PretendDisk;
    use owc_catalogue::peer::PeerShelf;

    #[test]
    fn the_first_peer_starts_without_lists_from_before_the_network() {
        let settings = ListSettings::default();
        let me = [1; 32];
        let mut lists = Lists::first(me, [2; 32], 10);
        lists.advance(10, &settings);
        let mut shelf = PeerShelf::new(me, 1, Settings::default(), crate::MAX_WORK_BODY_BYTES);
        shelf
            .update(
                0,
                Held::from(&lists).for_shelf(&lists, &settings),
                false,
                || Ok(PretendDisk::new()),
            )
            .unwrap();
        assert!(shelf.librarian().unwrap().is_ready(0));
        for tick in 1..=110 {
            assert!(shelf.tick(tick * 100).unwrap().is_empty());
        }
        assert!(shelf.librarian().unwrap().is_active());
        lists.advance(11, &settings);
        assert!(!lists.in_force().unwrap().fixed);
        let held = Held::from(&lists).for_shelf(&lists, &settings);
        assert_eq!(held.fixed.len(), 1);
    }
}
