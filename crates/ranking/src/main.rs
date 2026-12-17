use std::io::{self, BufRead, Write};
use std::time::Instant;

use owc_ranking::{Peer, choose, ranking};

fn main() -> io::Result<()> {
    let mut board = Vec::new();
    let mut keys = Vec::new();
    let mut take = 3;
    for line in io::stdin().lock().lines() {
        let line = line?;
        let mut words = line.split_whitespace();
        match (words.next(), words.next(), words.next(), words.next()) {
            (Some("peer"), Some(id), Some(weight), None) => board.push(Peer {
                id: id.to_owned(),
                weight: weight.parse().map_err(invalid)?,
            }),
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
            choose(
                &ranking(&board, key.as_bytes()),
                |taken| taken.len() >= take,
                |_| true,
            )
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
