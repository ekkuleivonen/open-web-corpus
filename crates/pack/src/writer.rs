use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::PathBuf;

use chrono::{DateTime, SecondsFormat};
use flate2::{Compression, write::GzEncoder};
use iroh_base::SecretKey;
use iroh_blobs::api::blobs::{AddPathOptions, ImportMode};
use iroh_blobs::store::fs::FsStore;
use iroh_blobs::{BlobFormat, Hash};
use minicbor::Encode;
use owc_store::record::{CaptureRecord, Header, sha256};
use owc_store::{Part, SignedCapture};
use url::{Position, Url};
use warc::{RawRecordHeader, WarcHeader as H, WarcWriter};

use crate::manifest::{PackManifest, pack_tag};

pub const DEFAULT_MAX_BYTES: u64 = 16 << 20;
pub const DEFAULT_MAX_AGE_SECS: u64 = 20;

#[derive(Clone, Copy, Debug)]
pub struct PackWriterConfig {
    pub max_bytes: u64,
    pub max_age_secs: u64,
}

impl Default for PackWriterConfig {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_BYTES,
            max_age_secs: DEFAULT_MAX_AGE_SECS,
        }
    }
}

struct FullWrites<W>(W);

impl<W: Write> Write for FullWrites<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write_all(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[derive(Encode)]
struct WarcMetadata<'a> {
    #[n(0)]
    part: &'a str,
    #[n(1)]
    sequence: u64,
    #[cbor(n(2), with = "minicbor::bytes")]
    capture_id: [u8; 32],
    #[cbor(n(3), with = "minicbor::bytes")]
    record: &'a [u8],
    #[cbor(n(4), with = "minicbor::bytes")]
    signature: [u8; 64],
    #[n(5)]
    following: u64,
}

struct OpenSite {
    site: String,
    part: String,
    temp_path: PathBuf,
    file: Option<File>,
    hasher: blake3::Hasher,
    bytes: u64,
    capture_count: u32,
    min_ts: u64,
    max_ts: u64,
    opened_at: u64,
}

impl OpenSite {
    fn is_due(&self, config: PackWriterConfig, now: u64) -> bool {
        self.bytes >= config.max_bytes || now.saturating_sub(self.opened_at) >= config.max_age_secs
    }
}

impl Drop for OpenSite {
    fn drop(&mut self) {
        self.file.take();
        let _ = fs::remove_file(&self.temp_path);
    }
}

pub struct PackWriter {
    key: SecretKey,
    network_id: [u8; 32],
    temp_dir: PathBuf,
    blobs: FsStore,
    config: PackWriterConfig,
    open: BTreeMap<String, OpenSite>,
    next_temp: u64,
}

impl PackWriter {
    pub fn new(
        key: SecretKey,
        network_id: [u8; 32],
        temp_dir: impl Into<PathBuf>,
        blobs: FsStore,
        config: PackWriterConfig,
    ) -> io::Result<Self> {
        let temp_dir = temp_dir.into();
        fs::create_dir_all(&temp_dir)?;
        Ok(Self {
            key,
            network_id,
            temp_dir,
            blobs,
            config,
            open: BTreeMap::new(),
            next_temp: 0,
        })
    }

    pub async fn push(
        &mut self,
        capture: &SignedCapture,
        now: u64,
    ) -> io::Result<Option<PackManifest>> {
        let site = capture_site(capture.record())?;
        if !self.open.contains_key(&site) {
            let temp_path = self.temp_dir.join(format!(
                "pack-{}-{}.warc.gz.tmp",
                std::process::id(),
                self.next_temp
            ));
            self.next_temp += 1;
            let file = File::create_new(&temp_path)?;
            self.open.insert(
                site.clone(),
                OpenSite {
                    part: Part::whole_site(&site).to_string(),
                    site: site.clone(),
                    temp_path,
                    file: Some(file),
                    hasher: blake3::Hasher::new(),
                    bytes: 0,
                    capture_count: 0,
                    min_ts: u64::MAX,
                    max_ts: 0,
                    opened_at: now,
                },
            );
        }
        let open = self.open.get_mut(&site).expect("site buffer created");
        let seq = u64::from(open.capture_count) + 1;
        let written = append_capture(
            open.file.as_mut().expect("open temp file"),
            &mut open.hasher,
            &open.part,
            seq,
            capture,
        )?;
        open.bytes += written;
        open.capture_count = open
            .capture_count
            .checked_add(1)
            .ok_or_else(|| io::Error::other("pack capture count overflow"))?;
        let ts = u64::try_from(capture.record().observed_at.max(0) / 1_000_000_000).unwrap_or(0);
        open.min_ts = open.min_ts.min(ts);
        open.max_ts = open.max_ts.max(ts);
        if open.is_due(self.config, now) {
            let open = self.open.remove(&site).expect("site buffer present");
            return Ok(Some(self.seal_open(open, now).await?));
        }
        Ok(None)
    }

    pub async fn flush_due(&mut self, now: u64) -> io::Result<Vec<PackManifest>> {
        let config = self.config;
        let sites: Vec<String> = self
            .open
            .iter()
            .filter(|(_, open)| open.is_due(config, now))
            .map(|(site, _)| site.clone())
            .collect();
        self.seal_sites(sites, now).await
    }

    pub async fn flush_all(&mut self, now: u64) -> io::Result<Vec<PackManifest>> {
        let sites: Vec<String> = self.open.keys().cloned().collect();
        self.seal_sites(sites, now).await
    }

    pub async fn flush_sites(
        &mut self,
        sites: impl IntoIterator<Item = String>,
        now: u64,
    ) -> io::Result<Vec<PackManifest>> {
        self.seal_sites(sites.into_iter().collect(), now).await
    }

    async fn seal_sites(&mut self, sites: Vec<String>, now: u64) -> io::Result<Vec<PackManifest>> {
        let mut manifests = Vec::with_capacity(sites.len());
        for site in sites {
            if let Some(open) = self.open.remove(&site) {
                manifests.push(self.seal_open(open, now).await?);
            }
        }
        Ok(manifests)
    }

    async fn seal_open(&self, mut open: OpenSite, now: u64) -> io::Result<PackManifest> {
        if let Some(mut file) = open.file.take() {
            file.flush()?;
            file.sync_all()?;
        }
        let pack_id = Hash::from_bytes(*open.hasher.finalize().as_bytes());
        let outcome = self
            .blobs
            .add_path_with_opts(AddPathOptions {
                path: std::path::absolute(&open.temp_path)?,
                format: BlobFormat::Raw,
                mode: ImportMode::Copy,
            })
            .with_named_tag(pack_tag(pack_id))
            .await
            .map_err(io::Error::other)?;
        if outcome.hash != pack_id {
            return Err(io::Error::other(
                "imported pack hash does not match sealed WARC",
            ));
        }
        let manifest = PackManifest::sign(
            &self.key,
            self.network_id,
            pack_id,
            open.site.clone(),
            now,
            open.min_ts,
            open.max_ts,
            open.capture_count,
            open.bytes,
        );
        drop(open);
        Ok(manifest)
    }
}

pub fn capture_site(record: &CaptureRecord) -> io::Result<String> {
    let url =
        Url::parse(&record.url).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    url.host_str()
        .and_then(owc_address::site)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "capture URL has no site"))
}

fn record_id(capture_id: [u8; 32], kind: &str) -> Vec<u8> {
    let hash = sha256(&[capture_id.as_slice(), kind.as_bytes()].concat());
    let uuid = uuid::Builder::from_custom_bytes(hash[..16].try_into().unwrap()).into_uuid();
    format!("<urn:uuid:{uuid}>").into_bytes()
}

fn write_member(
    out: &mut Vec<u8>,
    capture_id: [u8; 32],
    record: &CaptureRecord,
    kind: &str,
    block: &[u8],
) -> io::Result<()> {
    let date = DateTime::from_timestamp_nanos(record.observed_at)
        .to_rfc3339_opts(SecondsFormat::Nanos, true);
    let content_type = match kind {
        "request" => "application/http; msgtype=request",
        "response" => "application/http; msgtype=response",
        _ => "application/cbor",
    };
    let mut header = RawRecordHeader {
        version: "1.1".into(),
        headers: [
            (H::WarcType, kind.as_bytes().to_vec()),
            (H::RecordID, record_id(capture_id, kind)),
            (H::Date, date.into_bytes()),
            (H::TargetURI, record.url.as_bytes().to_vec()),
            (H::ContentType, content_type.as_bytes().to_vec()),
            (H::ContentLength, block.len().to_string().into_bytes()),
        ]
        .into(),
    };
    match kind {
        "metadata" if record.body_sha256.is_some() => {
            header
                .headers
                .insert(H::RefersTo, record_id(capture_id, "response"));
        }
        "request" => {
            header
                .headers
                .insert(H::ConcurrentTo, record_id(capture_id, "response"));
        }
        _ => {}
    }
    let mut gzip = GzEncoder::new(out, Compression::fast());
    WarcWriter::new(FullWrites(&mut gzip)).write_raw(header, &block)?;
    gzip.finish()?;
    Ok(())
}

fn http_headers(mut start: Vec<u8>, headers: &[Header]) -> Vec<u8> {
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case(b"transfer-encoding") {
            start.extend_from_slice(name);
            start.extend_from_slice(b": ");
            start.extend_from_slice(value);
            start.extend_from_slice(b"\r\n");
        }
    }
    start.extend_from_slice(b"\r\n");
    start
}

fn append_capture(
    file: &mut File,
    hasher: &mut blake3::Hasher,
    part: &str,
    sequence: u64,
    capture: &SignedCapture,
) -> io::Result<u64> {
    let record = capture.record();
    let capture_id = capture.id();
    let mut following = Vec::new();
    if record.body_sha256.is_some() {
        let url = Url::parse(&record.url).map_err(io::Error::other)?;
        let req = http_headers(
            format!(
                "GET {} HTTP/1.1\r\nHost: {}\r\n",
                &url[Position::BeforePath..Position::AfterQuery],
                &url[Position::BeforeHost..Position::AfterPort],
            )
            .into_bytes(),
            &record.request_headers,
        );
        write_member(&mut following, capture_id, record, "request", &req)?;
        let status = record
            .http_status
            .and_then(|c| http::StatusCode::from_u16(c).ok())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "response needs HTTP status")
            })?;
        let mut resp = http_headers(
            format!(
                "HTTP/1.1 {} {}\r\n",
                status.as_str(),
                status.canonical_reason().unwrap_or_default()
            )
            .into_bytes(),
            &record.response_headers,
        );
        resp.extend_from_slice(capture.body());
        write_member(&mut following, capture_id, record, "response", &resp)?;
    }
    let meta = WarcMetadata {
        part,
        sequence,
        capture_id,
        record: capture.encoded(),
        signature: *capture.signature(),
        following: following.len() as u64,
    };
    let meta_block = minicbor::to_vec(&meta).map_err(io::Error::other)?;
    let mut metadata = Vec::new();
    write_member(&mut metadata, capture_id, record, "metadata", &meta_block)?;
    hasher.update(&metadata).update(&following);
    file.write_all(&metadata)?;
    file.write_all(&following)?;
    Ok((metadata.len() + following.len()) as u64)
}
