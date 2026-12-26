use super::*;
use crate::{Board, job_order, ranking_for};

const GIB: u64 = 1 << 30;

fn peer(id: &'static str, disk: u64, cores: u64, memory: u64, step: u8) -> Offer<&'static str> {
    Offer {
        id,
        fleet: id,
        storage: disk * GIB,
        cpu_millicores: cores * 1000,
        memory_bytes: memory * GIB,
        renders_pages: true,
        reliability_step: Some(step),
        total_step: Some(262),
        holds_index: None,
        holds_archive: None,
        not_ready: Vec::new(),
        no_answer: false,
        data_centre: false,
        displaced: false,
        connection: None,
        slow_disk: false,
    }
}

fn family() -> [Offer<&'static str>; 4] {
    [
        peer("server", 1000, 4, 8, 3),
        peer("big", 400, 6, 16, 1),
        peer("mid", 200, 4, 8, 1),
        peer("small", 120, 4, 4, 1),
    ]
}

fn odd_hardware() -> [Offer<&'static str>; 6] {
    [
        peer("nas", 2000, 2, 4, 3),
        peer("board", 500, 2, 2, 3),
        peer("server", 4000, 1, 8, 2),
        peer("a", 333, 4, 8, 1),
        peer("b", 77, 5, 8, 1),
        peer("c", 60, 4, 4, 0),
    ]
}

fn odd_links_and_disks() -> [Offer<&'static str>; 6] {
    let mut offers = odd_hardware();
    for (offer, connection) in offers.iter_mut().zip([2, 0, 1, 2, 0, 0]) {
        offer.connection = Some(connection);
        offer.slow_disk = connection == 0;
    }
    offers
}

fn planned(offers: &[Offer<&'static str>], total: u16) -> Vec<[Weight; 2]> {
    let mut offers = offers.to_vec();
    for offer in &mut offers {
        offer.total_step = Some(total);
    }
    Plan::new(&offers).weights
}

#[test]
fn plans_are_pinned() {
    assert_eq!(
        planned(&family(), 0),
        [
            [
                (FULL_COPY, 1_073_741_824_000),
                (FULL_COPY, 9_895_604_649_984)
            ],
            [(FULL_COPY, 429_496_729_600), (FULL_COPY, 6_184_752_906_240)],
            [(PART, 131_071), (PART, 524_288)],
            [(PART, 78_643), (PART, 314_572)],
        ]
    );
    assert_eq!(
        planned(&family(), 262),
        [
            [
                (FULL_COPY, 1_073_741_824_000),
                (FULL_COPY, 9_895_604_649_984)
            ],
            [(PART, 68_719_476_736), (PART, 274_877_906_944)],
            [(PART, 34_359_738_368), (PART, 137_438_953_472)],
            [(PART, 20_615_843_021), (PART, 82_463_372_083)],
        ]
    );
    assert_eq!(
        planned(&odd_hardware(), 264),
        [
            [
                (FULL_COPY, 2_147_483_648_000),
                (FULL_COPY, 4_947_802_324_992)
            ],
            [(PART, 42_949_672_960), (PART, 386_547_056_640)],
            [
                (FULL_COPY, 4_294_967_296_000),
                (FULL_COPY, 2_473_901_162_496)
            ],
            [(PART, 50_271_058_229), (PART, 26_666_658_583)],
            [(PART, 11_624_238_690), (PART, 6_166_164_296)],
            [(REST, 231_928_233_984), (REST, 927_712_935_936)],
        ]
    );
    assert_eq!(
        planned(&odd_hardware(), 285),
        [
            [(PART, 386_547_056_640), (PART, 1_331_439_861_760)],
            [(PART, 42_949_672_960), (PART, 386_547_056_640)],
            [(PART, 687_194_767_360), (PART, 2_748_779_069_440)],
            [(PART, 57_208_964_383), (PART, 228_835_857_530)],
            [(PART, 13_228_499_272), (PART, 52_913_997_086)],
            [(PART, 10_307_921_511), (PART, 41_231_686_041)],
        ]
    );
    assert_eq!(
        planned(&odd_links_and_disks(), 285),
        [
            [(PART, 171_798_691_840), (PART, 1_546_188_226_560)],
            [(PART, 257_698_037_760), (PART, 171_798_691_840)],
            [(PART, 687_194_767_360), (PART, 2_748_779_069_440)],
            [(PART, 28_604_482_192), (PART, 257_440_339_721)],
            [(PART, 41_832_981_462), (PART, 24_309_514_896)],
            [(PART, 10_307_921_511), (PART, 41_231_686_041)],
        ]
    );
}

fn shares(offers: &[Offer<&'static str>], total: u16) -> [Vec<u64>; 2] {
    let plan = planned(offers, total);
    assert!(plan.iter().flatten().all(|&(turn, _)| turn == PART));
    [0, 1].map(|job| plan.iter().map(|peer| peer[job].1).collect())
}

fn equal(step: u8) -> [Offer<&'static str>; 8] {
    ["a", "b", "c", "d", "e", "f", "g", "h"].map(|id| peer(id, 500, 4, 8, step))
}

#[test]
fn equal_peers_share_by_their_connection_and_a_relayed_one_still_gets_some() {
    let mut offers = equal(3);
    offers[0].connection = Some(2);
    offers[1].connection = Some(0);
    for shares in shares(&offers, 262) {
        let one = shares[2] / 18;
        assert!(shares[3..].iter().all(|&share| share == shares[2]));
        assert!(shares[0].abs_diff(20 * one) < 20, "{shares:?}");
        assert!(shares[1].abs_diff(16 * one) < 20, "{shares:?}");
    }
}

#[test]
fn a_connection_changes_neither_the_most_a_peer_gets_nor_the_order_of_the_steps() {
    let mut offers = equal(3);
    let full = |offers: &[_]| planned(offers, 290);
    let before = full(&offers);
    offers[0].connection = Some(2);
    offers[1].connection = Some(0);
    assert_eq!(full(&offers), before);
    let mut offers = equal(1).to_vec();
    for offer in &mut offers {
        offer.connection = Some(2);
    }
    for id in ["x", "y", "z"] {
        let mut steady = peer(id, 1000, 4, 8, 3);
        steady.connection = Some(0);
        offers.push(steady);
    }
    let plan = planned(&offers, 255);
    assert!(plan[..8].iter().flatten().all(|&(turn, _)| turn == REST));
    assert!(
        plan[8..]
            .iter()
            .flatten()
            .all(|&(turn, _)| turn == FULL_COPY)
    );
}

#[test]
fn a_slow_disk_gets_far_fewer_tables_and_more_of_the_archive() {
    let mut offers = equal(3);
    offers[0].slow_disk = true;
    let plan = planned(&offers, 262);
    let [(slow, few), (fast, many)] = [plan[0][1], plan[1][1]];
    assert_eq!((slow, fast), (PART, PART));
    assert_eq!(many / few, 8 * 8, "an eighth of the room and of the pull");
    assert!(plan[0][0] > plan[1][0], "{plan:?}");
    let all_slow = equal(3).map(|offer| Offer {
        slow_disk: true,
        ..offer
    });
    assert_eq!(planned(&all_slow, 262), planned(&equal(3), 262));
}

#[test]
fn among_full_copies_a_slow_disk_answers_seldom_and_keeps_the_same_data() {
    for (count, total) in [(2, 0), (3, 0), (3, 240), (8, 0)] {
        let board = |slow_disk| {
            let mut offers = [0; 8].map(|_| peer("", 1000, 4, 8, 1));
            for (offer, id) in offers
                .iter_mut()
                .zip(["a", "b", "c", "d", "e", "f", "g", "h"])
            {
                offer.id = id;
                offer.fleet = id;
                offer.total_step = Some(total);
                offer.reliability_step = Some(if id < "d" { 3 } else { 1 });
            }
            offers[0].slow_disk = slow_disk;
            Board::from(offers[..count].to_vec())
        };
        let (before, after) = (board(false), board(true));
        assert_eq!(after.plan.weights[0][1].0, FULL_COPY);
        let mut first = [0; 2];
        for site in 0..2000 {
            let key = format!("site-{site}.test");
            let order = |board, job| ranking_for(board, job, key.as_bytes());
            assert_eq!(order(&before, Job::Archive), order(&after, Job::Archive));
            let orders = [&before, &after].map(|board| order(board, Job::Index));
            let holders = orders.each_ref().map(|order| {
                let mut holders = order[..count.min(3)].to_vec();
                holders.sort_unstable();
                holders
            });
            assert_eq!(holders[0], holders[1]);
            for (first, order) in first.iter_mut().zip(&orders) {
                *first += usize::from(order[0] == "a");
            }
        }
        let full = count.min(3);
        assert!(first[0].abs_diff(2000 / full) < 100, "{first:?}");
        assert!(first[1].abs_diff(2000 / (8 * full - 7)) < 60, "{first:?}");
    }
}

#[test]
fn facts_that_order_full_copies_never_change_who_keeps_the_archive() {
    let holders = |connection, slow_disk| {
        let mut offers = ["a", "b", "c", "d"].map(|id| peer(id, 1000, 4, 8, 3));
        for offer in &mut offers[..3] {
            offer.fleet = "one";
        }
        for offer in &mut offers {
            offer.total_step = Some(0);
        }
        offers[3].reliability_step = Some(1);
        offers[0].connection = Some(connection);
        offers[0].slow_disk = slow_disk;
        let board = Board::from(offers.to_vec());
        let named = |site| {
            let key = format!("site-{site}.test");
            let mut order = ranking_for(&board, Job::Archive, key.as_bytes());
            order.truncate(3);
            order.sort_unstable();
            order
        };
        (0..2000).map(named).collect::<Vec<_>>()
    };
    let before = holders(0, false);
    assert_eq!(before, holders(2, false));
    assert_eq!(before, holders(0, true));
}

#[test]
fn cores_beyond_four_bring_no_more_tables() {
    let mut offers = equal(3);
    let before = planned(&offers, 262);
    offers[0].cpu_millicores = 64_000;
    assert_eq!(planned(&offers, 262), before);
}

#[test]
fn a_plan_does_not_depend_on_the_order_of_the_board() {
    let equal = ["a", "b", "c", "d", "e", "f", "g"].map(|id| peer(id, 301, 3, 7, 2));
    for (mut offers, total) in [
        (family().to_vec(), 262),
        (odd_hardware().to_vec(), 285),
        (equal.to_vec(), 255),
    ] {
        let mut before = planned(&offers, total);
        for _ in 0..offers.len() {
            offers.rotate_left(1);
            before.rotate_left(1);
            assert_eq!(planned(&offers, total), before);
        }
    }
}

#[test]
fn one_two_and_three_peers_each_get_a_full_copy_if_they_have_room() {
    for count in 1..=3 {
        for total in [0, 200, 240] {
            let plan = planned(&family()[..count], total);
            assert!(plan.iter().flatten().all(|&(turn, _)| turn == FULL_COPY));
        }
    }
}

#[test]
fn the_ranking_names_full_copies_then_parts_then_the_rest() {
    let mut offers = odd_hardware();
    offers.reverse();
    for offer in &mut offers {
        offer.total_step = Some(264);
    }
    let board = Board::from(offers.to_vec());
    for job in [Job::Archive, Job::Index] {
        let mut parts = std::collections::BTreeSet::new();
        for site in 0..200 {
            let key = format!("site-{site}.test");
            let mut order = ranking_for(&board, job, key.as_bytes());
            order[..2].sort_unstable();
            assert_eq!((&order[..2], order[5]), (&["nas", "server"][..], "c"));
            parts.insert(order[2]);
        }
        assert_eq!(parts.len(), 3);
    }
}

#[test]
fn without_any_total_the_offers_alone_decide() {
    let mut offers = family();
    for offer in &mut offers {
        offer.total_step = None;
    }
    let weights = Plan::new(&offers).weights;
    for (offer, weights) in offers.iter().zip(weights) {
        let expected = [Job::Archive, Job::Index].map(|job| (REST, offer.weight(job)));
        assert_eq!(weights, expected);
    }
}

#[test]
fn a_missing_or_unknown_step_counts_as_a_newcomer() {
    let expected = planned(&family(), 262);
    for step in [None, Some(4), Some(u8::MAX)] {
        let mut offers = family();
        for offer in &mut offers[1..] {
            offer.reliability_step = step;
        }
        assert_eq!(planned(&offers, 262), expected);
    }
}

#[test]
fn the_lower_middle_total_counts_and_missing_ones_do_not() {
    let expected = planned(&family(), 262);
    for totals in [
        [Some(262), None, None, None],
        [Some(400), Some(262), None, None],
        [Some(0), Some(262), Some(u16::MAX), None],
        [Some(400), Some(262), Some(263), Some(3)],
    ] {
        for turn in 0..4 {
            let mut offers = family();
            for (i, offer) in offers.iter_mut().enumerate() {
                offer.total_step = totals[(i + turn) % 4];
            }
            assert_eq!(Plan::new(&offers).weights, expected);
        }
    }
}

#[test]
fn a_leaving_peer_has_no_say_in_the_plan() {
    let expected = planned(&family(), 262);
    let mut offers = family().to_vec();
    for step in 0..5 {
        let mut leaving = peer("leaving", 0, 8, 16, 3);
        leaving.total_step = Some(step);
        offers.push(leaving);
    }
    assert_eq!(Plan::new(&offers).weights[..4], expected);
}

#[test]
fn the_plan_stays_until_the_middle_total_moves() {
    let board = |totals: [u16; 4]| {
        let mut offers = family();
        for (offer, total) in offers.iter_mut().zip(totals) {
            offer.total_step = Some(total);
        }
        Board::from(offers.to_vec())
    };
    let before = board([240, 240, 240, 240]);
    assert!(before.same_for_keeping(&board([241, 240, 241, 240])));
    assert!(!before.same_for_keeping(&board([241, 241, 241, 240])));
}

#[test]
fn the_plan_stays_until_a_connection_or_a_disk_level_changes_a_weight() {
    let board = |connection, slow_disk| {
        let mut offers = family().to_vec();
        offers[1].connection = connection;
        offers[1].slow_disk = slow_disk;
        Board::from(offers)
    };
    let before = board(None, false);
    assert!(before.same_for_keeping(&board(Some(1), false)));
    assert!(!before.same_for_keeping(&board(Some(2), false)));
    assert!(!before.same_for_keeping(&board(None, true)));
}

#[test]
fn totals_go_up_in_steps_of_a_tenth() {
    let steps = [(0, 1), (9, 10), (10, 11), (11, 13), (100, 85_329)];
    for (step, bytes) in steps {
        assert_eq!(total_bytes(step), bytes);
    }
    assert_eq!(total_bytes(262), 433_243_677_190);
    assert_eq!(total_bytes(447), u64::MAX);
    assert_eq!(total_bytes(u16::MAX), u64::MAX);
}

#[test]
fn a_total_moves_a_quarter_of_a_step_past_the_edge() {
    let (low, high) = (total_bytes(262), total_bytes(263));
    let edge = low + (high - low).div_ceil(2);
    let quarter = (high - low) / 4;
    assert_eq!(next_total_step(None, edge - 1), 262);
    assert_eq!(next_total_step(None, edge), 263);
    assert_eq!(next_total_step(Some(262), edge + quarter - 1), 262);
    assert_eq!(next_total_step(Some(262), edge + quarter), 263);
    assert_eq!(next_total_step(Some(263), edge - quarter), 263);
    assert_eq!(next_total_step(Some(263), edge - quarter - 1), 262);
    assert_eq!(next_total_step(Some(u16::MAX), 0), 0);
    assert_eq!(next_total_step(None, u64::MAX), 447);
}

#[test]
fn a_board_at_the_limits_of_a_report_has_a_plan() {
    let largest = |cpu, step| Offer {
        storage: crate::MAX_BYTES,
        cpu_millicores: cpu,
        memory_bytes: crate::MAX_BYTES,
        total_step: Some(u16::MAX),
        ..peer("a", 1, 1, 1, step)
    };
    for cpu in [1, crate::MAX_MILLICORES] {
        let offers: Vec<_> = (0..1024u16).map(|i| largest(cpu, (i % 4) as u8)).collect();
        let weights = Plan::new(&offers).weights;
        assert!(weights.iter().flatten().all(|&(turn, _)| turn == PART));
    }
}

fn laptops(count: usize, total: u16) -> Vec<Offer<&'static str>> {
    let ids = ["a", "b", "c", "d", "e", "f", "g", "h"];
    ids[..count]
        .iter()
        .map(|id| Offer {
            total_step: Some(total),
            ..peer(id, 500, 4, 8, 1)
        })
        .collect()
}

fn named(board: &Board<&'static str>, job: Job, site: usize) -> Vec<&'static str> {
    let key = format!("site-{site}.test");
    let order = job_order(board, job, key.as_bytes());
    order.iter().map(|offer| offer.id).collect()
}

#[test]
fn peers_that_are_seldom_on_keep_up_to_six_copies_and_steady_ones_three() {
    let count = |step, peers, total| {
        let mut offers = laptops(peers, total);
        for offer in &mut offers {
            offer.reliability_step = Some(step);
        }
        let board = Board::from(offers);
        [Job::Archive, Job::Index].map(|job| {
            let counts = (0..500).map(|site| named(&board, job, site).len());
            let counts: std::collections::BTreeSet<_> = counts.collect();
            (*counts.first().unwrap(), *counts.last().unwrap())
        })
    };
    for (step, expected) in [(0, (6, 6)), (1, (6, 6)), (2, (3, 4)), (3, (3, 3))] {
        assert_eq!(count(step, 8, 200), [expected; 2], "{step}");
    }
    for peers in 1..=5 {
        assert_eq!(count(1, peers, 200), [(peers, peers); 2]);
    }
    assert_eq!(count(1, 8, 275), [(3, 3); 2]);
    assert_eq!(count(1, 8, 269), [(3, 4); 2]);
}

#[test]
fn one_reliable_peer_with_room_for_everything_brings_the_copies_back_to_three() {
    let mut offers = laptops(6, 240);
    assert_eq!(Plan::new(&offers).copies, [MOST; 2]);
    offers.push(peer("server", 1000, 4, 8, 3));
    assert_eq!(Plan::new(&offers).copies, [FEWEST; 2]);
    offers[6].storage = 40 * GIB;
    let [archive, index] = Plan::new(&offers).copies;
    assert!(archive > FEWEST && index > FEWEST);
}

#[test]
fn extra_copies_give_way_before_any_third_copy_does() {
    for peers in 4..=8 {
        let mut before = [0; 2];
        for total in (200..290).rev() {
            let offers = laptops(peers, total);
            let plan = Plan::new(&offers);
            let one = total_bytes(total);
            let one = [one / 5, one - one / 5];
            let mut held = vec![0; peers];
            for job in 0..2 {
                let copies = plan.copies[job].min(peers * PART_OF_COPY);
                let shares = plan.weights.iter().map(|weights| match weights[job] {
                    (FULL_COPY, _) => one[job],
                    (PART, share) => share,
                    _ => 0,
                });
                let shares: Vec<_> = shares.collect();
                for (held, share) in held.iter_mut().zip(&shares) {
                    *held += share;
                }
                let planned = u128::from(one[job]) * copies as u128 / PART_OF_COPY as u128;
                let given: u64 = shares.iter().sum();
                if copies > FEWEST {
                    assert!(u128::from(given) + 8 >= planned, "{peers} {total}");
                }
            }
            if plan.copies != [FEWEST; 2] {
                assert!(held.iter().all(|&held| held <= 400 * GIB));
            }
            assert!((0..2).all(|job| plan.copies[job] >= before[job]));
            before = plan.copies;
        }
        assert_eq!(before, [peers.min(6) * PART_OF_COPY; 2]);
    }
}

#[test]
fn a_small_change_of_the_number_adds_or_drops_a_copy_for_a_few_segments() {
    let changed = |before, after| {
        let keys = (0..5000).map(|site| format!("site-{site}.test"));
        keys.filter(|key| holders(before, key.as_bytes()) != holders(after, key.as_bytes()))
            .count()
    };
    assert!((15..=60).contains(&changed(FEWEST, FEWEST + 2)));
    assert!((15..=60).contains(&changed(4 * PART_OF_COPY - 1, 4 * PART_OF_COPY + 1)));
    for site in 0..500 {
        let key = format!("site-{site}.test");
        assert_eq!(holders(FEWEST, key.as_bytes()), 3);
        assert_eq!(holders(MOST, key.as_bytes()), 6);
        let counts = (FEWEST..=MOST).map(|copies| holders(copies, key.as_bytes()));
        assert!(counts.is_sorted());
    }
}

#[test]
fn a_question_reads_each_segment_once_and_as_the_ranking_names_it() {
    let steady = [("a", 500), ("b", 500), ("c", 1000)].map(|(id, disk)| peer(id, disk, 4, 8, 2));
    let mut mixed = steady.to_vec();
    mixed.extend(["d", "e", "f", "g"].map(|id| peer(id, 2000, 4, 8, 1)));
    for offer in &mut mixed {
        offer.total_step = Some(263);
    }
    for (offers, archive, index) in [(laptops(8, 269), 3..=4, 3..=4), (mixed, 4..=5, 3..=4)] {
        let board = Board::from(offers);
        let copies = board.copies(Job::Index);
        assert!(copies % PART_OF_COPY > 0);
        for site in 0..500 {
            let key = format!("site-{site}.test");
            let order = named(&board, Job::Index, site);
            assert!(index.contains(&order.len()));
            assert!(archive.contains(&named(&board, Job::Archive, site).len()));
            for off in 0..order.len() {
                let indexers: Vec<_> = crate::candidates(&board, Job::Index)
                    .map(|(offer, weight)| crate::Indexer {
                        id: offer.id.into(),
                        weight,
                        taking_part: !order[..off].contains(&offer.id),
                        not_ready: false,
                    })
                    .collect();
                let answer = crate::answering_indexer(&indexers, copies, key.as_bytes());
                assert_eq!(answer, Some(order[off]));
            }
        }
    }
}

#[test]
fn the_segment_count_is_asked_of_all_root_archivers_and_then_of_as_many_again() {
    let ids = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m",
    ];
    for (step, expected) in [(1, 6), (3, 3)] {
        let offers = ids.map(|id| peer(id, 500, 4, 8, step));
        let board = Board::from(offers.to_vec());
        let groups = crate::root_archivers(&board, b"example.com");
        let order = ranking_for(&board, Job::Archive, b"example.com");
        let asked = groups.map(|group| group.ask.iter().map(|p| p.id).collect::<Vec<_>>());
        assert_eq!(asked[0], order[..expected]);
        assert_eq!(asked[1], order[expected..2 * expected]);
    }
}

mod quiet;
