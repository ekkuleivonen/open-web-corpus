use std::collections::{BTreeMap, BTreeSet};

use minicbor::bytes::ByteArray;

use crate::keys::{MemberKey, PeerKey};
use crate::list::{
    Counted, Ranked, Ranking, Seen, WHOLE, librarians, reliable_count, two_thirds, watchers,
};
use crate::lists::{ListMark, Lists};
use crate::note::{NotePayload, RestartPayload, SignedNote, SignedRestart};
use crate::state::NetworkState;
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

#[test]
fn one_watcher_that_lies_cannot_move_a_peers_time_online_past_what_the_honest_ones_saw() {
    let before = Ranking {
        restart: 0,
        peers: (1..=3)
            .map(|byte| ranked(id(byte), id(byte), 0, true, 0))
            .collect(),
    };
    let honest = [seen(id(9), WHOLE / 2, true)];
    let high = [seen(id(9), WHOLE, true)];
    let low = [seen(id(9), 1, true)];
    let notes = |liar: &[Seen]| {
        before.next(
            &[
                Counted {
                    watcher: id(1),
                    seen: &honest,
                },
                Counted {
                    watcher: id(2),
                    seen: &honest,
                },
                Counted {
                    watcher: id(3),
                    seen: liar,
                },
            ],
            &settings(),
        )
    };
    let all_honest = before.next(
        &[
            Counted {
                watcher: id(1),
                seen: &honest,
            },
            Counted {
                watcher: id(2),
                seen: &honest,
            },
        ],
        &settings(),
    );
    let target = all_honest.get(&id(9)).cloned();
    assert!(target.is_some());
    assert_eq!(notes(&high).get(&id(9)).cloned(), target);
    assert_eq!(notes(&low).get(&id(9)).cloned(), target);
}

#[test]
fn a_peer_that_answered_no_check_is_not_ranked_and_a_watcher_nobody_could_check_keeps_its_place() {
    let before = Ranking {
        restart: 0,
        peers: vec![
            ranked(id(1), id(1), WHOLE / 2, true, 0),
            ranked(id(2), id(2), WHOLE / 2, true, 0),
        ],
    };
    let silent = [seen(id(2), 0, true)];
    let after = before.next(
        &[Counted {
            watcher: id(1),
            seen: &silent,
        }],
        &settings(),
    );
    assert!(after.get(&id(2)).is_none());
    let lone = after.get(&id(1)).expect("the lone watcher stays");
    assert!(lone.long > WHOLE / 2);
}

#[test]
fn a_peer_counts_as_open_only_when_more_than_half_of_the_notes_say_so() {
    let before = Ranking {
        restart: 0,
        peers: (1..=4)
            .map(|byte| ranked(id(byte), id(byte), 0, true, 0))
            .collect(),
    };
    let open = [seen(id(9), WHOLE, true)];
    let closed = [seen(id(9), WHOLE, false)];
    let with = |opens: usize| {
        let counted: Vec<Counted<'_>> = (1..=4)
            .map(|byte| Counted {
                watcher: id(byte),
                seen: if usize::from(byte) <= opens {
                    &open
                } else {
                    &closed
                },
            })
            .collect();
        before.next(&counted, &settings()).get(&id(9)).unwrap().open
    };
    assert!(!with(2));
    assert!(with(3));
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
    let keys = (1..=peers)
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
        peers.sort_by(|a, b| a.peer.cmp(&b.peer));
        Ranking { restart: 0, peers }
    }

    fn key_of(&self, peer: &[u8; 32]) -> &PeerKey {
        self.keys.iter().find(|key| key.public() == *peer).unwrap()
    }

    fn note(&self, lists: &Lists, shift: u64, watcher: [u8; 32], online: u32) -> SignedNote {
        let mut seen_peers: Vec<Seen> = self
            .keys
            .iter()
            .filter(|key| key.public() != watcher)
            .map(|key| seen(key.public(), online, true))
            .collect();
        seen_peers.sort_by(|a, b| a.peer.cmp(&b.peer));
        let payload = NotePayload {
            network_id: ByteArray::from(self.state.network_id()),
            shift,
            watcher: ByteArray::from(watcher),
            list: ByteArray::from(lists.list_of(shift).unwrap()),
            seen: seen_peers,
        };
        SignedNote::sign(payload, self.key_of(&watcher)).unwrap()
    }

    fn lists(&self, shift: u64) -> Lists {
        let mut lists = Lists::default();
        lists.advance(shift, &settings());
        lists.take_base(shift, self.ranking(), &settings()).unwrap();
        lists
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
    lists.advance(11, &settings());
    let before = mark(&lists);
    let first = world.note(&lists, 10, watchers[0], WHOLE);
    lists.take_note(first, &world.state, &settings()).unwrap();
    assert_eq!(*mark(&lists).fingerprint, *before.fingerprint);
    let second = world.note(&lists, 10, watchers[1], WHOLE);
    lists.take_note(second, &world.state, &settings()).unwrap();
    assert_ne!(*mark(&lists).fingerprint, *before.fingerprint);
}

#[test]
fn two_different_notes_from_one_watcher_for_one_shift_both_do_not_count() {
    let world = world(3);
    let mut lists = world.lists(10);
    let watchers = lists.watchers_of(10).unwrap().to_vec();
    lists.advance(11, &settings());
    let before = mark(&lists);
    let honest = world.note(&lists, 10, watchers[0], WHOLE);
    let one = world.note(&lists, 10, watchers[1], WHOLE);
    let other = world.note(&lists, 10, watchers[1], WHOLE / 3);
    lists.take_note(honest, &world.state, &settings()).unwrap();
    lists.take_note(one, &world.state, &settings()).unwrap();
    assert_ne!(*mark(&lists).fingerprint, *before.fingerprint);
    lists.take_note(other, &world.state, &settings()).unwrap();
    assert_eq!(*mark(&lists).fingerprint, *before.fingerprint);
}

#[test]
fn a_note_that_names_another_list_does_not_count() {
    let world = world(3);
    let mut lists = world.lists(10);
    let watchers = lists.watchers_of(10).unwrap().to_vec();
    lists.advance(11, &settings());
    let before = mark(&lists);
    let named = world.note(&lists, 10, watchers[0], WHOLE);
    let mut elsewhere = world.note(&lists, 10, watchers[1], WHOLE).payload().clone();
    elsewhere.list = ByteArray::from([0x55; 32]);
    let elsewhere = SignedNote::sign(elsewhere, world.key_of(&watchers[1])).unwrap();
    lists.take_note(named, &world.state, &settings()).unwrap();
    lists
        .take_note(elsewhere, &world.state, &settings())
        .unwrap();
    assert_eq!(*mark(&lists).fingerprint, *before.fingerprint);
}

#[test]
fn a_late_note_changes_the_list_until_the_next_shifts_notes_fix_it_and_then_changes_nothing() {
    let world = world(3);
    let mut early = world.lists(10);
    let watchers = early.watchers_of(10).unwrap().to_vec();
    early.advance(11, &settings());
    let notes: Vec<SignedNote> = watchers
        .iter()
        .zip([WHOLE, WHOLE, WHOLE / 4])
        .map(|(watcher, online)| world.note(&early, 10, *watcher, online))
        .collect();
    for note in &notes[..2] {
        early
            .take_note(note.clone(), &world.state, &settings())
            .unwrap();
    }
    let mut late = world.lists(10);
    late.advance(11, &settings());
    for note in &notes[..2] {
        late.take_note(note.clone(), &world.state, &settings())
            .unwrap();
    }
    let unfixed = mark(&late);
    assert!(!late.in_force().unwrap().fixed);
    late.take_note(notes[2].clone(), &world.state, &settings())
        .unwrap();
    assert_eq!(mark(&late).shift, unfixed.shift);
    assert_ne!(*mark(&late).fingerprint, *unfixed.fingerprint);

    early.advance(12, &settings());
    let next_watchers = early.watchers_of(11).unwrap().to_vec();
    for watcher in &next_watchers[..2] {
        let note = world.note(&early, 11, *watcher, WHOLE);
        early.take_note(note, &world.state, &settings()).unwrap();
    }
    assert_eq!(early.base_mark().unwrap().shift, 11);
    let fixed = mark(&early);
    let refused = early.take_note(notes[2].clone(), &world.state, &settings());
    assert!(refused.is_err());
    assert_eq!(mark(&early), fixed);
}

#[test]
fn a_restart_list_is_newer_than_every_list_before_it_even_from_an_earlier_shift() {
    let world = world(3);
    let mut lists = world.lists(100);
    let before = mark(&lists);
    let mut ranking = world.ranking();
    ranking.restart = 1;
    ranking.peers.truncate(1);
    let restart = SignedRestart::sign(
        RestartPayload {
            network_id: ByteArray::from(world.state.network_id()),
            shift: 90,
            signed_by: ByteArray::from(world.owner.public()),
            ranking,
        },
        &world.owner,
    )
    .unwrap();
    lists
        .take_restart(restart, &world.state, &settings())
        .unwrap();
    let after = mark(&lists);
    assert!(after.is_newer_than(&before));
    assert_eq!(lists.in_force().unwrap().ranking.peers.len(), 1);
    assert_eq!(lists.agrees(&before), None);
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
fn a_peer_started_again_holds_the_notes_it_held() {
    let world = world(3);
    let mut lists = world.lists(10);
    let watchers = lists.watchers_of(10).unwrap().to_vec();
    lists.advance(11, &settings());
    let note = world.note(&lists, 10, watchers[0], WHOLE);
    lists.take_note(note, &world.state, &settings()).unwrap();
    let mut again = Lists::from_bytes(&lists.to_bytes()).unwrap();
    again.advance(11, &settings());
    assert!(again.holds_note_from(10, &watchers[0]));
    assert_eq!(mark(&again), mark(&lists));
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
    let peers = vec![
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
    let two = vec![peers[0].clone(), peers[2].clone()];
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
fn a_peer_takes_another_list_only_when_more_of_the_lists_it_can_compare_differ_than_agree() {
    let world = world(3);
    let lists = world.lists(10);
    let ours = lists.base_mark().unwrap();
    let other = ListMark {
        fingerprint: ByteArray::from([0x55; 32]),
        ..ours
    };
    let elsewhere = ListMark {
        restart: 1,
        ..other
    };
    let older = ListMark { shift: 3, ..other };
    assert!(!lists.most_disagree([&ours, &ours, &other]));
    assert!(!lists.most_disagree([&ours, &other]));
    assert!(lists.most_disagree([&ours, &other, &other]));
    assert!(!lists.most_disagree([&ours, &elsewhere, &elsewhere, &older, &older]));
}
