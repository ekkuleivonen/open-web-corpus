use super::Budget;
use iroh::EndpointId;
use owc_control::protocol::SqlStats;
use owc_query::{
    QueryLimits,
    distributed::{Cost, Operations},
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::{sync::Semaphore, time::Instant};

const OPTIMISER: u8 = 2;
pub(super) const CAPACITY: usize = 2;

type Key = (
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
);
type Statistics = Arc<Mutex<BTreeMap<Key, SqlStats>>>;

fn bucket(stats: &mut BTreeMap<Key, SqlStats>, key: Key) -> &mut SqlStats {
    stats.entry(key).or_insert_with(|| SqlStats {
        optimiser: OPTIMISER,
        role: key.0.into(),
        pattern: key.1.into(),
        outcome: key.2.into(),
        limiting_resource: key.3.map(String::from),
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
    pub(super) crawls: super::crawls::Cache,
    pub(in crate::replication) workers: Arc<Semaphore>,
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
            crawls: Default::default(),
            workers: Arc::new(Semaphore::new(CAPACITY)),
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
    pub(super) unavailable: std::collections::BTreeSet<EndpointId>,
    pub(super) budget: Arc<Budget>,
    pub(super) workers: usize,
    pub(super) rows: usize,
    pub(super) costs: Vec<Cost>,
    pub(super) operations: Operations,
    resource: Option<&'static str>,
}

impl Service {
    pub(super) fn refused(&self, pattern: &'static str) {
        bucket(
            &mut self.statistics.lock().unwrap(),
            ("holder", pattern, "failed", None),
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
            unavailable: Default::default(),
            budget: Budget::new(limit),
            workers: 0,
            rows: 0,
            costs: vec![],
            operations: Operations::new(),
            resource: None,
        }
    }
}

pub(super) fn resource(error: &str) -> Option<&'static str> {
    let error = error
        .strip_suffix("; discard partial rows")
        .unwrap_or(error);
    let error = [
        "Execution error: ",
        "Error during planning: ",
        "incomplete SQL coverage: ",
        "External error: code: 'Some resource has been exhausted', message: ",
    ]
    .iter()
    .find_map(|prefix| error.strip_prefix(prefix))
    .unwrap_or(error);
    match error {
        "coordinator SQL transfer limit exceeded" | "worker SQL transfer limit exceeded" => {
            Some("transfer")
        }
        "worker SQL time limit exceeded" | "crawl coverage time limit exceeded" => Some("time"),
        "worker SQL memory limit exceeded" | "crawl coverage memory limit exceeded" => {
            Some("memory")
        }
        "worker SQL temporary storage limit exceeded" => Some("scratch"),
        "SQL reply message limit exceeded"
        | "\"SQL reply message limit exceeded\""
        | "SQL row exceeds the worker message limit" => Some("message"),
        "SQL input stream limit exceeded" => Some("streams"),
        "SQL crawl key limit exceeded" | "worker SQL crawl key limit exceeded" => {
            Some("crawl_keys")
        }
        "SQL request limit exceeded" => Some("request"),
        "SQL worker limit exceeded" => Some("workers"),
        "crawl lookup limit exceeded" | "SQL discovery exceeded its limit; narrow the query" => {
            Some("discovery")
        }
        _ if error.starts_with("the query took more than ") => Some("time"),
        _ if error.starts_with("the query needed more than ") && error.contains(" of memory,") => {
            Some("memory")
        }
        _ if error.starts_with("the query needed more than ")
            && error.contains(" of temporary disk space;") =>
        {
            Some("scratch")
        }
        _ if error.starts_with("the answer is more than ")
            || error.starts_with("one row needs a frame of ")
            || error.starts_with("the column names need ") =>
        {
            Some("output")
        }
        _ => None,
    }
}

impl Report {
    pub(super) fn failed(&mut self, error: &str) {
        self.outcome = "failed";
        self.resource = resource(error);
    }
}

impl Drop for Report {
    fn drop(&mut self) {
        let t = self.budget.traffic();
        if t.exhausted {
            self.resource = Some("transfer");
        } else if let Some(reason) = self.costs.iter().find_map(Cost::failure) {
            if reason == "failed" {
                self.outcome = "failed";
            } else {
                self.resource = Some(reason);
            }
        }
        if self.resource.is_some() {
            self.outcome = "limit";
        }
        let mut stats = self.statistics.lock().unwrap();
        let entry = bucket(
            &mut stats,
            (self.role, self.pattern, self.outcome, self.resource),
        );
        for (&operation, &n) in &self.operations {
            *entry
                .operations
                .get_or_insert_default()
                .entry(operation.into())
                .or_default() += n;
        }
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
    pub fn crawl_scans(&self) -> usize {
        self.crawls.scans.load(std::sync::atomic::Ordering::Relaxed)
    }
    pub fn free(&self) -> usize {
        self.workers.available_permits()
    }
}
