use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use sysinfo::{DiskKind, Disks};

use crate::power::classify_thermal_c;
use crate::types::{
    DriveHealth, IopsTier, OptionalPressureLevel, PressureLevel, SeqWriteTier, StorageLocality,
    StorageMedium, StorageProfile, StorageSemantics, ThermalState, WearBand,
};

const BYTES_PER_GIB: u64 = 1024 * 1024 * 1024;
const BENCH_SEQ_CHUNKS: usize = 32;
const BENCH_SEQ_CHUNK_SIZE: usize = 64 * 1024;
const BENCH_RAND_FSYNCS: usize = 10;
const BENCH_RAND_BLOCK_SIZE: usize = 4 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct StorageVolumeSample {
    pub profile: StorageProfile,
    pub writable: bool,
    pub drive_health: DriveHealth,
    pub ssd_wear_band: WearBand,
    pub thermal: ThermalState,
    pub io_errors_recent: Option<bool>,
    pub space_pressure: PressureLevel,
    pub inode_pressure: OptionalPressureLevel,
    pub available_gb: u64,
    pub io_busy_pct: Option<f64>,
    pub read_ms_sample: Option<f64>,
    pub write_ms_sample: Option<f64>,
    pub fsync_ms_samples: Vec<f64>,
}

#[derive(Debug, Clone)]
struct BenchmarkResult {
    seq_write_tier: SeqWriteTier,
    rand_4k_iops_tier: IopsTier,
    fsync_ms_samples: Vec<f64>,
}

#[derive(Debug, Clone, Copy)]
struct DiskStatSnapshot {
    reads_completed: u64,
    read_ms: u64,
    writes_completed: u64,
    write_ms: u64,
    io_ms: u64,
    sampled_at: Instant,
}

#[derive(Debug, Clone)]
struct MountEntry {
    mount_point: PathBuf,
    fs_type: String,
    source: String,
    read_only: bool,
}

pub(crate) struct StorageCollector {
    paths: BTreeMap<String, PathBuf>,
    benchmark_enabled: bool,
    benchmarks: BTreeMap<String, BenchmarkResult>,
    initial_write_checked: BTreeMap<String, bool>,
    last_diskstats: BTreeMap<String, DiskStatSnapshot>,
    last_ioerr_counts: BTreeMap<String, u64>,
    disks: Option<Disks>,
}

impl StorageCollector {
    pub(crate) fn new(paths: BTreeMap<String, PathBuf>, benchmark_enabled: bool) -> Self {
        let disks = Disks::new_with_refreshed_list().ok();
        Self {
            paths,
            benchmark_enabled,
            benchmarks: BTreeMap::new(),
            initial_write_checked: BTreeMap::new(),
            last_diskstats: BTreeMap::new(),
            last_ioerr_counts: BTreeMap::new(),
            disks,
        }
    }

    pub(crate) fn sample_all(&mut self) -> BTreeMap<String, StorageVolumeSample> {
        if let Some(disks) = self.disks.as_mut() {
            disks.refresh(true);
        }
        let mountinfo = read_linux_mountinfo();
        let diskstats_map = read_linux_diskstats();
        let now = Instant::now();

        let keys_and_paths: Vec<(String, PathBuf)> = self
            .paths
            .iter()
            .map(|(k, p)| (k.clone(), p.clone()))
            .collect();

        let mut results = BTreeMap::new();
        for (key, path) in keys_and_paths {
            let sample = self.sample_volume(&key, &path, &mountinfo, &diskstats_map, now);
            results.insert(key, sample);
        }
        results
    }

    fn sample_volume(
        &mut self,
        key: &str,
        path: &Path,
        mountinfo: &[MountEntry],
        diskstats_map: &BTreeMap<String, (u64, u64, u64, u64, u64)>,
        now: Instant,
    ) -> StorageVolumeSample {
        let canonical = std::fs::canonicalize(path).ok();
        let exists_dir = canonical
            .as_deref()
            .map(|p| p.is_dir())
            .unwrap_or_else(|| path.is_dir());

        if !exists_dir {
            self.initial_write_checked.remove(key);
            return unavailable_volume_sample();
        }

        let target = canonical.as_deref().unwrap_or(path);
        let mount = find_best_mount(target, mountinfo);
        let stat = read_space_and_inodes(target, self.disks.as_ref());

        let meta_read_only = std::fs::metadata(target)
            .map(|m| m.permissions().readonly())
            .unwrap_or(true);
        let mount_read_only = mount.as_ref().is_some_and(|m| m.read_only) || stat.read_only;

        let writable = if mount_read_only || meta_read_only {
            self.initial_write_checked.remove(key);
            false
        } else if let Some(&cached) = self.initial_write_checked.get(key) {
            cached
        } else {
            let probe_ok = probe_directory_writable(target);
            self.initial_write_checked.insert(key.to_owned(), probe_ok);
            probe_ok
        };

        let mut fsync_ms_samples = Vec::new();
        let (seq_write_tier, rand_4k_iops_tier) = if !writable || !self.benchmark_enabled {
            if let Some(cached) = self.benchmarks.get(key) {
                (cached.seq_write_tier, cached.rand_4k_iops_tier)
            } else {
                (SeqWriteTier::Unavailable, IopsTier::Unavailable)
            }
        } else if let Some(cached) = self.benchmarks.get(key) {
            (cached.seq_write_tier, cached.rand_4k_iops_tier)
        } else if let Some(bench) = run_storage_microbenchmark(target) {
            fsync_ms_samples = bench.fsync_ms_samples.clone();
            let tiers = (bench.seq_write_tier, bench.rand_4k_iops_tier);
            self.benchmarks.insert(key.to_owned(), bench);
            tiers
        } else {
            (SeqWriteTier::Unavailable, IopsTier::Unavailable)
        };

        let fs_family = detect_fs_family(target, mount.as_ref(), self.disks.as_ref());
        let block_dev = mount.as_ref().and_then(|m| resolve_block_device(&m.source));
        let disk_info = find_sysinfo_disk(target, self.disks.as_ref());
        let medium = detect_storage_medium(&fs_family, block_dev.as_deref(), disk_info);
        let locality = detect_storage_locality(&fs_family, block_dev.as_deref(), disk_info);
        let semantics = infer_storage_semantics(&fs_family);

        let effective_capacity_gb = stat.total_bytes / BYTES_PER_GIB;
        let available_gb = stat.available_bytes / BYTES_PER_GIB;
        let space_pressure = classify_space_pressure(stat.total_bytes, stat.available_bytes);
        let inode_pressure = classify_inode_pressure(stat.total_inodes, stat.available_inodes);

        let (io_busy_pct, read_ms_sample, write_ms_sample) = if let Some(dev) = block_dev.as_deref()
        {
            compute_disk_io_deltas(key, dev, diskstats_map, &mut self.last_diskstats, now)
        } else {
            (None, None, None)
        };

        let thermal = block_dev
            .as_deref()
            .and_then(read_linux_block_thermal_c)
            .map(classify_thermal_c)
            .unwrap_or(ThermalState::Unavailable);

        let io_errors_recent = block_dev
            .as_deref()
            .and_then(|dev| check_linux_io_errors(key, dev, &mut self.last_ioerr_counts));

        let drive_health = match io_errors_recent {
            Some(true) => DriveHealth::Degraded,
            _ => DriveHealth::Unavailable,
        };

        let profile = StorageProfile {
            medium,
            locality,
            fs_family,
            semantics,
            effective_capacity_gb,
            seq_write_mb_s_tier: seq_write_tier,
            rand_4k_iops_tier,
        };

        StorageVolumeSample {
            profile,
            writable,
            drive_health,
            ssd_wear_band: WearBand::Unavailable,
            thermal,
            io_errors_recent,
            space_pressure,
            inode_pressure,
            available_gb,
            io_busy_pct,
            read_ms_sample,
            write_ms_sample,
            fsync_ms_samples,
        }
    }
}

fn unavailable_volume_sample() -> StorageVolumeSample {
    StorageVolumeSample {
        profile: StorageProfile {
            medium: StorageMedium::Unknown,
            locality: StorageLocality::Unknown,
            fs_family: "unknown".to_owned(),
            semantics: StorageSemantics::default(),
            effective_capacity_gb: 0,
            seq_write_mb_s_tier: SeqWriteTier::Unavailable,
            rand_4k_iops_tier: IopsTier::Unavailable,
        },
        writable: false,
        drive_health: DriveHealth::Unavailable,
        ssd_wear_band: WearBand::Unavailable,
        thermal: ThermalState::Unavailable,
        io_errors_recent: None,
        space_pressure: PressureLevel::Unavailable,
        inode_pressure: OptionalPressureLevel::Unavailable,
        available_gb: 0,
        io_busy_pct: None,
        read_ms_sample: None,
        write_ms_sample: None,
        fsync_ms_samples: Vec::new(),
    }
}

struct SpaceStats {
    total_bytes: u64,
    available_bytes: u64,
    total_inodes: Option<u64>,
    available_inodes: Option<u64>,
    read_only: bool,
}

fn read_space_and_inodes(path: &Path, disks: Option<&Disks>) -> SpaceStats {
    #[cfg(unix)]
    {
        if let Ok(vfs) = rustix::fs::statvfs(path) {
            let block_size = if vfs.f_frsize > 0 {
                vfs.f_frsize
            } else {
                vfs.f_bsize
            };
            let total_bytes = vfs.f_blocks.saturating_mul(block_size);
            let available_bytes = vfs.f_bavail.saturating_mul(block_size);
            let total_inodes = (vfs.f_files > 0).then_some(vfs.f_files);
            let available_inodes = (vfs.f_files > 0).then_some(vfs.f_favail);
            let read_only = vfs.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY);
            return SpaceStats {
                total_bytes,
                available_bytes,
                total_inodes,
                available_inodes,
                read_only,
            };
        }
    }
    if let Some(disk) = find_sysinfo_disk(path, disks) {
        return SpaceStats {
            total_bytes: disk.total_space(),
            available_bytes: disk.available_space(),
            total_inodes: None,
            available_inodes: None,
            read_only: disk.is_read_only(),
        };
    }
    SpaceStats {
        total_bytes: 0,
        available_bytes: 0,
        total_inodes: None,
        available_inodes: None,
        read_only: false,
    }
}

fn probe_directory_writable(dir: &Path) -> bool {
    let probe_path = unique_probe_path(dir, "write");
    let created = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe_path);
    match created {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe_path);
            true
        }
        Err(_) => false,
    }
}

fn run_storage_microbenchmark(dir: &Path) -> Option<BenchmarkResult> {
    let probe_path = unique_probe_path(dir, "bench");
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&probe_path)
        .ok()?;

    let result = run_benchmark_on_file(&mut file);
    drop(file);
    let _ = std::fs::remove_file(&probe_path);
    result
}

fn run_benchmark_on_file(file: &mut File) -> Option<BenchmarkResult> {
    let chunk = vec![0x5Au8; BENCH_SEQ_CHUNK_SIZE];
    let total_seq_bytes = (BENCH_SEQ_CHUNKS * BENCH_SEQ_CHUNK_SIZE) as f64;

    let seq_start = Instant::now();
    for _ in 0..BENCH_SEQ_CHUNKS {
        file.write_all(&chunk).ok()?;
    }
    file.sync_data().ok()?;
    let seq_secs = seq_start.elapsed().as_secs_f64().max(1e-6);
    let seq_mb_s = (total_seq_bytes / (1024.0 * 1024.0)) / seq_secs;
    let seq_write_tier = classify_seq_write_tier(seq_mb_s);

    let block = vec![0xA5u8; BENCH_RAND_BLOCK_SIZE];
    let mut fsync_ms_samples = Vec::with_capacity(BENCH_RAND_FSYNCS);
    let max_blocks = (BENCH_SEQ_CHUNKS * BENCH_SEQ_CHUNK_SIZE) / BENCH_RAND_BLOCK_SIZE;

    let rand_start = Instant::now();
    for idx in 0..BENCH_RAND_FSYNCS {
        let block_index = (idx * 37) % max_blocks.max(1);
        let offset = (block_index * BENCH_RAND_BLOCK_SIZE) as u64;
        file.seek(SeekFrom::Start(offset)).ok()?;
        let op_start = Instant::now();
        file.write_all(&block).ok()?;
        file.sync_data().ok()?;
        fsync_ms_samples.push(op_start.elapsed().as_secs_f64() * 1000.0);
    }
    let rand_secs = rand_start.elapsed().as_secs_f64().max(1e-6);
    let iops = (BENCH_RAND_FSYNCS as f64) / rand_secs;
    let rand_4k_iops_tier = classify_iops_tier(iops);

    Some(BenchmarkResult {
        seq_write_tier,
        rand_4k_iops_tier,
        fsync_ms_samples,
    })
}

fn unique_probe_path(dir: &Path, label: &str) -> PathBuf {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dir.join(format!(".owc_host_metrics_{label}_{pid}_{nanos}.tmp"))
}

pub(crate) fn classify_seq_write_tier(mb_s: f64) -> SeqWriteTier {
    if mb_s >= 1000.0 {
        SeqWriteTier::Over1000
    } else if mb_s >= 250.0 {
        SeqWriteTier::Mb250To1000
    } else if mb_s >= 50.0 {
        SeqWriteTier::Mb50To250
    } else {
        SeqWriteTier::Under50
    }
}

pub(crate) fn classify_iops_tier(iops: f64) -> IopsTier {
    if iops >= 10_000.0 {
        IopsTier::Over10000
    } else if iops >= 1_000.0 {
        IopsTier::Iops1000To10000
    } else if iops >= 100.0 {
        IopsTier::Iops100To1000
    } else {
        IopsTier::Under100
    }
}

pub(crate) fn classify_space_pressure(total_bytes: u64, available_bytes: u64) -> PressureLevel {
    if total_bytes == 0 {
        return PressureLevel::Unavailable;
    }
    let free_ratio = (available_bytes as f64) / (total_bytes as f64);
    if free_ratio < 0.05 || available_bytes < BYTES_PER_GIB {
        PressureLevel::Critical
    } else if free_ratio < 0.10 || available_bytes < 5 * BYTES_PER_GIB {
        PressureLevel::High
    } else if free_ratio < 0.20 {
        PressureLevel::Elevated
    } else {
        PressureLevel::Normal
    }
}

pub(crate) fn classify_inode_pressure(
    total_inodes: Option<u64>,
    available_inodes: Option<u64>,
) -> OptionalPressureLevel {
    let (Some(total), Some(avail)) = (total_inodes, available_inodes) else {
        return OptionalPressureLevel::Unavailable;
    };
    if total == 0 {
        return OptionalPressureLevel::Unavailable;
    }
    let free_ratio = (avail as f64) / (total as f64);
    if free_ratio < 0.05 {
        OptionalPressureLevel::Critical
    } else if free_ratio < 0.10 {
        OptionalPressureLevel::High
    } else if free_ratio < 0.20 {
        OptionalPressureLevel::Elevated
    } else {
        OptionalPressureLevel::Normal
    }
}

fn read_linux_mountinfo() -> Vec<MountEntry> {
    if !cfg!(target_os = "linux") {
        return Vec::new();
    }
    let Ok(content) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for line in content.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let left_fields: Vec<&str> = left.split_whitespace().collect();
        let right_fields: Vec<&str> = right.split_whitespace().collect();
        if left_fields.len() < 6 || right_fields.len() < 3 {
            continue;
        }
        let mount_point = PathBuf::from(unescape_mount_path(left_fields[4]));
        let mount_opts = left_fields[5];
        let fs_type = right_fields[0].to_owned();
        let source = right_fields[1].to_owned();
        let super_opts = right_fields[2];
        let read_only =
            mount_opts.split(',').any(|o| o == "ro") || super_opts.split(',').any(|o| o == "ro");
        entries.push(MountEntry {
            mount_point,
            fs_type,
            source,
            read_only,
        });
    }
    entries
}

fn unescape_mount_path(raw: &str) -> String {
    raw.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

fn find_best_mount(path: &Path, mounts: &[MountEntry]) -> Option<MountEntry> {
    mounts
        .iter()
        .filter(|entry| path.starts_with(&entry.mount_point))
        .max_by_key(|entry| entry.mount_point.as_os_str().len())
        .cloned()
}

fn find_sysinfo_disk<'a>(path: &Path, disks: Option<&'a Disks>) -> Option<&'a sysinfo::Disk> {
    let disks = disks?;
    disks
        .iter()
        .filter(|disk| path.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
}

fn detect_fs_family(path: &Path, mount: Option<&MountEntry>, disks: Option<&Disks>) -> String {
    let raw = mount
        .map(|m| m.fs_type.as_str())
        .or_else(|| find_sysinfo_disk(path, disks).and_then(|d| d.file_system().to_str()))
        .unwrap_or("unknown");
    normalise_fs_family(raw)
}

fn normalise_fs_family(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "ext4" | "ext3" | "ext2" | "xfs" | "btrfs" | "zfs" | "apfs" | "ntfs" | "vfat" | "exfat"
        | "fat32" | "tmpfs" | "ramfs" | "f2fs" | "bcachefs" | "hfs" | "hfs+" | "udf"
        | "iso9660" => lower,
        "overlay" | "overlayfs" => "overlay".to_owned(),
        "nfs" | "nfs4" => "nfs".to_owned(),
        "cifs" | "smb" | "smb2" | "smb3" => "smb".to_owned(),
        "virtiofs" | "9p" => lower,
        s if s.starts_with("fuse.") => {
            if s.contains("sshfs") {
                "sshfs".to_owned()
            } else if s.contains("ntfs") {
                "ntfs".to_owned()
            } else {
                "fuse".to_owned()
            }
        }
        "" => "unknown".to_owned(),
        _ => "other".to_owned(),
    }
}

fn resolve_block_device(source: &str) -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let resolved = if source.starts_with("/dev/") {
        std::fs::canonicalize(source).unwrap_or_else(|_| PathBuf::from(source))
    } else {
        return None;
    };
    let name = resolved.file_name()?.to_str()?;
    let base = strip_partition_suffix(name);
    if base.starts_with("dm-")
        && let Ok(slaves) = std::fs::read_dir(format!("/sys/block/{base}/slaves"))
        && let Some(first) = slaves.flatten().next()
        && let Some(slave_name) = first.file_name().to_str()
    {
        return Some(strip_partition_suffix(slave_name));
    }
    Some(base)
}

fn strip_partition_suffix(dev: &str) -> String {
    if (dev.starts_with("nvme") || dev.starts_with("mmcblk") || dev.starts_with("loop"))
        && let Some((base, suffix)) = dev.rsplit_once('p')
        && !suffix.is_empty()
        && suffix.chars().all(|c| c.is_ascii_digit())
    {
        return base.to_owned();
    }
    if dev.starts_with("sd")
        || dev.starts_with("vd")
        || dev.starts_with("xvd")
        || dev.starts_with("hd")
    {
        let trimmed = dev.trim_end_matches(|c: char| c.is_ascii_digit());
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    dev.to_owned()
}

fn detect_storage_medium(
    fs_family: &str,
    block_dev: Option<&str>,
    disk: Option<&sysinfo::Disk>,
) -> StorageMedium {
    match fs_family {
        "tmpfs" | "ramfs" => return StorageMedium::Memory,
        "nfs" | "smb" | "sshfs" => return StorageMedium::Network,
        "virtiofs" | "9p" | "overlay" => return StorageMedium::Virtual,
        _ => {}
    }

    if let Some(dev) = block_dev {
        if dev.starts_with("nvme") {
            return StorageMedium::Nvme;
        }
        if dev.starts_with("vd") || dev.starts_with("xvd") || dev.starts_with("loop") {
            return StorageMedium::Virtual;
        }
        let rot_path = format!("/sys/block/{dev}/queue/rotational");
        if let Ok(content) = std::fs::read_to_string(rot_path) {
            match content.trim() {
                "1" => return StorageMedium::Hdd,
                "0" => return StorageMedium::Ssd,
                _ => {}
            }
        }
    }

    if let Some(disk) = disk {
        match disk.kind() {
            DiskKind::SSD => return StorageMedium::Ssd,
            DiskKind::HDD => return StorageMedium::Hdd,
            DiskKind::Unknown(_) => {}
        }
    }

    StorageMedium::Unknown
}

fn detect_storage_locality(
    fs_family: &str,
    block_dev: Option<&str>,
    disk: Option<&sysinfo::Disk>,
) -> StorageLocality {
    match fs_family {
        "nfs" | "smb" | "sshfs" => return StorageLocality::Network,
        "tmpfs" | "ramfs" | "overlay" | "virtiofs" | "9p" => return StorageLocality::Virtual,
        _ => {}
    }
    if let Some(dev) = block_dev {
        let rem_path = format!("/sys/block/{dev}/removable");
        if let Ok(content) = std::fs::read_to_string(rem_path)
            && content.trim() == "1"
        {
            return StorageLocality::Removable;
        }
        if dev.starts_with("vd") || dev.starts_with("xvd") {
            return StorageLocality::Virtual;
        }
        return StorageLocality::Local;
    }
    if let Some(disk) = disk {
        if disk.is_removable() {
            return StorageLocality::Removable;
        }
        return StorageLocality::Local;
    }
    StorageLocality::Unknown
}

fn infer_storage_semantics(fs_family: &str) -> StorageSemantics {
    match fs_family {
        "btrfs" | "zfs" | "apfs" | "bcachefs" => StorageSemantics {
            cow: Some(true),
            posix_locks: Some(true),
            mmap: Some(true),
            reliable_fsync: Some(true),
        },
        "ext4" | "ext3" | "xfs" | "f2fs" => StorageSemantics {
            cow: Some(false),
            posix_locks: Some(true),
            mmap: Some(true),
            reliable_fsync: Some(true),
        },
        "ext2" => StorageSemantics {
            cow: Some(false),
            posix_locks: Some(true),
            mmap: Some(true),
            reliable_fsync: Some(false),
        },
        "ntfs" => StorageSemantics {
            cow: Some(false),
            posix_locks: Some(false),
            mmap: Some(true),
            reliable_fsync: Some(true),
        },
        "tmpfs" | "ramfs" => StorageSemantics {
            cow: Some(false),
            posix_locks: Some(true),
            mmap: Some(true),
            reliable_fsync: Some(false),
        },
        "vfat" | "exfat" | "fat32" => StorageSemantics {
            cow: Some(false),
            posix_locks: Some(false),
            mmap: Some(true),
            reliable_fsync: Some(false),
        },
        "overlay" => StorageSemantics {
            cow: Some(true),
            posix_locks: Some(true),
            mmap: Some(true),
            reliable_fsync: Some(true),
        },
        "nfs" | "smb" | "sshfs" => StorageSemantics {
            cow: None,
            posix_locks: None,
            mmap: None,
            reliable_fsync: Some(false),
        },
        _ => StorageSemantics::default(),
    }
}

fn read_linux_diskstats() -> BTreeMap<String, (u64, u64, u64, u64, u64)> {
    let mut map = BTreeMap::new();
    if !cfg!(target_os = "linux") {
        return map;
    }
    let Ok(content) = std::fs::read_to_string("/proc/diskstats") else {
        return map;
    };
    for line in content.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 13 {
            continue;
        }
        let dev = fields[2].to_owned();
        let Ok(reads) = fields[3].parse::<u64>() else {
            continue;
        };
        let Ok(read_ms) = fields[6].parse::<u64>() else {
            continue;
        };
        let Ok(writes) = fields[7].parse::<u64>() else {
            continue;
        };
        let Ok(write_ms) = fields[10].parse::<u64>() else {
            continue;
        };
        let Ok(io_ms) = fields[12].parse::<u64>() else {
            continue;
        };
        map.insert(dev, (reads, read_ms, writes, write_ms, io_ms));
    }
    map
}

fn compute_disk_io_deltas(
    key: &str,
    dev: &str,
    diskstats_map: &BTreeMap<String, (u64, u64, u64, u64, u64)>,
    last_diskstats: &mut BTreeMap<String, DiskStatSnapshot>,
    now: Instant,
) -> (Option<f64>, Option<f64>, Option<f64>) {
    let Some(&(reads, read_ms, writes, write_ms, io_ms)) = diskstats_map.get(dev) else {
        return (None, None, None);
    };
    let current = DiskStatSnapshot {
        reads_completed: reads,
        read_ms,
        writes_completed: writes,
        write_ms,
        io_ms,
        sampled_at: now,
    };
    let prev = last_diskstats.insert(key.to_owned(), current);
    let Some(prev) = prev else {
        return (None, None, None);
    };

    let elapsed_ms = now.saturating_duration_since(prev.sampled_at).as_secs_f64() * 1000.0;
    let delta_io_ms = current.io_ms.saturating_sub(prev.io_ms) as f64;
    let io_busy_pct = if elapsed_ms > 1.0 {
        Some(((delta_io_ms / elapsed_ms) * 100.0).clamp(0.0, 100.0))
    } else {
        None
    };

    let delta_reads = current.reads_completed.saturating_sub(prev.reads_completed);
    let read_ms_sample = if delta_reads > 0 {
        Some((current.read_ms.saturating_sub(prev.read_ms) as f64) / (delta_reads as f64))
    } else {
        None
    };

    let delta_writes = current
        .writes_completed
        .saturating_sub(prev.writes_completed);
    let write_ms_sample = if delta_writes > 0 {
        Some((current.write_ms.saturating_sub(prev.write_ms) as f64) / (delta_writes as f64))
    } else {
        None
    };

    (io_busy_pct, read_ms_sample, write_ms_sample)
}

fn read_linux_block_thermal_c(dev: &str) -> Option<f64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let hwmon_dir = PathBuf::from(format!("/sys/block/{dev}/device/hwmon"));
    if let Ok(entries) = std::fs::read_dir(hwmon_dir) {
        for entry in entries.flatten() {
            if let Ok(raw) = std::fs::read_to_string(entry.path().join("temp1_input"))
                && let Ok(millideg) = raw.trim().parse::<i64>()
            {
                let temp_c = (millideg as f64) / 1000.0;
                if temp_c > 0.0 && temp_c < 150.0 {
                    return Some(temp_c);
                }
            }
        }
    }
    None
}

fn check_linux_io_errors(
    key: &str,
    dev: &str,
    last_counts: &mut BTreeMap<String, u64>,
) -> Option<bool> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let path = format!("/sys/block/{dev}/device/ioerr_cnt");
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    let count = if let Some(hex) = trimmed.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()?
    } else {
        trimmed.parse::<u64>().ok()?
    };
    let prev = last_counts.insert(key.to_owned(), count);
    Some(prev.is_some_and(|p| count > p))
}
