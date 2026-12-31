use std::fs::{File, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use tokio::task::spawn_blocking;

use super::{RunningPeer, disk};

const FILE: &str = "disk-level.json";
const BLOCK: usize = 4096;
const ENOUGH: u64 = (1 << 30) / BLOCK as u64;
const READS: usize = 64;
const LONGEST: Duration = Duration::from_millis(400);
const ROUNDS: usize = 5;
const DAYS_BETWEEN: u64 = 30;
const SETTLING: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);
const DAY: Duration = Duration::from_secs(24 * 3600);

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub(super) struct DiskLevel {
    file_system: u64,
    pub(super) slow: Option<bool>,
    tested: Option<u64>,
    disagreed: u8,
}

impl DiskLevel {
    pub(super) fn open(dir: &Path) -> Self {
        disk::read(&dir.join(FILE)).unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot read the disk level, so the disk is tested again");
            Self::default()
        })
    }

    fn due(&self, file_system: u64, day: u64) -> bool {
        let wait = if self.disagreed > 0 { 1 } else { DAYS_BETWEEN };
        self.file_system != file_system || self.tested.is_none_or(|last| day.abs_diff(last) >= wait)
    }

    fn add(&mut self, file_system: u64, day: u64, mean: Option<Duration>) {
        if self.file_system != file_system {
            *self = Self {
                file_system,
                ..Self::default()
            };
        }
        self.tested = Some(day);
        if let Some(mean) = mean {
            let level = (self.slow, self.disagreed);
            let read = mean.as_micros() as u64;
            (self.slow, self.disagreed) = owc_ranking::next_disk_level(level, read);
        }
    }
}

#[cfg(target_os = "macos")]
fn open_direct(path: &Path) -> io::Result<File> {
    let file = File::open(path)?;
    rustix::fs::fcntl_nocache(&file, true)?;
    Ok(file)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn open_direct(path: &Path) -> io::Result<File> {
    let file = File::open(path)?;
    let flags = rustix::fs::fcntl_getfl(&file)?;
    rustix::fs::fcntl_setfl(&file, flags | rustix::fs::OFlags::DIRECT)?;
    Ok(file)
}

#[cfg(windows)]
fn open_direct(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_NO_BUFFERING)
        .open(path)
}

#[cfg(unix)]
fn read_block_at(file: &File, block: &mut [u8], offset: u64) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(block, offset)
}

#[cfg(windows)]
fn read_block_at(file: &File, mut block: &mut [u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !block.is_empty() {
        let read = file.seek_read(block, offset)?;
        if read == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        offset += read as u64;
        block = &mut block[read..];
    }
    Ok(())
}

#[cfg(unix)]
fn file_system_id(dir: &Path) -> io::Result<u64> {
    Ok(rustix::fs::statvfs(dir)?.f_fsid)
}

#[cfg(windows)]
fn file_system_id(dir: &Path) -> io::Result<u64> {
    let canonical = std::fs::canonicalize(dir)?;
    let prefix = canonical
        .components()
        .next()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .unwrap_or_default();
    let hash = blake3::hash(prefix.as_bytes());
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&hash.as_bytes()[..8]);
    Ok(u64::from_le_bytes(bytes))
}

fn old_blocks(meta: &Metadata) -> u64 {
    let age = meta.modified().ok().and_then(|at| at.elapsed().ok());
    if meta.is_file() && age >= Some(DAY) {
        meta.len() / BLOCK as u64
    } else {
        0
    }
}

#[derive(Default)]
struct OldFiles {
    blocks: u64,
    starts: Vec<(u64, PathBuf)>,
}

impl OldFiles {
    fn find(dir: &Path) -> Self {
        let mut found = Self::default();
        let mut folders = ["archive", "index", "parts"]
            .map(|name| dir.join(name))
            .to_vec();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let Ok(meta) = entry.metadata() else { continue };
                let blocks = old_blocks(&meta);
                if meta.is_dir() {
                    folders.push(entry.path());
                } else if blocks > 0 {
                    found.starts.push((found.blocks, entry.path()));
                    found.blocks += blocks;
                }
            }
        }
        found
    }

    fn place(&self, block: u64) -> (&Path, u64) {
        let next = self.starts.partition_point(|&(start, _)| start <= block);
        let (start, path) = &self.starts[next - 1];
        (path, block - start)
    }

    fn mean_read(&self) -> Result<Duration> {
        let mut bytes = [0; 2 * BLOCK];
        let aligned = bytes.as_ptr().align_offset(BLOCK);
        let block = &mut bytes[aligned..][..BLOCK];
        let (mut total, mut reads) = (Duration::ZERO, 0);
        let started = Instant::now();
        for _ in 0..READS {
            let (path, at) = self.place(rand::rng().random_range(0..self.blocks));
            let file = match open_direct(path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                file => file?,
            };
            if at >= old_blocks(&file.metadata()?) {
                continue;
            }
            let asked = Instant::now();
            read_block_at(&file, block, at * BLOCK as u64)?;
            total += asked.elapsed();
            reads += 1;
            if started.elapsed() >= LONGEST {
                break;
            }
        }
        total
            .checked_div(reads)
            .context("the files to read are gone")
    }
}

async fn measure(files: OldFiles) -> Result<Duration> {
    let files = Arc::new(files);
    let mut lowest = Duration::MAX;
    for round in 0..ROUNDS {
        if round > 0 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let files = files.clone();
        lowest = lowest.min(spawn_blocking(move || files.mean_read()).await??);
    }
    Ok(lowest)
}

impl RunningPeer {
    pub(super) async fn keep_disk_level(&self) {
        if self.policy.slow_disk.is_some() {
            return;
        }
        tokio::time::sleep(SETTLING).await;
        loop {
            let wait = match self.test_disk().await {
                Ok(()) => HOUR,
                Err(error) => {
                    tracing::warn!(error = format!("{error:#}"), "cannot test the disk");
                    DAY
                }
            };
            tokio::time::sleep(wait).await;
        }
    }

    async fn test_disk(&self) -> Result<()> {
        let day = SystemTime::UNIX_EPOCH.elapsed()?.as_secs() / (24 * 3600);
        let mut level = *self.disk_level.lock().unwrap();
        let dir = self.dir.clone();
        let search = move || -> io::Result<_> {
            let file_system = file_system_id(&dir)?;
            let due = level.due(file_system, day);
            Ok(due.then(|| (file_system, OldFiles::find(&dir))))
        };
        let found = spawn_blocking(search).await??;
        let Some((file_system, files)) = found.filter(|(_, files)| files.blocks >= ENOUGH) else {
            return Ok(());
        };
        let mean = measure(files).await;
        level.add(file_system, day, mean.as_ref().ok().copied());
        let path = self.dir.join(FILE);
        spawn_blocking(move || disk::save(&path, &level)).await??;
        *self.disk_level.lock().unwrap() = level;
        tracing::info!(mean = ?mean?, slow = level.slow, "tested the disk");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAST: Option<Duration> = Some(Duration::from_micros(200));
    const SLOW: Option<Duration> = Some(Duration::from_millis(9));

    #[test]
    fn the_level_changes_only_after_three_days_that_agree() {
        let mut level = DiskLevel::default();
        assert!(level.due(7, 100));
        level.add(7, 100, FAST);
        assert_eq!(level.slow, Some(false));
        assert!(!level.due(7, 129));
        assert!(level.due(7, 130));
        for (day, slow, after) in [
            (130, true, false),
            (131, true, false),
            (132, false, false),
            (162, true, false),
            (163, true, false),
            (164, true, true),
        ] {
            assert!(level.due(7, day), "{day}");
            level.add(7, day, if slow { SLOW } else { FAST });
            assert!(!level.due(7, day), "{day}");
            assert_eq!(level.slow, Some(after), "{day}");
        }
        assert!(!level.due(7, 193));
    }

    #[test]
    fn another_file_system_counts_at_once() {
        let mut level = DiskLevel::default();
        level.add(7, 100, SLOW);
        assert!(level.due(8, 100));
        level.add(8, 100, FAST);
        assert_eq!(level.slow, Some(false));
        level.add(9, 100, None);
        assert_eq!(level.slow, None);
        assert!(!level.due(9, 101));
    }

    #[test]
    fn a_failed_test_changes_nothing_and_waits_for_the_next_one() {
        let mut level = DiskLevel::default();
        level.add(7, 100, None);
        assert_eq!(level.slow, None);
        assert!(!level.due(7, 101));
        level.add(7, 130, SLOW);
        level.add(7, 160, None);
        assert_eq!(level.slow, Some(true));
        assert!(!level.due(7, 161));
    }

    #[test]
    fn the_level_survives_a_restart_and_a_damaged_file_means_a_new_test() {
        let dir = tempfile::tempdir().unwrap();
        let mut level = DiskLevel::open(dir.path());
        level.add(7, 100, SLOW);
        disk::save(&dir.path().join(FILE), &level).unwrap();
        let level = DiskLevel::open(dir.path());
        assert_eq!(level.slow, Some(true));
        assert!(!level.due(7, 101));
        std::fs::write(dir.path().join(FILE), b"{").unwrap();
        assert!(DiskLevel::open(dir.path()).due(7, 101));
    }

    #[test]
    fn a_test_reads_every_part_of_the_data_older_than_a_day_and_no_other() {
        let dir = tempfile::tempdir_in(".").unwrap();
        let write = |name: &str, blocks: usize, extra: usize, hours: u32| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, vec![1; blocks * BLOCK + extra]).unwrap();
            let file = File::options().write(true).open(&path).unwrap();
            file.set_modified(SystemTime::now() - hours * HOUR).unwrap();
            path
        };
        let old = [
            write("archive/20000/a.warc.gz", 3, 100, 25),
            write("index/parsed/-a.test/b", 1, 0, 25),
            write("parts/-a.test/c", 2, 0, 700),
        ];
        write("parts/-a.test/small", 0, 100, 700);
        write("parts/-a.test/new", 9, 0, 23);
        write("peer.key", 9, 0, 700);
        let files = OldFiles::find(dir.path());
        assert_eq!(files.blocks, 6);
        let mut places: Vec<_> = (0..6).map(|block| files.place(block)).collect();
        places.sort_unstable();
        let expected = [(0, 0), (0, 1), (0, 2), (1, 0), (2, 0), (2, 1)];
        assert_eq!(places, expected.map(|(file, at)| (old[file].as_path(), at)));
        assert!(files.mean_read().unwrap() > Duration::ZERO);
        std::fs::remove_file(&old[0]).unwrap();
        assert!(files.mean_read().is_ok(), "one file is gone");
        for path in &old[1..] {
            std::fs::remove_file(path).unwrap();
        }
        assert!(files.mean_read().is_err());
    }

    fn aged(path: &Path, bytes: u64, days: u32) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = File::create(path).unwrap();
        file.set_len(bytes).unwrap();
        file.set_modified(SystemTime::now() - days * DAY).unwrap();
    }

    #[test]
    fn a_file_replaced_after_the_search_is_not_measured() {
        let dir = tempfile::tempdir_in(".").unwrap();
        let path = dir.path().join("parts/-a.test/a");
        aged(&path, 1 << 20, 2);
        let files = OldFiles::find(dir.path());
        assert!(files.mean_read().is_ok());
        for (bytes, days) in [(1 << 20, 0), (100, 2)] {
            std::fs::remove_file(&path).unwrap();
            aged(&path, bytes, days);
            let error = files.mean_read().unwrap_err().to_string();
            assert_eq!(error, "the files to read are gone", "{bytes} {days}");
        }
    }

    #[tokio::test]
    async fn a_level_that_cannot_be_saved_is_not_used_and_the_test_stays_due() {
        let dir = tempfile::tempdir_in(".").unwrap();
        let network = crate::network::Network::new(None).unwrap();
        let builder = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal);
        let peer = crate::discovery::Discovery::with_builder(dir.path(), network, builder)
            .await
            .unwrap();
        let peer = &peer.running_peer;
        aged(&dir.path().join("parts/-a.test/a"), 1 << 30, 2);
        let saved = dir.path().join(FILE);
        std::fs::create_dir_all(saved.join("in the way")).unwrap();
        assert!(peer.test_disk().await.is_err());
        assert_eq!(peer.disk_level.lock().unwrap().tested, None);
        std::fs::remove_dir_all(&saved).unwrap();
        peer.test_disk().await.unwrap();
        assert_eq!(peer.disk_level.lock().unwrap().slow, Some(false));
        assert_eq!(DiskLevel::open(dir.path()).slow, Some(false));
    }
}
