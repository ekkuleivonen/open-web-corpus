use std::env;
use std::process::ExitCode;

use owc_catalogue::Pace;
use owc_catalogue::pretend::{Setup, World};

fn seed_of(args: &[String]) -> Result<u64, String> {
    match args.iter().position(|arg| arg == "--seed") {
        Some(at) => args
            .get(at + 1)
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| "--seed needs a number".to_owned()),
        None => Ok(1),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let seed = match seed_of(&args) {
        Ok(seed) => seed,
        Err(problem) => {
            eprintln!("{problem}");
            eprintln!("usage: make pretend-network ARGS='[--seed N]'");
            return ExitCode::FAILURE;
        }
    };
    println!("seed {seed}: each site 5 requests a second, each peer 1 a second, three librarians");
    println!(
        "{:>5} {:>6} {:>5} | {:>9} {:>7} {:>7} {:>8} {:>10} | {:>9} {:>11}",
        "sites",
        "pages",
        "peers",
        "took (s)",
        "leases",
        "ran out",
        "most out",
        "messages",
        "idle 10m",
        "over lowered"
    );
    let mut sound = true;
    for sites in [1, 10] {
        for pages in [100, 10_000] {
            for peers in [1, 10] {
                let mut setup = Setup::sites(seed, &vec![pages; sites], peers);
                setup.settings.site_pace = Pace::per_second(5);
                setup.settings.peer_pace = Pace::per_second(1);
                setup.deadline = 3_600_000 * 24 * 30;
                setup.max_steps = 500_000_000;
                let mut world = World::new(setup);
                world.request_every_site(0);
                let report = world.run();
                let idle = world.idle_talks(600_000);
                let most = report.most_pace.values().max().copied().unwrap_or(0);
                println!(
                    "{:>5} {:>6} {:>5} | {:>9.1} {:>7} {:>7} {:>8} {:>10} | {:>9} {:>11}",
                    sites,
                    pages,
                    peers,
                    report.took as f64 / 1000.0,
                    report.leases,
                    report.ran_out,
                    Pace(most).to_string(),
                    report.talks,
                    idle,
                    report.over_lowered_rate
                );
                let complete = report
                    .pages
                    .iter()
                    .all(|(site, found)| *found == world.site(site).all_pages());
                for problem in report.problems() {
                    println!("problem: {problem}");
                }
                if !report.finished || !complete || !report.problems().is_empty() {
                    println!("problem: the crawl did not end with every page");
                    sound = false;
                }
            }
        }
    }
    let mut setup = Setup::new(seed, 1_000, 10);
    setup.settings.site_pace = Pace::per_second(5);
    let mut world = World::new(setup);
    world.request_every_site(0);
    world.fault(
        60_000,
        owc_catalogue::pretend::Fault::SetRate("site.test".to_owned(), Pace::per_second(1)),
    );
    let report = world.run();
    println!(
        "a site's rate lowered from 5 to 1 a second at 60 s: the leases already out kept the old pace for {:.1} s after the change was committed, and the crawl of 1,000 pages with 10 peers took {:.1} s",
        report.old_pace_lasted as f64 / 1000.0,
        report.took as f64 / 1000.0
    );
    if !report.finished || !report.problems().is_empty() {
        println!("problem: {:?}", report.problems());
        sound = false;
    }
    if sound {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
