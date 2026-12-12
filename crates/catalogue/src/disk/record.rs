use memchr::memmem;
use minicbor::{Decode, Decoder, Encode};

use super::DiskFailed;
use crate::types::fingerprint_of;

const MARK: &[u8] = b"OWC shelf unit start";
const PREFIX: &[u8] = b"OWC shelf unit";
const ESCAPED: &[u8] = b"OWC shelf unit\0";
const HEADER: usize = MARK.len() + 16;

pub fn encode(number: u64, value: impl Encode<()>) -> Result<Vec<u8>, DiskFailed> {
    let mut bytes = MARK.to_vec();
    bytes.extend(number.to_le_bytes());
    bytes.extend(0u64.to_le_bytes());
    minicbor::encode(value, &mut bytes).map_err(|_| DiskFailed)?;
    if let Some(escaped) = replace(&bytes[HEADER..], PREFIX, ESCAPED) {
        bytes.truncate(HEADER);
        bytes.extend(escaped);
    }
    let length = (bytes.len() - HEADER) as u64;
    bytes[HEADER - 8..HEADER].copy_from_slice(&length.to_le_bytes());
    bytes.extend(fingerprint_of(&bytes));
    Ok(bytes)
}

fn replace(bytes: &[u8], from: &[u8], to: &[u8]) -> Option<Vec<u8>> {
    let mut matches = memmem::find_iter(bytes, from).peekable();
    matches.peek()?;
    let mut out = Vec::with_capacity(bytes.len());
    let mut start = 0;
    for at in matches {
        out.extend_from_slice(&bytes[start..at]);
        out.extend_from_slice(to);
        start = at + from.len();
    }
    out.extend_from_slice(&bytes[start..]);
    Some(out)
}

pub struct Record<'a> {
    pub number: u64,
    body: &'a [u8],
    pub rest: &'a [u8],
}

impl<'a> Record<'a> {
    fn read(bytes: &'a [u8]) -> Option<Self> {
        let header = bytes.get(..HEADER)?;
        let number = u64::from_le_bytes(header[MARK.len()..HEADER - 8].try_into().ok()?);
        let length = u64::from_le_bytes(header[HEADER - 8..].try_into().ok()?);
        let end = HEADER.checked_add(usize::try_from(length).ok()?)?;
        let (data, tail) = bytes.split_at_checked(end)?;
        let (checksum, rest) = tail.split_at_checked(32)?;
        if !data.starts_with(MARK) || checksum != fingerprint_of(data) {
            return None;
        }
        Some(Self {
            number,
            body: &data[HEADER..],
            rest,
        })
    }

    pub fn state(bytes: &'a [u8]) -> Result<Self, DiskFailed> {
        Self::read(bytes)
            .filter(|record| record.rest.is_empty())
            .ok_or(DiskFailed)
    }

    pub fn next(bytes: &'a [u8]) -> Result<Option<Self>, DiskFailed> {
        if let Some(record) = Self::read(bytes) {
            return Ok(Some(record));
        }
        for at in memmem::find_iter(bytes, MARK) {
            if at != 0 && Self::read(&bytes[at..]).is_some() {
                return Err(DiskFailed);
            }
        }
        Ok(None)
    }

    pub fn decode<T: for<'b> Decode<'b, ()>>(&self) -> Result<T, DiskFailed> {
        let decoded = replace(self.body, ESCAPED, PREFIX);
        let body = decoded.as_deref().unwrap_or(self.body);
        let mut decoder = Decoder::new(body);
        let value = decoder.decode().map_err(|_| DiskFailed)?;
        if decoder.position() != body.len() {
            return Err(DiskFailed);
        }
        Ok(value)
    }
}
