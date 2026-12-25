use super::*;
use crate::{Board, ranking_for};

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
            [(FULL_COPY, 798_863_917_056), (FULL_COPY, 274_877_906_944)],
            [(FULL_COPY, 85_899_345_920), (FULL_COPY, 343_597_383_680)],
            [(PART, 131_071), (PART, 524_288)],
            [(PART, 78_643), (PART, 314_572)],
        ]
    );
    assert_eq!(
        planned(&family(), 262),
        [
            [(FULL_COPY, 798_863_917_056), (FULL_COPY, 274_877_906_944)],
            [(PART, 68_719_476_736), (PART, 274_877_906_944)],
            [(PART, 34_359_738_368), (PART, 137_438_953_472)],
            [(PART, 20_615_843_021), (PART, 82_463_372_083)],
        ]
    );
    assert_eq!(
        planned(&odd_hardware(), 262),
        [
            [(FULL_COPY, 2_010_044_694_528), (FULL_COPY, 137_438_953_472)],
            [(FULL_COPY, 468_151_435_264), (PART, 219_902_325_555)],
            [(FULL_COPY, 4_226_247_819_264), (PART, 219_902_325_555)],
            [(REST, 82_678_120_448), (PART, 204_239_985_808)],
            [(REST, 16_535_624_089), (PART, 49_145_246_585)],
            [(REST, 12_884_901_888), (REST, 51_539_607_552)],
        ]
    );
    assert_eq!(
        planned(&odd_hardware(), 285),
        [
            [(PART, 386_547_056_640), (PART, 1_331_439_861_760)],
            [(PART, 42_949_672_960), (PART, 386_547_056_640)],
            [(PART, 687_194_767_360), (PART, 2_748_779_069_440)],
            [(PART, 58_941_664_540), (PART, 227_103_157_373)],
            [(PART, 11_495_799_115), (PART, 54_646_697_243)],
            [(PART, 10_307_921_511), (PART, 41_231_686_041)],
        ]
    );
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
    let board = Board::from(offers.to_vec());
    let mut parts = std::collections::BTreeSet::new();
    for site in 0..200 {
        let key = format!("site-{site}.test");
        let order = ranking_for(&board, Job::Index, key.as_bytes());
        assert_eq!((order[0], order[5]), ("nas", "c"));
        parts.insert(order[1]);
        let order = ranking_for(&board, Job::Archive, key.as_bytes());
        assert!(!order[..3].iter().any(|id| ["a", "b", "c"].contains(id)));
    }
    assert_eq!(parts.len(), 4);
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
fn one_copy_is_counted_while_copies_are_still_being_made() {
    let size = |reports: &[(u64, Option<u64>)]| one_copy(reports.iter().copied());
    assert_eq!(size(&[]), 0);
    assert_eq!(size(&[(50, None)]), 50);
    assert_eq!(size(&[(50, Some(10)), (50, Some(0))]), 50);
    let settled = [(50, Some(5)), (50, Some(3)), (50, Some(2)), (0, Some(0))];
    assert_eq!(size(&settled), 50);
    let newcomer_named_first = [(50, Some(0)), (50, Some(0)), (50, Some(0)), (0, Some(0))];
    assert_eq!(size(&newcomer_named_first), 50);
    let copies_missing = [(20, Some(4)), (20, Some(3)), (20, Some(3)), (0, Some(0))];
    assert_eq!(size(&copies_missing), 50);
    assert_eq!(size(&[(u64::MAX, Some(u64::MAX)); 2]), u64::MAX);
}

#[test]
fn a_quiet_network_moves_nothing_for_sixty_days() {
    let mut random = 0u64;
    let mut wobble = |bytes: u64| {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        bytes / 100 * (98 + (random >> 33) % 5)
    };
    let ids: Vec<_> = (0..60).map(|i| format!("peer-{i:02}")).collect();
    for copy in [40, 700, 4000, 30_000].map(|gib| gib * GIB) {
        let mut offers: Vec<_> = (0..60)
            .map(|i| {
                let kind = if i < 6 { 0 } else { 1 + i % 2 };
                let (disk, step) = [(2000, 3), (300, 2), (120, 1)][kind];
                peer(ids[i].clone().leak(), disk, 4 + i as u64 % 5, 16, step)
            })
            .collect();
        for offer in &mut offers {
            offer.total_step = None;
        }
        let mut before = Vec::new();
        for renewal in 0..240 {
            for offer in &mut offers {
                let reports: Vec<_> = (0..60)
                    .map(|_| (wobble(copy / 20), Some(wobble(copy / 300))))
                    .collect();
                let seen = one_copy(reports.into_iter());
                offer.total_step = Some(next_total_step(offer.total_step, seen));
            }
            let weights = Plan::new(&offers).weights;
            assert!(renewal == 0 || weights == before, "{copy} {renewal}");
            before = weights;
        }
    }
}
