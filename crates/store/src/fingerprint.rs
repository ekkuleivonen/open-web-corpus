use std::io;

use curve25519_dalek::ristretto::{CompressedRistretto, RistrettoPoint};
use minicbor::{Decode, Encode, bytes::ByteVec};
use set_reconciliation::{Cells, Config, encode};
use sha2::Sha512;

type Id = [u8; 32];
const LIMIT: usize = 72;
pub const EVIDENCE_BYTES: u64 = 6 << 10;
pub const INPUT_BYTES: u64 = 2 * EVIDENCE_BYTES;

fn configuration() -> Config {
    Config::fixed(64).with_expected_difference(6)
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid capture fingerprint or difference sketch",
    )
}

pub fn scope(network: &Id, site: &str, crawl: &str) -> Id {
    let mut hash = blake3::Hasher::new_derive_key("owc:capture-fingerprint:v1");
    hash.update(network)
        .update(&(site.len() as u64).to_le_bytes())
        .update(site.as_bytes())
        .update(crawl.as_bytes());
    *hash.finalize().as_bytes()
}

fn item(scope: Id, id: Id) -> [u8; 64] {
    let mut bytes = [0; 64];
    bytes[..32].copy_from_slice(&scope);
    bytes[32..].copy_from_slice(&id);
    bytes
}

#[derive(Default, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    point: RistrettoPoint,
    pub count: u64,
}

impl Fingerprint {
    pub fn combine(&mut self, value: Id, count: u64) -> io::Result<()> {
        let point = CompressedRistretto(value)
            .decompress()
            .ok_or_else(invalid)?;
        if count == 0 && point != RistrettoPoint::default() {
            return Err(invalid());
        }
        self.count = self.count.checked_add(count).ok_or_else(invalid)?;
        self.point += point;
        Ok(())
    }

    pub fn value(&self) -> Id {
        self.point.compress().to_bytes()
    }

    pub fn insert(&mut self, scope: Id, id: Id) {
        self.point += RistrettoPoint::hash_from_bytes::<Sha512>(&item(scope, id));
        self.count += 1;
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Evidence {
    #[n(0)]
    pub count: u64,
    #[cbor(n(1), with = "minicbor::bytes")]
    pub value: Id,
    #[n(2)]
    cells: ByteVec,
}

pub struct Builder {
    fingerprint: Fingerprint,
    cells: Cells,
}

impl Default for Builder {
    fn default() -> Self {
        Self {
            fingerprint: Fingerprint::default(),
            cells: encode(configuration(), std::iter::empty(), LIMIT),
        }
    }
}

impl Builder {
    pub(crate) fn record(
        &mut self,
        segment: &crate::Segment,
        record: &crate::CaptureRecord,
        id: Id,
    ) {
        self.insert(scope(&record.network_id, &segment.site, &record.crawl), id);
    }

    pub fn insert(&mut self, scope: Id, id: Id) {
        let bytes = item(scope, id);
        self.fingerprint.insert(scope, id);
        self.cells
            .add(&encode(configuration(), [bytes.as_slice()], LIMIT));
    }

    pub fn finish(self) -> Evidence {
        let mut bytes = Vec::new();
        self.cells.write(0..LIMIT, &mut bytes);
        Evidence {
            count: self.fingerprint.count,
            value: self.fingerprint.value(),
            cells: bytes.into(),
        }
    }
}

impl Evidence {
    pub fn resume(&self) -> io::Result<Builder> {
        if self.count == u64::MAX {
            return Err(invalid());
        }
        let mut fingerprint = Fingerprint::default();
        fingerprint.combine(self.value, self.count)?;
        if self.cells.len() > LIMIT * 77 || self.cells.len() < LIMIT * 73 {
            return Err(invalid());
        }
        let mut cells = Cells::new(configuration());
        if cells.read(&self.cells).map_err(|_| invalid())? != LIMIT {
            return Err(invalid());
        }
        let mut canonical = Vec::new();
        cells.write(0..LIMIT, &mut canonical);
        if canonical != *self.cells {
            return Err(invalid());
        }
        Ok(Builder { fingerprint, cells })
    }
}
