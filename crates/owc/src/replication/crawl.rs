use std::sync::{Arc, Mutex};

use anyhow::Result;
use owc_control::Contribution;
use owc_crawl::{CrawlStore, archival::Pending, work::Job};
use owc_fetcher::{AddressCheck, Fetcher, Lookup};
use owc_logs::Logs;
use tokio::sync::Notify;

use super::Replication;

const FETCH_MEMORY: u64 = (1 << 30) + (128 << 20);

pub(super) trait Helper: Send + Sync {
    fn logs(&self) -> &Logs;
    fn fetch_timeout(&self) -> std::time::Duration;
    fn ready(&self, site: &str) -> bool;
    fn borrow<'a>(
        &'a self,
        store: &'a CrawlStore,
        job: Job,
        clock: owc_fetcher::fetch::CaptureClock,
    ) -> Pending<'a, Result<super::dispatcher::Visit>>;
}

struct Local<L, C> {
    fetcher: Arc<Fetcher<L, C>>,
    logs: Logs,
}

impl<L: Lookup, C: AddressCheck> Helper for Local<L, C> {
    fn fetch_timeout(&self) -> std::time::Duration {
        self.fetcher.fetch_timeout()
    }
    fn logs(&self) -> &Logs {
        &self.logs
    }
    fn ready(&self, site: &str) -> bool {
        self.fetcher.ready(site)
    }
    fn borrow<'a>(
        &'a self,
        store: &'a CrawlStore,
        job: Job,
        clock: owc_fetcher::fetch::CaptureClock,
    ) -> Pending<'a, Result<super::dispatcher::Visit>> {
        Box::pin(store.borrow(&self.fetcher, job, clock, &self.logs))
    }
}

#[derive(Default)]
pub(super) struct FetchSlots {
    active: Mutex<usize>,
    released: Notify,
}

pub(super) struct FetchPermit<'a> {
    slots: &'a FetchSlots,
}

impl Drop for FetchPermit<'_> {
    fn drop(&mut self) {
        let mut active = self.slots.active.lock().unwrap();
        *active -= 1;
        drop(active);
        self.slots.released.notify_waiters();
    }
}

impl FetchSlots {
    pub(super) fn try_acquire(&self, limit: usize) -> Option<FetchPermit<'_>> {
        let mut active = self.active.lock().unwrap();
        if *active < limit {
            *active += 1;
            Some(FetchPermit { slots: self })
        } else {
            None
        }
    }

    pub(super) async fn acquire(&self, limit: usize) -> Option<FetchPermit<'_>> {
        if limit == 0 {
            return None;
        }
        loop {
            let notified = self.released.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(permit) = self.try_acquire(limit) {
                return Some(permit);
            }
            notified.await;
        }
    }
}

pub(super) fn willing(contribution: &Contribution) -> bool {
    contribution.cpu_millicores.is_some_and(|n| n > 0)
        && contribution.memory_bytes.is_some_and(|n| n >= FETCH_MEMORY)
}

pub(super) fn fetch_concurrency(contribution: &Contribution) -> usize {
    if !willing(contribution) {
        return 0;
    }
    let by_cpu = (contribution.cpu_millicores.unwrap_or(0) / 1000).max(1) as usize;
    let by_mem = (contribution.memory_bytes.unwrap_or(0) / FETCH_MEMORY) as usize;
    by_cpu.min(by_mem).min(super::routes::CONTACTS)
}

impl Replication {
    pub(crate) fn enable_crawling<L: Lookup, C: AddressCheck>(
        &self,
        fetcher: Arc<Fetcher<L, C>>,
        logs: Logs,
    ) {
        assert!(self.helper.set(Box::new(Local { fetcher, logs })).is_ok());
    }

    pub(super) fn capacity(&self) -> Result<Contribution> {
        let limits = self.settings.read()?;
        Ok(self.local_contribution(&limits, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contribution(cpu: Option<u64>, mem: Option<u64>) -> Contribution {
        Contribution {
            cpu_millicores: cpu,
            memory_bytes: mem,
            disk_bytes: Some(10 << 30),
            ..Default::default()
        }
    }

    #[test]
    fn fetch_concurrency_scales_with_cpu_and_memory_up_to_contacts() {
        assert_eq!(fetch_concurrency(&contribution(None, Some(4 << 30))), 0);
        assert_eq!(fetch_concurrency(&contribution(Some(0), Some(4 << 30))), 0);
        assert_eq!(
            fetch_concurrency(&contribution(Some(2000), Some(FETCH_MEMORY - 1))),
            0
        );
        assert_eq!(
            fetch_concurrency(&contribution(Some(500), Some(2 << 30))),
            1
        );
        assert_eq!(
            fetch_concurrency(&contribution(Some(2000), Some(3 << 30))),
            2
        );
        assert_eq!(
            fetch_concurrency(&contribution(Some(8000), Some(4 << 30))),
            3
        );
        assert_eq!(
            fetch_concurrency(&contribution(Some(64_000), Some(128 << 30))),
            super::super::routes::CONTACTS
        );
    }

    #[tokio::test]
    async fn fetch_slots_enforce_limit_and_wake_waiters_on_drop() {
        let slots = Arc::new(FetchSlots::default());
        assert!(slots.try_acquire(0).is_none());
        assert!(slots.acquire(0).await.is_none());

        let first = slots.try_acquire(2).unwrap();
        let second = slots.try_acquire(2).unwrap();
        assert!(slots.try_acquire(2).is_none());

        let waiting_slots = Arc::clone(&slots);
        let waiter = tokio::spawn(async move {
            let permit = waiting_slots.acquire(2).await;
            permit.is_some()
        });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());

        drop(first);
        assert!(waiter.await.unwrap());
        drop(second);
        assert!(slots.try_acquire(1).is_some());
    }
}
