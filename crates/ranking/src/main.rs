use std::io::{self, BufRead, Write};
use std::time::Instant;

use owc_ranking::{
    Board, Job, MAX_BYTES, MAX_MILLICORES, Offer, choose, fetchers, job_order, ranking_for,
};

fn main() -> io::Result<()> {
    let mut offers = Vec::new();
    let mut job = Job::Archive;
    let mut keys = Vec::new();
    let mut take = None;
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
                    "contact" => Job::Contact,
                    "dispatch" => Job::Dispatch,
                    "fetch" => Job::Fetch,
                    "index" => Job::Index,
                    _ => return Err(invalid("unknown job")),
                }
            }
            (Some("key"), Some(key), None, None) => keys.push(key.to_owned()),
            (Some("take"), Some(count), None, None) => take = Some(count.parse().map_err(invalid)?),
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
            let count = take.unwrap_or_else(|| match job {
                Job::Fetch => 3,
                _ => job_order(&board, job, key.as_bytes()).len(),
            });
            choose(&order, |taken| taken.len() >= count, |_| true)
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
        storage: up_to(MAX_BYTES, storage)?,
        cpu_millicores: up_to(MAX_MILLICORES, cpu)?,
        memory_bytes: up_to(MAX_BYTES, memory)?,
        renders_pages: false,
        reliability_step: None,
        total_step: None,
        holds_archive: None,
        holds_index: None,
        not_ready: Vec::new(),
        no_answer: false,
        data_centre: false,
        displaced: false,
        connection: None,
        slow_disk: false,
    };
    for fact in facts {
        match fact.split_once('=') {
            None if *fact == "renders" => offer.renders_pages = true,
            None if *fact == "data-centre" => offer.data_centre = true,
            None if *fact == "displaced" => offer.displaced = true,
            None if *fact == "slow-disk" => offer.slow_disk = true,
            Some(("connection", connection)) => {
                offer.connection = Some(connection.parse().map_err(invalid)?);
            }
            Some(("step", step)) => offer.reliability_step = Some(step.parse().map_err(invalid)?),
            Some(("total", total)) => offer.total_step = Some(total.parse().map_err(invalid)?),
            _ => return Err(invalid(format!("unknown fact: {fact}"))),
        }
    }
    Ok(offer)
}

fn up_to(limit: u64, number: &str) -> io::Result<u64> {
    let number = number.parse().map_err(invalid)?;
    if number > limit {
        return Err(invalid(format!("{number} is more than a report can say")));
    }
    Ok(number)
}

fn invalid(error: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::offer;

    #[test]
    fn an_offer_beyond_the_limits_of_a_report_is_refused() {
        assert!(offer("a f 9007199254740991 8192000 9007199254740991").is_ok());
        for line in [
            "a f 9007199254740992 1 1",
            "a f 1 8192001 1",
            "a f 1 1 9007199254740992",
        ] {
            assert!(offer(line).is_err(), "{line}");
        }
    }
}
