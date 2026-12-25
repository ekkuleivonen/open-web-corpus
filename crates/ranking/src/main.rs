use std::io::{self, BufRead, Write};
use std::time::Instant;

use owc_ranking::{Job, Offer, Peer, choose, fetchers, ranking, ranking_for};

fn main() -> io::Result<()> {
    let mut board = Vec::new();
    let mut offers = Vec::new();
    let mut job = None;
    let mut keys = Vec::new();
    let mut take = 3;
    for line in io::stdin().lock().lines() {
        let line = line?;
        let mut words = line.split_whitespace();
        if let Some(line) = line.strip_prefix("offer ") {
            let fields = line.split_whitespace().collect::<Vec<_>>();
            let [id, fleet, storage, cpu, memory, renders] = fields.as_slice() else {
                return Err(invalid("invalid offer"));
            };
            offers.push(Offer {
                holds_archive: None,
                holds_index: None,
                not_ready: Vec::new(),
                no_answer: false,
                data_centre: false,
                id: id.to_string(),
                fleet: fleet.to_string(),
                storage: storage.parse().map_err(invalid)?,
                cpu_millicores: cpu.parse().map_err(invalid)?,
                memory_bytes: memory.parse().map_err(invalid)?,
                renders_pages: match *renders {
                    "1" => true,
                    "0" => false,
                    _ => return Err(invalid("renders pages is 0 or 1")),
                },
            });
            continue;
        }
        match (words.next(), words.next(), words.next(), words.next()) {
            (Some("job"), Some(name), None, None) => {
                job = Some(match name {
                    "archive" => Job::Archive,
                    "dispatch" => Job::Dispatch,
                    "fetch" => Job::Fetch,
                    "index" => Job::Index,
                    _ => return Err(invalid("unknown job")),
                })
            }
            (Some("peer"), Some(id), Some(weight), None) => board.push(Peer {
                id: id.to_owned(),
                weight: weight.parse().map_err(invalid)?,
            }),
            (Some("data-centre"), Some(id), None, None) => {
                let offer = offers.iter_mut().find(|offer| offer.id == id);
                offer.ok_or_else(|| invalid("unknown peer"))?.data_centre = true;
            }
            (Some("key"), Some(key), None, None) => keys.push(key.to_owned()),
            (Some("take"), Some(count), None, None) => take = count.parse().map_err(invalid)?,
            (None, ..) => {}
            _ => return Err(invalid(format!("cannot read this line: {line}"))),
        }
    }
    let started = Instant::now();
    let chosen: Vec<Vec<String>> = keys
        .iter()
        .map(|key| {
            let order = match job {
                Some(Job::Fetch) => {
                    let now = fetchers(&offers, key.as_bytes());
                    let order = now.ask.into_iter().chain(now.unanswered);
                    order.map(|offer| offer.id.clone()).collect()
                }
                Some(job) => ranking_for(&offers, job, key.as_bytes()),
                None => ranking(&board, key.as_bytes()),
            };
            choose(&order, |taken| taken.len() >= take, |_| true)
        })
        .collect();
    let each = started.elapsed().as_nanos() / keys.len().max(1) as u128;
    let mut out = io::stdout().lock();
    writeln!(out, "nanoseconds {each}")?;
    for (key, peers) in keys.iter().zip(&chosen) {
        writeln!(out, "{key}\t{}", peers.join(" "))?;
    }
    Ok(())
}

fn invalid(error: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, error.to_string())
}
