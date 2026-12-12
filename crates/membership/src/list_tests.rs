use std::collections::{BTreeMap, BTreeSet};

use minicbor::bytes::ByteArray;

use crate::keys::{MemberKey, PeerKey};
use crate::list::{
    Counted, MAX_LIST_PEERS, Ranked, Ranking, Seen, WHOLE, librarians, reliable_count,
    restart_ranking, two_thirds, watchers,
};
use crate::lists::{KEPT_SHIFTS, ListMark, Lists, NoteId, Taken};
use crate::note::{NotePayload, RestartPayload, SignedNote, SignedRestart};
use crate::state::{NetworkState, RecordChange};
use crate::types::{ListSettings, NetworkSettings, SignedMemberApproval, SignedNetworkRecord};

fn id(byte: u8) -> [u8; 32] {
    [byte; 32]
}

fn ranked(peer: [u8; 32], member: [u8; 32], long: u32, open: bool, bandwidth: u64) -> Ranked {
    Ranked {
        peer: ByteArray::from(peer),
        member: ByteArray::from(member),
        long,
        short: long,
        bandwidth,
        open,
    }
}

fn seen(peer: [u8; 32], online: u32, open: bool) -> Seen {
    Seen {
        peer: ByteArray::from(peer),
        member: ByteArray::from(peer),
        online,
        bandwidth: 0,
        open,
    }
}

fn settings() -> ListSettings {
    ListSettings {
        shift_secs: 60,
        long_period_secs: 600,
        short_period_secs: 300,
        ..ListSettings::default()
    }
}

#[test]
fn a_third_of_the_ranking_is_reliable_and_never_fewer_than_three_where_there_are_three() {
    let counts: Vec<usize> = [1, 2, 3, 4, 10, 11, 30]
        .iter()
        .map(|ranked| reliable_count(*ranked, 3))
        .collect();
    assert_eq!(counts, vec![1, 2, 3, 3, 3, 3, 10]);
}

#[test]
fn two_thirds_of_the_watchers_is_two_of_three_and_five_of_seven() {
    let cases = [
        (0, 0, false),
        (1, 1, true),
        (1, 2, false),
        (2, 2, true),
        (1, 3, false),
        (2, 3, true),
        (4, 7, false),
        (5, 7, true),
    ];
    for (notes, watchers, expected) in cases {
        assert_eq!(
            two_thirds(notes, watchers),
            expected,
            "{notes} of {watchers}"
        );
    }
}

#[test]
fn a_shifts_watchers_take_no_more_than_two_peers_of_one_member_while_other_members_have_reliable_peers()
 {
    let mut peers: Vec<Ranked> = (1..=8)
        .map(|byte| ranked(id(byte), id(0xAA), WHOLE, true, 0))
        .collect();
    peers.extend((9..=14).map(|byte| ranked(id(byte), id(byte), WHOLE, true, 0)));
    let reliable: Vec<&Ranked> = peers.iter().collect();
    let members: BTreeMap<[u8; 32], [u8; 32]> = peers
        .iter()
        .map(|peer| (*peer.peer, *peer.member))
        .collect();
    for shift in 0..50 {
        let drawn = watchers(shift, &reliable, 7);
        let of_one = drawn
            .iter()
            .filter(|watcher| members[*watcher] == id(0xAA))
            .count();
        assert_eq!(drawn.len(), 7, "shift {shift}");
        assert!(of_one <= 2, "shift {shift}");
    }
}

#[test]
fn a_shifts_watchers_give_way_to_one_members_peers_when_too_few_members_have_reliable_peers() {
    let peers: Vec<Ranked> = (1..=5)
        .map(|byte| ranked(id(byte), id(0xAA), WHOLE, true, 0))
        .chain([ranked(id(6), id(6), WHOLE, true, 0)])
        .collect();
    let reliable: Vec<&Ranked> = peers.iter().collect();
    assert_eq!(watchers(9, &reliable, 7).len(), 6);
    assert_eq!(watchers(9, &reliable, 4).len(), 4);
}

#[test]
fn another_shift_draws_other_watchers() {
    let peers: Vec<Ranked> = (1..=21)
        .map(|byte| ranked(id(byte), id(byte), WHOLE, true, 0))
        .collect();
    let reliable: Vec<&Ranked> = peers.iter().collect();
    let drawn: BTreeSet<Vec<[u8; 32]>> = (0..10)
        .map(|shift| {
            let mut drawn = watchers(shift, &reliable, 7);
            drawn.sort();
            drawn
        })
        .collect();
    assert_eq!(drawn.len(), 10);
}

fn note_of(watcher: [u8; 32], seen: &[Seen]) -> Counted<'_> {
    Counted { watcher, seen }
}

fn three_at_nothing() -> Ranking {
    Ranking {
        restart: 0,
        peers: (1..=3)
            .map(|byte| ranked(id(byte), id(byte), 0, true, 0))
            .collect(),
    }
}

#[test]
fn one_watcher_that_lies_cannot_move_a_peers_time_online_past_what_the_honest_ones_saw() {
    let before = three_at_nothing();
    let watchers = [id(1), id(2), id(3)];
    let honest = [seen(id(9), WHOLE / 2, true)];
    let high = [seen(id(9), WHOLE, true)];
    let low = [seen(id(9), 1, true)];
    let with = |liar: &[Seen]| {
        before
            .next(
                &watchers,
                &[
                    note_of(id(1), &honest),
                    note_of(id(2), &honest),
                    note_of(id(3), liar),
                ],
                &settings(),
            )
            .get(&id(9))
            .cloned()
    };
    let target = with(&honest);
    assert!(target.is_some());
    assert_eq!(with(&high), target);
    assert_eq!(with(&low), target);
}

#[test]
fn one_dishonest_watcher_of_seven_can_neither_add_a_peer_nor_change_a_peers_member() {
    let before = Ranking {
        restart: 0,
        peers: (1..=7)
            .map(|byte| ranked(id(byte), id(byte), WHOLE / 2, true, 0))
            .collect(),
    };
    let watchers: Vec<[u8; 32]> = (1..=7).map(id).collect();
    let honest: Vec<Vec<Seen>> = (1..=7u8)
        .map(|watcher| {
            (1..=7u8)
                .filter(|peer| *peer != watcher)
                .map(|peer| seen(id(peer), WHOLE, true))
                .collect()
        })
        .collect();
    let mut liar: Vec<Seen> = honest[6]
        .iter()
        .map(|line| Seen {
            member: ByteArray::from(id(0xEE)),
            ..line.clone()
        })
        .collect();
    liar.extend((100..=199).map(|peer| seen(id(peer), WHOLE, true)));
    let counted: Vec<Counted<'_>> = watchers
        .iter()
        .zip(&honest[..6])
        .map(|(watcher, seen)| note_of(*watcher, seen))
        .chain([note_of(id(7), &liar)])
        .collect();
    let after = before.next(&watchers, &counted, &settings());
    let ranked: Vec<([u8; 32], [u8; 32])> = after
        .peers
        .iter()
        .map(|ranked| (*ranked.peer, *ranked.member))
        .collect();
    let expected: Vec<([u8; 32], [u8; 32])> = watchers
        .iter()
        .map(|watcher| (*watcher, *watcher))
        .collect();
    assert_eq!(ranked, expected);
}

fn named(peer: [u8; 32], member: [u8; 32]) -> Seen {
    Seen {
        member: ByteArray::from(member),
        ..seen(peer, WHOLE, true)
    }
}

#[test]
fn a_peer_is_ranked_only_where_more_than_half_of_the_notes_name_the_same_member_for_it() {
    let before = Ranking {
        restart: 0,
        peers: (1..=4)
            .map(|byte| ranked(id(byte), id(byte), 0, true, 0))
            .collect(),
    };
    let watchers: Vec<[u8; 32]> = (1..=4).map(id).collect();
    let notes: Vec<Vec<Seen>> = vec![
        vec![
            named(id(8), id(0xB8)),
            named(id(9), id(0xB9)),
            named(id(10), id(0xBA)),
        ],
        vec![
            named(id(8), id(0xB8)),
            named(id(9), id(0xB9)),
            named(id(10), id(0xBA)),
        ],
        vec![named(id(8), id(0xB8)), named(id(9), id(0xC9))],
        vec![named(id(8), id(0xC8)), named(id(9), id(0xC9))],
    ];
    let counted: Vec<Counted<'_>> = watchers
        .iter()
        .zip(&notes)
        .map(|(watcher, seen)| note_of(*watcher, seen))
        .collect();
    let after = before.next(&watchers, &counted, &settings());
    assert_eq!(*after.get(&id(8)).unwrap().member, id(0xB8));
    assert!(after.get(&id(9)).is_none());
    assert!(after.get(&id(10)).is_none());
}

#[test]
fn a_line_that_names_another_member_than_most_counts_as_not_seeing_the_peer() {
    let before = Ranking {
        restart: 0,
        peers: (1..=3)
            .map(|byte| ranked(id(byte), id(byte), 0, true, 0))
            .collect(),
    };
    let watchers: Vec<[u8; 32]> = (1..=3).map(id).collect();
    let line = |member: u8, open: bool, bandwidth: u64| Seen {
        bandwidth,
        open,
        ..named(id(8), id(member))
    };
    let notes: Vec<Vec<Seen>> = vec![
        vec![line(0xB8, true, 100)],
        vec![line(0xB8, false, 0)],
        vec![line(0xC8, true, 1000)],
    ];
    let counted: Vec<Counted<'_>> = watchers
        .iter()
        .zip(&notes)
        .map(|(watcher, seen)| note_of(*watcher, seen))
        .collect();
    let after = before.next(&watchers, &counted, &settings());
    let ranked = after.get(&id(8)).unwrap();
    assert!(!ranked.open);
    assert_eq!(ranked.bandwidth, 0);
}

#[test]
fn a_lone_watcher_keeps_its_place_and_a_peer_that_answered_no_check_is_not_ranked() {
    let before = Ranking {
        restart: 0,
        peers: vec![
            ranked(id(1), id(1), WHOLE / 2, true, 0),
            ranked(id(2), id(2), WHOLE / 2, true, 0),
        ],
    };
    let silent = [seen(id(2), 0, true)];
    let after = before.next(&[id(1)], &[note_of(id(1), &silent)], &settings());
    assert!(after.get(&id(2)).is_none());
    assert!(after.get(&id(1)).expect("the lone watcher stays").long > WHOLE / 2);
}

#[test]
fn a_watcher_that_the_other_watchers_notes_do_not_speak_of_is_not_ranked() {
    let before = three_at_nothing();
    let watchers = [id(1), id(2)];
    let first = [seen(id(3), WHOLE, true)];
    let second = [seen(id(1), WHOLE, true), seen(id(3), WHOLE, true)];
    let after = before.next(
        &watchers,
        &[note_of(id(1), &first), note_of(id(2), &second)],
        &settings(),
    );
    assert!(after.get(&id(1)).is_some());
    assert!(after.get(&id(2)).is_none());
}

#[test]
fn a_peer_counts_as_open_only_when_more_than_half_of_the_notes_say_so() {
    let before = Ranking {
        restart: 0,
        peers: (1..=4)
            .map(|byte| ranked(id(byte), id(byte), 0, true, 0))
            .collect(),
    };
    let watchers: Vec<[u8; 32]> = (1..=4).map(id).collect();
    let open = [seen(id(9), WHOLE, true)];
    let closed = [seen(id(9), WHOLE, false)];
    let with = |opens: usize| {
        let counted: Vec<Counted<'_>> = (1..=4)
            .map(|byte| {
                note_of(
                    id(byte),
                    if usize::from(byte) <= opens {
                        &open
                    } else {
                        &closed
                    },
                )
            })
            .collect();
        before
            .next(&watchers, &counted, &settings())
            .get(&id(9))
            .unwrap()
            .open
    };
    assert!(!with(2));
    assert!(with(3));
}

#[test]
fn a_restart_list_keeps_the_signers_own_peer_and_names_no_more_than_a_list_may() {
    let own = ranked([0xFF; 32], [0xFF; 32], 0, true, 0);
    let others: Vec<Ranked> = (0..=MAX_LIST_PEERS as u32)
        .map(|number| {
            let mut peer = [0u8; 32];
            peer[..4].copy_from_slice(&number.to_be_bytes());
            ranked(peer, peer, WHOLE, true, 0)
        })
        .collect();
    let ranking = restart_ranking(1, own, others);
    assert_eq!(ranking.peers.len(), MAX_LIST_PEERS);
    assert!(ranking.get(&[0xFF; 32]).is_some());
    ranking.check().unwrap();
}

struct World {
    state: NetworkState,
    owner: MemberKey,
    keys: Vec<PeerKey>,
}

fn world(peers: u8) -> World {
    let owner = MemberKey::from_secret([0xA5; 32]);
    let genesis =
        SignedNetworkRecord::sign_genesis(NetworkSettings::default_for("list"), &owner).unwrap();
    let approval = SignedMemberApproval::sign(genesis.network_id(), owner.public(), 1, &owner);
    let state = NetworkState::from_genesis(genesis, approval).unwrap();
    let keys: Vec<PeerKey> = (1..=peers)
        .map(|byte| PeerKey::from_secret([byte; 32]))
        .collect();
    World { state, owner, keys }
}

impl World {
    fn ranking(&self) -> Ranking {
        let mut peers: Vec<Ranked> = self
            .keys
            .iter()
            .map(|key| ranked(key.public(), key.public(), WHOLE / 2, true, 0))
            .collect();
        peers.sort_by_key(|ranked| ranked.peer);
        Ranking { restart: 0, peers }
    }

    fn key_of(&self, peer: &[u8; 32]) -> &PeerKey {
        self.keys.iter().find(|key| key.public() == *peer).unwrap()
    }

    fn payload(&self, lists: &Lists, shift: u64, watcher: [u8; 32], online: u32) -> NotePayload {
        let mut seen_peers: Vec<Seen> = self
            .keys
            .iter()
            .filter(|key| key.public() != watcher)
            .map(|key| seen(key.public(), online, true))
            .collect();
        seen_peers.sort_by_key(|ranked| ranked.peer);
        NotePayload {
            network_id: ByteArray::from(self.state.network_id()),
            restart: lists.restart_number(),
            shift,
            watcher: ByteArray::from(watcher),
            list: ByteArray::from(lists.list_of(shift).unwrap()),
            seen: seen_peers,
        }
    }

    fn note(&self, lists: &Lists, shift: u64, watcher: [u8; 32], online: u32) -> SignedNote {
        SignedNote::sign(
            self.payload(lists, shift, watcher, online),
            self.key_of(&watcher),
        )
        .unwrap()
    }

    fn lists(&self, shift: u64) -> Lists {
        let mut lists = Lists::default();
        lists.advance(shift, &settings());
        let ranking = self.ranking();
        let mark = ListMark {
            restart: 0,
            shift,
            fingerprint: ByteArray::from(ranking.fingerprint()),
        };
        lists
            .take_base(&mark, shift, shift, ranking, &settings())
            .unwrap();
        lists
    }

    fn take(&self, lists: &mut Lists, note: SignedNote) -> Taken {
        lists.take_note(note, &self.state, &settings()).unwrap()
    }

    fn advance(&self, lists: &mut Lists, now: u64) {
        lists.advance(now, &settings());
    }

    fn restart(&self, number: u64, shift: u64) -> SignedRestart {
        let mut ranking = self.ranking();
        ranking.restart = number;
        SignedRestart::sign(
            RestartPayload {
                network_id: ByteArray::from(self.state.network_id()),
                shift,
                signed_by: ByteArray::from(self.owner.public()),
                ranking,
            },
            &self.owner,
        )
        .unwrap()
    }
}

fn mark_at(ranking: &Ranking, shift: u64) -> ListMark {
    ListMark {
        restart: ranking.restart,
        shift,
        fingerprint: ByteArray::from(ranking.fingerprint()),
    }
}

fn mark(lists: &Lists) -> ListMark {
    lists.in_force().unwrap().mark
}

#[test]
fn the_list_changes_only_with_notes_from_two_thirds_of_the_shifts_watchers() {
    let world = world(3);
    let mut lists = world.lists(10);
    let watchers = lists.watchers_of(10).unwrap().to_vec();
    assert_eq!(watchers.len(), 3);
    world.advance(&mut lists, 11);
    let before = mark(&lists);
    let first = world.note(&lists, 10, watchers[0], WHOLE);
    world.take(&mut lists, first);
    assert_eq!(*mark(&lists).fingerprint, *before.fingerprint);
    let second = world.note(&lists, 10, watchers[1], WHOLE);
    world.take(&mut lists, second);
    assert_ne!(*mark(&lists).fingerprint, *before.fingerprint);
}

#[test]
fn notes_that_speak_of_nobody_leave_the_list_in_force_and_it_reads_back() {
    let world = world(3);
    let mut lists = world.lists(10);
    let watchers = lists.watchers_of(10).unwrap().to_vec();
    world.advance(&mut lists, 11);
    let before = mark(&lists);
    for watcher in &watchers[..2] {
        let mut payload = world.payload(&lists, 10, *watcher, WHOLE);
        payload.seen.clear();
        let note = SignedNote::sign(payload, world.key_of(watcher)).unwrap();
        world.take(&mut lists, note);
    }
    assert_eq!(*mark(&lists).fingerprint, *before.fingerprint);
    let later = 10 + KEPT_SHIFTS + 2;
    world.advance(&mut lists, later);
    assert_eq!(lists.in_force().unwrap().ranking.peers.len(), 3);
    let again = Lists::from_bytes(&lists.to_bytes(), later, &world.state, &settings()).unwrap();
    assert_eq!(mark(&again), mark(&lists));
}

#[test]
fn the_same_notes_taken_in_two_different_orders_give_the_same_list() {
    let world = world(3);
    let mut first = world.lists(10);
    let mut second = world.lists(10);
    let watchers = first.watchers_of(10).unwrap().to_vec();
    world.advance(&mut first, 11);
    world.advance(&mut second, 11);
    let notes: Vec<SignedNote> = watchers
        .iter()
        .zip([WHOLE, WHOLE / 2, WHOLE / 4])
        .map(|(watcher, online)| world.note(&first, 10, *watcher, online))
        .collect();
    for note in &notes {
        world.take(&mut first, note.clone());
    }
    for note in notes.iter().rev() {
        world.take(&mut second, note.clone());
    }
    assert_eq!(mark(&first), mark(&second));
}

#[test]
fn two_different_notes_from_one_watcher_for_one_shift_both_do_not_count() {
    let world = world(3);
    let mut lists = world.lists(10);
    let watchers = lists.watchers_of(10).unwrap().to_vec();
    world.advance(&mut lists, 11);
    let before = mark(&lists);
    let honest = world.note(&lists, 10, watchers[0], WHOLE);
    let one = world.note(&lists, 10, watchers[1], WHOLE);
    let other = world.note(&lists, 10, watchers[1], WHOLE / 3);
    world.take(&mut lists, honest);
    world.take(&mut lists, one);
    assert_ne!(*mark(&lists).fingerprint, *before.fingerprint);
    world.take(&mut lists, other);
    assert_eq!(*mark(&lists).fingerprint, *before.fingerprint);
}

#[test]
fn two_peers_holding_the_same_two_notes_of_one_watcher_taken_in_either_order_compare_as_the_same() {
    let world = world(3);
    let mut first = world.lists(10);
    let watchers = first.watchers_of(10).unwrap().to_vec();
    world.advance(&mut first, 11);
    let mut second = first.clone();
    let one = world.note(&first, 10, watchers[1], WHOLE);
    let other = world.note(&first, 10, watchers[1], WHOLE / 3);
    world.take(&mut first, one.clone());
    world.take(&mut first, other.clone());
    world.take(&mut second, other);
    world.take(&mut second, one);
    assert_eq!(first.notes_fingerprint(), second.notes_fingerprint());
}

#[test]
fn a_note_that_names_another_list_does_not_count() {
    let world = world(3);
    let mut lists = world.lists(10);
    let watchers = lists.watchers_of(10).unwrap().to_vec();
    world.advance(&mut lists, 11);
    let before = mark(&lists);
    let named = world.note(&lists, 10, watchers[0], WHOLE);
    let mut elsewhere = world.payload(&lists, 10, watchers[1], WHOLE);
    elsewhere.list = ByteArray::from([0x55; 32]);
    let elsewhere = SignedNote::sign(elsewhere, world.key_of(&watchers[1])).unwrap();
    world.take(&mut lists, named);
    world.take(&mut lists, elsewhere);
    assert_eq!(*mark(&lists).fingerprint, *before.fingerprint);
}

#[test]
fn a_note_of_another_network_or_from_a_peer_that_is_not_a_watcher_is_refused() {
    let world = world(9);
    let mut lists = world.lists(10);
    let watchers = lists.watchers_of(10).unwrap().to_vec();
    world.advance(&mut lists, 11);
    let mut elsewhere = world.payload(&lists, 10, watchers[0], WHOLE);
    elsewhere.network_id = ByteArray::from([0x66; 32]);
    let elsewhere = SignedNote::sign(elsewhere, world.key_of(&watchers[0])).unwrap();
    let outsider = world
        .keys
        .iter()
        .map(PeerKey::public)
        .find(|peer| !watchers.contains(peer))
        .unwrap();
    let outsiders = world.note(&lists, 10, outsider, WHOLE);
    for note in [elsewhere, outsiders] {
        let refused = lists.take_note(note, &world.state, &settings());
        assert!(refused.is_err());
    }
    assert!(lists.note_ids().is_empty());
}

#[test]
fn a_note_or_a_restart_list_whose_signature_does_not_hold_is_refused() {
    let world = world(3);
    let lists = world.lists(10);
    let watcher = lists.watchers_of(10).unwrap()[0];
    let mut note = world.note(&lists, 10, watcher, WHOLE).envelope().clone();
    note.signature = ByteArray::from([0u8; 64]);
    assert!(SignedNote::from_envelope(note).is_err());
    let mut restart = world.restart(1, 10).envelope().clone();
    restart.signature = ByteArray::from([0u8; 64]);
    assert!(SignedRestart::from_envelope(restart).is_err());
}

#[test]
fn how_long_a_shift_lasts_cannot_be_changed() {
    let world = world(1);
    let mut settings = world
        .state
        .latest_record()
        .unwrap()
        .payload()
        .settings
        .clone();
    settings.list.shift_secs += 60;
    let change = world
        .state
        .build_next_record(RecordChange::Settings(settings), &world.owner);
    assert!(change.is_err());
}

#[test]
fn a_late_note_changes_the_list_until_the_next_shifts_notes_fix_it_and_then_changes_nothing() {
    let world = world(3);
    let mut early = world.lists(10);
    let watchers = early.watchers_of(10).unwrap().to_vec();
    world.advance(&mut early, 11);
    let notes: Vec<SignedNote> = watchers
        .iter()
        .zip([WHOLE, WHOLE, WHOLE / 4])
        .map(|(watcher, online)| world.note(&early, 10, *watcher, online))
        .collect();
    for note in &notes[..2] {
        world.take(&mut early, note.clone());
    }
    let mut late = world.lists(10);
    world.advance(&mut late, 11);
    for note in &notes[..2] {
        world.take(&mut late, note.clone());
    }
    let unfixed = mark(&late);
    assert!(!late.in_force().unwrap().fixed);
    world.take(&mut late, notes[2].clone());
    assert_eq!(mark(&late).shift, unfixed.shift);
    assert_ne!(*mark(&late).fingerprint, *unfixed.fingerprint);

    world.advance(&mut early, 12);
    let next_watchers = early.watchers_of(11).unwrap().to_vec();
    for watcher in &next_watchers[..2] {
        let note = world.note(&early, 11, *watcher, WHOLE);
        world.take(&mut early, note);
    }
    assert_eq!(early.last_fixed().unwrap().shift, 11);
    let fixed = mark(&early);
    world.take(&mut early, notes[2].clone());
    assert_eq!(mark(&early), fixed);
}

#[test]
fn a_peer_keeps_the_fixed_lists_of_the_last_few_shifts() {
    let world = world(3);
    let mut lists = world.lists(10);
    let mut fixed = Vec::new();
    for shift in 10..13 {
        world.advance(&mut lists, shift + 1);
        let watchers = lists.watchers_of(shift).unwrap().to_vec();
        for watcher in &watchers[..2] {
            let note = world.note(&lists, shift, *watcher, WHOLE);
            world.take(&mut lists, note);
        }
        fixed.push(lists.last_fixed().unwrap());
    }
    for mark in &fixed {
        assert!(lists.fixed_ranking(mark).is_some(), "{mark:?}");
    }
}

fn hand_fixed_lists(giver: &Lists, taker: &mut Lists) -> Vec<Result<(), String>> {
    let handed = taker.last_fixed().unwrap().shift;
    giver
        .fixed_lists()
        .iter()
        .rev()
        .filter(|mark| mark.shift < handed)
        .map(|mark| {
            taker
                .take_fixed(
                    mark,
                    giver.fixed_ranking(mark).unwrap().clone(),
                    &settings(),
                )
                .map_err(|error| error.to_string())
        })
        .collect()
}

#[test]
fn a_peer_that_takes_a_list_is_also_handed_the_fixed_lists_of_the_kept_shifts_before_it() {
    let world = world(3);
    let mut giver = world.lists(10);
    fix_shifts(&world, &mut giver, 10..15);
    let mut taker = Lists::default();
    taker.advance(15, &settings());
    let base = giver.last_fixed().unwrap();
    let ranking = giver.fixed_ranking(&base).unwrap().clone();
    taker
        .take_base(&base, base.shift, base.shift, ranking, &settings())
        .unwrap();
    let mut taker = Lists::from_bytes(&taker.to_bytes(), 15, &world.state, &settings()).unwrap();
    let earlier = giver.fixed_lists()[0];
    assert!(
        taker
            .take_fixed(&earlier, world.ranking(), &settings())
            .is_err()
    );
    assert!(
        hand_fixed_lists(&giver, &mut taker)
            .iter()
            .all(Result::is_ok)
    );
    assert_eq!(taker.fixed_lists(), giver.fixed_lists());
    let again = Lists::from_bytes(&taker.to_bytes(), 15, &world.state, &settings()).unwrap();
    assert_eq!(again.fixed_lists(), giver.fixed_lists());
}

#[test]
fn a_handed_fixed_list_that_the_notes_held_show_was_not_fixed_is_refused() {
    let world = world(3);
    let mut giver = world.lists(10);
    fix_shifts(&world, &mut giver, 10..15);
    let base = giver.last_fixed().unwrap();
    let mut own = world.ranking();
    own.peers[0].long -= 1;
    let mut taker = Lists::default();
    taker.advance(base.shift, &settings());
    taker
        .take_base(
            &mark_at(&own, base.shift - 2),
            base.shift - 2,
            base.shift - 2,
            own,
            &settings(),
        )
        .unwrap();
    for id in giver.note_ids() {
        if id.shift == base.shift - 1 {
            let note = giver.note(&id.fingerprint).unwrap().clone();
            world.take(&mut taker, note);
        }
    }
    let ranking = giver.fixed_ranking(&base).unwrap().clone();
    taker
        .take_base(&base, base.shift, base.shift, ranking, &settings())
        .unwrap();
    let true_mark = giver
        .fixed_lists()
        .into_iter()
        .find(|mark| mark.shift == base.shift - 1)
        .unwrap();
    let true_ranking = giver.fixed_ranking(&true_mark).unwrap().clone();
    let mut false_ranking = true_ranking.clone();
    for ranked in &mut false_ranking.peers {
        ranked.long = ranked.long.saturating_sub(1);
    }
    let false_mark = ListMark {
        fingerprint: ByteArray::from(false_ranking.fingerprint()),
        ..true_mark
    };
    assert!(
        taker
            .take_fixed(&false_mark, false_ranking.clone(), &settings())
            .is_err()
    );
    assert!(
        taker
            .take_fixed(&true_mark, false_ranking, &settings())
            .is_err()
    );
    assert!(
        taker
            .take_fixed(&true_mark, true_ranking, &settings())
            .is_ok()
    );
}

#[test]
fn two_different_notes_of_one_watcher_held_do_not_count_against_a_handed_fixed_list() {
    let world = world(3);
    let mut giver = world.lists(10);
    fix_shifts(&world, &mut giver, 10..15);
    let base = giver.last_fixed().unwrap();
    let mut own = world.ranking();
    own.peers[0].long -= 1;
    let mut taker = Lists::default();
    taker.advance(base.shift, &settings());
    taker
        .take_base(
            &mark_at(&own, base.shift - 2),
            base.shift - 2,
            base.shift - 2,
            own,
            &settings(),
        )
        .unwrap();
    let shift = base.shift - 1;
    let named = giver
        .fixed_lists()
        .into_iter()
        .find(|mark| mark.shift == shift)
        .unwrap();
    let mut handed = giver.fixed_ranking(&named).unwrap().clone();
    for ranked in &mut handed.peers {
        ranked.long = ranked.long.saturating_sub(1);
    }
    let watchers = watchers(shift, &handed.reliable(&settings()), settings().watchers);
    assert_eq!(watchers.len(), 3);
    let note = |watcher: [u8; 32], online: u32| {
        let mut payload = world.payload(&taker, shift, watcher, online);
        payload.list = named.fingerprint;
        SignedNote::sign(payload, world.key_of(&watcher)).unwrap()
    };
    let notes = [
        note(watchers[0], WHOLE),
        note(watchers[0], WHOLE / 3),
        note(watchers[1], WHOLE),
    ];
    for one in notes {
        world.take(&mut taker, one);
    }
    let ranking = giver.fixed_ranking(&base).unwrap().clone();
    taker
        .take_base(&base, base.shift, base.shift, ranking, &settings())
        .unwrap();
    taker
        .take_fixed(&mark_at(&handed, shift), handed, &settings())
        .unwrap();
}

#[test]
fn a_handed_list_or_fixed_list_from_before_the_restart_list_held_is_refused() {
    let world = world(3);
    let mut lists = world.lists(9);
    world.advance(&mut lists, 13);
    lists
        .take_restart(world.restart(1, 11), &world.state, &settings())
        .unwrap();
    let ranking = world.restart(1, 11).payload().ranking.clone();
    let at = |shift: u64| ListMark {
        restart: 1,
        shift,
        fingerprint: ByteArray::from(ranking.fingerprint()),
    };
    assert!(
        lists
            .take_base(&at(10), 10, 10, ranking.clone(), &settings())
            .is_err()
    );
    lists
        .take_base(&at(12), 12, 12, ranking.clone(), &settings())
        .unwrap();
    assert!(lists.take_fixed(&at(10), ranking, &settings()).is_err());
    assert!(Lists::from_bytes(&lists.to_bytes(), 13, &world.state, &settings()).is_ok());
}

#[test]
fn a_restart_list_replaces_every_list_before_it_even_from_an_earlier_shift() {
    let world = world(3);
    let mut lists = world.lists(100);
    let before = mark(&lists);
    let mut ranking = world.ranking();
    ranking.restart = 1;
    ranking.peers.truncate(1);
    let restart = SignedRestart::sign(
        RestartPayload {
            network_id: ByteArray::from(world.state.network_id()),
            shift: 99,
            signed_by: ByteArray::from(world.owner.public()),
            ranking,
        },
        &world.owner,
    )
    .unwrap();
    lists
        .take_restart(restart, &world.state, &settings())
        .unwrap();
    assert_eq!(mark(&lists).restart, 1);
    assert_eq!(lists.in_force().unwrap().ranking.peers.len(), 1);
    assert_eq!(lists.agrees(&before), None);
}

fn fix_shifts(world: &World, lists: &mut Lists, shifts: std::ops::Range<u64>) {
    for shift in shifts {
        world.advance(lists, shift + 1);
        let watchers = lists.watchers_of(shift).unwrap().to_vec();
        for watcher in &watchers[..2] {
            let note = world.note(lists, shift, *watcher, WHOLE);
            world.take(lists, note);
        }
    }
}

#[test]
fn a_restart_list_from_an_earlier_shift_drops_the_fixed_lists_before_it_and_reads_back() {
    let world = world(3);
    let mut lists = world.lists(10);
    fix_shifts(&world, &mut lists, 10..13);
    lists
        .take_restart(world.restart(1, 11), &world.state, &settings())
        .unwrap();
    assert!(lists.fixed_lists().iter().all(|mark| mark.restart == 1));
    let again = Lists::from_bytes(&lists.to_bytes(), 13, &world.state, &settings()).unwrap();
    assert_eq!(mark(&again), mark(&lists));
}

#[derive(minicbor::Encode)]
#[cbor(map)]
struct SavedByHand {
    #[n(0)]
    shift: u64,
    #[n(1)]
    ranking: Option<Ranking>,
    #[n(2)]
    restart: Option<crate::types::SignedEnvelope>,
    #[n(3)]
    notes: Vec<crate::types::SignedEnvelope>,
    #[n(4)]
    fixed: Vec<KeptByHand>,
    #[n(5)]
    made: u64,
}

#[derive(minicbor::Encode)]
#[cbor(map)]
struct KeptByHand {
    #[n(0)]
    shift: u64,
    #[n(1)]
    ranking: Ranking,
}

#[test]
fn a_saved_file_is_read_only_with_one_kept_list_for_each_shift_in_order_and_none_from_before_its_restart_list()
 {
    let world = world(3);
    let restart = world.restart(1, 11);
    let after = restart.payload().ranking.clone();
    let read = |shift: u64, fixed: Vec<KeptByHand>| {
        let bytes = crate::types::encode_cbor(&SavedByHand {
            shift,
            ranking: Some(after.clone()),
            restart: Some(restart.envelope().clone()),
            notes: Vec::new(),
            fixed,
            made: shift,
        });
        Lists::from_bytes(&bytes, 13, &world.state, &settings())
    };
    let kept = |restart: u64, shift: u64| KeptByHand {
        shift,
        ranking: Ranking {
            restart,
            ..world.ranking()
        },
    };
    assert!(read(12, Vec::new()).is_ok());
    assert!(read(10, Vec::new()).is_err());
    assert!(read(12, vec![kept(1, 11)]).is_ok());
    assert!(read(12, vec![kept(0, 11)]).is_err());
    assert!(read(12, vec![kept(1, 10)]).is_err());
    assert!(read(13, vec![kept(1, 11), kept(1, 12)]).is_ok());
    assert!(read(13, vec![kept(1, 12), kept(1, 11)]).is_err());
    assert!(read(13, vec![kept(1, 11), kept(1, 11)]).is_err());
}

#[test]
fn a_restart_list_signed_by_someone_who_is_not_an_owner_is_refused() {
    let world = world(3);
    let mut lists = world.lists(100);
    let stranger = MemberKey::from_secret([0x77; 32]);
    let mut ranking = world.ranking();
    ranking.restart = 1;
    let restart = SignedRestart::sign(
        RestartPayload {
            network_id: ByteArray::from(world.state.network_id()),
            shift: 100,
            signed_by: ByteArray::from(stranger.public()),
            ranking,
        },
        &stranger,
    )
    .unwrap();
    assert!(
        lists
            .take_restart(restart, &world.state, &settings())
            .is_err()
    );
}

#[test]
fn a_note_made_before_a_restart_does_not_cancel_the_same_watchers_note_after_it() {
    let world = world(3);
    let mut lists = world.lists(10);
    let old_note = world.note(&lists, 10, lists.watchers_of(10).unwrap()[0], WHOLE);
    lists
        .take_restart(world.restart(1, 10), &world.state, &settings())
        .unwrap();
    world.advance(&mut lists, 11);
    let before = mark(&lists);
    let watchers = lists.watchers_of(10).unwrap().to_vec();
    assert!(
        lists
            .take_note(old_note, &world.state, &settings())
            .is_err()
    );
    for watcher in &watchers[..2] {
        let note = world.note(&lists, 10, *watcher, WHOLE);
        world.take(&mut lists, note);
    }
    assert_ne!(*mark(&lists).fingerprint, *before.fingerprint);
}

#[test]
fn a_peer_started_again_holds_the_notes_it_held_and_checks_them() {
    let world = world(3);
    let mut lists = world.lists(10);
    let watchers = lists.watchers_of(10).unwrap().to_vec();
    world.advance(&mut lists, 11);
    let note = world.note(&lists, 10, watchers[0], WHOLE);
    world.take(&mut lists, note);
    let bytes = lists.to_bytes();
    let again = Lists::from_bytes(&bytes, 11, &world.state, &settings()).unwrap();
    assert!(again.holds_note_from(10, &watchers[0]));
    assert_eq!(mark(&again), mark(&lists));
    let elsewhere = self::world(3);
    let mut other = elsewhere.state.clone();
    let genesis = SignedNetworkRecord::sign_genesis(
        NetworkSettings::default_for("another"),
        &elsewhere.owner,
    )
    .unwrap();
    let approval = SignedMemberApproval::sign(
        genesis.network_id(),
        elsewhere.owner.public(),
        1,
        &elsewhere.owner,
    );
    other = NetworkState::from_genesis(genesis, approval).unwrap_or(other);
    let checked = Lists::from_bytes(&bytes, 11, &other, &settings()).unwrap();
    assert!(!checked.holds_note_from(10, &watchers[0]));
}

#[test]
fn a_saved_list_for_a_shift_the_clock_has_not_reached_is_not_read() {
    let world = world(3);
    let lists = world.lists(10);
    let bytes = lists.to_bytes();
    assert!(Lists::from_bytes(&bytes, 8, &world.state, &settings()).is_err());
    assert!(Lists::from_bytes(&bytes, 9, &world.state, &settings()).is_ok());
}

#[test]
fn a_peer_away_for_a_long_time_holds_no_more_than_the_shifts_it_keeps() {
    let world = world(3);
    let mut lists = world.lists(10);
    let watcher = lists.watchers_of(10).unwrap()[0];
    world.advance(&mut lists, 11);
    let note = world.note(&lists, 10, watcher, WHOLE);
    world.take(&mut lists, note);
    let bytes = lists.to_bytes();
    let now = 10 + 100_000_000;
    let away = Lists::from_bytes(&bytes, now, &world.state, &settings()).unwrap();
    assert_eq!(away.watchers_of(now - KEPT_SHIFTS - 1), None);
    assert!(away.watchers_of(now - KEPT_SHIFTS).is_some());
    assert_eq!(away.in_force().unwrap().mark.shift, now);
}

#[test]
fn a_handed_list_is_taken_only_when_it_is_the_one_asked_for_and_the_clock_has_reached_it() {
    let world = world(3);
    let mut lists = world.lists(10);
    let ranking = three_at_nothing();
    let mark_at = |shift| ListMark {
        restart: 0,
        shift,
        fingerprint: ByteArray::from(ranking.fingerprint()),
    };
    let other = ListMark {
        fingerprint: ByteArray::from([0x55; 32]),
        ..mark_at(10)
    };
    let take = |lists: &mut Lists, mark: &ListMark, shift| {
        lists.take_base(mark, shift, shift, ranking.clone(), &settings())
    };
    assert!(take(&mut lists, &other, 10).is_err());
    assert!(take(&mut lists, &mark_at(12), 12).is_err());
    assert!(take(&mut lists, &mark_at(u64::MAX), u64::MAX).is_err());
    assert!(take(&mut lists, &mark_at(11), 11).is_ok());
    assert_eq!(lists.last_fixed(), Some(mark_at(11)));
}

#[test]
fn a_peer_asks_only_for_notes_of_its_shifts_watchers_once_each_and_no_more_than_can_count() {
    let world = world(9);
    let mut lists = world.lists(10);
    world.advance(&mut lists, 11);
    let watchers = lists.watchers_of(10).unwrap().to_vec();
    let outsider = world
        .keys
        .iter()
        .map(PeerKey::public)
        .find(|peer| !watchers.contains(peer))
        .unwrap();
    let id_of = |restart, shift, watcher: [u8; 32], number: u8| NoteId {
        restart,
        shift,
        watcher: ByteArray::from(watcher),
        fingerprint: ByteArray::from([number; 32]),
    };
    let ids = vec![
        id_of(0, 10, watchers[0], 1),
        id_of(0, 10, watchers[0], 1),
        id_of(0, 10, watchers[0], 2),
        id_of(0, 10, watchers[0], 3),
        id_of(0, 10, outsider, 4),
        id_of(1, 10, watchers[1], 5),
        id_of(0, 3, watchers[1], 6),
        id_of(0, 10, watchers[1], 7),
    ];
    let wanted = lists.wanted(&ids, &settings());
    assert_eq!(wanted, vec![[1; 32], [2; 32], [7; 32]]);
}

fn said(mark: ListMark) -> Option<(ListMark, u64)> {
    Some((mark, mark.shift))
}

fn neighbours_world() -> (World, Lists, ListMark, ListMark) {
    let world = world(3);
    let mut lists = world.lists(10);
    world.advance(&mut lists, 11);
    let ours = lists.last_fixed().unwrap();
    let other = ListMark {
        fingerprint: ByteArray::from([0x55; 32]),
        ..ours
    };
    (world, lists, ours, other)
}

#[test]
fn a_peer_takes_another_list_when_more_than_half_of_its_voices_name_it_one_voice_for_each_member() {
    let (_, lists, ours, other) = neighbours_world();
    let third = ListMark {
        fingerprint: ByteArray::from([0x66; 32]),
        ..ours
    };
    let elsewhere = ListMark {
        restart: 1,
        ..other
    };
    let (b, c, d) = (id(0xB0), id(0xC0), id(0xD0));
    assert_eq!(lists.list_to_take([(b, said(other))]), None);
    assert_eq!(lists.list_to_take([(b, said(other)), (c, None)]), None);
    assert_eq!(
        lists.list_to_take([(b, said(other)), (c, said(third)), (d, said(third))]),
        None
    );
    assert_eq!(
        lists.list_to_take([(b, said(ours)), (c, said(other)), (d, said(other))]),
        None
    );
    assert_eq!(
        lists.list_to_take([(b, said(elsewhere)), (c, said(elsewhere))]),
        None
    );
    assert_eq!(
        lists.list_to_take([(b, said(other)), (c, said(other))]),
        Some(other)
    );
    assert_eq!(
        lists.list_to_take([(b, said(other)), (b, said(third)), (c, said(other))]),
        None
    );
}

#[test]
fn a_peer_whose_list_is_far_from_its_neighbours_still_takes_theirs() {
    let (_, lists, ours, other) = neighbours_world();
    let behind = ListMark { shift: 2, ..other };
    let ahead = ListMark {
        shift: 1_000,
        ..other
    };
    let (b, c) = (id(0xB0), id(0xC0));
    assert_eq!(lists.agrees(&behind), None);
    assert_eq!(
        lists.list_to_take([(b, said(behind)), (c, said(behind))]),
        Some(behind)
    );
    assert_eq!(
        lists.list_to_take([(b, said(ahead)), (c, said(ahead))]),
        Some(ahead)
    );
    let same_elsewhere = ListMark { shift: 2, ..ours };
    assert_eq!(
        lists.list_to_take([(b, said(same_elsewhere)), (c, said(same_elsewhere))]),
        None
    );
}

fn swap_once(one: &mut Lists, other: &mut Lists) {
    let (one_mark, other_mark) = (one.last_fixed().unwrap(), other.last_fixed().unwrap());
    let handed = |giver: &Lists, mark: ListMark| {
        (
            mark,
            giver.fixed_made(&mark).unwrap(),
            giver.fixed_ranking(&mark).unwrap().clone(),
        )
    };
    let one_takes = one
        .list_to_take([(
            id(0xB0),
            Some((other_mark, other.last_fixed_made().unwrap())),
        )])
        .map(|mark| handed(other, mark));
    let other_takes = other
        .list_to_take([(id(0xC0), Some((one_mark, one.last_fixed_made().unwrap())))])
        .map(|mark| handed(one, mark));
    for (lists, taken) in [(one, one_takes), (other, other_takes)] {
        if let Some((mark, made, ranking)) = taken {
            lists
                .take_base(&mark, mark.shift, made, ranking, &settings())
                .unwrap();
        }
    }
}

#[test]
fn in_a_network_of_two_the_peer_that_was_away_takes_the_later_list_also_after_a_restart() {
    let world = world(3);
    let mut stayed = world.lists(10);
    fix_shifts(&world, &mut stayed, 10..15);
    let mut slept = world.lists(10);
    world.advance(&mut slept, 15);
    let mut slept = Lists::from_bytes(&slept.to_bytes(), 15, &world.state, &settings()).unwrap();
    let later = stayed.last_fixed().unwrap();
    assert_ne!(slept.last_fixed(), Some(later));
    for _ in 0..3 {
        swap_once(&mut slept, &mut stayed);
    }
    assert_eq!(slept.last_fixed(), Some(later));
    assert_eq!(stayed.last_fixed(), Some(later));
}

fn shelf_peers() -> Vec<Ranked> {
    (1..=9)
        .map(|byte| ranked(id(byte), id(byte), WHOLE, byte % 3 != 0, 1000))
        .collect()
}

fn shelf(number: u32) -> String {
    format!("site-{number}")
}

#[test]
fn a_shelfs_librarians_are_open_peers_of_three_members_where_there_are_such() {
    let mut peers = shelf_peers();
    peers[0].member = peers[1].member;
    let reliable: Vec<&Ranked> = peers.iter().collect();
    for number in 0..200 {
        let three = librarians(&shelf(number), &reliable, 10);
        let chosen: Vec<&Ranked> = three
            .iter()
            .map(|peer| {
                *reliable
                    .iter()
                    .find(|ranked| *ranked.peer == *peer)
                    .unwrap()
            })
            .collect();
        assert_eq!(chosen.len(), 3);
        assert!(chosen.iter().all(|ranked| ranked.open));
        let members: BTreeSet<[u8; 32]> = chosen.iter().map(|ranked| *ranked.member).collect();
        assert_eq!(members.len(), 3);
    }
}

#[test]
fn a_shelf_takes_peers_that_are_not_open_and_then_one_members_peers_when_it_must() {
    let peers = [
        ranked(id(1), id(0xAA), WHOLE, true, 0),
        ranked(id(2), id(0xAA), WHOLE, true, 0),
        ranked(id(3), id(0xBB), WHOLE, false, 0),
        ranked(id(4), id(0xAA), WHOLE, false, 0),
    ];
    let reliable: Vec<&Ranked> = peers.iter().collect();
    for number in 0..100 {
        let three = librarians(&shelf(number), &reliable, 10);
        assert_eq!(three.len(), 3);
        assert!(three.contains(&id(3)));
        assert!(three.contains(&id(1)) || three.contains(&id(2)));
    }
    let two = [peers[0].clone(), peers[2].clone()];
    let reliable: Vec<&Ranked> = two.iter().collect();
    assert_eq!(librarians("", &reliable, 10).len(), 2);
}

#[test]
fn a_peer_that_offers_twice_the_bandwidth_keeps_about_twice_as_many_catalogues() {
    let mut peers: Vec<Ranked> = (1..=9)
        .map(|byte| ranked(id(byte), id(byte), WHOLE, true, 1000))
        .collect();
    peers[0].bandwidth = 2000;
    let reliable: Vec<&Ranked> = peers.iter().collect();
    let mut firsts: BTreeMap<[u8; 32], u32> = BTreeMap::new();
    for number in 0..9000 {
        let three = librarians(&shelf(number), &reliable, 10);
        *firsts.entry(three[0]).or_default() += 1;
    }
    let big = f64::from(firsts[&id(1)]);
    let others = f64::from(firsts.values().sum::<u32>() - firsts[&id(1)]) / 8.0;
    let ratio = big / others;
    assert!((1.7..2.3).contains(&ratio), "ratio {ratio}");
}

#[test]
fn no_peers_bandwidth_counts_for_more_than_ten_times_the_middle_offer() {
    let mut peers: Vec<Ranked> = (1..=9)
        .map(|byte| ranked(id(byte), id(byte), WHOLE, true, 1000))
        .collect();
    peers[0].bandwidth = 1_000_000_000;
    let reliable: Vec<&Ranked> = peers.iter().collect();
    let firsts = (0..3000)
        .filter(|number| librarians(&shelf(*number), &reliable, 10)[0] == id(1))
        .count();
    let share = firsts as f64 / 3000.0;
    assert!((0.48..0.62).contains(&share), "share {share}");
}

#[test]
fn when_a_peer_leaves_the_list_only_the_shelves_it_kept_change() {
    let peers: Vec<Ranked> = (1..=12)
        .map(|byte| ranked(id(byte), id(byte), WHOLE, true, 1000))
        .collect();
    let all: Vec<&Ranked> = peers.iter().collect();
    let without: Vec<&Ranked> = peers.iter().skip(1).collect();
    for number in 0..500 {
        let before = librarians(&shelf(number), &all, 10);
        let after = librarians(&shelf(number), &without, 10);
        if !before.contains(&id(1)) {
            assert_eq!(before, after, "shelf {number}");
        }
    }
}

#[test]
fn taking_another_list_keeps_the_fixed_lists_a_peer_holds_from_before_it_and_no_other_is_taken_for_their_shifts()
 {
    let world = world(3);
    let mut lists = world.lists(10);
    fix_shifts(&world, &mut lists, 10..12);
    world.advance(&mut lists, 13);
    let held = lists.fixed_lists();
    let mut other = world.ranking();
    other.peers[0].long -= 1;
    lists
        .take_base(&mark_at(&other, 13), 13, 13, other.clone(), &settings())
        .unwrap();
    let kept: Vec<ListMark> = lists
        .fixed_lists()
        .into_iter()
        .filter(|mark| mark.shift < 13)
        .collect();
    assert_eq!(kept, held);
    let made_up = mark_at(&other, 10);
    assert!(lists.take_fixed(&made_up, other, &settings()).is_err());
    let marks = [made_up];
    assert_eq!(
        lists.fixed_to_take([(id(0xB0), &marks[..]), (id(0xC0), &marks[..])]),
        Vec::<ListMark>::new()
    );
}

#[test]
fn a_peer_handed_a_list_takes_an_earlier_fixed_list_that_more_than_half_of_its_other_voices_name() {
    let world = world(3);
    let mut giver = world.lists(10);
    fix_shifts(&world, &mut giver, 10..13);
    let base = giver.last_fixed().unwrap();
    let earlier: Vec<ListMark> = giver
        .fixed_lists()
        .into_iter()
        .filter(|mark| mark.shift < base.shift)
        .collect();
    let newest = *earlier.last().unwrap();
    let mut taker = Lists::default();
    taker.advance(base.shift, &settings());
    taker
        .take_base(
            &base,
            base.shift,
            base.shift,
            giver.fixed_ranking(&base).unwrap().clone(),
            &settings(),
        )
        .unwrap();
    let (b, c, d) = (id(0xB0), id(0xC0), id(0xD0));
    let none: &[ListMark] = &[];
    let newest_first: Vec<ListMark> = earlier.iter().rev().copied().collect();
    assert_eq!(
        taker.fixed_to_take([(b, &earlier[..]), (c, &earlier[..])]),
        newest_first
    );
    assert!(
        taker
            .fixed_to_take([(b, &earlier[..]), (c, none)])
            .is_empty()
    );
    assert!(
        taker
            .fixed_to_take([(b, &earlier[..]), (c, &earlier[..]), (c, none)])
            .is_empty()
    );
    assert!(
        taker
            .fixed_to_take([(b, &earlier[..]), (c, &earlier[..]), (c, none), (d, none)])
            .is_empty()
    );
    taker
        .take_fixed(
            &newest,
            giver.fixed_ranking(&newest).unwrap().clone(),
            &settings(),
        )
        .unwrap();
    assert_eq!(
        taker.fixed_to_take([(b, &earlier[..]), (c, &earlier[..])]),
        newest_first[1..]
    );
}

#[test]
fn a_member_whose_peers_name_different_lists_or_have_not_spoken_is_one_voice_that_names_nothing() {
    let (_, lists, ours, other) = neighbours_world();
    let (b, c, d, e) = (id(0xB0), id(0xC0), id(0xD0), id(0xE0));
    assert_eq!(
        lists.list_to_take([
            (b, said(ours)),
            (b, None),
            (c, said(ours)),
            (c, None),
            (d, said(other))
        ]),
        None
    );
    assert_eq!(
        lists.list_to_take([
            (b, said(ours)),
            (b, None),
            (c, said(ours)),
            (c, None),
            (d, said(other)),
            (e, said(other)),
        ]),
        None
    );
}

#[test]
fn several_peers_of_one_member_naming_the_same_list_count_once() {
    let (_, lists, _, other) = neighbours_world();
    let (b, c) = (id(0xB0), id(0xC0));
    assert_eq!(
        lists.list_to_take([(b, said(other)), (b, said(other)), (b, said(other))]),
        None
    );
    assert_eq!(
        lists.list_to_take([(b, said(other)), (b, said(other)), (c, said(other))]),
        Some(other)
    );
}

#[test]
fn a_peer_that_worked_out_a_list_within_the_kept_shifts_keeps_its_own_at_a_tie() {
    let (_, lists, ours, other) = neighbours_world();
    let later = ListMark {
        shift: ours.shift + 1,
        ..other
    };
    assert_eq!(lists.list_to_take([(id(0xB0), said(later))]), None);
    let world = world(3);
    let mut lists = world.lists(10);
    world.advance(&mut lists, 16);
    world.advance(&mut lists, 17);
    let watchers = lists.watchers_of(16).unwrap().to_vec();
    for watcher in &watchers[..2] {
        let note = world.note(&lists, 16, *watcher, WHOLE);
        world.take(&mut lists, note);
    }
    world.advance(&mut lists, 18);
    let fixed = lists.last_fixed().unwrap();
    assert_eq!(fixed.shift, 16);
    let later = ListMark {
        shift: 18,
        fingerprint: ByteArray::from([0x55; 32]),
        ..fixed
    };
    assert_eq!(lists.list_to_take([(id(0xB0), said(later))]), None);
}

#[test]
fn at_a_tie_a_peer_that_was_away_takes_a_list_worked_out_after_its_own_whatever_shift_names_it() {
    let world = world(3);
    let mut slept = world.lists(10);
    world.advance(&mut slept, 20);
    let named = slept.last_fixed().unwrap();
    let stayed = ListMark {
        fingerprint: ByteArray::from([0x55; 32]),
        ..named
    };
    assert_eq!(
        slept.list_to_take([(id(0xB0), Some((stayed, 11)))]),
        Some(stayed)
    );
    assert_eq!(slept.list_to_take([(id(0xB0), Some((stayed, 9)))]), None);
}

#[test]
fn a_member_that_names_nothing_does_not_hold_back_when_a_list_was_worked_out() {
    let world = world(3);
    let mut slept = world.lists(10);
    world.advance(&mut slept, 20);
    let named = slept.last_fixed().unwrap();
    let stayed = ListMark {
        fingerprint: ByteArray::from([0x55; 32]),
        ..named
    };
    let (b, c, d) = (id(0xB0), id(0xC0), id(0xD0));
    assert_eq!(
        slept.list_to_take([
            (b, Some((stayed, 15))),
            (c, Some((stayed, 15))),
            (d, Some((stayed, 0))),
            (d, None),
        ]),
        Some(stayed)
    );
}

#[test]
fn taking_a_list_for_an_earlier_shift_gives_up_the_fixed_lists_from_that_shift_on() {
    let world = world(3);
    let mut lists = world.lists(10);
    fix_shifts(&world, &mut lists, 10..13);
    let held = lists.fixed_lists();
    let at = |shift: u64| *held.iter().find(|mark| mark.shift == shift).unwrap();
    let (ten, twelve) = (at(10), at(12));
    let mut other = world.ranking();
    other.peers[0].long -= 1;
    let eleven = mark_at(&other, 11);
    let (b, c, d) = (id(0xB0), id(0xC0), id(0xD0));
    assert_eq!(
        lists.list_to_take([(b, said(eleven)), (c, said(eleven))]),
        Some(eleven)
    );
    lists
        .take_base(&eleven, 11, 11, other, &settings())
        .unwrap();
    let fixed = lists.fixed_lists();
    assert!(fixed.contains(&ten));
    assert!(fixed.contains(&eleven));
    assert!(!fixed.contains(&at(11)));
    assert!(!fixed.contains(&twelve));
    assert!(lists.fixed_ranking(&twelve).is_none());
    assert_eq!(
        lists.list_to_take([(b, said(twelve)), (c, None), (d, None)]),
        None
    );
    assert_eq!(
        lists.list_to_take([(b, said(twelve)), (c, said(twelve))]),
        Some(twelve)
    );
}

#[test]
fn a_peer_handed_a_list_keeps_when_it_was_worked_out_and_so_still_counts_as_away() {
    let world = world(3);
    let mut giver = world.lists(10);
    world.advance(&mut giver, 20);
    let base = giver.last_fixed().unwrap();
    let made = giver.fixed_made(&base).unwrap();
    assert_eq!(made, 10);
    let mut taker = Lists::default();
    taker.advance(20, &settings());
    let ranking = giver.fixed_ranking(&base).unwrap().clone();
    assert!(
        taker
            .take_base(
                &base,
                base.shift,
                base.shift + 1,
                ranking.clone(),
                &settings()
            )
            .is_err()
    );
    taker
        .take_base(&base, base.shift, made, ranking, &settings())
        .unwrap();
    let taker = Lists::from_bytes(&taker.to_bytes(), 20, &world.state, &settings()).unwrap();
    assert_eq!(taker.last_fixed_made(), Some(10));
    let stayed = ListMark {
        fingerprint: ByteArray::from([0x55; 32]),
        ..base
    };
    assert_eq!(
        taker.list_to_take([(id(0xB0), Some((stayed, 15)))]),
        Some(stayed)
    );
}
