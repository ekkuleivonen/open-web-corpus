use std::io::{self, BufRead, Write};
use std::time::Instant;

use owc_ranking::{Board, Job, Offer, choose, fetchers, ranking_for};

fn main() -> io::Result<()> {
    let mut offers = Vec::new();
    let mut job = Job::Archive;
    let mut keys = Vec::new();
    let mut take = 3;
    for line in io::stdin().lock().lines() {
        let line = line?;
        let mut words = line.split_whitespace();
        if let Some(line) = line.strip_prefix("offer ") {
            offers.push(offer(line)?);
            continue;
        }
        match (words.next(), words.next(), words.next(), words.next()) {
            (Some("job"), Some(name), None, None) => {
                job = match name {
                    "archive" => Job::Archive,
                    "dispatch" => Job::Dispatch,
                    "fetch" => Job::Fetch,
                    "index" => Job::Index,
                    _ => return Err(invalid("unknown job")),
                }
            }
            (Some("key"), Some(key), None, None) => keys.push(key.to_owned()),
            (Some("take"), Some(count), None, None) => take = count.parse().map_err(invalid)?,
            (None, ..) => {}
            _ => return Err(invalid(format!("cannot read this line: {line}"))),
        }
    }
    let started = Instant::now();
    let board = Board::from(offers);
    let planned = started.elapsed().as_nanos();
    let started = Instant::now();
    let chosen: Vec<Vec<String>> = keys
        .iter()
        .map(|key| {
            let order = if job == Job::Fetch {
                let now = fetchers(&board, key.as_bytes());
                let order = now.ask.into_iter().chain(now.unanswered);
                order.map(|offer| offer.id.clone()).collect()
            } else {
                ranking_for(&board, job, key.as_bytes())
            };
            choose(&order, |taken| taken.len() >= take, |_| true)
        })
        .collect();
    let each = started.elapsed().as_nanos() / keys.len().max(1) as u128;
    let mut out = io::stdout().lock();
    writeln!(out, "nanoseconds {each} {planned}")?;
    for (key, peers) in keys.iter().zip(&chosen) {
        writeln!(out, "{key}\t{}", peers.join(" "))?;
    }
    Ok(())
}

fn offer(line: &str) -> io::Result<Offer<String>> {
    let fields = line.split_whitespace().collect::<Vec<_>>();
    let [id, fleet, storage, cpu, memory, facts @ ..] = fields.as_slice() else {
        return Err(invalid("invalid offer"));
    };
    let mut offer = Offer {
        id: id.to_string(),
        fleet: fleet.to_string(),
        storage: storage.parse().map_err(invalid)?,
        cpu_millicores: cpu.parse().map_err(invalid)?,
        memory_bytes: memory.parse().map_err(invalid)?,
        renders_pages: false,
        reliability_step: None,
        total_step: None,
        holds_archive: None,
        holds_index: None,
        not_ready: Vec::new(),
        no_answer: false,
        data_centre: false,
    };
    for fact in facts {
        match fact.split_once('=') {
            None if *fact == "renders" => offer.renders_pages = true,
            None if *fact == "data-centre" => offer.data_centre = true,
            Some(("step", step)) => offer.reliability_step = Some(step.parse().map_err(invalid)?),
            Some(("total", total)) => offer.total_step = Some(total.parse().map_err(invalid)?),
            _ => return Err(invalid(format!("unknown fact: {fact}"))),
        }
    }
    Ok(offer)
}

fn invalid(error: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, error.to_string())
}
