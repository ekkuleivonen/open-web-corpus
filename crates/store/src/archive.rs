use crate::writer::{Input, Location, resolve};
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use bytes::{Buf, Bytes};
use chrono::{DateTime, SecondsFormat};
use flate2::{
    Compression, bufread::GzDecoder, bufread::ZlibDecoder, write::GzEncoder, write::ZlibEncoder,
};
use iroh_base::{EndpointId, Signature};
use minicbor::{Decode, Encode};
use owc_body::{Gzip, MAX_BODY, is_gzip};
use sha2::{Digest, Sha256};
use url::{Position, Url};
use warc::{RawRecordHeader, WarcHeader as H};

use crate::Segment;
use crate::chunk::IndexChunk;
use crate::record::{CaptureRecord, Header, sha256, signed_message};
use crate::store::{Stored, corrupt};

pub(crate) const MAX_METADATA: u64 = 4 << 20;
pub const MAX_CAPTURE: u64 = 3 * MAX_METADATA + MAX_BODY + (1 << 20);

#[derive(Clone, Debug, Encode, Decode)]
pub(crate) struct Metadata {
    #[n(0)]
    pub segment: String,
    #[n(1)]
    pub sequence: u64,
    #[cbor(n(2), with = "minicbor::bytes")]
    pub capture_id: [u8; 32],
    #[cbor(n(3), with = "minicbor::bytes")]
    pub record: Vec<u8>,
    #[cbor(n(4), with = "minicbor::bytes")]
    pub signature: [u8; 64],
    #[n(5)]
    pub following: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize)]
pub struct SavedCrawl {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub pattern: String,
    #[n(2)]
    pub from: String,
    #[n(3)]
    pub limit: u64,
    #[n(4)]
    pub began: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize)]
pub struct EndNote {
    #[n(0)]
    pub site: String,
    #[n(1)]
    pub name: String,
    #[n(2)]
    pub began: i64,
    #[n(3)]
    pub ended: i64,
    #[n(4)]
    pub capped: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
enum CrawlRecord {
    #[n(0)]
    Start(#[n(0)] SavedCrawl),
    #[n(1)]
    End(#[n(0)] EndNote),
}

const CRAWL: &[u8] = b"application/vnd.owc.want+cbor";

impl SavedCrawl {
    pub fn site(&self) -> io::Result<String> {
        let url = Url::parse(&self.from).map_err(io::Error::other)?;
        if self.name.is_empty()
            || self.name.len() > 256
            || self.name.chars().any(char::is_control)
            || self.limit == 0
            || !matches!(url.scheme(), "http" | "https")
        {
            return Err(corrupt("invalid crawl".into()));
        }
        Ok(Segment::of(&url)?.site)
    }
}

impl CrawlRecord {
    fn site(&self) -> io::Result<String> {
        match self {
            Self::Start(crawl) => crawl.site(),
            Self::End(note)
                if note.ended >= note.began && !note.name.is_empty() && !note.site.is_empty() =>
            {
                Ok(note.site.clone())
            }
            _ => Err(corrupt("invalid end note".into())),
        }
    }

    fn date(&self) -> i64 {
        match self {
            Self::Start(crawl) => crawl.began,
            Self::End(note) => note.ended,
        }
    }

    fn header(&self, bytes: &[u8]) -> RawRecordHeader {
        let at = self.date();
        let id =
            uuid::Builder::from_custom_bytes(sha256(bytes)[..16].try_into().unwrap()).into_uuid();
        RawRecordHeader {
            version: "1.1".into(),
            headers: [
                (H::WarcType, b"metadata".to_vec()),
                (H::RecordID, format!("<urn:uuid:{id}>").into_bytes()),
                (
                    H::Date,
                    DateTime::from_timestamp_nanos(at)
                        .to_rfc3339_opts(SecondsFormat::Nanos, true)
                        .into_bytes(),
                ),
                (H::ContentType, CRAWL.to_vec()),
                (H::ContentLength, bytes.len().to_string().into_bytes()),
            ]
            .into(),
        }
    }
}

pub(crate) enum Entry {
    Capture(Box<Stored>),
    Crawl,
}

fn write_record(
    mut out: impl Write,
    header: &RawRecordHeader,
    block: &[u8],
    limit: u64,
) -> io::Result<()> {
    let fields = header.headers.iter();
    let mut fields: Vec<_> = fields
        .map(|(name, value)| (name.to_string(), value))
        .collect();
    fields.sort_unstable();
    let mut head = format!("WARC/{}\r\n", header.version).into_bytes();
    for (name, value) in fields {
        head.extend_from_slice(name.as_bytes());
        head.extend_from_slice(b": ");
        head.extend_from_slice(value);
        head.extend_from_slice(b"\r\n");
    }
    head.extend_from_slice(b"\r\n");
    if (head.len() + block.len() + 4) as u64 > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    out.write_all(&head)?;
    out.write_all(block)?;
    out.write_all(b"\r\n\r\n")
}

impl crate::SignedCapture {
    pub(crate) fn compress(&self) -> io::Result<Vec<u8>> {
        compress(self.document.as_deref())
    }
}

pub(crate) fn compress(document: Option<&[u8]>) -> io::Result<Vec<u8>> {
    let mut text = Vec::new();
    if let Some(bytes) = document {
        let mut compressor = ZlibEncoder::new(&mut text, Compression::fast());
        compressor.write_all(bytes)?;
        compressor.finish()?;
    }
    Ok(text)
}

impl Metadata {
    pub fn signed(record: Vec<u8>, signature: [u8; 64]) -> Self {
        Self {
            segment: String::new(),
            sequence: 0,
            capture_id: sha256(&record),
            signature,
            record,
            following: 0,
        }
    }

    fn decode(bytes: &[u8]) -> io::Result<Self> {
        let meta: Self = minicbor::decode(bytes).map_err(io::Error::other)?;
        if minicbor::to_vec(&meta).map_err(io::Error::other)? != bytes {
            return Err(corrupt("malformed capture metadata".into()));
        }
        Ok(meta)
    }

    fn stored(self, record: CaptureRecord, document: Option<Vec<u8>>, archived: bool) -> Stored {
        Stored {
            sequence: self.sequence,
            capture_id: self.capture_id,
            signature: self.signature,
            record,
            document,
            archived,
        }
    }

    fn check(&self, expected: Option<(&Segment, u64)>) -> io::Result<CaptureRecord> {
        let at = format!("{} capture {}", self.segment, self.sequence);
        if self.sequence == 0
            || expected.is_some_and(|(segment, sequence)| {
                self.segment != segment.to_string() || self.sequence != sequence
            })
        {
            return Err(corrupt(format!("{at} is in the wrong place")));
        }
        if sha256(&self.record) != self.capture_id {
            return Err(corrupt(format!("{at} does not match its capture id")));
        }
        let record = self.decode_record()?;
        if let Some((segment, _)) = expected
            && segment.site.contains('/')
            && crate::capture::segment_of(&record)?.site != segment.site
        {
            return Err(corrupt(format!("{at} belongs to a different segment")));
        }
        let peer = EndpointId::from_bytes(&record.peer)
            .map_err(|_| corrupt(format!("{at} has an invalid peer id")))?;
        self.verify(peer)?;
        Ok(record)
    }

    pub fn verify(&self, peer: EndpointId) -> io::Result<()> {
        peer.verify(
            &signed_message(&self.record),
            &Signature::from_bytes(&self.signature),
        )
        .map_err(|_| {
            corrupt(format!(
                "{} capture {} has a signature that does not hold",
                self.segment, self.sequence
            ))
        })
    }

    pub fn decode_record(&self) -> io::Result<CaptureRecord> {
        let at = format!("{} capture {}", self.segment, self.sequence);
        let record = CaptureRecord::decode(&self.record)
            .ok_or_else(|| corrupt(format!("{at} cannot be read")))?;
        if record.version != 2 || record.encode() != self.record {
            return Err(corrupt(format!("{at} has an unsupported encoding")));
        }
        let peer = EndpointId::from_bytes(&record.peer).map_err(io::Error::other)?;
        record.fleet_binding()?.verify(peer)?;
        if record.fingerprint.is_some() && record.body_sha256.is_none() {
            return Err(corrupt(format!(
                "{at} has a document without a response body"
            )));
        }
        if !record.has_valid_fetch_method() {
            return Err(corrupt(format!(
                "{at} has an invalid fetch method or browser"
            )));
        }
        Ok(record)
    }

    fn id(&self, kind: &str) -> Vec<u8> {
        let hash = sha256(&[self.capture_id.as_slice(), kind.as_bytes()].concat());
        let uuid = uuid::Builder::from_custom_bytes(hash[..16].try_into().unwrap()).into_uuid();
        format!("<urn:uuid:{uuid}>").into_bytes()
    }

    fn header(&self, record: &CaptureRecord, kind: &str, length: usize) -> RawRecordHeader {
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
                (H::RecordID, self.id(kind)),
                (H::Date, date.into_bytes()),
                (H::TargetURI, record.url.as_bytes().to_vec()),
                (H::ContentType, content_type.as_bytes().to_vec()),
                (H::ContentLength, length.to_string().into_bytes()),
            ]
            .into(),
        };
        match kind {
            "metadata" if record.body_sha256.is_some() => {
                header.headers.insert(H::RefersTo, self.id("response"));
            }
            "request" => {
                header.headers.insert(H::ConcurrentTo, self.id("response"));
            }
            _ => {}
        }
        header
    }

    fn member(
        &self,
        out: &mut Vec<u8>,
        record: &CaptureRecord,
        kind: &str,
        block: &[u8],
    ) -> io::Result<()> {
        let mut gzip = GzEncoder::new(out, Compression::fast());
        let header = self.header(record, kind, block.len());
        write_record(&mut gzip, &header, block, member_limit(kind))?;
        gzip.finish()?;
        Ok(())
    }

    pub fn write_rows(&mut self, file: &mut impl Write, text: &[u8]) -> io::Result<()> {
        self.following = text.len() as u64;
        let metadata = minicbor::to_vec(self).map_err(io::Error::other)?;
        file.write_all(&Location::ROWS.to_le_bytes())?;
        file.write_all(&(metadata.len() as u64).to_le_bytes())?;
        file.write_all(&metadata)?;
        file.write_all(text)
    }

    pub fn write(
        &mut self,
        file: &mut impl Write,
        hash: &mut blake3::Hasher,
        record: &CaptureRecord,
        body: Option<&[u8]>,
    ) -> io::Result<()> {
        let mut following = Vec::new();
        if let Some(body) = body {
            if body.len() as u64 > MAX_BODY {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            self.member(&mut following, record, "request", &request(record)?)?;
            let mut response = response_head(record)?;
            response.extend_from_slice(body);
            self.member(&mut following, record, "response", &response)?;
        }
        self.following = following.len() as u64;
        let mut metadata = Vec::new();
        self.member(
            &mut metadata,
            record,
            "metadata",
            &minicbor::to_vec(&*self).map_err(io::Error::other)?,
        )?;
        hash.update(&metadata).update(&following);
        file.write_all(&metadata)?;
        file.write_all(&following)
    }
}

fn http_headers(mut start: Vec<u8>, headers: &[Header]) -> Vec<u8> {
    for (name, value) in headers {
        if name.eq_ignore_ascii_case(b"transfer-encoding") {
            continue;
        }
        start.extend_from_slice(name);
        start.extend_from_slice(b": ");
        start.extend_from_slice(value);
        start.extend_from_slice(b"\r\n");
    }
    start.extend_from_slice(b"\r\n");
    start
}

fn request(record: &CaptureRecord) -> io::Result<Vec<u8>> {
    let url = Url::parse(&record.url).map_err(io::Error::other)?;
    let path = &url[Position::BeforePath..Position::AfterQuery];
    let host = &url[Position::BeforeHost..Position::AfterPort];
    Ok(http_headers(
        format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n").into_bytes(),
        &record.request_headers,
    ))
}

fn response_head(record: &CaptureRecord) -> io::Result<Vec<u8>> {
    let status = record
        .http_status
        .and_then(|code| http::StatusCode::from_u16(code).ok())
        .ok_or_else(|| corrupt("a response needs an HTTP status".into()))?;
    Ok(http_headers(
        format!(
            "HTTP/1.1 {} {}\r\n",
            status.as_str(),
            status.canonical_reason().unwrap_or_default()
        )
        .into_bytes(),
        &record.response_headers,
    ))
}

fn limited(reader: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(corrupt("archive record exceeds its limit".into()));
    }
    Ok(bytes)
}

fn member_limit(kind: &str) -> u64 {
    match kind {
        "response" => MAX_METADATA + MAX_BODY,
        _ => MAX_METADATA,
    }
}

struct Member {
    header: RawRecordHeader,
    block: Bytes,
}

impl Member {
    fn crawl(self) -> io::Result<CrawlRecord> {
        let crawl: CrawlRecord = minicbor::decode(&self.block).map_err(io::Error::other)?;
        if crawl.header(&self.block) != self.header
            || minicbor::to_vec(&crawl).map_err(io::Error::other)? != self.block
        {
            return Err(corrupt("invalid saved crawl".into()));
        }
        crawl.site()?;
        Ok(crawl)
    }

    fn read(file: &mut impl BufRead, kind: &str) -> io::Result<Self> {
        let bytes = Bytes::from(limited(GzDecoder::new(file), member_limit(kind))?);
        let Ok(([], ("1.1", fields, block))) = warc::parser::record(&bytes) else {
            return Err(corrupt(format!("invalid WARC {kind} member")));
        };
        let mut header = RawRecordHeader {
            version: "1.1".into(),
            headers: Default::default(),
        };
        for (name, value) in fields {
            if header
                .headers
                .insert(H::from(name), value.to_vec())
                .is_some()
            {
                return Err(corrupt(format!("duplicate WARC {name}")));
            }
        }
        Ok(Self {
            header,
            block: bytes.slice_ref(block),
        })
    }

    fn check(self, metadata: &Metadata, record: &CaptureRecord, kind: &str) -> io::Result<Bytes> {
        if self.header != metadata.header(record, kind, self.block.len()) {
            return Err(corrupt(format!(
                "WARC {kind} does not match its signed capture"
            )));
        }
        Ok(self.block)
    }
}

pub(crate) fn decompress(
    record: &CaptureRecord,
    body: &[u8],
    limit: u64,
) -> io::Result<Option<Vec<u8>>> {
    if record.fetch_method == "browser" {
        return Ok(None);
    }
    let codings = record
        .response_headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case(b"content-encoding"))
        .map(|(_, value)| value.as_slice());
    if body.is_empty() || !is_gzip(codings) {
        return Ok(None);
    }
    let mut decoder = Gzip::new(MAX_BODY.min(limit));
    decoder.push(body)?;
    decoder.finish().map(Some)
}

fn response_body(
    file: &mut impl BufRead,
    metadata: &Metadata,
    record: &CaptureRecord,
) -> io::Result<Option<Bytes>> {
    let Some(hash) = &record.body_sha256 else {
        return Ok(None);
    };
    let sent = Member::read(file, "request")?.check(metadata, record, "request")?;
    if sent != request(record)? {
        return Err(corrupt("request does not match its signed capture".into()));
    }
    let mut response = Member::read(file, "response")?.check(metadata, record, "response")?;
    let head = response_head(record)?;
    let body = response
        .strip_prefix(head.as_slice())
        .ok_or_else(|| corrupt("response does not match its signed headers".into()))?;
    if sha256(body) != **hash {
        return Err(corrupt(
            "response body does not match its signed hash".into(),
        ));
    }
    response.advance(head.len());
    Ok(Some(response))
}

fn document(
    file: &mut impl BufRead,
    metadata: &Metadata,
    record: &CaptureRecord,
) -> io::Result<Option<Vec<u8>>> {
    let Some(body) = response_body(file, metadata, record)? else {
        return Ok(None);
    };
    let Some(fingerprint) = &record.fingerprint else {
        return Ok(None);
    };
    let bytes = if let Some(bytes) = decompress(record, &body, MAX_BODY)? {
        bytes
    } else {
        body.into()
    };
    if sha256(&bytes) != **fingerprint {
        return Err(corrupt("document does not match its fingerprint".into()));
    }
    Ok(Some(bytes))
}

#[derive(Clone)]
pub(crate) struct Cursor {
    pub file: u64,
    pub offset: u64,
    pub next: u64,
    pub hash: Sha256,
}

#[derive(Clone, Copy)]
pub enum Bodies {
    None,
    All,
    Only([u8; 32]),
}

impl Bodies {
    fn includes(self, id: [u8; 32]) -> bool {
        match self {
            Self::None => false,
            Self::All => true,
            Self::Only(wanted) => id == wanted,
        }
    }
}

pub struct Records {
    segment: Segment,
    archive: IndexChunk,
    reader: BufReader<File>,
    source: Option<(u64, PathBuf, BufReader<File>)>,
    end: u64,
    pub(crate) cursor: Cursor,
    bodies: Bodies,
    wanted: Option<HashSet<[u8; 32]>>,
}

impl Records {
    pub fn open(segment: &Segment, archive: &IndexChunk, bodies: Bodies) -> io::Result<Self> {
        Self::open_with(segment, archive, bodies, None)
    }

    pub(crate) fn open_only(
        segment: &Segment,
        archive: &IndexChunk,
        wanted: HashSet<[u8; 32]>,
    ) -> io::Result<Self> {
        Self::open_with(segment, archive, Bodies::None, Some(wanted))
    }

    fn open_with(
        segment: &Segment,
        archive: &IndexChunk,
        bodies: Bodies,
        wanted: Option<HashSet<[u8; 32]>>,
    ) -> io::Result<Self> {
        let file = archive
            .file()
            .map_err(|e| Self::offset_error(segment, archive, e))?;
        let meta = file.metadata()?;
        let size = meta.len();
        let end = archive.length.unwrap_or(size);
        if size < end {
            return Err(Self::offset_error(
                segment,
                archive,
                corrupt("shorter than its checkpoint".into()),
            ));
        }
        Ok(Self {
            segment: segment.clone(),
            archive: archive.clone(),
            reader: BufReader::new(file),
            source: None,
            end,
            cursor: Cursor {
                file: std::os::unix::fs::MetadataExt::ino(&meta),
                next: archive.name.first,
                offset: 0,
                hash: Sha256::new(),
            },
            bodies,
            wanted,
        })
    }

    fn wants_body(&self, id: [u8; 32]) -> bool {
        match &self.wanted {
            Some(set) => set.contains(&id),
            None => self.bodies.includes(id),
        }
    }

    pub(crate) fn resume(&mut self, cursor: &Cursor) -> io::Result<()> {
        self.reader.seek(SeekFrom::Start(cursor.offset))?;
        self.cursor = cursor.clone();
        Ok(())
    }

    pub fn read(&mut self) -> io::Result<Option<Stored>> {
        self.read_capture()
            .map(|row| row.map(|(stored, _)| stored))
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "{} at byte {}: {error}",
                        self.archive.path.display(),
                        self.cursor.offset
                    ),
                )
            })
    }

    fn check_end(&self) -> io::Result<()> {
        if self.cursor.offset != self.end
            || self.cursor.hash.clone().finalize().as_slice() != self.archive.name.id
        {
            return Err(Self::offset_error(
                &self.segment,
                &self.archive,
                corrupt("archive does not hold the captures it promises".into()),
            ));
        }
        Ok(())
    }

    pub(crate) fn read_capture(&mut self) -> io::Result<Option<(Stored, Input)>> {
        if self.cursor.next > self.archive.name.last {
            self.check_end()?;
            return Ok(None);
        }
        let input = self.location()?;
        let stored = self.read_input(input)?;
        self.cursor.offset = self.reader.stream_position()?;
        self.cursor.next += 1;
        self.cursor.hash.update(stored.capture_id);
        if stored.sequence == self.archive.name.last {
            self.check_end()?;
        }
        Ok(Some((stored, input)))
    }

    fn offset_error(segment: &Segment, archive: &IndexChunk, error: io::Error) -> io::Error {
        if !crate::store::damaged_file(&error) {
            return crate::store::at_path(&archive.path, error);
        }
        if let Some(damage) = &archive.damage {
            damage.record_file(
                &segment.site,
                &archive.path,
                crate::Stamp::read(&archive.path).ok(),
            );
        }
        corrupt(format!("{}: {error}", archive.path.display()))
    }

    fn location(&mut self) -> io::Result<Input> {
        Location::read(&mut self.reader)
            .map_err(|error| Self::offset_error(&self.segment, &self.archive, error))
    }

    fn read_input(&mut self, input: Input) -> io::Result<Stored> {
        Ok(match input {
            Input::Rows => self.rows()?,
            _ if self.archive.standalone => {
                return Err(corrupt("unexpected WARC reference in parsed copy".into()));
            }
            Input::Original(position) => self.read_warc(position, self.cursor.next, false)?,
            Input::Followed(position, sequence) => self.read_warc(position, sequence, false)?,
            Input::Reference(position, sequence) => {
                let mut stored = self.read_warc(position, sequence, true)?;
                stored.archived = false;
                stored
            }
        })
    }

    pub(crate) fn read_available(&mut self) -> io::Result<Option<Stored>> {
        let input = self.location()?;
        let row = match self.read_input(input) {
            Ok(row) => Some(row),
            Err(error)
                if !matches!(input, Input::Rows) && error.kind() == io::ErrorKind::InvalidData =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        self.cursor.offset = self.reader.stream_position()?;
        if let Some(stored) = &row {
            self.cursor.hash.update(stored.capture_id);
        }
        self.cursor.next += 1;
        Ok(row)
    }

    pub(crate) fn unpublished_ids(
        mut self,
        through: u64,
        mut take: impl FnMut([u8; 32], i64) -> io::Result<()>,
    ) -> io::Result<bool> {
        let mut damaged = false;
        while self.cursor.next <= self.archive.name.last {
            if self.cursor.next <= through {
                if matches!(self.location()?, Input::Rows) {
                    self.rows()?;
                }
                self.cursor.next += 1;
            } else if let Some(row) = self.read_available()? {
                take(row.capture_id, row.record.observed_at)?;
            } else {
                damaged = true;
            }
        }
        if self.reader.stream_position()? != self.end {
            return Err(corrupt("wrong index length".into()));
        }
        Ok(damaged)
    }

    fn rows(&mut self) -> io::Result<Stored> {
        let mut size = [0; 8];
        self.reader.read_exact(&mut size)?;
        let length = u64::from_le_bytes(size);
        let bytes = limited((&mut self.reader).take(length), MAX_METADATA)?;
        let meta = Metadata::decode(&bytes)?;
        let record = meta.check(Some((&self.segment, self.cursor.next)))?;
        let start = self.reader.stream_position()?;
        if bytes.len() as u64 != length
            || meta.following > self.end.saturating_sub(start)
            || record.fingerprint.is_some() != (meta.following != 0)
        {
            return Err(corrupt("invalid SQL input length".into()));
        }
        let document = if let Some(hash) = record
            .fingerprint
            .filter(|_| self.wants_body(meta.capture_id))
        {
            let text = limited(
                ZlibDecoder::new((&mut self.reader).take(meta.following)),
                MAX_BODY,
            )?;
            if self.reader.stream_position()? != start + meta.following || sha256(&text) != *hash {
                return Err(corrupt("SQL input does not match its fingerprint".into()));
            }
            Some(text)
        } else {
            self.reader.seek(SeekFrom::Start(start + meta.following))?;
            None
        };
        Ok(meta.stored(record, document, false))
    }

    fn read_warc(
        &mut self,
        position: Location,
        sequence: u64,
        reference: bool,
    ) -> io::Result<Stored> {
        if self
            .source
            .as_ref()
            .is_none_or(|(id, _, _)| *id != position.id)
        {
            let root = self
                .archive
                .path
                .ancestors()
                .nth(4)
                .ok_or_else(|| corrupt("invalid index path".into()))?;
            let (path, file) = resolve(
                root,
                position.id,
                self.archive
                    .damage
                    .as_deref()
                    .map(|damage| (damage, self.segment.site.as_str())),
            )?;
            self.source = Some((position.id, path, BufReader::new(file)));
        }
        let (_, path, source) = self.source.as_mut().unwrap();

        let archive;
        let expected = if reference {
            if self.segment.parser().is_none() {
                return Err(corrupt("unexpected archive reference".into()));
            }
            archive = crate::store::received(&self.segment.site);
            (&archive, Some(sequence))
        } else {
            (&self.segment, Some(sequence))
        };
        let mut stored = (|| {
            source.seek(SeekFrom::Start(position.start))?;
            let limit = source.get_ref().metadata()?.len();
            read_entry_with(
                source,
                Some(expected),
                |id| match &self.wanted {
                    Some(set) => set.contains(&id),
                    None => self.bodies.includes(id),
                },
                limit,
            )
            .and_then(|entry| match entry {
                Entry::Capture(_) if source.stream_position()? != position.end => {
                    Err(corrupt("wrong compressed capture length".into()))
                }
                Entry::Capture(row) => Ok(*row),
                Entry::Crawl => Err(corrupt("expected a capture".into())),
            })
        })()
        .map_err(|error: io::Error| {
            if !crate::store::damaged_file(&error)
                && (error.raw_os_error().is_some()
                    || !matches!(
                        error.kind(),
                        io::ErrorKind::InvalidInput | io::ErrorKind::Other
                    ))
            {
                return crate::store::at_path(path, error);
            }
            let mut failed = path.as_path();
            let mut offset = position.start;
            if let Some(damage) = &self.archive.damage
                && let Ok(meta) = source.get_ref().metadata()
            {
                match damage.failed_read(
                    &self.segment.site,
                    path,
                    crate::Stamp::of(&meta),
                    &self.archive.path,
                ) {
                    Ok(true) => {
                        failed = &self.archive.path;
                        offset = self.cursor.offset;
                    }
                    Ok(false) => (),
                    Err(error) => return crate::store::at_path(path, error),
                }
            }
            corrupt(format!("{} at byte {}: {error}", failed.display(), offset))
        })?;
        stored.sequence = self.cursor.next;
        Ok(stored)
    }
}

fn metadata(
    member: Member,
    reader: &mut (impl BufRead + Seek),
    expected: Option<(&Segment, Option<u64>)>,
    limit: u64,
) -> io::Result<(Metadata, CaptureRecord, u64)> {
    let meta = Metadata::decode(&member.block)?;
    let record =
        meta.check(expected.map(|(segment, number)| (segment, number.unwrap_or(meta.sequence))))?;
    member.check(&meta, &record, "metadata")?;
    let end = reader
        .stream_position()?
        .checked_add(meta.following)
        .ok_or_else(|| corrupt("capture extends past the archive".into()))?;
    if end > limit {
        return Err(corrupt("capture extends past the archive".into()));
    }
    Ok((meta, record, end))
}

pub fn signed_capture(bytes: &[u8], id: [u8; 32]) -> io::Result<crate::SignedCapture> {
    let mut reader = io::Cursor::new(bytes);
    let (meta, record, end) = metadata(
        Member::read(&mut reader, "metadata")?,
        &mut reader,
        None,
        bytes.len() as u64,
    )?;
    let body = response_body(&mut reader, &meta, &record)?.unwrap_or_default();
    if reader.position() != end || end != bytes.len() as u64 || id != meta.capture_id {
        return Err(corrupt(
            "range does not contain exactly the requested capture".into(),
        ));
    }
    let peer = EndpointId::from_bytes(&record.peer).map_err(io::Error::other)?;
    let size = record.fingerprint.and(record.byte_length).unwrap_or(0);
    crate::SignedCapture::from_peer(
        peer,
        meta.record,
        meta.signature,
        body,
        Some((id, size as usize)),
    )
}

pub(crate) fn read_entry(
    reader: &mut (impl BufRead + Seek),
    expected: Option<(&Segment, Option<u64>)>,
    bodies: Bodies,
    limit: u64,
) -> io::Result<Entry> {
    read_entry_with(reader, expected, |id| bodies.includes(id), limit)
}

fn read_entry_with(
    reader: &mut (impl BufRead + Seek),
    expected: Option<(&Segment, Option<u64>)>,
    wants_body: impl FnOnce([u8; 32]) -> bool,
    limit: u64,
) -> io::Result<Entry> {
    let member = Member::read(reader, "metadata")?;
    if member
        .header
        .headers
        .get(&H::ContentType)
        .is_some_and(|v| v == CRAWL)
    {
        let crawl = member.crawl()?;
        if let Some((segment, _)) = expected
            && crawl.site()? != segment.site
        {
            return Err(corrupt("crawl for a different site".into()));
        }
        return Ok(Entry::Crawl);
    }
    let (meta, record, end) = metadata(member, reader, expected, limit)?;
    let document = if wants_body(meta.capture_id) {
        let bytes = document(reader, &meta, &record)?;
        if reader.stream_position()? != end {
            return Err(corrupt("wrong compressed capture length".into()));
        }
        bytes
    } else {
        reader.seek(SeekFrom::Start(end))?;
        None
    };
    Ok(Entry::Capture(Box::new(
        meta.stored(record, document, true),
    )))
}

pub fn read_warc(
    path: &Path,
    mut take: impl FnMut(Stored, std::ops::Range<u64>) -> io::Result<()>,
) -> io::Result<()> {
    scan_warc(path, 0, Bodies::All, |stored, range| {
        take(stored, range)?;
        Ok(true)
    })
}

pub fn scan_warc(
    path: &Path,
    start: u64,
    bodies: Bodies,
    take: impl FnMut(Stored, std::ops::Range<u64>) -> io::Result<bool>,
) -> io::Result<()> {
    scan_entries(BufReader::new(File::open(path)?), start, bodies, take)
}

pub struct CaptureRange {
    pub capture_id: [u8; 32],
    pub record: CaptureRecord,
    pub range: std::ops::Range<u64>,
}

pub fn scan_capture_ranges(bytes: &[u8]) -> io::Result<Vec<CaptureRange>> {
    let mut entries = Vec::new();
    scan_entries(io::Cursor::new(bytes), 0, Bodies::None, |stored, range| {
        entries.push(CaptureRange {
            capture_id: stored.capture_id,
            record: stored.record,
            range,
        });
        Ok(true)
    })?;
    Ok(entries)
}

pub(crate) fn scan_entries(
    mut reader: impl BufRead + Seek,
    mut start: u64,
    bodies: Bodies,
    mut take: impl FnMut(Stored, std::ops::Range<u64>) -> io::Result<bool>,
) -> io::Result<()> {
    let end = reader.seek(SeekFrom::End(0))?;
    if end == 0 {
        return Err(corrupt("empty WARC".into()));
    }
    reader.seek(SeekFrom::Start(start))?;
    while start < end {
        let entry = read_entry(&mut reader, None, bodies, end)?;
        let next = reader.stream_position()?;
        if let Entry::Capture(stored) = entry
            && !take(*stored, start..next)?
        {
            break;
        }
        start = next;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use iroh_base::SecretKey;

    #[test]
    fn historical_metadata_is_readable_but_not_accepted_for_replication() -> io::Result<()> {
        let root = crate::test_peer::folder()?;
        let site = "example.com";
        let crawl = CrawlRecord::Start(SavedCrawl {
            name: "news".into(),
            pattern: "example.com/news*".into(),
            from: "https://example.com/".into(),
            limit: 5,
            began: 42,
        });
        let block = minicbor::to_vec(&crawl).unwrap();
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        write_record(&mut gzip, &crawl.header(&block), &block, u64::MAX)?;
        let bytes = gzip.finish()?;
        let file = crate::ArchiveChunk {
            id: 42,
            end: bytes.len() as u64,
            hash: *blake3::hash(&bytes).as_bytes(),
        };
        let mut store = Store::open(root.path())?;
        assert!(store.receive_sealed(site, file, &bytes).is_err());
        assert!(!store.has_site(site));
        drop(store);

        let hash = blake3::Hash::from_bytes(file.hash);
        let path = crate::writer::sealed(root.path(), file.id, hash);
        let segments = crate::writer::segment_dir(root.path(), site);
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::create_dir_all(&segments)?;
        std::fs::write(&path, &bytes)?;
        std::fs::write(crate::writer::manifest(root.path(), file.id), file.hash)?;
        std::fs::write(
            segments.join(format!("{}-{hash}", file.id)),
            0u64.to_le_bytes(),
        )?;
        let mut store = Store::open(root.path())?;
        assert_eq!(store.sealed_chunks(site)?, [file]);
        assert!(store.select_storage(site, true).is_err());
        assert_eq!(store.let_go(site, &[file])?, 0);
        read_warc(&path, |_, _| panic!("metadata counted as a capture"))?;
        assert_eq!(std::fs::read(path)?, bytes);
        Ok(())
    }

    #[test]
    fn signed_captures_must_be_canonical_in_their_own_place_and_signed_by_the_named_peer() {
        let key = SecretKey::generate();
        let other = SecretKey::generate();
        let segment = Segment::from_key("example.com");
        let mut record = CaptureRecord::new("https://example.com/", 1, "r1");
        record.peer = (*key.public().as_bytes()).into();
        let fleet = owc_keys::FleetSecret::generate([0; 32]).bind(key.public());
        record.fleet_id = (*fleet.fleet_id.as_bytes()).into();
        record.fleet_signature = fleet.signature.to_bytes().into();
        let sign = |record: Vec<u8>| Metadata {
            segment: segment.to_string(),
            sequence: 1,
            capture_id: sha256(&record),
            signature: key.sign(&signed_message(&record)).to_bytes(),
            record,
            following: 0,
        };
        let good = sign(record.encode());
        assert_eq!(good.check(Some((&segment, 1))).unwrap(), record);
        assert!(
            good.check(Some((&Segment::from_key("example.org"), 1)))
                .is_err()
        );
        assert!(good.check(Some((&segment, 2))).is_err());
        let mut changed = good.clone();
        changed.capture_id[0] ^= 1;
        assert!(changed.check(Some((&segment, 1))).is_err());
        changed = good.clone();
        changed.signature = other.sign(&signed_message(&good.record)).to_bytes();
        assert!(changed.check(Some((&segment, 1))).is_err());
        let mut without_body = record.clone();
        without_body.fingerprint = Some(sha256(b"text").into());
        assert!(
            sign(without_body.encode())
                .check(Some((&segment, 1)))
                .is_err()
        );
        record.fetch_country = Some(("FI".into(), "operator".into()));
        let mut changed = sign(record.encode());
        changed.signature = good.signature;
        assert!(changed.check(Some((&segment, 1))).is_err());
        let mut padded = good.record;
        padded.push(0);
        assert!(sign(padded).check(Some((&segment, 1))).is_err());
        record.version = 7;
        assert!(sign(record.encode()).check(Some((&segment, 1))).is_err());
    }

    #[test]
    fn a_status_without_a_reason_has_no_invented_message() {
        let mut record = CaptureRecord::new("https://example.com/", 1, "r1");
        record.http_status = Some(599);
        assert_eq!(response_head(&record).unwrap(), b"HTTP/1.1 599 \r\n\r\n");
    }

    #[test]
    fn valid_gzip_is_not_enough_to_replace_the_http_headers_or_the_original_binary_body() {
        let dir = crate::test_peer::folder().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let segment = Segment::from_key("example.com");
        let mut record = CaptureRecord::new("https://example.com/", 1, "r1");
        record.flag = Some("not_text".into());
        record.http_status = Some(200);
        record
            .response_headers
            .push(crate::header(b"x-name", b"first"));
        store
            .record_response(&segment, record, Some(b"\0original"), None)
            .unwrap();
        let path = store.seal().unwrap().unwrap();
        let captured = store.captures(&segment).unwrap().pop().unwrap();
        assert!(captured.document.is_none());
        assert_eq!(
            captured.record.body_sha256.as_deref(),
            Some(&sha256(b"\0original"))
        );
        let mut file = BufReader::new(File::open(&path).unwrap());
        let metadata = Member::read(&mut file, "metadata").unwrap();
        let mut meta: Metadata = minicbor::decode(&metadata.block).unwrap();
        let mut changed = captured.record.clone();
        changed.response_headers[0] = crate::header(b"x-name", b"other");
        for (record, payload, error) in [
            (&changed, b"\0original", "signed headers"),
            (&captured.record, b"\0replaced", "signed hash"),
        ] {
            meta.write(
                &mut File::create(&path).unwrap(),
                &mut blake3::Hasher::new(),
                record,
                Some(payload),
            )
            .unwrap();
            assert!(store.verify().unwrap_err().to_string().contains(error));
        }
    }
}
