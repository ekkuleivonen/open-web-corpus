use super::Budget;
#[cfg(test)]
use iroh::EndpointId;
use owc_control::protocol::SqlStats;
use owc_query::{QueryLimits, distributed::Cost};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::{sync::Semaphore, time::Instant};

const OPTIMISER: u8 = 1;
pub(super) const CAPACITY: usize = 2;

type Key = (&'static str, &'static str, &'static str);
type Statistics = Arc<Mutex<BTreeMap<Key, SqlStats>>>;

fn bucket(stats: &mut BTreeMap<Key, SqlStats>, key: Key) -> &mut SqlStats {
    stats.entry(key).or_insert_with(|| SqlStats {
        optimiser: OPTIMISER,
        role: key.0.into(),
        pattern: key.1.into(),
        outcome: key.2.into(),
        ..Default::default()
    })
}

impl super::Replication {
    pub(crate) fn sql_status(&self) -> Vec<SqlStats> {
        self.sql
            .statistics
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect()
    }
}

pub(in crate::replication) struct Service {
    statistics: Statistics,
    pub(in crate::replication) workers: Semaphore,
    pub(in crate::replication) inputs: Arc<Semaphore>,
    #[cfg(test)]
    pub scans: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub limit: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub deadline_ms: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    pub plans: Mutex<Vec<String>>,
    #[cfg(test)]
    pub(super) incoming: Mutex<Vec<(EndpointId, usize)>>,
}

impl Default for Service {
    fn default() -> Self {
        Self {
            statistics: Default::default(),
            workers: Semaphore::new(CAPACITY),
            inputs: Arc::new(Semaphore::new(super::COVERAGE_BYTES)),
            #[cfg(test)]
            scans: Default::default(),
            #[cfg(test)]
            limit: std::sync::atomic::AtomicUsize::new(usize::MAX),
            #[cfg(test)]
            deadline_ms: std::sync::atomic::AtomicU64::new(u64::MAX),
            #[cfg(test)]
            plans: Default::default(),
            #[cfg(test)]
            incoming: Default::default(),
        }
    }
}

pub(super) struct Report {
    statistics: Statistics,
    role: &'static str,
    pub(super) pattern: &'static str,
    pub(super) outcome: &'static str,
    pub(super) started: Instant,
    pub(super) budget: Arc<Budget>,
    pub(super) workers: usize,
    pub(super) rows: usize,
    pub(super) costs: Vec<Cost>,
}

impl Service {
    pub(super) fn refused(&self, pattern: &'static str) {
        bucket(
            &mut self.statistics.lock().unwrap(),
            ("holder", pattern, "failed"),
        )
        .calls += 1;
    }
    pub(super) fn report(&self, role: &'static str, limits: QueryLimits) -> Report {
        let limit = (limits.memory / 2).min(limits.output.saturating_mul(4));
        #[cfg(test)]
        let limit = limit.min(self.limit.load(std::sync::atomic::Ordering::Relaxed));
        Report {
            statistics: self.statistics.clone(),
            role,
            pattern: "scan",
            outcome: "cancelled",
            started: Instant::now(),
            budget: Budget::new(limit),
            workers: 0,
            rows: 0,
            costs: vec![],
        }
    }
}

impl Drop for Report {
    fn drop(&mut self) {
        let t = self.budget.traffic();
        let outcome = if t.exhausted {
            "limit"
        } else {
            self.costs
                .iter()
                .find_map(Cost::failure)
                .unwrap_or(self.outcome)
        };
        let mut stats = self.statistics.lock().unwrap();
        let entry = bucket(&mut stats, (self.role, self.pattern, outcome));
        entry.calls += 1;
        entry.workers += self.workers as u64;
        entry.sent_bytes += t.sent as u64;
        entry.received_bytes += t.received as u64;
        entry.elapsed_ms += self.started.elapsed().as_millis() as u64;
        entry.rows += self.rows as u64;
        for plan in &self.costs {
            let (rows, memory, spills) = plan.measurements();
            if self.role == "holder" {
                entry.rows += rows as u64;
            }
            entry.peak_memory_bytes = entry.peak_memory_bytes.max(memory as u64);
            entry.spilled_bytes += spills as u64;
        }
    }
}

#[cfg(test)]
impl Service {
    pub fn traffic(&self, requester: EndpointId) -> (usize, usize) {
        self.incoming
            .lock()
            .unwrap()
            .drain(..)
            .fold((0, 0), |(direct, other), (id, n)| {
                if id == requester {
                    (direct + n, other)
                } else {
                    (direct, other + n)
                }
            })
    }
    pub fn free(&self) -> usize {
        self.workers.available_permits()
    }
}
