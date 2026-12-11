use std::collections::BTreeSet;

use owc_catalogue::Pace;
use owc_catalogue::pretend::{Fault, Report, SITE, Setup, World};

fn whole_site() -> String {
    format!("{SITE}/*")
}

fn crawl(setup: Setup, faults: impl FnOnce(&mut World)) -> (World, Report) {
    let mut world = World::new(setup);
    world.request(0, &whole_site(), None, None);
    faults(&mut world);
    let report = world.run();
    (world, report)
}

fn all_pages(world: &World) -> BTreeSet<String> {
    (0..world.site().pages())
        .map(|page| owc_catalogue::pretend::path_of(&owc_catalogue::pretend::address_of(page)))
        .collect()
}

fn assert_sound(report: &Report, what: &str) {
    assert!(
        report.finished,
        "{what}: the crawl did not finish: {report:?}"
    );
    assert_eq!(report.problems(), Vec::<String>::new(), "{what}");
}

#[test]
fn killing_the_active_librarian_after_any_step_loses_nothing() {
    let setup = Setup::new(11, 24, 3);
    let (_, baseline) = crawl(setup.clone(), |_| {});
    assert_sound(&baseline, "no kill");
    for kill_after in 1..baseline.steps {
        let mut world = World::new(setup.clone());
        world.request(0, &whole_site(), None, None);
        world.run_until(kill_after);
        if let Some(active) = world.active() {
            world.fault(world.now, Fault::KillLibrarian(active));
        }
        let report = world.run();
        let what = format!("killed after step {kill_after}");
        assert_sound(&report, &what);
        assert_eq!(report.pages, baseline.pages, "{what}");
    }
}

fn handed_by(world: &World, librarian: usize, from: u64, until: u64) -> usize {
    world
        .handed()
        .iter()
        .filter(|(at, by, _)| *by == librarian && *at >= from && *at < until)
        .count()
}

#[test]
fn a_librarian_cut_off_from_quorum_hands_out_nothing() {
    let cut_at = 8_000;
    let heal_at = 70_000;
    let cuts: [(&[u8], &[usize]); 4] = [
        (&[0, 1, 1, 1], &[0]),
        (&[1, 0, 1, 1], &[1]),
        (&[1, 1, 0, 0], &[2]),
        (&[0, 1, 2, 3], &[0, 1, 2]),
    ];
    for ((groups, alone), seed) in cuts
        .into_iter()
        .flat_map(|cut| (0..3).map(move |seed| (cut, seed)))
    {
        let mut setup = Setup::new(seed, 150, 4);
        setup.rate = Pace::per_second(2);
        let (world, report) = crawl(setup, |world| {
            world.fault(cut_at, Fault::Cut(groups.to_vec()));
            world.fault(heal_at, Fault::Heal);
        });
        let what = format!("seed {seed}, cut into {groups:?}");
        assert_sound(&report, &what);
        assert_eq!(report.pages, all_pages(&world), "{what}");
        for librarian in alone {
            assert_eq!(handed_by(&world, *librarian, cut_at, heal_at), 0, "{what}");
        }
        let handed_while_cut: usize = (0..3).map(|l| handed_by(&world, l, cut_at, heal_at)).sum();
        assert_eq!(handed_while_cut > 0, alone.len() == 1, "{what}");
    }
}

#[test]
fn a_peer_that_vanishes_or_returns_late_loses_its_lease_to_another() {
    let mut world = World::new(Setup::new(3, 120, 3));
    world.request(0, &whole_site(), None, None);
    let mut killed = false;
    let mut frozen = false;
    while !(killed && frozen) && world.now < 120_000 && world.step() {
        if !killed && world.holds_lease(0) {
            world.fault(world.now, Fault::KillPeer(0));
            world.fault(world.now + 90_000, Fault::RevivePeer(0));
            killed = true;
        }
        if !frozen && world.holds_lease(1) {
            world.fault(world.now, Fault::FreezePeer(1, world.now + 70_000));
            frozen = true;
        }
    }
    let report = world.run();
    assert_sound(&report, "a peer killed and a peer frozen");
    assert_eq!(report.pages, all_pages(&world));
    assert!(report.ran_out >= 2, "{report:?}");
    assert!(report.refused_late >= 1, "{report:?}");
}

#[test]
fn every_rule_holds_across_seeds_with_drops_delays_kills_and_cuts() {
    for seed in 0..40 {
        let mut setup = Setup::new(seed, 80, 6);
        setup.drop_per_mille = 50;
        setup.delay = (5, 400);
        setup.rate = Pace::per_second(2);
        setup.max_steps = 400_000;
        let (world, report) = crawl(setup, |world| world.chaos(150_000, 10));
        let what = format!("seed {seed}");
        assert_sound(&report, &what);
        assert_eq!(report.pages, all_pages(&world), "{what}");
    }
}

#[test]
fn ten_peers_and_one_peer_capture_the_same_pages() {
    for seed in [1, 2, 3] {
        for (pattern, from, limit) in [
            (
                format!("{SITE}/p/1*"),
                Some(format!("https://{SITE}/")),
                None,
            ),
            (whole_site(), None, Some(37)),
        ] {
            let pages = |peers| {
                let mut world = World::new(Setup::new(seed, 300, peers));
                world.request(0, &pattern, from.as_deref(), limit);
                let report = world.run();
                assert_sound(&report, &format!("seed {seed}, {peers} peers, {pattern}"));
                report.pages
            };
            let (one, ten) = (pages(1), pages(10));
            match limit {
                None => {
                    assert!(
                        !one.contains(&format!("{SITE}/")),
                        "the start does not match"
                    );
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
fn one_librarian_works_alone_and_two_need_each_other() {
    let mut alone = Setup::new(4, 60, 3);
    alone.librarians = 1;
    alone.spares = 0;
    let (world, report) = crawl(alone, |_| {});
    assert_sound(&report, "one librarian");
    assert_eq!(report.pages, all_pages(&world));

    let mut two = Setup::new(4, 150, 3);
    two.librarians = 2;
    two.spares = 0;
    two.rate = Pace::per_second(2);
    let (world, report) = crawl(two, |world| {
        world.fault(8_000, Fault::KillLibrarian(1));
        world.fault(60_000, Fault::ReviveLibrarian(1));
    });
    assert_sound(&report, "two librarians, one killed for a while");
    assert_eq!(report.pages, all_pages(&world));
    assert_eq!(handed_by(&world, 0, 8_000, 60_000), 0);
    assert_eq!(report.takeovers, 0);
}

#[test]
fn two_librarians_bring_in_a_third_and_the_missing_one_takes_its_place_again() {
    let mut setup = Setup::new(8, 400, 3);
    setup.settings.missing_wait = 20_000;
    setup.rate = Pace::per_second(2);
    let mut world = World::new(setup);
    world.request(0, &whole_site(), None, None);
    world.fault(5_000, Fault::KillLibrarian(2));
    while world.now < 40_000 && world.step() {}
    assert!(
        world.best().line().contains(&world.librarian(3).me()),
        "the spare was brought in"
    );
    assert_eq!(world.librarian(3).catalogue(), world.best());
    world.fault(world.now, Fault::KillLibrarian(0));
    while world.now < 80_000 && world.step() {}
    world.fault(world.now, Fault::ReviveLibrarian(2));
    world.fault(world.now, Fault::ReviveLibrarian(0));
    let report = world.run();
    assert_sound(&report, "a third brought in, then the active killed");
    assert_eq!(report.pages, all_pages(&world));
    let line = world.best().line();
    assert!(
        line.contains(&world.librarian(2).me()),
        "the missing one is back"
    );
    assert!(
        !line.contains(&world.librarian(3).me()),
        "the stand-in stepped out"
    );
}

#[test]
fn a_stuck_active_librarian_is_replaced_and_one_that_steps_back_hands_over() {
    let mut setup = Setup::new(9, 200, 3);
    setup.settings.stuck_wait = 15_000;
    setup.rate = Pace::per_second(2);
    let (world, report) = crawl(setup.clone(), |world| world.fault(10_000, Fault::Stick(0)));
    assert_sound(&report, "stuck");
    assert_eq!(report.pages, all_pages(&world));
    assert!(report.takeovers >= 1);

    let (world, report) = crawl(setup, |world| world.fault(10_000, Fault::StepBack(0)));
    assert_sound(&report, "stepped back");
    assert_eq!(report.pages, all_pages(&world));
    assert_eq!(handed_by(&world, 0, 10_000, u64::MAX), 0);
}

#[test]
fn a_librarian_that_only_one_other_cannot_reach_is_neither_replaced_nor_replaces() {
    for blocked in [(0, 1), (0, 2), (1, 2)] {
        let mut setup = Setup::new(6, 300, 3);
        setup.settings.missing_wait = 20_000;
        setup.rate = Pace::per_second(2);
        let first_line = World::new(setup.clone()).best().line();
        let (world, report) = crawl(setup, |world| {
            world.fault(3_000, Fault::Block(blocked.0, blocked.1));
        });
        let what = format!("blocked between {blocked:?}");
        assert_sound(&report, &what);
        assert_eq!(report.takeovers, 0, "{what}");
        assert_eq!(world.best().line(), first_line, "{what}");
    }
}
