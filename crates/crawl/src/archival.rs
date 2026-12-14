use std::future::Future;
use std::io;
use std::pin::Pin;

use crate::work::Pull;
use iroh_base::{EndpointAddr, EndpointId, Signature};
use owc_store::{Part, SignedCapture};

pub type Pending<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteResult {
    Confirmed,
    Failed(&'static str),
    Unconfirmed,
}

pub trait Indexing: Send + Sync {
    fn submit(&self, capture: SignedCapture, diary: &owc_diary::Diary);
}

pub trait Archival: Send + Sync {
    fn helpers(&self) -> Vec<EndpointId>;
    fn invite_fetcher(
        self: std::sync::Arc<Self>,
        peer: EndpointId,
        site: String,
        pulls: tokio::sync::mpsc::Sender<Pull>,
    ) -> Pending<'static, anyhow::Result<()>>;
    fn indexing(self: std::sync::Arc<Self>) -> Box<dyn Indexing>;
    fn country(&self) -> Option<(String, String)>;
    fn local<'a>(
        &'a self,
        part: &'a Part,
        capture: &'a mut SignedCapture,
    ) -> Pending<'a, io::Result<bool>>;
    fn destination(&self, bytes: u64) -> Pending<'_, Option<EndpointAddr>>;
    fn send<'a>(
        &'a self,
        peer: EndpointAddr,
        capture: &'a SignedCapture,
    ) -> Pending<'a, WriteResult>;
    fn check<'a>(
        &'a self,
        peer: EndpointAddr,
        site: &'a str,
        permission: Option<(EndpointId, Signature)>,
        id: [u8; 32],
    ) -> Pending<'a, WriteResult>;
}

#[derive(Debug)]
pub struct ArchiveError {
    pub(crate) failed: bool,
    pub(crate) message: String,
}

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ArchiveError {}
