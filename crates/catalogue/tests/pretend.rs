use owc_catalogue::pretend::{Setup, World};

#[test]
fn explore() {
    let mut bad = 0;
    for seed in 0..200 {
        let mut setup = Setup::sites(seed, &[40, 25, 10], 6).harsh();
        setup.max_steps = 2_000_000;
        let mut world = World::new(setup);
        world.request_every_site(0);
        world.chaos(150_000, 10);
        let report = world.run();
        let complete = report
            .pages
            .iter()
            .all(|(site, pages)| world.site(site).all_pages() == *pages);
        let problems = report.problems();
        if !report.finished || !problems.is_empty() || !complete {
            bad += 1;
            println!(
                "seed {seed}: finished {} complete {complete} took {} steps {} terms {} problems {problems:?} refused {:?} disk {}",
                report.finished,
                report.took,
                report.steps,
                report.terms,
                report.refused,
                report.disk_failures
            );
        }
    }
    assert_eq!(bad, 0);
}
