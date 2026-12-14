use std::collections::HashSet;
use std::io::Write;
use std::time::Duration;

use anyhow::{Result, ensure};
use flate2::{Compression, write::GzEncoder};
use iroh_base::EndpointId;
use owc_parse::normal_form;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use url::Url;

use crate::Pattern;

pub const SILENCE: Duration = Duration::from_secs(120);
pub const MAX_HELPERS: usize = 16;
pub const MAX_REPORT: usize = 1 << 20;
pub const MAX_LINKS: usize = 8 << 20;
const MAX_URL: usize = 64 << 10;
const MAX_COUNT: usize = 100_000;

#[derive(Debug, Serialize, Deserialize)]
pub struct Job {
    pub crawl: String,
    pub pattern: String,
    pub address: Url,
    pub linked: Url,
    pub follows: Option<[u8; 32]>,
    pub attempt: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Archive {
    NotKept,
    Confirmed(EndpointId),
    Failed(String),
    Unconfirmed(iroh_base::EndpointAddr),
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Visit {
    pub crawl: String,
    pub attempt: u64,
    pub address: Url,
    pub observed_at_millis: u64,
    pub status: Option<u16>,
    pub flag: Option<String>,
    pub id: Option<[u8; 32]>,
    pub archive: Archive,
    pub permission: Option<iroh_base::Signature>,
    pub(crate) count: usize,
}

#[derive(Debug)]
pub struct ResultPage {
    pub visit: Visit,
    pub(crate) links: Vec<u8>,
}

pub struct Pull {
    pub peer: EndpointId,
    pub page: Option<ResultPage>,
    pub ready: bool,
    pub reply: oneshot::Sender<Option<Job>>,
}

impl ResultPage {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec(&self.visit)?;
        bytes.push(b'\n');
        bytes.extend_from_slice(&self.links);
        ensure!(bytes.len() <= MAX_REPORT, "crawl report too large");
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_REPORT, "crawl report too large");
        let split = bytes
            .iter()
            .position(|b| *b == b'\n')
            .ok_or_else(|| anyhow::anyhow!("incomplete crawl report"))?;
        let visit: Visit = serde_json::from_slice(&bytes[..split])?;
        if let Archive::Failed(reason) = &visit.archive {
            ensure!(reason.len() <= 4096 && !reason.contains(char::is_control));
        }
        ensure!(visit.flag.as_ref().is_none_or(|s| matches!(
            s.as_str(),
            "refused" | "network_error" | "document_too_large" | "not_text" | "http_error"
        )));
        ensure!(
            visit.status.is_some_and(|n| (100..=999).contains(&n))
                || (visit.status.is_none() && visit.flag.is_some())
        );
        Ok(Self {
            visit,
            links: bytes[split + 1..].to_vec(),
        })
    }

    pub(crate) fn new(
        mut visit: Visit,
        pattern: &Pattern,
        links: impl Iterator<Item = (Url, bool)>,
    ) -> Result<Self> {
        let mut seen = HashSet::new();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        let mut length = 0;
        for (linked, jump) in links {
            let address = normal_form(&linked);
            if !pattern.matches(&address) || !seen.insert(address) {
                continue;
            }
            ensure!(linked.as_str().len() <= MAX_URL, "candidate URL too long");
            length += linked.as_str().len() + 2;
            ensure!(
                seen.len() <= MAX_COUNT && length <= MAX_LINKS,
                "too many candidate links"
            );
            writeln!(encoder, "{}{linked}", if jump { '>' } else { '+' })?;
        }
        visit.count = seen.len();
        let links = if visit.count == 0 {
            Vec::new()
        } else {
            encoder.finish()?
        };
        Ok(Self { visit, links })
    }

    pub(crate) fn candidates(&self, mut take: impl FnMut(Url, bool) -> Result<()>) -> Result<()> {
        ensure!(self.visit.count <= MAX_COUNT);
        if self.visit.count == 0 {
            ensure!(self.links.is_empty());
            return Ok(());
        }
        let mut gzip = owc_body::Gzip::new(MAX_LINKS as u64);
        gzip.push(&self.links)?;
        let data = gzip.finish()?;
        ensure!(data.ends_with(b"\n"), "incomplete crawl report");
        let mut count = 0;
        for line in std::str::from_utf8(&data)?.lines() {
            count += 1;
            ensure!(count <= self.visit.count);
            let jump = line.starts_with('>');
            ensure!(jump || line.starts_with('+'));
            ensure!(line.len() <= MAX_URL + 1, "candidate URL too long");
            take(Url::parse(&line[1..])?, jump)?;
        }
        ensure!(count == self.visit.count, "incomplete crawl report");
        Ok(())
    }
}
