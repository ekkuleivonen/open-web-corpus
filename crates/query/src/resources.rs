use std::path::Path;

use rustix::process::{Resource, getrlimit};
use sysinfo::{CGroupLimits, ProcessRefreshKind, ProcessesToUpdate, System};

pub fn host() -> (Option<u64>, Option<u64>, Option<u64>) {
    let Ok(mut system) = System::new() else {
        return (None, None, None);
    };
    system.refresh_cpu_usage();
    system.refresh_memory();
    let memory = system.total_memory();
    let cores = system.cpus().len() as u64;
    let cpu = (cores > 0).then_some(cores * 1000);
    std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    system.refresh_cpu_usage();
    let idle = 1.0 - system.global_cpu_usage() / 100.0;
    (
        cpu,
        cpu.filter(|_| (0.0..=1.0).contains(&idle))
            .map(|n| (n as f32 * idle).round() as u64),
        (memory > 0).then_some(memory),
    )
}

pub fn memory() -> Option<u64> {
    available(|group| group.free_memory)
}

pub(crate) fn query_memory() -> Option<u64> {
    available(|group| {
        #[cfg(target_os = "linux")]
        if let Ok(groups) = std::fs::read_to_string("/proc/self/cgroup") {
            return query_headroom(group, Path::new("/sys/fs/cgroup"), &groups);
        }
        group.free_memory
    })
}

#[cfg(target_os = "linux")]
fn query_headroom(group: CGroupLimits, root: &Path, groups: &str) -> u64 {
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

fn available(headroom: impl FnOnce(CGroupLimits) -> u64) -> Option<u64> {
    let mut system = System::new().ok()?;
    system.refresh_memory();
    if system.total_memory() == 0 {
        return None;
    }
    let mut available = system.available_memory();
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
        available = available.min(headroom(group));
    }
    if let Some(limit) = getrlimit(Resource::As).current {
        available = available.min(limit.saturating_sub(process?.virtual_memory()));
    }
    Some(available)
}

pub fn disk(dir: &Path) -> Option<u64> {
    rustix::fs::statvfs(dir)
        .ok()
        .map(|v| v.f_bavail.saturating_mul(v.f_frsize))
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn only_the_peers_own_inactive_file_cache_can_be_reclaimed_for_sql() {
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
    assert_eq!(
        query_headroom(group.clone(), root, "1:cpu:/\n0::/peer\n"),
        302
    );
    assert_eq!(query_headroom(group.clone(), root, "0::/missing"), 2);
    assert_eq!(query_headroom(group.clone(), root, "0::/peer/.."), 2);
    assert_eq!(query_headroom(group, root, "0::/"), 412);
}
