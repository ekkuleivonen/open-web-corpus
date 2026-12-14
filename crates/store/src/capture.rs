use std::io;

use iroh_base::{EndpointId, SecretKey};
use owc_body::MAX_BODY;
use url::Url;

use crate::archive::{MAX_METADATA, Metadata, decompress};
use crate::record::{CaptureRecord, sha256, signed_message};
use crate::store::corrupt;

pub struct SignedCapture<'a> {
    pub(crate) record: CaptureRecord,
    pub(crate) meta: Metadata,
    pub(crate) body: Option<&'a [u8]>,
    pub(crate) document: Option<&'a [u8]>,
}

impl<'a> SignedCapture<'a> {
    pub(crate) fn prepare(
        key: &SecretKey,
        mut record: CaptureRecord,
        body: Option<&'a [u8]>,
        document: Option<&'a [u8]>,
    ) -> io::Result<Self> {
        if let Some(document) = document {
            let body = body.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a document needs a response body",
                )
            })?;
            if decompress(&record, body)?.as_deref().unwrap_or(body) != document {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the response body does not yield the supplied document",
                ));
            }
            record.byte_length = Some(document.len() as u64);
        }
        record.version = 1;
        record.peer = (*key.public().as_bytes()).into();
        record.body_sha256 = body.map(|bytes| sha256(bytes).into());
        record.fingerprint = document.map(|bytes| sha256(bytes).into());
        let encoded = record.encode();
        let signature = key.sign(&signed_message(&encoded)).to_bytes();
        Ok(Self {
            record,
            meta: Metadata::signed(encoded, signature),
            body,
            document,
        })
    }

    pub fn from_peer(
        peer: EndpointId,
        encoded: Vec<u8>,
        signature: [u8; 64],
        bytes: &'a [u8],
    ) -> io::Result<Self> {
        Self::space_for(encoded.len(), bytes.len())?;
        let meta = Metadata::signed(encoded, signature);
        meta.verify(peer)?;
        let record = meta.decode_record()?;
        if record
            .request_headers
            .iter()
            .chain(&record.response_headers)
            .any(|(name, value)| {
                http::HeaderName::from_bytes(name).is_err()
                    || http::HeaderValue::from_bytes(value).is_err()
            })
        {
            return Err(corrupt("invalid signed HTTP headers".into()));
        }
        if *record.peer != *peer.as_bytes()
            || !Url::parse(&record.url).is_ok_and(|url| {
                url.has_host()
                    && matches!(url.scheme(), "http" | "https")
                    && url.as_str() == record.url
            })
        {
            return Err(corrupt("invalid fetching peer or URL".into()));
        }
        let body = record.body_sha256.map(|_| bytes);
        if (body.is_none() && !bytes.is_empty())
            || body.map(sha256) != record.body_sha256.as_deref().copied()
            || (body.is_some()
                && !record
                    .http_status
                    .is_some_and(|s| http::StatusCode::from_u16(s).is_ok()))
        {
            return Err(corrupt("response does not match its signed visit".into()));
        }
        if let Some(hash) = record.fingerprint {
            let decoded = decompress(&record, bytes)?;
            let document = decoded.as_deref().unwrap_or(bytes);
            if sha256(document) != *hash || record.byte_length != Some(document.len() as u64) {
                return Err(corrupt("document does not match its fingerprint".into()));
            }
        }
        Ok(Self {
            record,
            meta,
            body,
            document: None,
        })
    }

    pub fn id(&self) -> [u8; 32] {
        self.meta.capture_id
    }

    pub fn record(&self) -> &CaptureRecord {
        &self.record
    }

    pub fn encoded(&self) -> &[u8] {
        &self.meta.record
    }

    pub fn signature(&self) -> &[u8; 64] {
        &self.meta.signature
    }

    pub fn body(&self) -> &[u8] {
        self.body.unwrap_or_default()
    }

    pub fn space_for(record: usize, body: usize) -> io::Result<u64> {
        if record == 0 || record as u64 > (MAX_METADATA - 4096) / 2 || body as u64 > MAX_BODY {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let members = 4096 + 6 * record as u64 + body as u64;
        Ok(members + members / 100)
    }
}
