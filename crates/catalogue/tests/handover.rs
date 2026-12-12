use owc_catalogue::pretend::{Fault, Report, Setup, World};
use owc_catalogue::{ListName, Pace, Time};

fn assert_sound(world: &World, report: &Report, what: &str) {
    assert!(
        report.finished,
        "{what}: the crawl did not finish: {:?}",
        summary(report)
    );
    assert_eq!(report.problems(), Vec::<String>::new(), "{what}");
    for (site, pages) in &report.pages {
        assert_eq!(*pages, world.site(site).all_pages(), "{what}: {site}");
    }
}

fn summary(report: &Report) -> String {
    format!(
        "took {} s, {} lists, {} copies taken, {} stops, went on without {}, set back {}, problems {:?}, refused {:?}, stopped {:?}",
        report.took / 1000,
        report.lists,
        report.copies_taken,
        report.stops,
        report.went_on_without,
        report.set_back,
        report.problems(),
        report.refused,
        report.stopped
    )
}

fn setup(seed: u64, first: usize, pool: usize) -> Setup {
    let mut setup = Setup::new(seed, 150, 3);
    setup.librarians = first;
    setup.pool = pool;
    setup.settings.site_pace = Pace::per_second(2);
    setup.settings.election_ticks = 20;
    setup.settings.heartbeat_ticks = 4;
    setup.settings.piece = 512;
    setup
}

type Plan = dyn Fn(&mut World);

fn world_of(setup: &Setup, plan: &Plan) -> World {
    let mut world = World::new(setup.clone());
    world.request_every_site(0);
    plan(&mut world);
    world
}

fn sweep(setup: Setup, plan: &Plan, from: Time, every: u64, what: &str) -> (u64, u64) {
    let mut baseline = world_of(&setup, plan);
    let report = baseline.run();
    assert_sound(&baseline, &report, &format!("{what}, with no kill"));
    let mut probe = world_of(&setup, plan);
    probe.run_to(from);
    let first = probe.steps;
    let last = report.steps;
    let pool = probe.pool();
    let pulled_from = |world: &World, step: u64| {
        let id = owc_catalogue::pretend::librarian_id(step as usize % pool);
        (0..pool).any(|index| {
            world
                .librarian(index)
                .is_some_and(|librarian| librarian.pulling_from() == Some(id))
        })
    };
    let mut steps: std::collections::BTreeSet<u64> =
        (first..last).step_by(every as usize).collect();
    for step in first..last {
        probe.run_until(step);
        if pulled_from(&probe, step) {
            steps.insert(step);
        }
    }
    let mut swept = 0;
    let mut mid_copy = 0;
    for step in steps {
        let mut world = world_of(&setup, plan);
        world.run_until(step);
        let victim = step as usize % pool;
        if pulled_from(&world, step) {
            mid_copy += 1;
        }
        world.crash_librarian(victim);
        world.fault(world.now + 3_000, Fault::ReviveLibrarian(victim));
        let report = world.run();
        assert_sound(
            &world,
            &report,
            &format!("{what}, librarian {victim} killed after step {step}"),
        );
        swept += 1;
    }
    (swept, mid_copy)
}

fn one_two_three(every: u64) {
    let plan = |world: &mut World| {
        world.fix_list(20_000, &[0, 1], &[], 3_000);
        world.fix_list(40_000, &[0, 1, 2], &[], 3_000);
    };
    let (swept, mid_copy) = sweep(setup(1, 1, 3), &plan, 20_000, every, "one, two, three");
    assert!(
        swept > 500 / every && mid_copy > 5 / every,
        "{swept}, {mid_copy}"
    );
}

fn one_two_or_all_three(every: u64) {
    for (librarians, what) in [
        (&[0, 1, 3][..], "one of three"),
        (&[0, 3, 4][..], "two of three"),
        (&[3, 4, 5][..], "all three"),
    ] {
        let plan = move |world: &mut World| {
            world.fix_list(20_000, librarians, &[], 3_000);
        };
        let (swept, mid_copy) = sweep(setup(2, 3, 6), &plan, 20_000, every, what);
        assert!(
            swept > 300 / every && mid_copy > 5 / every,
            "{what}: {swept}, {mid_copy}"
        );
    }
}

#[test]
fn one_librarian_becomes_two_and_then_three_with_a_kill_every_few_steps() {
    one_two_three(7);
}

#[test]
fn a_list_that_changes_one_two_or_all_three_with_a_kill_every_few_steps() {
    one_two_or_all_three(31);
}

#[test]
#[ignore]
fn one_librarian_becomes_two_and_then_three_with_a_kill_at_every_step() {
    one_two_three(1);
}

#[test]
#[ignore]
fn a_list_that_changes_one_two_or_all_three_with_a_kill_at_every_step() {
    one_two_or_all_three(1);
}

fn kept_list(world: &World) -> ListName {
    world.newest_catalogue().expect("a catalogue")
}

#[test]
fn a_list_that_leaves_out_the_active_librarian() {
    for seed in 0..20 {
        let mut world = World::new(setup(seed, 3, 4));
        world.request_every_site(0);
        world.run_to(20_000);
        let active = world.active().expect("an active librarian");
        let kept: Vec<usize> = (0..4).filter(|index| *index != active).collect();
        let now = world.now;
        world.fix_list(now, &kept, &[], 2_000);
        let report = world.run();
        assert_sound(&world, &report, &format!("seed {seed}"));
        assert_ne!(world.active(), Some(active));
        assert_eq!(kept_list(&world), world.latest().name);
    }
}

#[test]
fn the_same_librarians_again_after_a_list_in_between_with_one_that_missed_it() {
    for seed in 0..10 {
        let mut world = World::new(setup(seed, 3, 6));
        world.request_every_site(0);
        world.fault(15_000, Fault::KillLibrarian(0));
        let all_but_first: Vec<(usize, Time)> = (1..6).map(|index| (index, 20_000)).collect();
        let between = world.fix_list_learned(20_000, &[3, 4, 5], &[], &all_but_first);
        let again = world.fix_list(60_000, &[0, 1, 2], &[], 3_000);
        world.fault(70_000, Fault::ReviveLibrarian(0));
        let report = world.run();
        assert_sound(&world, &report, &format!("seed {seed}"));
        let first = world.librarian(0).expect("running");
        assert!(first.lists().all(|list| list.name != between));
        assert_eq!(first.name(), Some(again));
        assert!(first.holds_first());
    }
}

#[test]
fn two_lost_and_the_new_ones_go_on_with_the_newest_copy_after_the_wait() {
    for seed in 0..10 {
        for librarians in [&[0, 3, 4][..], &[3, 4, 5][..]] {
            let mut world = World::new(setup(seed, 3, 6));
            world.request_every_site(0);
            world.fault(20_000, Fault::KillLibrarian(1));
            world.fault(20_000, Fault::KillLibrarian(2));
            world.fix_list(30_000, librarians, &[1, 2], 3_000);
            let report = world.run();
            assert_sound(&world, &report, &format!("seed {seed}, {librarians:?}"));
            assert!(
                report.went_on_without > 0,
                "seed {seed}: {}",
                summary(&report)
            );
            assert!(report.took > 330_000, "seed {seed}: {}", summary(&report));
        }
    }
}

#[test]
fn librarians_that_learn_lists_at_different_moments() {
    let lists: [&[usize]; 4] = [&[0, 1, 3], &[3, 4], &[3, 4, 5], &[1, 5, 0]];
    for seed in 0..20 {
        let mut world = World::new(setup(seed, 3, 6));
        world.request_every_site(0);
        for (at, librarians) in lists.iter().enumerate() {
            world.fix_list(15_000 + at as Time * 20_000, librarians, &[], 30_000);
        }
        world.run_to(200_000);
        let report = world.run();
        assert_sound(&world, &report, &format!("seed {seed}"));
        assert_eq!(world.newest_catalogue(), Some(world.latest().name));
    }
}

#[test]
fn a_handover_not_finished_when_the_next_list_comes() {
    for seed in 0..20 {
        let mut setup = setup(seed, 3, 6);
        setup.settings.piece = 64;
        let mut world = World::new(setup);
        world.request_every_site(0);
        world.fix_list(20_000, &[3, 4, 5], &[], 500);
        world.fix_list(21_000 + seed * 300, &[0, 4, 5], &[], 500);
        let report = world.run();
        assert_sound(&world, &report, &format!("seed {seed}"));
    }
}

#[test]
fn a_librarian_that_comes_back_with_an_old_copy_on_the_list_and_not() {
    for seed in 0..10 {
        for (librarians, on_list) in [(&[0, 2, 3][..], true), (&[0, 1, 3][..], false)] {
            let mut world = World::new(setup(seed, 3, 4));
            world.request_every_site(0);
            world.fault(15_000, Fault::KillLibrarian(2));
            world.fix_list(20_000, librarians, &[], 3_000);
            world.fault(90_000, Fault::ReviveLibrarian(2));
            world.run_to(150_000);
            let report = world.run();
            let what = format!("seed {seed}, on the list {on_list}");
            assert_sound(&world, &report, &what);
            let back = world.librarian(2).expect("running");
            assert_eq!(back.name().is_some(), on_list, "{what}");
            assert_eq!(back.acts_from(), Some(world.latest().name), "{what}");
        }
    }
}

#[test]
fn every_rule_holds_across_seeds_with_every_fault_and_lists_that_change() {
    let mut lists = 0;
    let mut set_back = 0;
    for seed in 0..60 {
        let mut world = harsh(seed);
        let report = world.run();
        assert_sound(&world, &report, &format!("seed {seed}"));
        lists += report.lists;
        set_back += u64::from(report.set_back > 0);
    }
    assert!(lists > 100, "{lists}");
    assert!(set_back > 1, "{set_back}");
}

fn harsh(seed: u64) -> World {
    let mut setup = Setup::sites(seed, &[40, 25, 10], 6).harsh();
    setup.pool = 6;
    setup.settings.piece = 256;
    setup.max_steps = 3_000_000;
    let mut world = World::new(setup);
    world.request_every_site(0);
    world.chaos(150_000, 10);
    world.change_lists(150_000, 3);
    world
}

#[test]
fn a_list_is_set_back_only_where_its_catalogue_started_without_a_change_taken_in_before() {
    let mut clean = harsh(1);
    let report = clean.run();
    assert_sound(&clean, &report, "seed 1");
    assert!(report.went_on_without > 0, "{}", summary(&report));
    assert_eq!(report.set_back, 0, "{}", summary(&report));
    let mut lost = harsh(6);
    let report = lost.run();
    assert_sound(&lost, &report, "seed 6");
    assert!(report.set_back > 0, "{}", summary(&report));
}

fn seeded(seed: u64) -> World {
    let sites: &[u64] = if seed.is_multiple_of(2) {
        &[40, 25, 10]
    } else {
        &[60]
    };
    let mut setup = Setup::sites(seed, sites, 1 + seed as usize % 8).harsh();
    setup.librarians = 1 + seed as usize % 3;
    setup.pool = 6;
    setup.settings.piece = 256;
    setup.max_steps = 3_000_000;
    let mut world = World::new(setup);
    world.request_every_site(0);
    world.chaos(200_000, 5 + seed % 20);
    world.change_lists(200_000, 1 + seed % 5);
    world
}

#[test]
fn old_librarians_answer_a_librarian_that_kept_its_catalogue_under_a_later_list_with_the_same_librarians()
 {
    let mut world = seeded(3_458);
    let report = world.run();
    assert_sound(&world, &report, "seed 3458");
}

#[test]
fn a_catalogue_whose_first_change_was_applied_only_at_a_restart_is_checked_from_where_it_started() {
    let mut world = seeded(3_397);
    let report = world.run();
    assert_sound(&world, &report, "seed 3397");
}

#[test]
#[ignore]
fn every_rule_holds_across_many_more_seeds_with_lists_that_change() {
    for seed in 60..10_000 {
        let mut world = seeded(seed);
        let report = world.run();
        assert_sound(&world, &report, &format!("seed {seed}"));
    }
}

#[test]
fn a_librarian_whose_catalogue_has_not_started_gives_the_copy_it_held_before() {
    let mut setup = Setup::new(1, 100, 1);
    setup.librarians = 3;
    setup.pool = 6;
    setup.settings.election_ticks = 20;
    setup.settings.heartbeat_ticks = 4;
    let mut world = World::new(setup);
    world.request(0, "site.test/*", None, None);
    world.fix_list(10_000, &[3, 4, 5], &[], 1);
    world.request(25_000, "site.test/p/1", None, None);
    for index in [3, 4, 5] {
        world.fault(28_000, Fault::KillLibrarian(index));
    }
    let between = world.fix_list(29_000, &[0, 1, 2], &[3, 4, 5], 1);
    let alone = |world: &World| {
        (0..3).find(|index| {
            world.librarian(*index).is_some_and(|librarian| {
                librarian.is_active()
                    && librarian.name() == Some(between)
                    && librarian.holds_first()
                    && librarian.catalogue().is_none()
            })
        })
    };
    let active = loop {
        if let Some(index) = alone(&world) {
            break index;
        }
        assert!(
            world.now < 600_000 && world.step(),
            "no librarian held a first change alone"
        );
    };
    let now = world.now;
    let others: Vec<usize> = (0..3).filter(|index| *index != active).collect();
    for index in &others {
        world.fault(now, Fault::CrashLibrarian(*index));
        world.fault(now + 5_000, Fault::ReviveLibrarian(*index));
    }
    world.fix_list(now, &[active, others[0]], &[3, 4, 5], 1);
    let report = world.run();
    assert_sound(&world, &report, "a list in between that never started");
}
