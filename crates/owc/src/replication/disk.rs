use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use tempfile::NamedTempFile;

use super::{Arc, AtomicU64, BTreeSet, Hash, Limits, Ordering, SealedChunk, Settings};

pub(crate) struct Reservation {
    used: Arc<AtomicU64>,
    bytes: u64,
}

impl Reservation {
    pub(super) fn new(used: &Arc<AtomicU64>, settings: &Settings, bytes: u64) -> Result<Self> {
        let mut reservation = Self {
            used: Arc::clone(used),
            bytes: 0,
        };
        reservation.grow(settings, bytes)?;
        Ok(reservation)
    }

    pub(super) fn grow(&mut self, settings: &Settings, bytes: u64) -> Result<()> {
        if bytes <= self.bytes {
            return Ok(());
        }
        let extra = bytes - self.bytes;
        let limits = settings.write_limits()?;
        self.used
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                let space = limits.clone().after_storing(current).space(&settings.dir)?;
                (extra <= space).then(|| current.checked_add(extra))?
            })
            .map_err(|_| anyhow::anyhow!("not enough storage space"))?;
        self.bytes = bytes;
        Ok(())
    }

    pub(super) fn fits(&self, dir: &Path, limits: Limits) -> bool {
        let others = self.used.load(Ordering::Relaxed) - self.bytes;
        limits
            .after_storing(others)
            .space(dir)
            .is_some_and(|n| n >= self.bytes)
    }

    pub(super) fn fits_capture(&self, settings: &Settings) -> bool {
        settings.write_limits().is_ok_and(|limits| {
            limits.fits_in_memory(self.bytes) && self.fits(&settings.dir, limits)
        })
    }

    pub(super) fn commit(mut self, written: u64) {
        if written > self.bytes {
            self.used.fetch_add(written - self.bytes, Ordering::Relaxed);
        }
        self.bytes = self.bytes.saturating_sub(written);
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.used.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

pub(super) fn read<T: Default + DeserializeOwned>(path: &Path) -> Result<T> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn read_list<T: Default>(
    path: &Path,
    decode: impl FnOnce(&[u8]) -> Result<T>,
) -> Result<(T, u64)> {
    let Some(meta) = existing(path.symlink_metadata())? else {
        return Ok((T::default(), 0));
    };
    ensure!(meta.is_file(), "{} is not a regular file", path.display());
    let list = if meta.len() <= super::protocol::MAX_METADATA as u64 {
        decode(&fs::read(path)?)
    } else {
        Err(anyhow::anyhow!("the file is too large"))
    };
    match list {
        Ok(entries) => Ok((entries, meta.len())),
        Err(error) => {
            let kept = path.with_extension(format!("damaged-{}", rand::random::<u128>()));
            fs::rename(path, &kept)
                .with_context(|| format!("cannot set aside {}", path.display()))?;
            File::open(path.parent().unwrap())?.sync_all()?;
            tracing::warn!(%error, file = %kept.display(), "set aside a damaged file");
            Ok((T::default(), 0))
        }
    }
}

pub(super) fn damaged_lists(
    dir: &Path,
) -> io::Result<impl Iterator<Item = (PathBuf, &'static str)>> {
    Ok(fs::read_dir(dir)?.flatten().filter_map(|entry| {
        let name = entry.file_name();
        let (list, suffix) = name.to_str()?.split_once(".damaged-")?;
        suffix.parse::<u128>().ok()?;
        let detail = match list {
            "fleet-views" => "The saved views are in the file set aside at",
            "crawls" => "The crawl list was set aside at",
            "uptime" => "The uptime record was set aside at",
            _ => return None,
        };
        Some((entry.path(), detail))
    }))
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
    stage(dir, &bytes)?.persist(path)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

pub(super) fn stage(dir: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    make_dir(dir)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    Ok(temp)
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

pub(super) fn inventory(dir: &Path) -> Result<BTreeSet<SealedChunk>> {
    let mut chunks = BTreeSet::new();
    for path in files(&dir.join("archive"))? {
        let name = path.file_name().unwrap().to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        let chunk = SealedChunk::parse(&path)
            .ok_or_else(|| anyhow::anyhow!("invalid archive path: {}", path.display()))?;
        chunks.insert(chunk);
    }
    Ok(chunks)
}

pub(super) fn stored(dir: &Path) -> Result<u64> {
    let mut total = 0;
    for (file, _) in damaged_lists(dir)? {
        total += file.symlink_metadata()?.len();
    }
    let archive = dir.join("archive");
    if archive.try_exists()? {
        for file in fs::read_dir(archive)? {
            let file = file?;
            if file.file_name().as_encoded_bytes().ends_with(b".warc.gz") {
                total += file.metadata()?.len();
            }
        }
    }
    for file in files(&dir.join("archive"))? {
        total += file.metadata()?.len();
    }
    Ok(total)
}

pub(super) fn index_bytes(dir: &Path) -> io::Result<u64> {
    folder_bytes(dir, vec![dir.join("index"), dir.join("parts")])
}

pub(super) fn folder_bytes(dir: &Path, mut folders: Vec<PathBuf>) -> io::Result<u64> {
    let mut total = 0;
    let parts = dir.join("parts");
    let parsed = dir.join("index/parsed");
    while let Some(folder) = folders.pop() {
        let mut visit = || -> io::Result<()> {
            let Some(entries) = existing(fs::read_dir(&folder))? else {
                return Ok(());
            };
            for entry in entries {
                let entry = entry?;
                match existing(entry.metadata())? {
                    Some(meta) if meta.is_dir() => folders.push(entry.path()),
                    Some(meta) => total += meta.len(),
                    None => (),
                }
            }
            Ok(())
        };
        if let Err(error) = visit() {
            if [&parts, &parsed]
                .iter()
                .any(|root| folder.starts_with(root) && &folder != *root)
            {
                tracing::warn!(path=%folder.display(),%error,"could not count all the files for this site");
            } else {
                return Err(io::Error::new(
                    error.kind(),
                    format!("{}: {error}", folder.display()),
                ));
            }
        }
    }
    Ok(total)
}

fn existing<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) use owc_store::Stamp;

pub(super) fn damaged_content(error: &anyhow::Error) -> bool {
    error.downcast_ref::<io::Error>().is_none_or(|e| {
        matches!(
            e.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
        ) || e.raw_os_error().is_none()
            && matches!(e.kind(), io::ErrorKind::InvalidInput | io::ErrorKind::Other)
    })
}

impl SealedChunk {
    pub(super) fn parse(path: &Path) -> Option<Self> {
        let day = path.parent()?.file_name()?.to_str()?.parse().ok()?;
        let stem = path.file_name()?.to_str()?.strip_suffix(".warc.gz")?;
        let hash: Hash = stem.parse().ok()?;
        (stem == hash.to_hex()).then_some(Self { day, hash })
    }

    pub(super) fn path(&self, dir: &Path) -> PathBuf {
        dir.join("archive")
            .join(self.day.to_string())
            .join(format!("{}.warc.gz", self.hash))
    }

    pub(super) fn check(&self, path: &Path, network_id: [u8; 32]) -> Result<Stamp> {
        let stamp = Stamp::read(path)?;
        owc_store::read_warc(path, |stored, _| {
            if *stored.record.network_id != network_id {
                return Err(io::Error::other("capture belongs to another network"));
            }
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

#[cfg(unix)]
#[test]
fn disk_accounting_includes_other_sites_when_one_folder_cannot_be_read() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    for folder in ["parts", "index/parsed"] {
        let blocked = dir.path().join(folder).join("-example.com");
        fs::create_dir_all(&blocked).unwrap();
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
        fs::write(blocked.with_file_name("other"), b"abc").unwrap();
    }
    assert_eq!(index_bytes(dir.path()).unwrap(), 6);
}
