use std::sync::Arc;

use anyhow::Result;
use owc_control::Contribution;
use owc_crawl::{CrawlStore, archival::Pending, work::Job};
use owc_fetcher::{AddressCheck, Fetcher, Lookup};
use owc_logs::Logs;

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

pub(super) fn willing(contribution: &Contribution) -> bool {
    contribution.cpu_millicores.is_some_and(|n| n > 0)
        && contribution.memory_bytes.is_some_and(|n| n >= FETCH_MEMORY)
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
        let limits = self.settings.read().map_err(anyhow::Error::msg)?;
        Ok(self.local_contribution(&limits, None))
    }
}
