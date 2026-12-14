use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use tempfile::NamedTempFile;

use super::{BTreeMap, Hash, Segment};

pub(super) fn read<T: Default + DeserializeOwned>(path: &Path) -> Result<T> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn make_dir(dir: &Path) -> io::Result<()> {
    if !dir.is_dir() {
        let parent = dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        make_dir(parent)?;
        fs::create_dir_all(dir)?;
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

pub(super) fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if fs::read(path).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    let dir = path.parent().unwrap();
    make_dir(dir)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

pub(super) fn files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    if root.try_exists()? {
        for day in fs::read_dir(root)? {
            let day = day?;
            if day.file_type()?.is_dir() {
                for file in fs::read_dir(day.path())? {
                    let file = file?;
                    if file.file_type()?.is_file() {
                        paths.push(file.path());
                    }
                }
            }
        }
    }
    Ok(paths)
}

pub(super) fn inventory(dir: &Path) -> Result<BTreeMap<Segment, bool>> {
    let mut segments = BTreeMap::new();
    for area in ["archive", "replicas", "replication"] {
        for path in files(&dir.join(area))? {
            let name = path.file_name().unwrap().to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            let path = if area == "replication" {
                path.with_extension("warc.gz")
            } else {
                path
            };
            let segment = Segment::parse(&path)
                .ok_or_else(|| anyhow::anyhow!("invalid archive path: {}", path.display()))?;
            segments.insert(segment, area == "replication");
        }
    }
    Ok(segments)
}

pub(super) fn stored(dir: &Path) -> Result<u64> {
    let mut total = dir
        .join(super::index::DATABASE)
        .metadata()
        .map_or(0, |m| m.len());
    let archive = dir.join("archive");
    if archive.try_exists()? {
        for file in fs::read_dir(archive)? {
            let file = file?;
            if file.file_name().as_encoded_bytes().ends_with(b".warc.gz") {
                total += file.metadata()?.len();
            }
        }
    }
    for area in ["archive", "replicas", "index/archive"] {
        for file in files(&dir.join(area))? {
            if area == "replicas"
                && file
                    .file_name()
                    .unwrap()
                    .as_encoded_bytes()
                    .starts_with(b".partial-")
            {
                fs::remove_file(file)?;
            } else {
                total += file.metadata()?.len();
            }
        }
    }
    Ok(total)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Stamp(u64, i64, i64, u64);

impl Stamp {
    pub fn read(path: &Path) -> Result<Self> {
        let meta = path.symlink_metadata()?;
        ensure!(meta.is_file());
        Ok(Self(
            meta.ino(),
            meta.ctime(),
            meta.ctime_nsec(),
            meta.len(),
        ))
    }

    pub fn size(&self) -> u64 {
        self.3
    }
}

impl Segment {
    pub(super) fn parse(path: &Path) -> Option<Self> {
        let day = path.parent()?.file_name()?.to_str()?.parse().ok()?;
        let stem = path.file_name()?.to_str()?.strip_suffix(".warc.gz")?;
        let hash: Hash = stem.parse().ok()?;
        (stem == hash.to_hex()).then_some(Self { day, hash })
    }

    pub(super) fn path(&self, dir: &Path, area: &str) -> PathBuf {
        dir.join(area)
            .join(self.day.to_string())
            .join(format!("{}.warc.gz", self.hash))
    }

    pub(super) fn index(&self, dir: &Path) -> PathBuf {
        dir.join("index/archive")
            .join(self.day.to_string())
            .join(self.hash.to_hex())
    }

    pub(super) fn check(&self, path: &Path, mut take: impl FnMut(super::Span)) -> Result<Stamp> {
        let stamp = Stamp::read(path)?;
        owc_store::read_warc(path, |stored, range| {
            take(super::Span {
                id: stored.capture_id,
                start: range.start,
                length: range.end - range.start,
            });
            Ok(())
        })?;
        let mut hasher = blake3::Hasher::new();
        hasher.update_reader(File::open(path)?)?;
        ensure!(
            stamp.size() != 0
                && Hash::from(hasher.finalize()) == self.hash
                && Stamp::read(path)? == stamp,
            "{} does not match its sealed hash",
            path.display()
        );
        Ok(stamp)
    }
}
