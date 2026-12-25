use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::ensure;
use iroh::Watcher;
use owc_control::TimeOn;
use serde::{Deserialize, Serialize};

use super::disk;
use crate::{browser::Clock, discovery::Discovery};

const FILE: &str = "uptime.json";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const HOUR: u64 = 3600;
const KEPT_HOURS: usize = 720;
const SAMPLED_EVERY: Duration = Duration::from_secs(60);
const SAMPLES_PER_SAVE: u32 = 5;
const LONGEST_SAMPLE: u64 = 120;
const LONGEST_UPDATE: u64 = 120;

#[derive(Default, Serialize, Deserialize)]
struct Hours {
    seconds: u64,
    on: Vec<u16>,
}

impl Hours {
    fn add(&mut self, mut seconds: u64, mut on: u64) {
        while seconds > 0 {
            let filled = self.seconds % HOUR;
            if filled == 0 {
                self.on.push(0);
            }
            let part = seconds.min(HOUR - filled);
            let share = on * part / seconds;
            *self.on.last_mut().unwrap() += share as u16;
            self.seconds += part;
            seconds -= part;
            on -= share;
        }
        let old = self.on.len().saturating_sub(KEPT_HOURS);
        self.on.drain(..old);
    }

    fn append(&mut self, later: Self) {
        let mut left = later.span(later.on.len());
        self.add(later.seconds - left, 0);
        for on in later.on {
            let part = left.min(HOUR);
            self.add(part, on.into());
            left -= part;
        }
    }

    fn span(&self, hours: usize) -> u64 {
        (hours as u64 * HOUR).saturating_sub(self.seconds.next_multiple_of(HOUR) - self.seconds)
    }

    fn valid(&self) -> bool {
        self.seconds <= u32::MAX.into()
            && self.on.len() as u64 == self.seconds.div_ceil(HOUR).min(KEPT_HOURS as u64)
            && self.on.iter().all(|&on| u64::from(on) <= HOUR)
    }

    fn last(&self, days: usize) -> TimeOn {
        let hours = self.on.len().min(days * 24);
        let on_seconds = self
            .on
            .iter()
            .rev()
            .take(hours)
            .map(|&on| u64::from(on))
            .sum();
        TimeOn {
            on_seconds,
            off_seconds: self.span(hours).saturating_sub(on_seconds),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Record {
    version: String,
    until: Option<u64>,
    hours: Hours,
    waiting: Hours,
}

pub(crate) struct Uptime {
    path: PathBuf,
    record: Record,
    updated: bool,
    placed: bool,
    sampled: Duration,
}

impl Uptime {
    pub(super) fn open(dir: &Path, clock: &Clock) -> Self {
        let path = dir.join(FILE);
        let mut record = disk::read_list(&path, |bytes| {
            let record: Record = serde_json::from_slice(bytes)?;
            ensure!(
                record.hours.valid() && record.waiting.valid(),
                "the hours do not add up"
            );
            Ok(record)
        })
        .unwrap_or_else(|error| {
            tracing::warn!(
                error = format!("{error:#}"),
                "cannot read the uptime record"
            );
            Default::default()
        })
        .0;
        let updated = std::mem::replace(&mut record.version, VERSION.into()) != VERSION;
        Self {
            path,
            record,
            updated,
            placed: false,
            sampled: clock.times().0,
        }
    }

    fn sample(&mut self, clock: &Clock, online: bool) {
        let (steady, now) = clock.times();
        let seconds = steady.saturating_sub(self.sampled).as_secs();
        self.sampled += Duration::from_secs(seconds);
        let on = online && seconds <= LONGEST_SAMPLE;
        let record = &mut self.record;
        record.waiting.add(seconds, if on { seconds } else { 0 });
        let Some(now) = now.map(|now| now.as_secs()) else {
            return;
        };
        let waiting = std::mem::take(&mut record.waiting);
        if !self.placed
            && let Some(until) = record.until
        {
            let gap = now.saturating_sub(until.saturating_add(waiting.seconds));
            let on = self.updated && gap <= LONGEST_UPDATE;
            record.hours.add(gap, if on { gap } else { 0 });
        }
        self.placed = true;
        record.hours.append(waiting);
        record.until = Some(now);
    }

    fn save(&self) {
        if let Err(error) = disk::save(&self.path, &self.record) {
            tracing::warn!(
                error = format!("{error:#}"),
                "cannot save the uptime record"
            );
        }
    }

    pub(crate) fn info(&self) -> Option<owc_control::Uptime> {
        let hours = &self.record.hours;
        Some(owc_control::Uptime {
            since_seconds: self.record.until?.saturating_sub(hours.seconds),
            last_7_days: hours.last(7),
            last_30_days: hours.last(30),
            waiting_seconds: self.record.waiting.seconds,
        })
    }
}

impl Discovery {
    async fn online(&self) -> bool {
        let relays = self.endpoint().home_relay_status().get();
        relays.iter().any(|relay| relay.is_connected()) || !self.connections().await.is_empty()
    }

    async fn sample_uptime(&self) {
        let online = self.online().await;
        let clock = self.replication.read_clock();
        self.replication
            .uptime
            .lock()
            .unwrap()
            .sample(&clock, online);
    }

    pub(super) async fn keep_uptime(&self) {
        while !self.is_solo() {
            for _ in 0..SAMPLES_PER_SAVE {
                tokio::time::sleep(SAMPLED_EVERY).await;
                self.sample_uptime().await;
            }
            self.replication.uptime.lock().unwrap().save();
        }
    }

    pub(crate) async fn save_uptime(&self) {
        if !self.is_solo() {
            self.sample_uptime().await;
            self.replication.uptime.lock().unwrap().save();
        }
    }
}

#[cfg(test)]
mod tests;
