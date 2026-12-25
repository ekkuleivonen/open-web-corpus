use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use tokio::task::spawn_blocking;

use super::{Replication, disk};

const FILE: &str = "disk-level.json";
const BLOCK: usize = 4096;
const CHUNK: usize = 1 << 20;
const TEST_FILE: usize = 32 << 20;
const READS: usize = 64;
const LONGEST: Duration = Duration::from_millis(400);
const ROUNDS: usize = 5;
const FAST: Duration = Duration::from_millis(2);
const DAYS_BETWEEN: u64 = 30;
const AGREEING_DAYS: u8 = 3;
const SETTLING: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub(super) struct DiskLevel {
    file_system: u64,
    slow: Option<bool>,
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

    fn add(&mut self, file_system: u64, day: u64, slow: Option<bool>) {
        if self.file_system != file_system {
            *self = Self {
                file_system,
                ..Self::default()
            };
        }
        self.tested = Some(day);
        if slow.is_none() {
            return;
        }
        if self.slow.is_some() && self.slow != slow && self.disagreed + 1 < AGREEING_DAYS {
            self.disagreed += 1;
            return;
        }
        self.slow = slow;
        self.disagreed = 0;
    }
}

#[cfg(target_os = "macos")]
fn skip_the_cache(file: &File) -> io::Result<()> {
    Ok(rustix::fs::fcntl_nocache(file, true)?)
}

#[cfg(not(target_os = "macos"))]
fn skip_the_cache(file: &File) -> io::Result<()> {
    let flags = rustix::fs::fcntl_getfl(file)?;
    Ok(rustix::fs::fcntl_setfl(
        file,
        flags | rustix::fs::OFlags::DIRECT,
    )?)
}

fn aligned(bytes: &mut [u8]) -> &mut [u8] {
    let start = bytes.as_ptr().align_offset(BLOCK);
    let length = bytes.len() - BLOCK;
    &mut bytes[start..][..length]
}

fn test_file(dir: &Path) -> io::Result<File> {
    let mut file = tempfile::tempfile_in(dir)?;
    skip_the_cache(&file)?;
    let mut bytes = vec![0; CHUNK + BLOCK];
    let chunk = aligned(&mut bytes);
    for _ in 0..TEST_FILE / CHUNK {
        rand::rng().fill(chunk);
        file.write_all(chunk)?;
    }
    Ok(file)
}

fn median_read(file: &File) -> io::Result<Duration> {
    let mut bytes = [0; 2 * BLOCK];
    let block = aligned(&mut bytes);
    let mut times = Vec::new();
    let started = Instant::now();
    while times.len() < READS && (times.is_empty() || started.elapsed() < LONGEST) {
        let place = rand::rng().random_range(0..TEST_FILE / BLOCK) * BLOCK;
        let asked = Instant::now();
        file.read_exact_at(block, place as u64)?;
        times.push(asked.elapsed());
    }
    times.sort_unstable();
    Ok(times[times.len() / 2])
}

async fn measure(dir: &Path) -> Result<Duration> {
    let dir = dir.to_owned();
    let file = Arc::new(spawn_blocking(move || test_file(&dir)).await??);
    let mut lowest = Duration::MAX;
    for round in 0..ROUNDS {
        if round > 0 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let file = file.clone();
        lowest = lowest.min(spawn_blocking(move || median_read(&file)).await??);
    }
    Ok(lowest)
}

impl Replication {
    pub(super) fn slow_disk(&self) -> Option<bool> {
        let measured = self.disk_level.lock().unwrap().slow;
        self.policy.slow_disk.or(measured)
    }

    pub(super) async fn keep_disk_level(&self) {
        if self.policy.slow_disk.is_some() {
            return;
        }
        tokio::time::sleep(SETTLING).await;
        loop {
            if let Err(error) = self.test_disk().await {
                tracing::warn!(error = format!("{error:#}"), "cannot test the disk");
            }
            tokio::time::sleep(HOUR).await;
        }
    }

    async fn test_disk(&self) -> Result<()> {
        let file_system = rustix::fs::statvfs(&self.dir)?.f_fsid;
        let day = SystemTime::UNIX_EPOCH.elapsed()?.as_secs() / (24 * 3600);
        if !self.disk_level.lock().unwrap().due(file_system, day) {
            return Ok(());
        }
        let Ok(_room) = disk::Reservation::new(&self.used, &self.settings, TEST_FILE as u64) else {
            return Ok(());
        };
        let median = measure(&self.dir).await;
        let slow = median.as_ref().ok().map(|&median| median >= FAST);
        let level = {
            let mut level = self.disk_level.lock().unwrap();
            level.add(file_system, day, slow);
            *level
        };
        let path = self.dir.join(FILE);
        spawn_blocking(move || disk::save(&path, &level)).await??;
        tracing::info!(median = ?median?, slow = level.slow, "tested the disk");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_changes_only_after_three_days_that_agree() {
        let mut level = DiskLevel::default();
        assert!(level.due(7, 100));
        level.add(7, 100, Some(false));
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
            level.add(7, day, Some(slow));
            assert!(!level.due(7, day), "{day}");
            assert_eq!(level.slow, Some(after), "{day}");
        }
        assert!(!level.due(7, 193));
    }

    #[test]
    fn another_file_system_counts_at_once() {
        let mut level = DiskLevel::default();
        level.add(7, 100, Some(true));
        assert!(level.due(8, 100));
        level.add(8, 100, Some(false));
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
        level.add(7, 130, Some(true));
        level.add(7, 160, None);
        assert_eq!(level.slow, Some(true));
        assert!(!level.due(7, 161));
    }

    #[test]
    fn the_level_survives_a_restart_and_a_damaged_file_means_a_new_test() {
        let dir = tempfile::tempdir().unwrap();
        let mut level = DiskLevel::open(dir.path());
        level.add(7, 100, Some(true));
        disk::save(&dir.path().join(FILE), &level).unwrap();
        let level = DiskLevel::open(dir.path());
        assert_eq!(level.slow, Some(true));
        assert!(!level.due(7, 101));
        std::fs::write(dir.path().join(FILE), b"{").unwrap();
        assert!(DiskLevel::open(dir.path()).due(7, 101));
    }

    #[test]
    fn a_test_reads_its_own_file_and_leaves_none_behind() {
        let dir = tempfile::tempdir_in(".").unwrap();
        let file = test_file(dir.path()).unwrap();
        assert_eq!(file.metadata().unwrap().len(), TEST_FILE as u64);
        assert!(median_read(&file).unwrap() > Duration::ZERO);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(test_file(&dir.path().join("missing")).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "measures the disk of this computer"]
    async fn measure_this_disk() {
        for _ in 0..3 {
            println!("{:?}", measure(Path::new(".")).await.unwrap());
        }
    }
}
