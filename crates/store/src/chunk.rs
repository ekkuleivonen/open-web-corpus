use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use minicbor::{Decode, Encode};

use crate::disk::sync_dir;
use crate::record::sha256;
use crate::store::corrupt;

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) struct ChunkName {
    #[n(0)]
    pub first: u64,
    #[n(1)]
    pub last: u64,
    #[cbor(n(2), with = "minicbor::bytes")]
    pub id: [u8; 32],
}

impl ChunkName {
    pub fn stem(&self) -> String {
        format!("{:020}-{:020}-{}", self.first, self.last, hex(&self.id))
    }

    pub fn file_name(&self) -> String {
        format!("segment-{}.offsets", self.stem())
    }

    fn parse(stem: &str) -> Option<ChunkName> {
        let mut fields = stem.split('-');
        let first = fields.next()?.parse().ok()?;
        let last = fields.next()?.parse().ok()?;
        let text = fields.next()?;
        let mut id = [0; 32];
        for (index, byte) in id.iter_mut().enumerate() {
            *byte = u8::from_str_radix(text.get(2 * index..2 * index + 2)?, 16).ok()?;
        }
        let name = ChunkName { first, last, id };
        (first > 0 && first <= last && last < u64::MAX && name.stem() == stem).then_some(name)
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn chunk_name(path: &Path) -> io::Result<ChunkName> {
    path.file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("segment-"))
        .and_then(|s| s.strip_suffix(".offsets"))
        .and_then(ChunkName::parse)
        .ok_or_else(|| corrupt(format!("{} is not a chunk", path.display())))
}

pub(crate) fn chunks_in(dir: &Path) -> io::Result<Vec<(ChunkName, PathBuf)>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file = entry.file_name();
        let file = file.to_string_lossy();
        if file.ends_with(".warc.gz") || file.ends_with(".arrows") || file.ends_with(".parquet") {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "unsupported archive {} from an older build; create or join a network to replace it",
                    entry.path().display()
                ),
            ));
        }
        if file.starts_with("segment-") && !file.ends_with(".tmp") {
            found.push((chunk_name(&entry.path())?, entry.path()));
        }
    }
    found.sort_by_key(|(name, _)| name.first);
    let mut next = 1;
    for (name, path) in &found {
        if name.first != next {
            return Err(corrupt(format!("gap or overlap before {}", path.display())));
        }
        next = name.last + 1;
    }
    Ok(found)
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) struct Checkpoint {
    #[n(0)]
    pub name: ChunkName,
    #[n(1)]
    pub length: u64,
    #[n(2)]
    pub latest: Option<crate::writer::Commit>,
    #[n(3)]
    pub sites: Option<std::collections::BTreeSet<String>>,
    #[n(4)]
    pub inputs: Option<crate::fingerprint::Evidence>,
    #[n(5)]
    pub hash: Option<minicbor::bytes::ByteVec>,
}

impl Checkpoint {
    pub fn publish(&self, dir: &Path) -> io::Result<()> {
        let bytes = minicbor::to_vec(self).map_err(io::Error::other)?;
        let tmp = dir.join("head.tmp");
        let mut file = File::create_new(&tmp)?;
        file.write_all(&bytes)?;
        file.write_all(&sha256(&bytes))?;
        file.sync_all()?;
        fs::rename(tmp, dir.join("head"))?;
        sync_dir(dir)
    }

    pub fn read(dir: &Path) -> io::Result<Option<Self>> {
        let path = dir.join("head");
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let (bytes, digest) = bytes.split_at(bytes.len().saturating_sub(32));
        if sha256(bytes) == digest
            && let Ok(head) = minicbor::decode::<Self>(bytes)
            && head.name.first > 0
            && head.name.last < u64::MAX
            && head.name.first <= head.name.last + 1
        {
            return Ok(Some(head));
        }
        Err(corrupt(format!(
            "{} is a damaged checkpoint",
            path.display()
        )))
    }
}

pub(crate) fn open_path(dir: &Path, first: u64) -> PathBuf {
    dir.join(format!("open-{first:020}.offsets"))
}

#[derive(Clone, Debug)]
pub struct IndexChunk {
    pub(crate) damage: Option<std::sync::Arc<crate::readers::Damage>>,
    pub(crate) standalone: bool,
    pub path: PathBuf,
    pub(crate) name: ChunkName,
    pub(crate) length: Option<u64>,
}

impl IndexChunk {
    pub(crate) fn file(&self) -> io::Result<File> {
        match File::open(&self.path) {
            Err(error) if self.length.is_some() && error.kind() == io::ErrorKind::NotFound => {
                let dir = self.path.parent().unwrap();
                let (_, path) = chunks_in(dir)?
                    .into_iter()
                    .find(|(name, _)| name.first == self.name.first)
                    .ok_or(error)?;
                File::open(path)
            }
            result => result,
        }
    }
}

pub(crate) fn index_chunks_in(dir: &Path) -> io::Result<Vec<IndexChunk>> {
    loop {
        let head = Checkpoint::read(dir)?;
        let mut archives = chunks_in(dir)?
            .into_iter()
            .map(|(name, path)| IndexChunk {
                standalone: false,
                damage: None,
                name,
                path,
                length: None,
            })
            .collect::<Vec<_>>();
        let last = archives.last().map_or(0, |archive| archive.name.last);
        match &head {
            None if last == 0 => return Ok(archives),
            Some(head)
                if archives
                    .last()
                    .is_some_and(|archive| archive.name == head.name) =>
            {
                return Ok(archives);
            }
            Some(head) if head.name.first == last + 1 => {
                archives.push(IndexChunk {
                    standalone: false,
                    damage: None,
                    path: open_path(dir, head.name.first),
                    name: head.name.clone(),
                    length: Some(head.length),
                });
                return Ok(archives);
            }
            _ if Checkpoint::read(dir)? != head => continue,
            _ => {
                return Err(corrupt(format!(
                    "{} does not match its checkpoint",
                    dir.display()
                )));
            }
        }
    }
}
