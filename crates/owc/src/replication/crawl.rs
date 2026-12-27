use std::sync::{Arc, Mutex};

use anyhow::Result;
use owc_control::{Contribution, FetchMemory};
use owc_crawl::{CrawlStore, archival::Pending, work::Job};
use owc_fetcher::{AddressCheck, Fetcher, Lookup};
use tokio::sync::Notify;

use super::Replication;

pub(super) const FETCH_MEMORY: u64 = 768 << 20;

pub(super) trait Helper: Send + Sync {
    fn fetch_timeout(&self) -> std::time::Duration;
    fn site_cooldown(&self, site: &str) -> Option<std::time::Duration>;
    fn try_take_site(&self, site: &str) -> Result<(), std::time::Duration>;
    fn borrow<'a>(
        &'a self,
        store: &'a CrawlStore,
        job: Job,
        clock: owc_fetcher::fetch::CaptureClock,
    ) -> Pending<'a, Result<super::dispatcher::Visit>>;
}

struct Local<L, C> {
    fetcher: Arc<Fetcher<L, C>>,
}

impl<L: Lookup, C: AddressCheck> Helper for Local<L, C> {
    fn fetch_timeout(&self) -> std::time::Duration {
        self.fetcher.fetch_timeout()
    }
    fn site_cooldown(&self, site: &str) -> Option<std::time::Duration> {
        self.fetcher.site_cooldown(site)
    }
    fn try_take_site(&self, site: &str) -> Result<(), std::time::Duration> {
        self.fetcher.try_take_site(site)
    }
    fn borrow<'a>(
        &'a self,
        store: &'a CrawlStore,
        job: Job,
        clock: owc_fetcher::fetch::CaptureClock,
    ) -> Pending<'a, Result<super::dispatcher::Visit>> {
        Box::pin(store.borrow(&self.fetcher, job, clock))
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

    pub(super) fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.released.notified()
    }
}

pub(super) fn shortfall(contribution: &Contribution) -> Option<u64> {
    contribution.memory_bytes.filter(|&available| {
        available < FETCH_MEMORY && contribution.cpu_millicores.is_some_and(|n| n > 0)
    })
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
    pub(crate) fn enable_crawling<L: Lookup, C: AddressCheck>(&self, fetcher: Arc<Fetcher<L, C>>) {
        assert!(self.helper.set(Box::new(Local { fetcher })).is_ok());
    }

    pub(crate) fn fetch_memory(&self) -> Option<FetchMemory> {
        let available_bytes = self.capacity().ok()?.memory_bytes?;
        Some(FetchMemory {
            needed_bytes: FETCH_MEMORY,
            available_bytes,
            enough: available_bytes >= FETCH_MEMORY,
        })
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
        assert_eq!(shortfall(&contribution(Some(0), Some(512 << 20))), None);
        assert_eq!(shortfall(&contribution(Some(1000), None)), None);
        assert_eq!(
            shortfall(&contribution(Some(1000), Some(FETCH_MEMORY))),
            None
        );
        assert_eq!(fetch_concurrency(&contribution(None, Some(4 << 30))), 0);
        assert_eq!(fetch_concurrency(&contribution(Some(0), Some(4 << 30))), 0);
        assert_eq!(
            fetch_concurrency(&contribution(Some(2000), Some((768 << 20) - 1))),
            0
        );
        assert_eq!(
            fetch_concurrency(&contribution(Some(2000), Some(768 << 20))),
            1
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
            5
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

        let first = slots.try_acquire(2).unwrap();
        let second = slots.try_acquire(2).unwrap();
        assert!(slots.try_acquire(2).is_none());

        let waiting_slots = Arc::clone(&slots);
        let waiter = tokio::spawn(async move {
            let notified = waiting_slots.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            notified.await;
            waiting_slots.try_acquire(2).is_some()
        });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());

        drop(first);
        assert!(waiter.await.unwrap());
        drop(second);
        assert!(slots.try_acquire(1).is_some());
    }
}
