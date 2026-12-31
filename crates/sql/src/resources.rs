use std::path::Path;

#[cfg(unix)]
use rustix::process::{Resource, getrlimit};
#[cfg(target_os = "linux")]
use sysinfo::CGroupLimits;
#[cfg(not(unix))]
use sysinfo::Disks;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

pub fn idle_cpu() -> Option<u64> {
    let mut system = System::new().ok()?;
    system.refresh_cpu_usage();
    let cores = system.cpus().len() as u64;
    std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    system.refresh_cpu_usage();
    let idle = 1.0 - system.global_cpu_usage() / 100.0;
    (cores > 0 && (0.0..=1.0).contains(&idle))
        .then(|| ((cores * 1000) as f32 * idle).round() as u64)
}

#[cfg(target_os = "linux")]
fn headroom(group: CGroupLimits, root: &Path, groups: &str) -> u64 {
    let cache = groups.lines().find_map(|line| {
        let mut fields = line.splitn(3, ':');
        let id = fields.next()?;
        let controllers = fields.next()?;
        let path = Path::new(fields.next()?).strip_prefix("/").ok()?;
        if path
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return None;
        }
        let (dir, key) = if id == "0" && controllers.is_empty() {
            (root.join(path), "inactive_file")
        } else if controllers.split(',').any(|c| c == "memory") {
            (root.join("memory").join(path), "total_inactive_file")
        } else {
            return None;
        };
        let stats = std::fs::read_to_string(dir.join("memory.stat")).ok()?;
        stats.lines().find_map(|entry| {
            let (name, bytes) = entry.split_once(' ')?;
            if name == key {
                bytes.parse().ok()
            } else {
                None
            }
        })
    });
    group
        .free_memory
        .saturating_add(cache.unwrap_or(0))
        .min(group.total_memory.saturating_sub(group.rss))
}

#[derive(Clone, Copy)]
pub struct Memory {
    pub available: u64,
    pub total: u64,
}

pub fn memory() -> Option<Memory> {
    let mut system = System::new().ok()?;
    system.refresh_memory();
    if system.total_memory() == 0 {
        return None;
    }
    let mut available = system.available_memory();
    let mut total = system.total_memory();
    let pid = sysinfo::get_current_pid().ok()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    let process = system.process(pid);
    if let Some(group) = process
        .and_then(|p| p.cgroup_limits())
        .or_else(|| system.cgroup_limits())
    {
        let free = group.free_memory;
        let group_total = group.total_memory;
        #[cfg(target_os = "linux")]
        let free = std::fs::read_to_string("/proc/self/cgroup")
            .map(|groups| headroom(group, Path::new("/sys/fs/cgroup"), &groups))
            .unwrap_or(free);
        available = available.min(free);
        total = total.min(group_total);
    }
    #[cfg(unix)]
    if let Some(limit) = getrlimit(Resource::As).current {
        total = total.min(limit);
        available = available.min(limit.saturating_sub(process?.virtual_memory()));
    }
    Some(Memory { available, total })
}

#[cfg(not(unix))]
fn disk_spaces(dir: &Path) -> Option<(u64, u64)> {
    let resolved = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let text = resolved.to_string_lossy();
    let stripped = text.strip_prefix(r"\\?\").unwrap_or(&text);
    let target = Path::new(stripped);
    let disks = Disks::new_with_refreshed_list();
    disks
        .list()
        .iter()
        .filter(|disk| target.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
        .map(|disk| (disk.available_space(), disk.total_space()))
}

#[cfg(unix)]
pub fn disk(dir: &Path) -> Option<u64> {
    rustix::fs::statvfs(dir)
        .ok()
        .map(|v| v.f_bavail.saturating_mul(v.f_frsize))
}

#[cfg(not(unix))]
pub fn disk(dir: &Path) -> Option<u64> {
    disk_spaces(dir).map(|(available, _)| available)
}

#[cfg(unix)]
pub fn disk_total(dir: &Path) -> Option<u64> {
    let v = rustix::fs::statvfs(dir).ok()?;
    v.f_blocks.checked_mul(v.f_frsize)
}

#[cfg(not(unix))]
pub fn disk_total(dir: &Path) -> Option<u64> {
    disk_spaces(dir).map(|(_, total)| total)
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn only_the_peers_own_inactive_file_cache_can_be_reclaimed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("peer")).unwrap();
    std::fs::write(root.join("memory.stat"), "inactive_file 9999\n").unwrap();
    std::fs::write(
        root.join("peer/memory.stat"),
        "file 999\nshmem 500\ninactive_file 300\nactive_file 199\n",
    )
    .unwrap();
    let group = CGroupLimits {
        total_memory: 512,
        free_memory: 2,
        rss: 100,
        ..Default::default()
    };
    assert_eq!(headroom(group.clone(), root, "1:cpu:/\n0::/peer\n"), 302);
    assert_eq!(headroom(group.clone(), root, "0::/missing"), 2);
    assert_eq!(headroom(group.clone(), root, "0::/peer/.."), 2);
    assert_eq!(headroom(group, root, "0::/"), 412);
}
