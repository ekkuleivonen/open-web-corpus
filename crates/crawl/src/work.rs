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
pub struct CaptureReport {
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
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug)]
pub struct ResultPage {
    pub capture: CaptureReport,
    pub(crate) links: Vec<u8>,
}

pub struct Pull {
    pub peer: EndpointId,
    pub page: Option<ResultPage>,
    pub ready: bool,
    pub decode: Option<Duration>,
    pub reply: oneshot::Sender<Option<Job>>,
}

impl ResultPage {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec(&self.capture)?;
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
        let capture: CaptureReport = serde_json::from_slice(&bytes[..split])?;
        if let Archive::Failed(reason) = &capture.archive {
            ensure!(reason.len() <= 4096 && !reason.contains(char::is_control));
        }
        ensure!(capture.flag.as_ref().is_none_or(|s| matches!(
            s.as_str(),
            "refused" | "network_error" | "document_too_large" | "not_text" | "http_error"
        )));
        ensure!(
            capture.status.is_some_and(|n| (100..=999).contains(&n))
                || (capture.status.is_none() && capture.flag.is_some())
        );
        Ok(Self {
            capture,
            links: bytes[split + 1..].to_vec(),
        })
    }

    pub fn from_helper(bytes: &[u8]) -> Result<Self> {
        let mut page = Self::decode(bytes)?;
        ensure!(page.capture.id.is_some() && !matches!(page.capture.archive, Archive::NotKept));
        ensure!(i64::try_from(page.capture.attempt).is_ok());
        if let Err(problem) = page.candidates(|_, _| Ok(())) {
            if matches!(page.capture.archive, Archive::Confirmed(_)) {
                return Err(problem);
            }
            page.capture.truncated = true;
            page.capture.count = 0;
            page.links.clear();
        }
        Ok(page)
    }

    pub(crate) fn new(
        capture: CaptureReport,
        pattern: &Pattern,
        links: impl Iterator<Item = (Url, bool)>,
    ) -> Result<Self> {
        Self::filtered(capture, Some(pattern), links)
    }

    pub(crate) fn filtered(
        mut capture: CaptureReport,
        pattern: Option<&Pattern>,
        links: impl Iterator<Item = (Url, bool)>,
    ) -> Result<Self> {
        let mut seen = HashSet::new();
        let mut lines = Vec::new();
        for (linked, jump) in links {
            let address = normal_form(&linked);
            if pattern.is_some_and(|p| !p.matches(&address)) {
                continue;
            }
            if linked.as_str().len() > MAX_URL {
                capture.truncated = true;
                continue;
            }
            if !seen.insert((address, jump)) {
                continue;
            }
            if seen.len() > MAX_COUNT || lines.len() + linked.as_str().len() + 2 > MAX_LINKS {
                capture.truncated = true;
                break;
            }
            writeln!(lines, "{}{linked}", if jump { '>' } else { '+' })?;
        }
        let links = loop {
            capture.count = lines.iter().filter(|&&b| b == b'\n').count();
            if lines.is_empty() {
                break Vec::new();
            }
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(&lines)?;
            let compressed = encoder.finish()?;
            if compressed.len() <= MAX_REPORT - 2 * MAX_URL {
                break compressed;
            }
            capture.truncated = true;
            let half = &lines[..lines.len() / 2];
            lines.truncate(half.iter().rposition(|&b| b == b'\n').map_or(0, |n| n + 1));
        };
        Ok(Self { capture, links })
    }

    pub(crate) fn candidates(&self, mut take: impl FnMut(Url, bool) -> Result<()>) -> Result<()> {
        ensure!(self.capture.count <= MAX_COUNT);
        if self.capture.count == 0 {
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
            ensure!(count <= self.capture.count);
            let jump = line.starts_with('>');
            ensure!(jump || line.starts_with('+'));
            ensure!(line.len() <= MAX_URL + 1, "candidate URL too long");
            take(Url::parse(&line[1..])?, jump)?;
        }
        ensure!(count == self.capture.count, "incomplete crawl report");
        Ok(())
    }
}
