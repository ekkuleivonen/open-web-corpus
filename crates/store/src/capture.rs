use std::io;

use bytes::Bytes;
use iroh_base::{EndpointId, SecretKey};
use owc_body::MAX_BODY;
use owc_keys::FleetBinding;
use owc_parse::is_text;
use url::Url;

use crate::archive::{MAX_METADATA, Metadata, decompress};
use crate::record::{CaptureRecord, sha256, signed_message};
use crate::store::corrupt;

#[derive(Clone)]
pub struct SignedCapture {
    pub(crate) record: CaptureRecord,
    pub(crate) meta: Metadata,
    pub(crate) original: Option<(String, u64, crate::writer::Location)>,
    pub(crate) body: Option<Bytes>,
    pub(crate) document: Option<Bytes>,
}

pub struct FormerPeer {
    key: SecretKey,
    fleet: FleetBinding,
}

impl FormerPeer {
    pub fn new(key: SecretKey, fleet: FleetBinding) -> io::Result<Self> {
        fleet.verify(key.public())?;
        Ok(Self { key, fleet })
    }

    fn record(&self, original: &CaptureRecord, follows: Option<[u8; 32]>) -> CaptureRecord {
        let mut record = original.clone();
        record.version = 2;
        record.peer = (*self.key.public().as_bytes()).into();
        record.fleet_id = (*self.fleet.fleet_id.as_bytes()).into();
        record.network_id = self.fleet.network_id.into();
        record.fleet_signature = self.fleet.signature.to_bytes().into();
        record.follows = follows.map(Into::into);
        if record.fingerprint.is_none() {
            record.body_sha256 = None;
            record.byte_length = None;
        }
        record
    }

    pub fn capture_id(&self, original: &CaptureRecord, follows: Option<[u8; 32]>) -> [u8; 32] {
        sha256(&self.record(original, follows).encode())
    }

    pub fn sign(
        &self,
        original: &SignedCapture,
        follows: Option<[u8; 32]>,
    ) -> io::Result<SignedCapture> {
        SignedCapture::prepare(
            &self.key,
            self.record(&original.record, follows),
            original.document.as_ref().and(original.body.clone()),
            original.document.clone(),
        )
    }
}

impl SignedCapture {
    pub fn author(encoded: &[u8]) -> io::Result<(EndpointId, EndpointId)> {
        let record =
            CaptureRecord::decode(encoded).ok_or_else(|| corrupt("unreadable capture".into()))?;
        let id = |bytes| EndpointId::from_bytes(bytes).map_err(io::Error::other);
        Ok((id(&record.peer)?, id(&record.fleet_id)?))
    }

    pub(crate) fn prepare(
        key: &SecretKey,
        mut record: CaptureRecord,
        body: Option<Bytes>,
        document: Option<Bytes>,
    ) -> io::Result<Self> {
        if !record.has_valid_fetch_method() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid fetch method or browser",
            ));
        }
        if let Some(document) = document.as_deref() {
            let body = body.as_deref().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a document needs a response body",
                )
            })?;
            if decompress(&record, body, document.len() as u64)?
                .as_deref()
                .unwrap_or(body)
                != document
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the response body does not yield the supplied document",
                ));
            }
            record.byte_length = Some(document.len() as u64);
        }
        record.version = 2;
        record.peer = (*key.public().as_bytes()).into();
        record.body_sha256 = body.as_deref().map(|bytes| sha256(bytes).into());
        record.fingerprint = document.as_deref().map(|bytes| sha256(bytes).into());
        let encoded = record.encode();
        let signature = key.sign(&signed_message(&encoded)).to_bytes();
        Ok(Self {
            original: None,
            record,
            meta: Metadata::signed(encoded, signature),
            body,
            document,
        })
    }

    pub fn delivered(
        peer: EndpointId,
        encoded: Vec<u8>,
        signature: [u8; 64],
        bytes: Bytes,
    ) -> io::Result<Self> {
        let capture = Self::from_peer(peer, encoded, signature, bytes, None)?;
        let rendered = capture.record.fetch_method == "browser";
        let text = capture.document.as_deref().is_some_and(|document| {
            is_text(document) || rendered && std::str::from_utf8(document).is_ok()
        });
        if capture.body.is_some() && !text {
            return Err(corrupt("a new capture can only carry text".into()));
        }
        Ok(capture)
    }

    pub fn from_peer(
        peer: EndpointId,
        encoded: Vec<u8>,
        signature: [u8; 64],
        bytes: Bytes,
        live: Option<([u8; 32], usize)>,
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
        if let Some((id, size)) = live {
            let length = record.fingerprint.and(record.byte_length).unwrap_or(0);
            if meta.capture_id != id || length != size as u64 {
                return Err(corrupt("unexpected capture or document length".into()));
            }
        }
        let body = record.body_sha256.map(|_| bytes.as_ref());
        if (body.is_none() && !bytes.is_empty())
            || body.map(sha256) != record.body_sha256.as_deref().copied()
            || (body.is_some()
                && !record
                    .http_status
                    .is_some_and(|s| http::StatusCode::from_u16(s).is_ok()))
        {
            return Err(corrupt("response does not match its signed capture".into()));
        }
        let body = record.body_sha256.map(|_| bytes.clone());
        let document = if let Some(hash) = record.fingerprint {
            let decoded = decompress(&record, &bytes, record.byte_length.unwrap_or(0))?;
            let document = decoded.as_deref().unwrap_or(&bytes);
            if sha256(document) != *hash || record.byte_length != Some(document.len() as u64) {
                return Err(corrupt("document does not match its fingerprint".into()));
            }
            decoded.map(Bytes::from).or_else(|| body.clone())
        } else {
            None
        };
        Ok(Self {
            original: None,
            record,
            meta,
            body,
            document,
        })
    }

    pub(crate) fn reference(
        &self,
        segment: &crate::Segment,
        peer: EndpointId,
    ) -> Option<(u64, crate::writer::Location)> {
        let (site, sequence, location) = self.original.as_ref()?;
        (segment.parser().is_some()
            && site == &segment.site
            && *self.record.peer == *peer.as_bytes())
        .then_some((*sequence, *location))
    }

    pub fn id(&self) -> [u8; 32] {
        self.meta.capture_id
    }

    pub fn segment(&self) -> io::Result<crate::Segment> {
        segment_of(&self.record)
    }

    pub(crate) fn is_from_site_of(&self, segment: &crate::Segment) -> io::Result<bool> {
        is_from_site_of(&self.record, segment)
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
        self.body.as_deref().unwrap_or_default()
    }

    pub fn space_for(record: usize, body: usize) -> io::Result<u64> {
        if record == 0 || record as u64 > (MAX_METADATA - 4096) / 2 || body as u64 > MAX_BODY {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let members = 4096 + 6 * record as u64 + body as u64;
        Ok(members + members / 100)
    }
}

pub(crate) fn is_from_site_of(
    record: &CaptureRecord,
    segment: &crate::Segment,
) -> io::Result<bool> {
    Ok(site_of(record)? == owc_ranking::root_site(&segment.site))
}

fn site_of(record: &CaptureRecord) -> io::Result<String> {
    let address = Url::parse(&record.url).map_err(io::Error::other)?;
    Ok(crate::Segment::of(&address)?.site)
}

pub(crate) fn segment_of(record: &CaptureRecord) -> io::Result<crate::Segment> {
    let site = site_of(record)?;
    let number = record.segment.unwrap_or(0);
    Ok(crate::Segment::from_key(&owc_ranking::segment_key(
        &site, number,
    )))
}
