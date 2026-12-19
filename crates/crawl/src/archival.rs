use std::future::Future;
use std::pin::Pin;

pub type Pending<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait Archival: Send + Sync {
    fn register<'a>(
        &'a self,
        request: &'a crate::CrawlRequest,
        progress: tokio::sync::mpsc::Sender<crate::work::CaptureReport>,
    ) -> Pending<'a, anyhow::Result<crate::Report>>;
    fn country(&self) -> Option<(String, String)>;
}
