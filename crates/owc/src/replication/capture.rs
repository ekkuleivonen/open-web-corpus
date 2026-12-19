use super::Replication;
use crate::discovery::Discovery;
use anyhow::Result;
use iroh::{EndpointAddr, EndpointId};
use owc_crawl::archival::{Archival, Pending};
impl Archival for Discovery {
    fn register<'a>(
        &'a self,
        request: &'a owc_crawl::CrawlRequest,
        progress: tokio::sync::mpsc::Sender<owc_crawl::work::CaptureReport>,
    ) -> Pending<'a, Result<owc_crawl::Report>> {
        Box::pin(self.replication.register(request, progress))
    }
    fn country(&self) -> Option<(String, String)> {
        self.country()
            .map(|code| (code, "dbip-country-lite".into()))
    }
}
impl Replication {
    pub(super) async fn address(&self, id: EndpointId) -> EndpointAddr {
        match self.endpoint.remote_info(id).await {
            Some(info) => {
                EndpointAddr::from_parts(id, info.into_addrs().map(|addr| addr.into_addr()))
            }
            None => id.into(),
        }
    }

    pub(super) fn admits(&self, bytes: u64) -> bool {
        super::Limits::read(&self.dir).is_ok_and(|limits| {
            limits.can_build(bytes)
                && limits
                    .after_storing(self.used())
                    .space(&self.dir)
                    .is_some_and(|n| n >= bytes)
        })
    }
}
