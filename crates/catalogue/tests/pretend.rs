use std::collections::BTreeSet;

use owc_catalogue::pretend::{CLOCK_SLACK, Fault, Report, Setup, World};
use owc_catalogue::{Answer, Pace, Time};

fn crawl(setup: Setup, faults: impl FnOnce(&mut World)) -> (World, Report) {
    let mut world = World::new(setup);
    world.request_every_site(0);
    faults(&mut world);
    let report = world.run();
    (world, report)
}

fn assert_sound(world: &World, report: &Report, what: &str) {
    assert!(
        report.finished,
        "{what}: the crawl did not finish: {report:?}"
    );
    assert_eq!(report.problems(), Vec::<String>::new(), "{what}");
    for (site, pages) in &report.pages {
        assert_eq!(*pages, world.site(site).all_pages(), "{what}: {site}");
    }
}

fn small(seed: u64) -> Setup {
    let mut setup = Setup::new(seed, 12, 2);
    setup.settings.election_ticks = 10;
    setup.settings.heartbeat_ticks = 2;
    setup
}

fn sweep(setup: Setup, mut at_step: impl FnMut(&mut World) -> bool) -> u64 {
    let (_, baseline) = crawl(setup.clone(), |_| {});
    let mut swept = 0;
    for step in 1..baseline.steps {
        let mut world = World::new(setup.clone());
        world.request_every_site(0);
        world.run_until(step);
        if !at_step(&mut world) {
            continue;
        }
        swept += 1;
        let report = world.run();
        assert_sound(&world, &report, &format!("after step {step}"));
        assert_eq!(report.pages, baseline.pages, "after step {step}");
    }
    swept
}

#[test]
fn every_rule_holds_across_seeds_with_every_fault() {
    let mut total = Report::default();
    let mut later_votes = 0;
    for seed in 0..120 {
        let mut setup = Setup::sites(seed, &[40, 25, 10], 6).harsh();
        setup.max_steps = 2_000_000;
        let (world, report) = crawl(setup, |world| world.chaos(150_000, 10));
        assert_sound(&world, &report, &format!("seed {seed}"));
        later_votes += report.terms.saturating_sub(1);
        total.ran_out += report.ran_out;
        total.refused_late += report.refused_late;
        total.disk_failures += report.disk_failures;
        for (why, count) in report.refused {
            *total.refused.entry(why).or_default() += count;
        }
    }
    assert!(later_votes > 40, "votes after the first: {later_votes}");
    assert!(total.ran_out > 0 && total.refused_late > 0);
    assert!(total.disk_failures > 0);
    for why in ["stranger", "unreadable", "Numbers"] {
        assert!(
            total.refused.contains_key(why),
            "{why}: {:?}",
            total.refused
        );
    }
}

#[test]
fn killing_the_active_librarian_after_any_step_loses_nothing() {
    let swept = sweep(small(11), |world| {
        let Some(active) = world.active() else {
            return false;
        };
        world.crash_librarian(active);
        world.fault(world.now + 2_000, Fault::ReviveLibrarian(active));
        true
    });
    assert!(swept > 100, "{swept}");
}

#[test]
fn a_restart_that_lost_what_was_not_saved_loses_nothing() {
    let swept = sweep(small(12), |world| {
        let Some(active) = world.active() else {
            return false;
        };
        world.fault(world.now, Fault::FailSave(active, 0));
        world.fault(world.now + 2_000, Fault::ReviveLibrarian(active));
        true
    });
    assert!(swept > 100, "{swept}");
}

fn rated(pages: u64, peers: usize, speeds: ((u64, u64), (u64, u64)), lease_pages: u64) -> Setup {
    let mut setup = Setup::new(6, pages, peers);
    (setup.peer_speeds, setup.librarian_speeds) = speeds;
    setup.settings.lease_pages = lease_pages;
    setup
}

#[test]
fn a_site_is_sent_no_more_than_its_rate_with_every_clock_within_one_percent() {
    let fast = (1000 + CLOCK_SLACK, 1000 + CLOCK_SLACK);
    let slow = (1000 - CLOCK_SLACK, 1000 - CLOCK_SLACK);
    for speeds in [(fast, slow), (slow, fast)] {
        for (pages, peers, lease_pages) in [(1_000, 10, 20), (200, 5, 1)] {
            let (world, report) = crawl(rated(pages, peers, speeds, lease_pages), |_| {});
            let what = format!("peers and librarians at {speeds:?}, leases of {lease_pages}");
            assert_sound(&world, &report, &what);
        }
    }
}

#[test]
fn every_way_a_site_is_sent_more_than_its_rate_is_found() {
    let too_fast = (1050, 1050);
    let even = (1000, 1000);
    let (_, report) = crawl(rated(1_000, 10, (too_fast, even), 20), |_| {});
    assert!(report.requests_too_close > 0, "peers 5% fast: {report:?}");
    let (_, report) = crawl(rated(200, 5, (too_fast, even), 1), |_| {});
    assert!(
        report.ended_early > 0,
        "peers 5% fast with leases of one page: {report:?}"
    );
    let mut setup = rated(6, 1, ((10_000, 10_000), even), 20);
    setup.settings.site_pace = Pace(10);
    let (_, report) = crawl(setup, |_| {});
    assert!(
        report.ended_early > 0,
        "a peer ten times fast on a site of one request in 100 seconds: {report:?}"
    );
    let (_, report) = crawl(rated(200, 5, (even, even), 20), |world| {
        world.fault(0, Fault::ReturnAtOnce(0));
    });
    assert!(
        report.ended_early > 0,
        "a peer that gives its lease back at once: {report:?}"
    );
    let mut setup = rated(1_000, 10, (even, even), 20);
    setup.librarians = 1;
    setup.librarians_rate = Some(Pace::per_second(10));
    let (_, report) = crawl(setup, |_| {});
    assert!(
        report.paces_over_rate > 0,
        "a librarian that hands out twice the rate: {report:?}"
    );
    assert!(
        report.over_whole_crawl > 0,
        "a librarian that hands out twice the rate, over the whole crawl: {report:?}"
    );
}

#[test]
fn a_site_with_a_rate_too_low_for_one_page_in_a_lease_is_still_crawled_at_that_rate() {
    for pages in [1, 6] {
        let mut setup = Setup::new(8, pages, 3);
        setup.settings.site_pace = Pace(10);
        let (world, report) = crawl(setup, |_| {});
        let what = format!("{pages} pages at one request in 100 seconds");
        assert_sound(&world, &report, &what);
    }
    let mut setup = Setup::new(9, 6, 3);
    let (world, report) = crawl(setup.clone(), |world| {
        world.fault(0, Fault::SetRate("site.test".to_owned(), Pace(10)));
    });
    assert_sound(
        &world,
        &report,
        "a rate lowered to one request in 100 seconds",
    );
    setup.settings.peer_pace = Pace(10);
    let (world, report) = crawl(setup, |_| {});
    assert_sound(&world, &report, "peers that fetch one page in 100 seconds");
}

#[test]
fn two_overlapping_crawls_of_one_site_each_capture_its_pages_under_the_sites_one_rate() {
    let mut setup = Setup::new(10, 300, 10);
    setup.peer_speeds = (1000 + CLOCK_SLACK, 1000 + CLOCK_SLACK);
    let mut world = World::new(setup);
    world.request(0, "site.test/*", None, None);
    world.request(0, "*.site.test/*", None, None);
    let report = world.run();
    assert_sound(&world, &report, "two crawls of one site");
    assert!(report.fetches >= 600, "{}", report.fetches);
}

#[test]
fn no_lease_handed_after_a_rate_is_lowered_takes_the_site_over_it() {
    let mut setup = Setup::new(7, 400, 10);
    setup.librarian_speeds = (1000 + CLOCK_SLACK, 1000 + CLOCK_SLACK);
    setup.peer_speeds = (1000 + CLOCK_SLACK, 1000 + CLOCK_SLACK);
    let (world, report) = crawl(setup, |world| {
        world.fault(30_000, Fault::SetRate("site.test".to_owned(), Pace(1_500)));
    });
    assert_sound(&world, &report, "a rate lowered from 5 to 1.5 a second");
    assert!(report.old_pace_lasted > 0 && report.old_pace_lasted <= 63_000);
}

#[test]
fn slow_leases_keep_their_old_pace_long_after_a_rate_is_lowered() {
    let mut setup = Setup::new(7, 12, 10);
    setup.settings.peer_pace = Pace(20);
    let (world, report) = crawl(setup, |world| {
        world.fault(30_000, Fault::SetRate("site.test".to_owned(), Pace(20)));
    });
    assert_sound(
        &world,
        &report,
        "a rate lowered to one request in 50 seconds",
    );
    assert!(
        report.old_pace_lasted > 60_000,
        "{}",
        report.old_pace_lasted
    );
}

#[test]
fn killing_a_librarian_at_any_step_of_a_vote_loses_nothing() {
    let setup = small(13);
    let (_, baseline) = crawl(setup.clone(), |_| {});
    let first_kill = baseline.steps / 2;
    let start = |world: &mut World| -> usize {
        world.run_until(first_kill);
        let active = world.active().expect("an active librarian mid-crawl");
        world.crash_librarian(active);
        world.fault(world.now + 20_000, Fault::ReviveLibrarian(active));
        active
    };
    let mut probe = World::new(setup.clone());
    probe.request_every_site(0);
    let gone = start(&mut probe);
    let mut vote = 0;
    while probe.active().is_none_or(|active| active == gone) {
        assert!(probe.step());
        vote += 1;
    }
    assert!(vote > 10, "{vote}");
    for during in 0..=vote {
        for other in 0..3 {
            let mut world = World::new(setup.clone());
            world.request_every_site(0);
            let gone = start(&mut world);
            if other == gone {
                continue;
            }
            world.run_until(first_kill + during);
            world.crash_librarian(other);
            world.fault(world.now + 5_000, Fault::ReviveLibrarian(other));
            let report = world.run();
            let what = format!("librarian {other} killed {during} steps into the vote");
            assert_sound(&world, &report, &what);
            assert_eq!(report.pages, baseline.pages, "{what}");
        }
    }
}

fn leases_acted(world: &World) -> usize {
    world
        .acted()
        .iter()
        .filter(|answer| matches!(answer, Answer::Lease(_)))
        .count()
}

#[test]
fn one_librarian_works_alone_and_two_need_each_other() {
    let mut alone = Setup::new(4, 60, 3);
    alone.librarians = 1;
    let (world, report) = crawl(alone, |_| {});
    assert_sound(&world, &report, "one librarian");

    let mut two = Setup::new(4, 150, 3);
    two.librarians = 2;
    two.settings.site_pace = Pace::per_second(2);
    let mut world = World::new(two);
    world.request_every_site(0);
    world.run_to(20_000);
    let survivor = 1 - world.active().expect("one is active");
    world.kill_librarian(1 - survivor);
    let before = leases_acted(&world);
    world.run_to(80_000);
    assert_eq!(
        leases_acted(&world),
        before,
        "one of two handed out work alone"
    );
    world.fault(world.now, Fault::ReviveLibrarian(1 - survivor));
    let report = world.run();
    assert_sound(&world, &report, "two librarians, one killed for a minute");

    let (world, report) = crawl(Setup::new(4, 150, 3), |world| {
        world.fault(20_000, Fault::KillLibrarian(0));
        world.fault(20_000, Fault::KillLibrarian(1));
        world.fault(90_000, Fault::ReviveLibrarian(0));
    });
    assert_sound(&world, &report, "three librarians, two killed for a while");
}

#[test]
fn ten_peers_and_one_peer_capture_the_same_pages() {
    for seed in [1, 2] {
        for (pattern, from, limit) in [
            ("site.test/p/1*", Some("https://site.test/"), None),
            ("site.test/*", None, Some(37)),
        ] {
            let pages = |peers| {
                let mut world = World::new(Setup::new(seed, 300, peers));
                world.request(0, pattern, from, limit);
                let report = world.run();
                assert!(report.finished, "seed {seed}, {peers} peers, {pattern}");
                assert_eq!(report.problems(), Vec::<String>::new());
                report.all_pages()
            };
            let (one, ten) = (pages(1), pages(10));
            match limit {
                None => {
                    assert!(!one.contains("site.test/"), "the start does not match");
                    assert!(one.len() > 10, "{one:?}");
                    assert_eq!(one, ten, "seed {seed}, {pattern}");
                }
                Some(limit) => {
                    assert_eq!(one.len() as u64, limit);
                    assert_eq!(ten.len() as u64, limit);
                }
            }
        }
    }
}

#[test]
fn several_sites_on_one_shelf_each_keep_their_own_rate() {
    let mut setup = Setup::sites(3, &[200, 200, 30], 8);
    setup.settings.site_pace = Pace::per_second(3);
    let mut world = World::new(setup);
    world.fault(0, Fault::SetRate("s1.test".to_owned(), Pace::per_second(1)));
    world.request_every_site(20_000);
    let report = world.run();
    assert_sound(&world, &report, "three sites");
    assert!(
        report.most_pace["s0.test"] > 2_000,
        "{:?}",
        report.most_pace
    );
    let sites: BTreeSet<&String> = report.pages.keys().collect();
    assert_eq!(sites.len(), 3);
}

#[test]
fn a_stuck_active_librarian_is_replaced_only_on_a_peers_word() {
    let mut setup = Setup::new(9, 200, 3);
    setup.settings.stuck_wait = 30_000;
    setup.settings.site_pace = Pace::per_second(2);
    let mut world = World::new(setup.clone());
    world.request_every_site(0);
    world.run_to(15_000);
    let stuck = world.active().expect("an active librarian");
    world.fault(world.now, Fault::Stick(stuck));
    let report = world.run();
    assert_sound(&world, &report, "stuck");
    assert!(report.stuck_calls >= 1, "{report:?}");
    assert_ne!(world.active(), Some(stuck));

    let mut world = World::new(setup);
    world.request_every_site(0);
    for peer in 0..3 {
        world.fault(15_000, Fault::FreezePeer(peer, 200_000));
    }
    world.run_to(15_000);
    let terms = world.report().terms;
    world.run_to(190_000);
    let report = world.report();
    assert_eq!(
        report.stuck_questions, 0,
        "pages wait only because no peer is free"
    );
    assert_eq!(report.terms, terms);
}

#[test]
fn an_active_librarian_that_steps_back_hands_over_and_acts_no_more() {
    let mut setup = Setup::new(9, 200, 3);
    setup.settings.site_pace = Pace::per_second(2);
    let mut world = World::new(setup);
    world.request_every_site(0);
    world.run_to(15_000);
    let first = world.active().expect("an active librarian");
    world.fault(world.now, Fault::StepBack(first));
    world.run_to(world.now + 5_000);
    let next = world.active().expect("another took over");
    assert_ne!(next, first);
    let report = world.run();
    assert_sound(&world, &report, "stepped back");
    let last_term_of_first = world
        .acting()
        .iter()
        .filter(|(_, acting)| acting.contains(&first))
        .map(|(term, _)| *term)
        .max();
    assert!(last_term_of_first < world.acting().keys().max().copied());
}

#[test]
fn the_fastest_librarians_and_the_slowest_peers_never_let_two_peers_hold_one_address() {
    let mut ran_out = 0;
    let lossy = [((1, 5), 0), ((1, 300), 30)];
    for (seed, (delay, drop)) in (0..30).flat_map(|seed| lossy.map(|net| (seed, net))) {
        let mut setup = Setup::new(seed, 120, 6);
        setup.librarian_speeds = (1000 + CLOCK_SLACK, 1000 + CLOCK_SLACK);
        setup.peer_speeds = (1000 - CLOCK_SLACK, 1000 - CLOCK_SLACK);
        setup.delay = delay;
        setup.drop_per_mille = drop;
        let (world, report) = crawl(setup, |world| {
            for peer in 0..6 {
                let at: Time = 5_000 + peer as Time * 7_000;
                world.fault(at, Fault::FreezePeer(peer, at + 61_500));
            }
        });
        assert_sound(&world, &report, &format!("seed {seed}, delay {delay:?}"));
        ran_out += report.ran_out;
    }
    assert!(ran_out > 40, "{ran_out}");
}

#[test]
fn a_panic_stops_one_librarian_and_the_others_carry_on() {
    let mut world = World::new(Setup::new(5, 100, 3));
    world.request_every_site(0);
    world.run_to(15_000);
    let broken = world.active().expect("an active librarian");
    world.fault(world.now, Fault::BreakDisk(broken));
    world.fault(world.now + 30_000, Fault::ReviveLibrarian(broken));
    let report = world.run();
    assert_sound(&world, &report, "a disk that broke");
    assert_eq!(report.disk_failures, 1, "{report:?}");
}

#[test]
#[ignore]
fn every_rule_holds_across_many_more_seeds() {
    for seed in 120..3_000 {
        let sites: &[u64] = if seed % 2 == 0 { &[40, 25, 10] } else { &[60] };
        let mut setup = Setup::sites(seed, sites, 1 + seed as usize % 8).harsh();
        setup.librarians = 1 + seed as usize % 3;
        setup.max_steps = 2_000_000;
        let faults = 5 + seed % 20;
        let (world, report) = crawl(setup, |world| world.chaos(200_000, faults));
        assert_sound(&world, &report, &format!("seed {seed}"));
    }
}

#[test]
fn a_peer_takes_a_lease_only_for_the_ask_it_waits_on() {
    for seed in 0..20 {
        let mut setup = Setup::new(seed, 40, 2);
        setup.delay = (5, 3_000);
        setup.twice_per_mille = 1_000;
        let (world, report) = crawl(setup, |_| {});
        assert_sound(&world, &report, &format!("seed {seed}"));
    }
}

#[test]
fn a_stuck_active_librarian_is_replaced_while_its_one_peer_returns_or_its_one_page_is_out() {
    for (pages, waiting) in [(40, true), (1, false)] {
        let mut setup = Setup::new(9, pages, 1);
        setup.settings.stuck_wait = 30_000;
        let mut world = World::new(setup);
        world.request_every_site(0);
        while !(world.holds_lease(0)
            && world
                .best()
                .is_some_and(|catalogue| catalogue.has_waiting_with_room() == waiting))
        {
            assert!(world.step());
        }
        let stuck = world.active().expect("an active librarian");
        world.fault(world.now, Fault::Stick(stuck));
        let report = world.run();
        let what = format!("{pages} pages");
        assert_sound(&world, &report, &what);
        assert!(report.stuck_calls >= 1, "{what}: {report:?}");
    }
}

#[test]
fn a_peer_makes_its_last_request_a_gap_before_its_lease_ends() {
    let mut setup = Setup::new(0, 150, 3);
    setup.settings.lease_length = 10_000;
    setup.settings.site_pace = Pace::per_second(1);
    setup.settings.peer_pace = Pace(400);
    setup.delay = (5, 400);
    setup.deadline = 1_800_000;
    let (world, report) = crawl(setup, |_| {});
    assert_sound(
        &world,
        &report,
        "leases whose pages fill their whole length",
    );
    assert_eq!(report.ran_out, 0);
}

#[test]
fn a_lease_at_a_pace_near_one_address_in_its_length_is_fetched() {
    for (lease_length, peer_pace) in [
        (60_000, 16),
        (60_000, 17),
        (50_000, 19),
        (50_000, 20),
        (50_000, 21),
    ] {
        let mut setup = Setup::new(4, 4, 2);
        setup.settings.lease_length = lease_length;
        setup.settings.peer_pace = Pace(peer_pace);
        setup.delay = (300, 400);
        setup.deadline = 3_600_000;
        let (world, report) = crawl(setup, |_| {});
        let what = format!("a lease of {lease_length} ms at {}", Pace(peer_pace));
        assert_sound(&world, &report, &what);
        assert_eq!(report.ran_out, 0, "{what}");
    }
}
