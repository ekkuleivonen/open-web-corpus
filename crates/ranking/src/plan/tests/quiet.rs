use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::{Held, Posted, Sketch, job_order, next_disk_level, renews, vote};

const HOUR: u64 = 3600;
const PERIOD: u64 = 6 * HOUR;
const STAY_UP: u64 = 72 * HOUR;
const MIDNIGHT: u64 = 20_833 * 24 * HOUR;
const DAYS: u64 = 60;
const SETTLED: u64 = 20 * 24;
const MIB: u64 = 1 << 20;
const LAST_CHANGE: u64 = 10;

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
        displaced: false,
        connection: None,
        slow_disk: false,
    }
}

struct Network {
    offers: Vec<Offer<String>>,
    segments: Vec<(String, [u64; 2])>,
    rhythms: Vec<Rhythm>,
    facts: Vec<Vec<Facts>>,
    longest_copy: u64,
    crawled_at: u64,
    splits_at: Option<u64>,
    deleted_at: Option<u64>,
}

type Facts = (Option<u8>, bool);
type BoardFacts = Vec<Option<(Option<u16>, Facts)>>;

#[derive(Clone)]
struct Rhythm {
    from: u64,
    hours: u64,
    sleeps: bool,
    offset: u64,
}

impl Rhythm {
    fn on(&self, hour: u64) -> bool {
        (hour + 24 - self.from) % 24 < self.hours
    }
}

#[derive(Clone)]
struct Report {
    posted: u64,
    total: Option<u16>,
    facts: Facts,
    sketch: Sketch,
}

type Holders = Vec<[Vec<usize>; 2]>;

#[derive(Clone, Default)]
struct Computer {
    board: Vec<Option<Report>>,
    matched: bool,
    held: Held,
    archive: BTreeMap<usize, u64>,
    tables: BTreeSet<usize>,
    confirmed: BTreeMap<usize, BTreeSet<usize>>,
    arriving: BTreeMap<usize, u64>,
}

struct Run<'a> {
    network: &'a Network,
    segments: Vec<(String, [u64; 2])>,
    computers: Vec<Computer>,
    known: BTreeMap<BoardFacts, Rc<Holders>>,
    random: Random,
}

impl Run<'_> {
    fn holders(&mut self, peer: usize) -> Rc<Holders> {
        let board = &self.computers[peer].board;
        let posted: Vec<_> = board
            .iter()
            .map(|report| report.as_ref().map(|report| (report.total, report.facts)))
            .collect();
        if let Some(holders) = self.known.get(&posted) {
            return holders.clone();
        }
        let mut offers = Vec::new();
        for (offer, posted) in self.network.offers.iter().zip(&posted) {
            offers.extend(posted.map(|(total_step, (connection, slow_disk))| Offer {
                total_step,
                connection,
                slow_disk,
                ..offer.clone()
            }));
        }
        let board = Board::from(offers);
        let named = |key: &str, job| {
            let order = job_order(&board, job, key.as_bytes());
            let mut peers: Vec<_> = order.iter().map(|p| p.id.parse().unwrap()).collect();
            peers.sort_unstable();
            peers
        };
        let holders: Holders = self
            .segments
            .iter()
            .map(|(key, _)| [Job::Archive, Job::Index].map(|job| named(key, job)))
            .collect();
        let holders = Rc::new(holders);
        self.known.insert(posted, holders.clone());
        holders
    }

    fn sketch(&mut self, peer: usize, now: u64, confirmed: bool) -> Sketch {
        let sizes = &self.segments;
        let computer = &mut self.computers[peer];
        let archive = computer.archive.iter();
        let archive = archive.map(|(&s, &bytes)| (sizes[s].0.clone(), bytes));
        let forget_after = confirmed.then_some(STAY_UP);
        computer.held.update(archive.collect(), now, forget_after);
        computer.held.sketch()
    }

    fn post(&mut self, peer: usize, now: u64, starting: bool) {
        let sketch = self.sketch(peer, now, !starting);
        let computer = &mut self.computers[peer];
        let previous = computer.board[peer].as_ref().and_then(|own| own.total);
        let reports = (0..computer.board.len()).filter_map(|p| {
            let sketch = match &computer.board[p] {
                _ if p == peer => sketch,
                Some(report) => report.sketch,
                None => return None,
            };
            Some((self.network.offers[p].storage, Some(sketch)))
        });
        let total = vote(previous, computer.matched, reports);
        computer.board[peer] = Some(Report {
            posted: now,
            total,
            facts: self.network.facts(peer, (now - MIDNIGHT) / HOUR),
            sketch,
        });
    }

    fn share_boards(&mut self, on: &[usize], now: u64) {
        for author in 0..self.computers.len() {
            let newest = on
                .iter()
                .filter_map(|&p| self.computers[p].board[author].as_ref())
                .filter(|report| now - report.posted < STAY_UP)
                .max_by_key(|report| report.posted)
                .cloned();
            for &peer in on {
                self.computers[peer].board[author] = newest.clone();
            }
        }
        for &peer in on {
            self.computers[peer].matched |= on.len() > 1;
        }
    }

    fn has_room(&self, peer: usize, bytes: u64) -> bool {
        let computer = &self.computers[peer];
        let tables = computer.tables.iter().map(|&s| self.segments[s].1[1]);
        let used: u64 = computer.archive.values().copied().chain(tables).sum();
        used + bytes <= self.network.offers[peer].storage
    }

    fn hand_over(&mut self, on: &[usize], hour: u64) -> bool {
        let views: BTreeMap<_, _> = on.iter().map(|&p| (p, self.holders(p))).collect();
        let mut moved = false;
        for segment in 0..self.segments.len() {
            let names = |peer: usize, job: usize| views[&peer][segment][job].contains(&peer);
            let sources: Vec<_> = on
                .iter()
                .copied()
                .filter(|&p| self.computers[p].archive.contains_key(&segment))
                .collect();
            for &from in &sources {
                let bytes = self.computers[from].archive[&segment];
                for &to in &views[&from][segment][0] {
                    let size = self.computers.get(to).unwrap().archive.get(&segment);
                    if !on.contains(&to) || !names(to, 0) || size.is_some_and(|&size| size <= bytes)
                    {
                        continue;
                    }
                    if size.is_some() || !self.has_room(to, bytes) {
                        continue;
                    }
                    let wait = self.random.below(self.network.longest_copy as usize) as u64;
                    let due = *self.computers[to]
                        .arriving
                        .entry(segment)
                        .or_insert(hour + wait);
                    if hour >= due {
                        self.computers[to].arriving.remove(&segment);
                        self.computers[to].archive.insert(segment, bytes);
                        moved = true;
                    }
                }
            }
            for &peer in on {
                let current = &views[&peer][segment][0];
                let holding: Vec<_> = current
                    .iter()
                    .copied()
                    .filter(|p| on.contains(p) && names(*p, 0))
                    .filter(|&p| self.computers[p].archive.contains_key(&segment))
                    .collect();
                let tables = names(peer, 1) && !sources.is_empty();
                let room = self.has_room(peer, self.segments[segment].1[1]);
                let computer = &mut self.computers[peer];
                if !names(peer, 1) {
                    moved |= computer.tables.remove(&segment);
                } else if tables && room {
                    moved |= computer.tables.insert(segment);
                }
                if names(peer, 0) || !computer.archive.contains_key(&segment) {
                    computer.confirmed.remove(&segment);
                    continue;
                }
                let confirmed = computer.confirmed.entry(segment).or_default();
                confirmed.retain(|p| current.contains(p));
                confirmed.extend(holding);
                if confirmed.len() == current.len() {
                    computer.archive.remove(&segment);
                    computer.confirmed.remove(&segment);
                    moved = true;
                }
            }
        }
        moved
    }

    fn split(&mut self, on: &[usize]) {
        for &peer in on {
            let archive = &mut self.computers[peer].archive;
            if archive.get(&0) == Some(&self.network.segments[0].1[0]) {
                archive.insert(0, self.segments[0].1[0]);
                archive.insert(self.segments.len() - 1, self.segments[0].1[0]);
            }
        }
    }
}

impl Network {
    fn facts(&self, peer: usize, hour: u64) -> Facts {
        let days = self.facts.get(peer);
        days.map_or((None, false), |days| days[(hour / 24) as usize])
    }

    fn random_facts(random: &mut Random, count: usize) -> Vec<Vec<Facts>> {
        let mut days = || {
            let (mut connection, mut disk) = (None, (None, 0));
            let mut facts = |day| {
                let changing = day < LAST_CHANGE;
                if changing && random.next() < 0.3 {
                    connection = Some(random.below(3) as u8);
                }
                let (low, high) = if changing { (1000, 4000) } else { (1500, 3000) };
                let read = (low + random.below(high - low)) as u64;
                disk = next_disk_level(disk, read);
                (connection, disk.0 == Some(true))
            };
            (0..DAYS).map(&mut facts).collect()
        };
        (0..count).map(|_| days()).collect()
    }

    fn connected(&self) -> bool {
        let mut met = BTreeSet::from([0]);
        for _ in &self.rhythms {
            for hour in 0..24 {
                let on = (0..self.rhythms.len()).filter(|&p| self.rhythms[p].on(hour));
                let on: Vec<_> = on.collect();
                if on.iter().any(|peer| met.contains(peer)) {
                    met.extend(on);
                }
            }
        }
        met.len() == self.rhythms.len()
    }

    fn random(seed: u64) -> Self {
        let mut attempts = (0..).map(|attempt| Self::attempt(seed + attempt * 1_000_000));
        attempts.find(Self::connected).unwrap()
    }

    fn on_for_a_few_hours_each_evening(seed: u64) -> Self {
        let mut network = Self::attempt(seed);
        for (offer, rhythm) in network.offers.iter_mut().zip(&mut network.rhythms) {
            offer.reliability_step = offer.reliability_step.map(|step| step % 3);
            rhythm.hours = 2 + rhythm.hours % 8;
            rhythm.from = 18 - rhythm.from % rhythm.hours;
        }
        network
    }

    fn attempt(seed: u64) -> Self {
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
                let step = random.below(4) as u8;
                offer(id, fleet, storage, cores as u64, memory as u64, step)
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
        let small: Vec<_> = (0..random.below(10))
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
        let rhythms = (0..count).map(|_| {
            let always = random.next() < 0.35;
            Rhythm {
                from: random.below(24) as u64,
                hours: if always {
                    24
                } else {
                    2 + random.below(15) as u64
                },
                sleeps: random.next() < 0.5,
                offset: random.below(6) as u64 * HOUR,
            }
        });
        Self {
            offers,
            segments,
            rhythms: rhythms.collect(),
            longest_copy: [1, 3, 12][random.below(3)],
            crawled_at: random.below(48) as u64,
            splits_at: None,
            facts: Self::random_facts(&mut random, count),
            deleted_at: None,
        }
    }

    fn run(&self) -> (u64, Vec<Option<u16>>, usize) {
        let count = self.offers.len();
        let mut segments = self.segments.clone();
        if self.splits_at.is_some() {
            segments[0].1 = segments[0].1.map(|bytes| bytes / 2);
            segments.push((format!("{}/1", segments[0].0), segments[0].1));
        }
        let empty = Computer {
            board: vec![None; count],
            ..Computer::default()
        };
        let mut run = Run {
            network: self,
            segments,
            computers: vec![empty; count],
            known: BTreeMap::new(),
            random: Random(self.segments[0].1[0]),
        };
        let mut waiting: BTreeSet<_> = (0..self.segments.len()).collect();
        let mut before: Option<Rc<Holders>> = None;
        let mut last = 0;
        for hour in 0..DAYS * 24 {
            let now = MIDNIGHT + hour * HOUR;
            let on: Vec<_> = (0..count).filter(|&p| self.rhythms[p].on(hour)).collect();
            for &peer in &on {
                let rhythm = &self.rhythms[peer];
                if hour == 0 || !rhythm.on(hour - 1) && !rhythm.sleeps {
                    run.computers[peer].matched = false;
                    run.computers[peer].confirmed.clear();
                    run.post(peer, now, true);
                    run.sketch(peer, now, true);
                }
            }
            run.share_boards(&on, now);
            for &peer in &on {
                let computer = &run.computers[peer];
                let own = computer.board[peer].as_ref().map(|own| Posted {
                    at: own.posted,
                    total: own.total,
                });
                if renews(
                    own,
                    computer.matched,
                    now,
                    self.rhythms[peer].offset,
                    PERIOD,
                ) {
                    run.post(peer, now + peer as u64, false);
                    run.share_boards(&on, now + count as u64);
                }
            }
            let Some(&first) = on.first() else { continue };
            let holders = run.holders(first);
            waiting.retain(|&segment| {
                let named = holders[segment][0].iter().find(|p| on.contains(p));
                let (Some(&writer), true) = (named, hour >= self.crawled_at) else {
                    return true;
                };
                let bytes = self.segments[segment].1[0];
                run.computers[writer].archive.insert(segment, bytes);
                false
            });
            if self.splits_at.is_some_and(|at| hour >= at) {
                run.split(&on);
            }
            if self.deleted_at.is_some_and(|at| hour >= at) {
                for &peer in &on {
                    run.computers[peer].archive.clear();
                    run.computers[peer].tables.clear();
                }
            }
            let moved = run.hand_over(&on, hour);
            if moved || before.as_ref().is_some_and(|before| *before != holders) {
                last = hour;
            }
            before = Some(holders);
        }
        let totals = (0..count).map(|p| run.computers[p].board[p].as_ref()?.total);
        let stored = |segment| {
            let computers = run.computers.iter();
            let archive = computers
                .clone()
                .filter(|c| c.archive.contains_key(&segment));
            let tables = computers.filter(|c| c.tables.contains(&segment));
            archive.count().min(tables.count())
        };
        let most = (0..run.segments.len()).map(stored).max().unwrap();
        (last, totals.collect(), most)
    }

    fn some_only_by_day(seed: u64) -> Self {
        let mut random = Random(seed);
        let (steady, others) = (1 + random.below(5), 1 + random.below(4));
        let small = random.spread(128.0, 1024.0);
        let large = small * random.spread(2.0, 12.0);
        let from = random.below(24) as u64;
        let hours = 1 + random.below(9) as u64;
        let mut network = Self::day_and_night();
        network.offers = (0..steady + others)
            .map(|id| match id < steady {
                true => offer(id, 0, (small * MIB as f64) as u64, 1, 2, 3),
                false => offer(id, 0, (large * MIB as f64) as u64, 1, 2, 1),
            })
            .collect();
        network.rhythms = (0..steady + others)
            .map(|id| Rhythm {
                from: if id < steady { 0 } else { from },
                hours: if id < steady { 24 } else { hours },
                sleeps: id >= steady && random.next() < 0.3,
                offset: random.below(6) as u64 * HOUR,
            })
            .collect();
        let archive = (small * MIB as f64 * steady as f64 * random.spread(0.03, 0.4)) as u64;
        network.segments = (0..1 + random.below(3))
            .map(|n| {
                (
                    format!("site-{seed}-{n}.test"),
                    [archive >> (2 * n), archive >> (2 * n) << 2],
                )
            })
            .collect();
        network.crawled_at = random.below(48) as u64;
        network.facts = Self::random_facts(&mut random, steady + others);
        network
    }

    fn day_and_night() -> Self {
        let offers = (0..7).map(|id| match id {
            0..4 => offer(id, 0, 512 * MIB, 1, 2, 3),
            _ => offer(id, 0, 4096 * MIB, 1, 2, 1),
        });
        let rhythms = (0..7).map(|id| match id {
            0..4 => (0, 24, 0),
            _ => (13, 6, 4 * HOUR),
        });
        Self {
            offers: offers.collect(),
            segments: vec![("site-42.test".into(), [200 * MIB, 800 * MIB])],
            rhythms: rhythms
                .map(|(from, hours, offset)| Rhythm {
                    from,
                    hours,
                    sleeps: false,
                    offset,
                })
                .collect(),
            facts: Vec::new(),
            longest_copy: 1,
            crawled_at: 14,
            splits_at: None,
            deleted_at: None,
        }
    }
}

fn settles(name: &str, networks: u64, network: fn(u64) -> Network) -> u64 {
    let extra = AtomicU64::new(0);
    std::thread::scope(|scope| {
        for thread in 0..4 {
            let extra = &extra;
            scope.spawn(move || {
                for seed in (thread..networks).step_by(4) {
                    let network = network(seed);
                    let (last, totals, most) = network.run();
                    assert!(last < SETTLED, "{name} {seed} moves data in hour {last}");
                    extra.fetch_add(u64::from(most > 3), Ordering::Relaxed);
                    let mut totals: Vec<_> = totals.into_iter().flatten().collect();
                    totals.sort_unstable();
                    let middle = total_bytes(totals[(totals.len() - 1) / 2]).max(MIB);
                    let archive = network.segments.iter().map(|(_, bytes)| bytes[0]);
                    let copy = (5 * archive.sum::<u64>()).max(MIB);
                    assert!(
                        (copy / 2..=copy * 2).contains(&middle),
                        "{name} {seed} says {middle} for {copy}"
                    );
                }
            });
        }
    });
    extra.into_inner()
}

#[test]
fn quiet_networks_settle_and_then_move_nothing() {
    settles("random network", 300, Network::random);
    settles(
        "network with peers on by day",
        300,
        Network::some_only_by_day,
    );
}

#[test]
fn networks_that_are_on_for_a_few_hours_settle_with_more_than_three_copies() {
    let network = Network::on_for_a_few_hours_each_evening;
    let extra = settles("network on in the evening", 300, network);
    assert!(extra > 150, "{extra} of 300 stored extra copies");
}

#[test]
fn larger_peers_that_are_on_by_day_keep_what_they_took_over() {
    let (last, totals, _) = Network::day_and_night().run();
    assert!(last < 24, "{last}");
    let copy = total_bytes(totals[0].unwrap());
    assert!((750 * MIB..1250 * MIB).contains(&copy), "{copy}");
}

fn two_peers_never_on_at_their_renewal_hour() -> Network {
    let mut network = Network::day_and_night();
    network.offers.truncate(2);
    network.offers[1].fleet = "other".into();
    network.crawled_at = 34;
    network.rhythms = vec![
        Rhythm {
            from: 8,
            hours: 4,
            sleeps: false,
            offset: HOUR,
        };
        2
    ];
    network
}

#[test]
fn two_peers_that_are_never_on_at_their_renewal_hour_follow_the_data() {
    let (last, totals, _) = two_peers_never_on_at_their_renewal_hour().run();
    assert!(last < SETTLED, "{last}");
    for total in totals {
        let copy = total_bytes(total.unwrap());
        assert!((750 * MIB..=1024 * MIB).contains(&copy), "{copy}");
    }
}

#[test]
fn two_peers_that_are_never_on_at_their_renewal_hour_forget_deleted_data() {
    let mut network = two_peers_never_on_at_their_renewal_hour();
    network.deleted_at = Some(2 * 24);
    let (_, totals, _) = network.run();
    assert_eq!(totals, [Some(0); 2]);
}

#[test]
fn a_split_settles_within_four_days() {
    for seed in 0..100 {
        let mut network = Network::random(seed);
        for rhythm in &mut network.rhythms {
            (rhythm.from, rhythm.hours) = (0, 24);
        }
        network.splits_at = Some(SETTLED);
        let (last, ..) = network.run();
        assert!((SETTLED..SETTLED + 96).contains(&last), "{seed} {last}");
    }
}
