use std::future::Future;
use std::io;
use std::pin::Pin;

use iroh_base::EndpointId;
use owc_store::{Part, SignedCapture, Store};

pub type Pending<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteResult {
    Confirmed,
    Failed(&'static str),
    Unconfirmed,
}

pub trait Archival: Send + Sync {
    fn country(&self) -> Option<(String, String)>;
    fn local(
        &self,
        store: &mut Store,
        part: &Part,
        capture: &SignedCapture<'_>,
    ) -> io::Result<bool>;
    fn destination(&self, bytes: u64) -> Pending<'_, Option<EndpointId>>;
    fn send<'a>(
        &'a self,
        peer: EndpointId,
        capture: &'a SignedCapture<'a>,
    ) -> Pending<'a, WriteResult>;
    fn check<'a>(
        &'a self,
        peer: EndpointId,
        site: &'a str,
        id: [u8; 32],
    ) -> Pending<'a, WriteResult>;
}

#[derive(Debug)]
pub struct ArchiveError(pub(crate) String);

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ArchiveError {}
