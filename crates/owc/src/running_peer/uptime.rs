use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::ensure;
use iroh::Watcher;
use owc_control::{TimeOn, reports::Connection};
use serde::{Deserialize, Serialize};

use super::{disk, reports::connection};
use crate::{browser::Clock, discovery::Discovery};

const FILE: &str = "uptime.json";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const HOUR: i64 = 3600;
const DAY: u64 = 24 * 3600;
const KEPT: i64 = 30 * DAY as i64;
const SAMPLED_EVERY: Duration = Duration::from_secs(60);
const SAMPLES_PER_SAVE: u32 = 5;
const LONGEST_SAMPLE: u64 = 120;
const LONGEST_UPDATE: i64 = 120;
const NEWCOMER: u8 = 1;
const UP: [u64; 4] = [0, 25, 55, 95];
const DOWN: [u64; 4] = [0, 15, 45, 85];
const POOR_DAYS: u32 = 5;
const MOST_WAITING: usize = 5000;

fn length(stretches: &[i32]) -> i64 {
    stretches.iter().map(|s| i64::from(s.unsigned_abs())).sum()
}

fn add(stretches: &mut Vec<i32>, seconds: i32) {
    let short = |s: i32| u64::from(s.unsigned_abs()) < SAMPLED_EVERY.as_secs();
    match &mut stretches[..] {
        _ if seconds == 0 => (),
        [.., last] if last.signum() == seconds.signum() => *last = last.saturating_add(seconds),
        [.., before, first, second] if short(*first) && short(*second) => {
            *before = before.saturating_add(*second);
            *first = first.saturating_add(seconds);
            stretches.pop();
        }
        _ => stretches.push(seconds),
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Run {
    gap: i64,
    update: bool,
    stretches: Vec<i32>,
}

impl Run {
    fn length(&self) -> i64 {
        self.gap + length(&self.stretches)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Record {
    version: String,
    clock: Option<i64>,
    since: Option<i64>,
    until: i64,
    stretches: Vec<i32>,
    waiting: Vec<Run>,
    step: Option<u8>,
    step_day: i64,
    connections: connection::Week,
}

impl Record {
    fn hash(&self) -> anyhow::Result<String> {
        Ok(blake3::hash(&serde_json::to_vec(self)?).to_string())
    }

    fn parse(bytes: &[u8]) -> anyhow::Result<Self> {
        let (hash, record): (String, Self) = serde_json::from_slice(bytes)?;
        ensure!(hash == record.hash()?, "the record does not match its hash");
        Ok(record)
    }

    fn set_days(&mut self, days: [u8; 30], now: i64) {
        *self = Self {
            clock: self.clock,
            since: Some(now - KEPT),
            until: now - KEPT,
            step: self.step,
            connections: std::mem::take(&mut self.connections),
            ..Self::default()
        };
        for hours in days {
            let on = i64::from(hours.min(24)) * 3600;
            self.place(on);
            self.place(on - DAY as i64);
        }
    }

    fn save(&self, path: &Path) -> anyhow::Result<()> {
        disk::save(path, &(self.hash()?, self))
    }

    fn join_oldest(&mut self) {
        let entries = |run: &Run| 1 + run.stretches.len();
        while self.waiting.iter().map(entries).sum::<usize>() > MOST_WAITING {
            let first = &mut self.waiting[0].stretches;
            if first.len() > 2 {
                let oldest = first.remove(0);
                first[1] += oldest;
                continue;
            }
            let mut joined = self.waiting.remove(0);
            let next = &mut self.waiting[0];
            for &seconds in &next.stretches {
                add(&mut joined.stretches, seconds);
            }
            joined.gap += next.gap;
            joined.update = false;
            *next = joined;
        }
    }

    fn place(&mut self, seconds: i64) {
        let added = seconds.clamp(-KEPT, KEPT);
        let recorded = self.until - self.since.unwrap_or(self.until);
        let mut extra = recorded.min(KEPT) + added.abs() - KEPT;
        self.until += seconds.abs();
        add(&mut self.stretches, added as i32);
        while extra > 0 {
            let first = i64::from(self.stretches[0]);
            if first.abs() > extra {
                self.stretches[0] = (first - first.signum() * extra) as i32;
            } else {
                self.stretches.remove(0);
            }
            extra -= first.abs();
        }
    }

    fn confirm(&mut self, now: i64) {
        let start = now - self.waiting.iter().map(Run::length).sum::<i64>();
        if self.since.is_none() {
            self.since = Some(start);
            self.until = start;
        }
        let mut missing = start - self.until;
        for update in [false, true] {
            let runs = self.waiting.iter_mut().rev();
            for run in runs.filter(|run| run.update == update) {
                let gap = (run.gap + missing).max(0);
                missing -= gap - run.gap;
                run.gap = gap;
            }
        }
        for run in std::mem::take(&mut self.waiting) {
            let on = run.update && run.gap <= LONGEST_UPDATE;
            self.place(if on { run.gap } else { -run.gap });
            for seconds in run.stretches {
                self.place(seconds.into());
            }
        }
    }
}

pub(crate) fn begin(dir: &Path) -> anyhow::Result<()> {
    let now = SystemTime::UNIX_EPOCH.elapsed()?;
    let record = Record {
        version: VERSION.into(),
        clock: Some(now.as_secs() as i64),
        ..Record::default()
    };
    record.save(&dir.join(FILE))
}

pub(crate) struct Uptime {
    path: PathBuf,
    record: Record,
    problem: Option<String>,
    readable_until: i64,
    confirmed: bool,
    sampled: Duration,
}

impl Uptime {
    pub(super) fn open(dir: &Path, clock: &Clock, days: Option<[u8; 30]>) -> Self {
        let path = dir.join(FILE);
        let (mut record, problem) = match disk::read_list(&path, Record::parse) {
            Ok((record, _)) => (record, None),
            Err(error) => {
                let problem = format!(
                    "The uptime record cannot be read, so nothing is added to it: {}: {error:#}",
                    path.display()
                );
                tracing::warn!("{problem}");
                (Record::default(), Some(problem))
            }
        };
        let (sampled, wall) = clock.times();
        let wall = wall.as_secs() as i64;
        if let Some(days) = days {
            record.set_days(days, wall);
        }
        let update = std::mem::replace(&mut record.version, VERSION.into()) != VERSION;
        let stopped = record.clock.replace(wall).unwrap_or(wall);
        let readable_until = std::fs::metadata(&path)
            .and_then(|file| file.modified())
            .ok()
            .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |at| at.as_secs() as i64);
        let mut uptime = Self {
            path,
            record,
            problem,
            readable_until,
            confirmed: false,
            sampled,
        };
        uptime.update_step();
        uptime.record.waiting.push(Run {
            gap: (wall - stopped).max(0),
            update,
            stretches: vec![],
        });
        uptime.record.join_oldest();
        uptime
    }

    fn sample(&mut self, clock: &Clock, online: bool) {
        let (steady, wall) = clock.times();
        let passed = steady.saturating_sub(self.sampled).as_secs();
        self.sampled += Duration::from_secs(passed);
        let on = online && passed <= LONGEST_SAMPLE;
        let seconds = if on { passed as i64 } else { -(passed as i64) };
        self.record.clock = Some(wall.as_secs() as i64);
        let Some(run) = self.record.waiting.last_mut() else {
            self.record.place(seconds);
            return self.update_step();
        };
        add(&mut run.stretches, seconds as i32);
        self.record.join_oldest();
        if let Some(now) = clock.true_time() {
            self.record.confirm(now.as_secs() as i64);
            self.confirmed = true;
            self.update_step();
        }
    }

    fn note_connection(&mut self, connection: Connection) {
        let minute = self.record.until / 60;
        if self.known() && minute % 60 == 30 {
            self.record.connections.note(minute / 60, connection);
        }
    }

    pub(super) fn connection(&self) -> Option<Connection> {
        self.record.connections.steady
    }

    pub(super) fn step(&self, posted: Option<u8>) -> Option<u8> {
        let (step, unknown) = if self.problem.is_some() {
            let now = self.record.clock.unwrap_or_default();
            (posted, now - self.readable_until)
        } else {
            let waiting = self.record.waiting.iter();
            let unknown = waiting.map(|run| length(&run.stretches)).sum();
            (self.record.step.or(Some(NEWCOMER)), unknown)
        };
        step.filter(|_| unknown <= DAY as i64)
    }

    pub(super) fn fell_below(&mut self, posted: Option<u8>) -> bool {
        std::mem::take(&mut self.confirmed)
            && self.step(None).unwrap_or(NEWCOMER) < posted.unwrap_or(NEWCOMER)
    }

    fn update_step(&mut self) {
        if !self.known() {
            return;
        }
        let record = &self.record;
        let day = (record.until - record.since.unwrap_or(record.until)) / DAY as i64;
        if day > record.step_day {
            self.record.step = Some(self.next_step(record.step.unwrap_or(NEWCOMER)));
            self.record.step_day = day;
            self.record.connections.update(self.record.until / HOUR);
        }
    }

    fn next_step(&self, step: u8) -> u8 {
        let week = self.last(7 * DAY, 0);
        let month = self.last(30 * DAY, 0);
        let highest = |lines: [u64; 4], earned: bool| {
            let reached = |&step: &u8| {
                let line = lines[usize::from(step)];
                [week, month]
                    .iter()
                    .all(|t| t.on_seconds * 100 >= line * (t.on_seconds + t.off_seconds))
                    && (!earned || week.on_seconds * 100 >= line * 7 * DAY)
            };
            (0..=3).rev().find(reached).unwrap_or(0)
        };
        let up = highest(UP, true);
        if up > step {
            up
        } else if self
            .days_below(DOWN[usize::from(step)])
            .is_some_and(|days| days >= POOR_DAYS)
        {
            step.min(highest(DOWN, false))
        } else {
            step
        }
    }

    fn save(&self) {
        if self.problem.is_none()
            && let Err(error) = self.record.save(&self.path)
        {
            tracing::warn!(
                error = format!("{error:#}"),
                "cannot save the uptime record"
            );
        }
    }

    pub(crate) fn problem(&self) -> Option<String> {
        self.problem.clone()
    }

    fn last(&self, from: u64, to: u64) -> TimeOn {
        let mut time = [0, 0];
        let mut end = 0;
        for &seconds in self.record.stretches.iter().rev() {
            let start = end;
            end += u64::from(seconds.unsigned_abs());
            time[usize::from(seconds > 0)] += end.min(from).saturating_sub(start.max(to));
        }
        TimeOn {
            on_seconds: time[1],
            off_seconds: time[0],
        }
    }

    fn known(&self) -> bool {
        self.problem.is_none() && self.record.waiting.is_empty()
    }

    fn days_below(&self, percent: u64) -> Option<u32> {
        let full_days = length(&self.record.stretches) as u64 / DAY;
        let below =
            |day: &u64| self.last((day + 1) * DAY, day * DAY).on_seconds * 100 < percent * DAY;
        self.known()
            .then(|| (0..full_days).filter(below).count() as u32)
    }

    pub(crate) fn info(&self) -> Option<owc_control::Uptime> {
        let since = self.record.since.filter(|_| self.known())?;
        Some(owc_control::Uptime {
            since_seconds: since as u64,
            last_7_days: self.last(7 * DAY, 0),
            last_30_days: self.last(30 * DAY, 0),
        })
    }
}

impl Discovery {
    fn online(&self, neighbours: &BTreeMap<String, Connection>) -> bool {
        let relays = self.endpoint().home_relay_status().get();
        !neighbours.is_empty() || relays.iter().any(|relay| relay.is_connected())
    }

    async fn sample_uptime(&self) {
        let neighbours = self.connections().await;
        let clock = self.running_peer.read_clock();
        let mut uptime = self.running_peer.uptime.lock().unwrap();
        uptime.sample(&clock, self.online(&neighbours));
        if let Some(connection) = connection::over(neighbours.values()) {
            uptime.note_connection(connection);
        }
    }

    pub(super) async fn keep_uptime(&self) {
        if self.is_solo() {
            return;
        }
        loop {
            self.running_peer.uptime.lock().unwrap().save();
            for _ in 0..SAMPLES_PER_SAVE {
                tokio::time::sleep(SAMPLED_EVERY).await;
                self.sample_uptime().await;
            }
        }
    }

    pub(crate) async fn save_uptime(&self) {
        if !self.is_solo() {
            self.sample_uptime().await;
            self.running_peer.uptime.lock().unwrap().save();
        }
    }
}

#[cfg(test)]
impl Uptime {
    pub(super) fn confirmed_days(dir: &Path, days: [u8; 30]) -> Self {
        let now = Duration::from_secs(1_800_000_000);
        let mut clock = Clock::at(now, now);
        clock.checked(0);
        let mut uptime = Self::open(dir, &clock, Some(days));
        uptime.sample(&clock, true);
        uptime
    }

    pub(super) fn with_connection(dir: &Path, connection: Connection) -> Self {
        let mut uptime = Self::confirmed_days(dir, [24; 30]);
        uptime.record.connections.steady = Some(connection);
        uptime
    }
}

#[cfg(test)]
mod tests;
