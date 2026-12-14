use super::Budget;
#[cfg(test)]
use iroh::EndpointId;
use owc_query::{QueryLimits, distributed::Cost};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::{sync::Semaphore, time::Instant};

const OPTIMISER: u8 = 1;
pub(super) const CAPACITY: usize = 2;

#[derive(Debug, Default)]
struct Totals {
    calls: u64,
    workers: u64,
    rows: u64,
    sent: u64,
    received: u64,
    millis: u64,
    memory: u64,
    spills: u64,
}

type Statistics = Arc<Mutex<BTreeMap<(u8, &'static str, &'static str, &'static str), Totals>>>;

pub(in crate::replication) struct Service {
    statistics: Statistics,
    pub(in crate::replication) workers: Semaphore,
    #[cfg(test)]
    pub limit: std::sync::atomic::AtomicUsize,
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
            #[cfg(test)]
            limit: std::sync::atomic::AtomicUsize::new(usize::MAX),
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
        self.statistics
            .lock()
            .unwrap()
            .entry((OPTIMISER, "holder", pattern, "failed"))
            .or_default()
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
        let outcome = if t.exhausted { "limit" } else { self.outcome };
        let mut stats = self.statistics.lock().unwrap();
        let entry = stats
            .entry((OPTIMISER, self.role, self.pattern, outcome))
            .or_default();
        entry.calls += 1;
        entry.workers += self.workers as u64;
        entry.sent += t.sent as u64;
        entry.received += t.received as u64;
        entry.millis += self.started.elapsed().as_millis() as u64;
        entry.rows += self.rows as u64;
        for plan in &self.costs {
            let (rows, memory, spills) = plan.measurements();
            if self.role == "holder" {
                entry.rows += rows as u64;
            }
            entry.memory = entry.memory.max(memory as u64);
            entry.spills += spills as u64;
        }
    }
}

#[cfg(test)]
impl Service {
    pub fn stats(&self) -> String {
        let entries = self.statistics.lock().unwrap();
        assert!(entries.len() <= 2 * 3 * 4);
        format!("{entries:?}")
    }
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
