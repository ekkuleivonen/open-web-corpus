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
        "took {} s, {} lists, {} copies taken, {} stops, set back {}, problems {:?}, refused {:?}, stopped {:?}",
        report.took / 1000,
        report.lists,
        report.copies_taken,
        report.stops,
        report.went_on_without,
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

fn sweep(setup: Setup, plan: &Plan, from: Time, what: &str) -> u64 {
    let mut baseline = world_of(&setup, plan);
    let report = baseline.run();
    assert_sound(&baseline, &report, &format!("{what}, with no kill"));
    let mut probe = world_of(&setup, plan);
    probe.run_to(from);
    let first = probe.steps;
    let last = report.steps;
    let pool = probe.pool();
    let mut swept = 0;
    for step in first..last {
        let mut world = world_of(&setup, plan);
        world.run_until(step);
        let victim = step as usize % pool;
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
    swept
}

#[test]
fn one_librarian_becomes_two_and_then_three_with_a_kill_at_every_step() {
    let plan = |world: &mut World| {
        world.fix_list(20_000, &[0, 1], &[], 3_000);
        world.fix_list(40_000, &[0, 1, 2], &[], 3_000);
    };
    let swept = sweep(setup(1, 1, 3), &plan, 20_000, "one, two, three");
    assert!(swept > 500, "{swept}");
}

#[test]
fn a_list_that_changes_one_two_or_all_three_with_a_kill_at_every_step() {
    for (librarians, what) in [
        (&[0, 1, 3][..], "one of three"),
        (&[0, 3, 4][..], "two of three"),
        (&[3, 4, 5][..], "all three"),
    ] {
        let plan = move |world: &mut World| {
            world.fix_list(20_000, librarians, &[], 3_000);
        };
        let swept = sweep(setup(2, 3, 6), &plan, 20_000, what);
        assert!(swept > 300, "{what}: {swept}");
    }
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
