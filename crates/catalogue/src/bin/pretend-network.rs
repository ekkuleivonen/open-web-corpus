use std::env;
use std::process::ExitCode;

use owc_catalogue::pretend::{SITE, Setup, World};

fn number(args: &[String], name: &str, default: u64) -> Result<u64, String> {
    match args.iter().position(|arg| arg == name) {
        Some(at) => args
            .get(at + 1)
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| format!("{name} needs a number")),
        None => Ok(default),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let read = || -> Result<(u64, u64, u64, u64), String> {
        Ok((
            number(&args, "--pages", 100)?,
            number(&args, "--peers", 10)?,
            number(&args, "--seed", 1)?,
            number(&args, "--rate", 5)?,
        ))
    };
    let (pages, peers, seed, rate) = match read() {
        Ok(read) => read,
        Err(problem) => {
            eprintln!("{problem}");
            eprintln!(
                "usage: make pretend-network ARGS='[--pages N] [--peers N] [--seed N] [--rate N]'"
            );
            return ExitCode::FAILURE;
        }
    };
    let mut setup = Setup::new(seed, pages, peers as usize);
    setup.rate = owc_catalogue::Pace::per_second(rate);
    setup.deadline = 3_600_000 * 24 * 30;
    setup.max_steps = 50_000_000;
    let mut world = World::new(setup);
    world.request(0, &format!("{SITE}/*"), None, None);
    let report = world.run();
    println!("pages {pages}, fetching peers {peers}, site rate {rate}/s, seed {seed}");
    println!("finished: {}", report.finished);
    println!("took: {:.1} s", report.took as f64 / 1000.0);
    println!("captured: {} of {}", report.captured, report.expected);
    println!(
        "leases: {}, ran out: {}, refused late: {}",
        report.leases, report.ran_out, report.refused_late
    );
    println!(
        "fetches: {}, pages fetched twice: {}",
        report.fetches, report.fetched_twice
    );
    println!("pages with two captures: {}", report.two_captures);
    println!(
        "most pace out at once: {}",
        owc_catalogue::Pace(report.most_pace)
    );
    println!("rate exceeded: {}", report.rate_exceeded);
    println!("steps: {}", report.steps);
    let problems = report.problems();
    for problem in &problems {
        println!("problem: {problem}");
    }
    if problems.is_empty() && report.finished {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
