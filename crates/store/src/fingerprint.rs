use std::io;

use curve25519_dalek::ristretto::{CompressedRistretto, RistrettoPoint};
use minicbor::{Decode, Encode};
use sha2::Sha512;

type Id = [u8; 32];
pub const INPUT_BYTES: u64 = 2 * 64;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid capture fingerprint")
}

fn scope(network: &Id, site: &str, crawl: &str) -> Id {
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
    count: u64,
}

impl Fingerprint {
    pub(crate) fn record(
        &mut self,
        segment: &crate::Segment,
        record: &crate::CaptureRecord,
        id: Id,
    ) {
        self.insert(scope(&record.network_id, &segment.site, &record.crawl), id);
    }

    pub(crate) fn insert(&mut self, scope: Id, id: Id) {
        self.point += RistrettoPoint::hash_from_bytes::<Sha512>(&item(scope, id));
        self.count += 1;
    }

    pub(crate) fn finish(self) -> Evidence {
        Evidence {
            count: self.count,
            value: self.point.compress().to_bytes(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Evidence {
    #[n(0)]
    pub count: u64,
    #[cbor(n(1), with = "minicbor::bytes")]
    pub value: Id,
}

impl Evidence {
    pub(crate) fn resume(&self) -> io::Result<Fingerprint> {
        let point = CompressedRistretto(self.value)
            .decompress()
            .ok_or_else(invalid)?;
        if self.count == u64::MAX || (self.count == 0 && point != RistrettoPoint::default()) {
            return Err(invalid());
        }
        Ok(Fingerprint {
            point,
            count: self.count,
        })
    }
}
