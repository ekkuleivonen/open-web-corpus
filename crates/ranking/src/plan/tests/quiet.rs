use std::collections::BTreeMap;

use super::*;
use crate::{PLACES, add_segment, job_order, one_copy};

const DAY: usize = 24;
const RENEWED_EVERY: usize = 6;
const DAYS: usize = 60;
const SETTLED: usize = 20 * DAY;
const MIB: u64 = 1 << 20;

struct Random(u64);

impl Random {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() * n as f64) as usize
    }

    fn spread(&mut self, low: f64, high: f64) -> f64 {
        low * (high / low).powf(self.next())
    }
}

struct Network {
    offers: Vec<Offer<String>>,
    segments: Vec<(String, [u64; 2])>,
    renews_at: Vec<usize>,
    asleep: Vec<Option<(usize, usize)>>,
    longest_copy: usize,
    drops_tables: bool,
}

fn offer(
    id: usize,
    fleet: usize,
    storage: u64,
    cores: u64,
    memory: u64,
    step: u8,
) -> Offer<String> {
    Offer {
        id: id.to_string(),
        fleet: fleet.to_string(),
        storage,
        cpu_millicores: cores * 1000,
        memory_bytes: memory * GIB,
        renders_pages: true,
        reliability_step: Some(step),
        total_step: None,
        holds_index: None,
        holds_archive: None,
        not_ready: Vec::new(),
        no_answer: false,
        data_centre: false,
    }
}

impl Network {
    fn random(seed: u64) -> Self {
        let mut random = Random(seed);
        let count = 2 + random.below(7);
        let equal = (random.next() < 0.3).then(|| random.spread(64.0, 4096.0));
        let one_fleet = random.next() < 0.4;
        let offers: Vec<_> = (0..count)
            .map(|id| {
                let fleet = if one_fleet { 0 } else { random.below(count) };
                let size = equal.unwrap_or_else(|| random.spread(64.0, 4096.0));
                let (cores, memory) = (1 + random.below(8), 1 + random.below(16));
                let storage = (size * MIB as f64) as u64;
                offer(
                    id,
                    fleet,
                    storage,
                    cores as u64,
                    memory as u64,
                    random.below(4) as u8,
                )
            })
            .collect();
        let room: u64 = offers.iter().map(|offer| offer.storage).sum();
        let mut copy = room as f64 * random.spread(0.02, 0.5) / 3.0;
        if random.next() < 0.7 {
            let step = next_total_step(None, copy as u64);
            let edge = (total_bytes(step) + total_bytes(step + 1)) as f64 / 2.0;
            copy = edge * (0.96 + 0.08 * random.next());
        }
        let large = 0.3 + 0.69 * random.next();
        let small: Vec<_> = (0..1 + random.below(10))
            .map(|_| random.spread(0.001, 0.3))
            .collect();
        let rest: f64 = small.iter().sum();
        let parts = small.iter().map(|part| part / rest * (1.0 - large));
        let tables = random.spread(1.0, 6.0);
        let segments = std::iter::once(large)
            .chain(parts)
            .enumerate()
            .map(|(i, part)| {
                let archive = (copy * part / (1.0 + tables)).max(1.0);
                let sizes = [archive as u64, (archive * tables) as u64];
                (format!("site-{}.test", seed * 100 + i as u64), sizes)
            })
            .collect();
        Self {
            offers,
            segments,
            renews_at: (0..count).map(|_| random.below(RENEWED_EVERY)).collect(),
            asleep: (0..count)
                .map(|_| (random.next() < 0.3).then(|| (random.below(DAY), 4 + random.below(13))))
                .collect(),
            longest_copy: [1, 3, 12][random.below(3)],
            drops_tables: random.next() < 0.5,
        }
    }

    fn four_peers(variation: u64) -> Self {
        let mut random = Random(variation);
        let large = match variation {
            0 => 20 * MIB,
            _ => (random.spread(15.0, 25.0) * MIB as f64) as u64,
        };
        let first = random.below(RENEWED_EVERY);
        let mut renews_at = vec![0; 4];
        for (turn, peer) in [0, 3, 2, 1].into_iter().enumerate() {
            renews_at[peer] = (first + turn) % RENEWED_EVERY;
        }
        Self {
            offers: [(115, 3), (130, 3), (145, 3), (160, 1)]
                .into_iter()
                .enumerate()
                .map(|(id, (mib, step))| offer(id, 0, mib * MIB, 1, 2, step))
                .collect(),
            segments: vec![
                (format!("site-{}.test", 247 + variation), [large; 2]),
                (format!("site-{}.test", 15 + variation), [32 << 10; 2]),
            ],
            renews_at,
            asleep: vec![None; 4],
            longest_copy: 1,
            drops_tables: false,
        }
    }

    fn holders(&self, board: &Board<String>) -> Vec<[Vec<usize>; 2]> {
        let named = |key: &str, job| {
            let order = job_order(board, job, key.as_bytes());
            let mut peers: Vec<_> = order.iter().map(|p| p.id.parse().unwrap()).collect();
            peers.sort_unstable();
            peers
        };
        self.segments
            .iter()
            .map(|(key, _)| [Job::Archive, Job::Index].map(|job| named(key, job)))
            .collect()
    }

    fn on(&self, peer: usize, hour: usize) -> bool {
        self.asleep[peer].is_none_or(|(from, hours)| (hour + DAY - from) % DAY >= hours)
    }

    fn one_copy(&self, counted: u32) -> u64 {
        let mut sketch = [0; PLACES];
        for (segment, (key, bytes)) in self.segments.iter().enumerate() {
            if counted >> segment & 1 == 1 {
                add_segment(&mut sketch, key, bytes[0]);
            }
        }
        let room = self.offers.iter().map(|offer| offer.storage).sum();
        one_copy([(room, Some(sketch))].into_iter())
    }

    fn last_move(&self) -> usize {
        let peers = self.offers.len();
        let mut random = Random(self.segments[0].1[0]);
        let mut offers = self.offers.clone();
        let mut board = Board::from(offers.clone());
        let mut holders = self.holders(&board);
        let mut held = vec![[0u8; 2]; self.segments.len()];
        let mut arrives = BTreeMap::new();
        let mut reports = vec![0u32; peers];
        let mut now = vec![0u32; peers];
        let mut sizes = BTreeMap::new();
        let mut last = 0;
        for hour in 0..DAYS * DAY {
            for (segment, (_, bytes)) in self.segments.iter().enumerate() {
                for job in 0..2 {
                    for &peer in &holders[segment][job] {
                        let sources = held[segment][0];
                        let from = (0..peers).any(|p| sources >> p & 1 == 1 && self.on(p, hour));
                        let used: u64 = held
                            .iter()
                            .zip(&self.segments)
                            .flat_map(|(held, (_, bytes))| held.iter().zip(bytes))
                            .filter(|(held, _)| **held >> peer & 1 == 1)
                            .map(|(_, bytes)| bytes)
                            .sum();
                        if held[segment][job] >> peer & 1 == 1
                            || !self.on(peer, hour)
                            || !(from || sources == 0 && job == 0)
                            || used + bytes[job] > self.offers[peer].storage
                        {
                            continue;
                        }
                        let due = *arrives
                            .entry((segment, job, peer))
                            .or_insert_with(|| hour + random.below(self.longest_copy));
                        if hour >= due {
                            arrives.remove(&(segment, job, peer));
                            held[segment][job] |= 1 << peer;
                        }
                    }
                    let named = &holders[segment][job];
                    let confirmed = named
                        .iter()
                        .all(|&p| held[segment][job] >> p & 1 == 1 && self.on(p, hour));
                    if confirmed || job == 1 && self.drops_tables {
                        for peer in (0..peers).filter(|p| !named.contains(p)) {
                            if self.on(peer, hour) {
                                held[segment][job] &= !(1 << peer);
                            }
                        }
                    }
                }
            }
            let before = offers.clone();
            for peer in 0..peers {
                let woke = hour > 0 && !self.on(peer, hour - 1);
                let renews = hour % RENEWED_EVERY == self.renews_at[peer];
                if !self.on(peer, hour) || !(renews || woke) {
                    continue;
                }
                let archive = (0..held.len())
                    .filter(|&segment| held[segment][0] >> peer & 1 == 1)
                    .map(|segment| 1 << segment)
                    .sum();
                reports[peer] = archive | std::mem::replace(&mut now[peer], archive);
                let counted = reports.iter().fold(0, |all, report| all | report);
                let seen = *sizes
                    .entry(counted)
                    .or_insert_with(|| self.one_copy(counted));
                offers[peer].total_step = Some(next_total_step(offers[peer].total_step, seen));
            }
            if offers != before {
                board = offers.clone().into();
                let next = self.holders(&board);
                if next != holders {
                    last = hour;
                    holders = next;
                    arrives.retain(|&(s, job, peer), _| holders[s][job].contains(&peer));
                }
            }
        }
        last
    }
}

fn settles(networks: u64, network: fn(u64) -> Network) {
    std::thread::scope(|scope| {
        for thread in 0..4 {
            scope.spawn(move || {
                for seed in (thread..networks).step_by(4) {
                    let last = network(seed).last_move();
                    assert!(last < SETTLED, "network {seed} moves data in hour {last}");
                }
            });
        }
    });
}

#[test]
fn quiet_networks_settle_and_then_move_nothing() {
    settles(400, Network::random);
}

#[test]
fn four_peers_near_the_edge_of_a_step_settle() {
    settles(200, Network::four_peers);
}
