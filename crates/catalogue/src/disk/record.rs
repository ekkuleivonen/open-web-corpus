use minicbor::{Decode, Decoder, Encode};

use super::DiskFailed;
use crate::types::fingerprint_of;

const MARK: &[u8; 8] = b"OWC unit";
const HEADER: usize = MARK.len() + 16;

pub fn encode(number: u64, value: impl Encode<()>) -> Result<Vec<u8>, DiskFailed> {
    let mut bytes = Vec::from(*MARK);
    bytes.extend(number.to_le_bytes());
    bytes.extend(0u64.to_le_bytes());
    minicbor::encode(value, &mut bytes).map_err(|_| DiskFailed)?;
    let length = (bytes.len() - HEADER) as u64;
    bytes[16..HEADER].copy_from_slice(&length.to_le_bytes());
    bytes.extend(fingerprint_of(&bytes));
    Ok(bytes)
}

pub struct Record<'a> {
    pub number: u64,
    body: &'a [u8],
    pub rest: &'a [u8],
}

impl<'a> Record<'a> {
    fn read(bytes: &'a [u8]) -> Option<Self> {
        let header = bytes.get(..HEADER)?;
        let number = u64::from_le_bytes(header[8..16].try_into().ok()?);
        let length = u64::from_le_bytes(header[16..].try_into().ok()?);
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
        for (at, mark) in bytes.windows(MARK.len()).enumerate().skip(1) {
            if mark == MARK && Self::read(&bytes[at..]).is_some() {
                return Err(DiskFailed);
            }
        }
        Ok(None)
    }

    pub fn decode<T: Decode<'a, ()>>(&self) -> Result<T, DiskFailed> {
        let mut decoder = Decoder::new(self.body);
        let value = decoder.decode().map_err(|_| DiskFailed)?;
        if decoder.position() != self.body.len() {
            return Err(DiskFailed);
        }
        Ok(value)
    }
}
