use std::path::Path;

use rustix::process::{Resource, getrlimit};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

pub fn memory() -> Option<u64> {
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
        available = available.min(group.free_memory);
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
