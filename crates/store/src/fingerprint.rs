use std::collections::BTreeMap;
use std::io;

use curve25519_dalek::ristretto::{CompressedRistretto, RistrettoPoint};
use minicbor::{Decode, Encode, bytes::ByteVec};
use set_reconciliation::{Cells, Config, DecodeError, encode};
use sha2::Sha512;

type Id = [u8; 32];
pub const LEVELS: [usize; 4] = [9, 18, 36, 72];
const LIMIT: usize = LEVELS[3];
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
    pub(crate) fn record(&mut self, part: &crate::Part, record: &crate::CaptureRecord, id: Id) {
        self.insert(scope(&record.network_id, &part.site, &record.crawl), id);
    }

    pub fn insert(&mut self, scope: Id, id: Id) {
        let bytes = item(scope, id);
        self.fingerprint.insert(scope, id);
        self.cells
            .add(&encode(configuration(), [bytes.as_slice()], LIMIT));
    }

    pub fn remove(&mut self, scope: Id, id: Id) -> io::Result<()> {
        self.fingerprint.count = self.fingerprint.count.checked_sub(1).ok_or_else(invalid)?;
        let bytes = item(scope, id);
        self.fingerprint.point -= RistrettoPoint::hash_from_bytes::<Sha512>(&bytes);
        self.cells
            .subtract(&encode(configuration(), [bytes.as_slice()], LIMIT));
        Ok(())
    }

    pub(crate) fn merge(&mut self, evidence: &Evidence) -> io::Result<()> {
        let mut sketch = Sketch::default();
        sketch.extend(&evidence.cells, LIMIT)?;
        self.fingerprint.combine(evidence.value, evidence.count)?;
        self.cells.add(&sketch.0);
        Ok(())
    }

    pub fn value(&self) -> Id {
        self.fingerprint.value()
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
        let mut sketch = Sketch::default();
        sketch.extend(&self.cells, LIMIT)?;
        Ok(Builder {
            fingerprint,
            cells: sketch.0,
        })
    }

    pub fn section(&self, level: usize) -> io::Result<Vec<u8>> {
        let end = *LEVELS.get(level).ok_or_else(invalid)?;
        let start = if level == 0 { 0 } else { LEVELS[level - 1] };
        let mut bytes = Vec::new();
        self.resume()?.cells.write(start..end, &mut bytes);
        Ok(bytes)
    }
}

pub struct Sketch(Cells);

impl Default for Sketch {
    fn default() -> Self {
        Self(Cells::new(configuration()))
    }
}

impl Sketch {
    pub fn extend(&mut self, bytes: &[u8], end: usize) -> io::Result<()> {
        let count = end.checked_sub(self.0.len()).ok_or_else(invalid)?;
        if !LEVELS.contains(&end)
            || count == 0
            || bytes.len() > count * 77
            || bytes.len() < count * 73
        {
            return Err(invalid());
        }
        let start = self.0.len();
        if self.0.read(bytes).map_err(|_| invalid())? != count {
            return Err(invalid());
        }
        let mut canonical = Vec::new();
        self.0.write(start..end, &mut canonical);
        if canonical != bytes {
            return Err(invalid());
        }
        Ok(())
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Difference {
    pub missing: BTreeMap<Id, Id>,
    pub outside: BTreeMap<Id, Id>,
}

impl Difference {
    pub fn between<'a>(
        expected: &Fingerprint,
        inputs: &Fingerprint,
        membership: impl Iterator<Item = &'a Sketch>,
        parsed: impl Iterator<Item = &'a Sketch>,
        end: usize,
    ) -> io::Result<Option<Self>> {
        if !LEVELS.contains(&end) || expected.count.max(inputs.count) > i32::MAX as u64 {
            return Err(invalid());
        }
        let mut cells = encode(configuration(), std::iter::empty(), end);
        for sketch in membership {
            if sketch.0.len() != end {
                return Err(invalid());
            }
            cells.add(&sketch.0);
        }
        for sketch in parsed {
            if sketch.0.len() != end {
                return Err(invalid());
            }
            cells.subtract(&sketch.0);
        }
        let diff = match cells.decode() {
            Ok(diff) => diff,
            Err(DecodeError::NeedMoreCells) => return Ok(None),
            Err(DecodeError::Corrupt) => return Err(invalid()),
        };
        let mut found = Self::default();
        let mut left = expected.clone();
        let mut right = inputs.clone();
        for (elements, ids, side) in [
            (&diff.remote, &mut found.missing, &mut right),
            (&diff.local, &mut found.outside, &mut left),
        ] {
            for bytes in elements.iter() {
                let bytes: &[u8; 64] = bytes.try_into().map_err(|_| invalid())?;
                let (scope, id) = bytes.split_first_chunk::<32>().unwrap();
                if ids.insert(id.try_into().unwrap(), *scope).is_some() {
                    return Err(invalid());
                }
                side.insert(*scope, id.try_into().unwrap());
            }
        }
        if left != right
            || found
                .missing
                .keys()
                .any(|id| found.outside.contains_key(id))
        {
            return Err(invalid());
        }
        Ok(Some(found))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(scope: Id, ids: impl IntoIterator<Item = u64>) -> Evidence {
        let mut builder = Builder::default();
        for n in ids {
            builder.insert(scope, *blake3::hash(&n.to_le_bytes()).as_bytes());
        }
        builder.finish()
    }

    fn compare(a: &Evidence, b: &[Evidence]) -> io::Result<Option<Difference>> {
        let mut expected = Fingerprint::default();
        expected.combine(a.value, a.count)?;
        let mut actual = Fingerprint::default();
        for e in b {
            actual.combine(e.value, e.count)?;
        }
        let mut left = Sketch::default();
        let mut right = b.iter().map(|_| Sketch::default()).collect::<Vec<_>>();
        for (level, end) in LEVELS.into_iter().enumerate() {
            left.extend(&a.section(level)?, end)?;
            for (sketch, evidence) in right.iter_mut().zip(b) {
                sketch.extend(&evidence.section(level)?, end)?;
            }
            if let Some(difference) = Difference::between(
                &expected,
                &actual,
                std::iter::once(&left),
                right.iter(),
                end,
            )? {
                return Ok(Some(difference));
            }
        }
        Ok(None)
    }

    #[test]
    fn neither_a_plausible_sketch_nor_a_repeated_capture_can_replace_an_input() -> io::Result<()> {
        let site = scope(&[3; 32], "books.test", "1p1");
        let expected = inputs(site, 0..50);
        let first = inputs(site, (0..25).rev());
        let second = inputs(site, 25..50);
        assert_eq!(
            compare(&expected, &[first.clone(), second.clone()])?,
            Some(Difference::default())
        );
        let mut forged = inputs(site, 26..51);
        forged.cells = second.cells;
        assert!(compare(&expected, &[first.clone(), forged]).is_err());
        let duplicate = inputs(site, 24..49);
        let diff = compare(&expected, &[first, duplicate])?.unwrap();
        assert_eq!(diff.missing.len(), 1);
        assert_eq!(diff.outside.len(), 1);
        for other in [
            scope(&[4; 32], "books.test", "1p1"),
            scope(&[3; 32], "books.test1", "p1"),
            scope(&[3; 32], "books.test", "2p2"),
        ] {
            assert!(compare(&inputs(site, [0]), &[inputs(other, [0])]).is_err());
        }
        assert!(Fingerprint::default().combine([255; 32], 1).is_err());
        let mut section = expected.section(0)?;
        section.pop();
        assert!(Sketch::default().extend(&section, LEVELS[0]).is_err());
        assert!(
            Sketch::default()
                .extend(&expected.cells, LEVELS[0])
                .is_err()
        );
        assert!(expected.section(LEVELS.len()).is_err());
        assert!(compare(&inputs(site, 0..1000), &[expected])?.is_none());
        Ok(())
    }

    #[test]
    #[ignore]
    fn a_million_captures_use_the_same_difference_budget() -> io::Result<()> {
        let scope = scope(&[1; 32], "books.test", "1p1");
        for (n, writers) in [(1000, 1), (10000, 4), (1000000, 100)] {
            let start = std::time::Instant::now();
            let expected = inputs(scope, 0..n);
            let build = start.elapsed();
            let mut current = expected.clone();
            let start = std::time::Instant::now();
            for i in n..n + 1000 {
                let mut inputs = current.resume()?;
                inputs.insert(scope, *blake3::hash(&i.to_le_bytes()).as_bytes());
                current = inputs.finish();
            }
            let update = start.elapsed() / 1000;
            let actual = (0..writers)
                .map(|i| inputs(scope, (i..n - 3).step_by(writers as usize)))
                .collect::<Vec<_>>();
            let start = std::time::Instant::now();
            let diff = compare(&expected, &actual)?.unwrap();
            assert_eq!((diff.missing.len(), diff.outside.len()), (3, 0));
            println!(
                "{n} captures, {writers} writers: one side {build:?}, resume/insert/finish {update:?}, check {:?}, {} bytes per crawl, {} bytes across writers",
                start.elapsed(),
                minicbor::to_vec(expected).unwrap().len(),
                actual
                    .iter()
                    .map(|e| minicbor::to_vec(e).unwrap().len())
                    .sum::<usize>()
            );
        }
        Ok(())
    }
}
