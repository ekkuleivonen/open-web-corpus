use std::collections::HashSet;
use std::io::Write;

use anyhow::{Result, ensure};
use flate2::{Compression, write::GzEncoder};
use iroh_base::EndpointId;
use owc_parse::normal_form;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::Pattern;

pub const MAX_REPORT: usize = 1 << 20;
pub const MAX_LINKS: usize = 8 << 20;
pub(crate) const MAX_URL: usize = 64 << 10;
const MAX_COUNT: usize = 100_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub crawl: String,
    pub address: Url,
    pub linked: Url,
    pub follows: Option<[u8; 32]>,
    #[serde(default)]
    pub segment: u32,
    #[serde(default)]
    pub render_hint: Option<owc_fetcher::RenderHint>,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Archive {
    NotKept,
    Saved {
        holder: EndpointId,
        segment: u32,
        copies: u8,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CaptureReport {
    pub crawl: String,
    pub address: Url,
    pub observed_at_millis: u64,
    pub status: Option<u16>,
    pub flag: Option<String>,
    pub id: Option<[u8; 32]>,
    pub archive: Archive,
    pub redirect: Option<String>,
    pub(crate) count: usize,
    pub truncated: bool,
    #[serde(default)]
    pub render: Option<owc_fetcher::RenderObservation>,
}

#[derive(Debug)]
pub struct ResultPage {
    pub capture: CaptureReport,
    pub(crate) links: Vec<u8>,
}

impl CaptureReport {
    pub fn segment(&self) -> u32 {
        match self.archive {
            Archive::Saved { segment, .. } => segment,
            Archive::NotKept => 0,
        }
    }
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
        ensure!(capture.flag.as_ref().is_none_or(|s| matches!(
            s.as_str(),
            "refused"
                | "network_error"
                | "document_too_large"
                | "transfer_limit"
                | "not_text"
                | "http_error"
                | "blocked"
                | "login_wall"
                | "paywall"
                | "empty_shell"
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

    #[cfg(test)]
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

#[cfg(test)]
mod tests {
    use owc_fetcher::{RenderHint, RenderObservation};

    use super::*;

    #[test]
    fn result_page_round_trips_new_flags_and_render_observation() {
        for flag in [
            "blocked",
            "login_wall",
            "paywall",
            "empty_shell",
            "transfer_limit",
        ] {
            let report = CaptureReport {
                crawl: "c".to_owned(),
                address: Url::parse("https://example.com/page").unwrap(),
                observed_at_millis: 1000,
                status: Some(200),
                flag: Some(flag.to_owned()),
                id: None,
                archive: Archive::NotKept,
                redirect: None,
                count: 0,
                truncated: false,
                render: Some(RenderObservation {
                    rendered: true,
                    http_sufficient: false,
                    http_bytes: 512,
                    exact_only: false,
                }),
            };
            let page = ResultPage::filtered(report, None, std::iter::empty()).unwrap();
            let encoded = page.encode().unwrap();
            let decoded = ResultPage::decode(&encoded).unwrap();
            assert_eq!(decoded.capture.flag.as_deref(), Some(flag));
            assert_eq!(
                decoded.capture.render,
                Some(RenderObservation {
                    rendered: true,
                    http_sufficient: false,
                    http_bytes: 512,
                    exact_only: false,
                })
            );
        }
    }

    #[test]
    fn job_render_hint_defaults_to_none_when_absent_in_json() {
        let json = r#"{
            "crawl": "c",
            "address": "https://example.com/",
            "linked": "https://example.com/",
            "follows": null,
            "attempt": 1
        }"#;
        let job: Job = serde_json::from_str(json).unwrap();
        assert_eq!(job.render_hint, None);

        let with_hint = Job {
            render_hint: Some(RenderHint::SkipIfUsual {
                typical_bytes: 4096,
                canary: false,
            }),
            ..job
        };
        let encoded = serde_json::to_string(&with_hint).unwrap();
        let decoded: Job = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.render_hint, with_hint.render_hint);
    }
}
