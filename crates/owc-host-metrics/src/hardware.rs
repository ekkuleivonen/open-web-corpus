use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sysinfo::{CpuRefreshKind, Gpus, MemoryRefreshKind, RefreshKind, System};

use crate::types::{HardwareProfile, HostCapabilities, OsLimits, Platform};

const BYTES_PER_MIB: u64 = 1024 * 1024;
const BROWSER_VERSION_TIMEOUT: Duration = Duration::from_millis(1200);
const SLOW_PROFILE_REFRESH_INTERVAL: Duration = Duration::from_secs(1800);

#[derive(Debug, Clone)]
pub(crate) struct HardwareSample {
    pub cpu_busy_pct: f64,
    pub total_ram_mb: u64,
    pub available_ram_mb: u64,
    pub page_cache_mb: Option<u64>,
    pub dirty_writeback_mb: Option<u64>,
    pub swap_in_pages_delta: Option<u64>,
    pub swap_out_pages_delta: Option<u64>,
    pub available_socket_slots: Option<u32>,
    pub elapsed_seconds: f64,
}

#[derive(Debug, Clone, Copy)]
struct SwapCounters {
    pswpin: u64,
    pswpout: u64,
}

pub(crate) struct HardwareCollector {
    system: System,
    os_limits: OsLimits,
    cached_gpu: Option<bool>,
    cached_capabilities: Option<HostCapabilities>,
    last_slow_profile_at: Option<Instant>,
    last_swap: Option<SwapCounters>,
    last_sample_at: Option<Instant>,
}

impl HardwareCollector {
    pub(crate) fn new() -> Self {
        let refresh = RefreshKind::nothing()
            .with_cpu(CpuRefreshKind::everything())
            .with_memory(MemoryRefreshKind::everything());
        let mut system = System::new_with_specifics(refresh)
            .unwrap_or_else(|_| System::new().expect("sysinfo initialisation"));
        system.refresh_cpu_usage();
        system.refresh_memory();
        let os_limits = detect_os_limits();
        let last_swap = read_linux_swap_counters();
        Self {
            system,
            os_limits,
            cached_gpu: None,
            cached_capabilities: None,
            last_slow_profile_at: None,
            last_swap,
            last_sample_at: None,
        }
    }

    pub(crate) fn detect_profile(
        &mut self,
    ) -> (Platform, HardwareProfile, OsLimits, HostCapabilities) {
        self.system.refresh_memory();
        let now = Instant::now();
        let refresh_slow = self.last_slow_profile_at.is_none_or(|prev| {
            now.saturating_duration_since(prev) >= SLOW_PROFILE_REFRESH_INTERVAL
        });
        if refresh_slow {
            self.cached_gpu = Some(detect_gpu());
            self.cached_capabilities = Some(detect_capabilities());
            self.last_slow_profile_at = Some(now);
        }

        let platform = detect_platform();
        let logical_cores = detect_logical_cores(&self.system);
        let effective_ram_mb = detect_effective_ram_mb(&self.system);
        let hardware = HardwareProfile {
            logical_cores,
            effective_ram_mb,
            aes_ni: detect_aes_ni(),
            simd: detect_simd(),
            gpu: self.cached_gpu.unwrap_or(false),
        };
        let os_limits = detect_os_limits();
        self.os_limits = os_limits.clone();
        let capabilities = self
            .cached_capabilities
            .clone()
            .unwrap_or(HostCapabilities {
                js_render: false,
                browser_family: None,
            });
        (platform, hardware, os_limits, capabilities)
    }

    pub(crate) fn sample_headroom(&mut self) -> HardwareSample {
        let now = Instant::now();
        let elapsed_seconds = self
            .last_sample_at
            .map(|prev| now.saturating_duration_since(prev).as_secs_f64())
            .unwrap_or(0.0);
        self.last_sample_at = Some(now);

        self.system.refresh_cpu_usage();
        self.system.refresh_memory();

        let cpu_busy_pct = f64::from(self.system.global_cpu_usage()).clamp(0.0, 100.0);
        let total_ram_mb = detect_effective_ram_mb(&self.system);
        let available_ram_mb = detect_available_ram_mb(&self.system, total_ram_mb);
        let meminfo = read_linux_meminfo();
        let page_cache_mb = meminfo.as_ref().and_then(|m| m.page_cache_mb);
        let dirty_writeback_mb = meminfo.as_ref().and_then(|m| m.dirty_writeback_mb);

        let current_swap = read_linux_swap_counters();
        let (swap_in_pages_delta, swap_out_pages_delta) = match (self.last_swap, current_swap) {
            (Some(prev), Some(curr)) => (
                Some(curr.pswpin.saturating_sub(prev.pswpin)),
                Some(curr.pswpout.saturating_sub(prev.pswpout)),
            ),
            _ => (None, None),
        };
        self.last_swap = current_swap;

        let available_socket_slots = compute_available_socket_slots(&self.os_limits);

        HardwareSample {
            cpu_busy_pct,
            total_ram_mb,
            available_ram_mb,
            page_cache_mb,
            dirty_writeback_mb,
            swap_in_pages_delta,
            swap_out_pages_delta,
            available_socket_slots,
            elapsed_seconds,
        }
    }
}

pub(crate) fn detect_platform() -> Platform {
    if cfg!(target_os = "linux") {
        Platform::Linux
    } else if cfg!(target_os = "macos") {
        Platform::Macos
    } else if cfg!(target_os = "windows") {
        Platform::Windows
    } else {
        Platform::Other
    }
}

fn detect_logical_cores(system: &System) -> u32 {
    let host_cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or_else(|_| system.cpus().len().max(1) as u32);
    if let Some(quota_cores) = read_linux_cgroup_cpu_quota_cores() {
        host_cores.min(quota_cores.max(1))
    } else {
        host_cores.max(1)
    }
}

fn read_linux_cgroup_cpu_quota_cores() -> Option<u32> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    if let Ok(content) = std::fs::read_to_string("/sys/fs/cgroup/cpu.max") {
        let mut parts = content.split_whitespace();
        let max_part = parts.next()?;
        let period_part = parts.next()?;
        if max_part != "max" {
            let quota: u64 = max_part.parse().ok()?;
            let period: u64 = period_part.parse().ok()?;
            if quota > 0 && period > 0 {
                let cores = quota.div_ceil(period);
                return u32::try_from(cores).ok();
            }
        }
    }
    let quota_str = std::fs::read_to_string("/sys/fs/cgroup/cpu/cpu.cfs_quota_us").ok()?;
    let period_str = std::fs::read_to_string("/sys/fs/cgroup/cpu/cpu.cfs_period_us").ok()?;
    let quota: i64 = quota_str.trim().parse().ok()?;
    let period: i64 = period_str.trim().parse().ok()?;
    if quota > 0 && period > 0 {
        let cores = (quota as u64).div_ceil(period as u64);
        u32::try_from(cores).ok()
    } else {
        None
    }
}

fn detect_effective_ram_mb(system: &System) -> u64 {
    let host_bytes = system.total_memory();
    let cgroup_bytes = system
        .cgroup_limits()
        .map(|limits| limits.total_memory)
        .filter(|&b| b > 0 && b < u64::MAX / 2)
        .or_else(read_linux_cgroup_memory_limit);
    let effective_bytes = match cgroup_bytes {
        Some(limit) if host_bytes > 0 => host_bytes.min(limit),
        Some(limit) => limit,
        None => host_bytes,
    };
    effective_bytes / BYTES_PER_MIB
}

fn detect_available_ram_mb(system: &System, effective_total_mb: u64) -> u64 {
    let host_avail_mb = system.available_memory() / BYTES_PER_MIB;
    let cgroup_avail_mb = system
        .cgroup_limits()
        .map(|limits| limits.free_memory / BYTES_PER_MIB)
        .or_else(|| {
            let limit = read_linux_cgroup_memory_limit()?;
            let current = read_linux_cgroup_memory_current()?;
            Some(limit.saturating_sub(current) / BYTES_PER_MIB)
        });
    let avail = match cgroup_avail_mb {
        Some(cg) => host_avail_mb.min(cg),
        None => host_avail_mb,
    };
    if effective_total_mb > 0 {
        avail.min(effective_total_mb)
    } else {
        avail
    }
}

fn read_linux_cgroup_memory_limit() -> Option<u64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    if let Ok(content) = std::fs::read_to_string("/sys/fs/cgroup/memory.max") {
        let trimmed = content.trim();
        if trimmed != "max"
            && let Ok(val) = trimmed.parse::<u64>()
            && val > 0
            && val < u64::MAX / 2
        {
            return Some(val);
        }
    }
    if let Ok(content) = std::fs::read_to_string("/sys/fs/cgroup/memory/memory.limit_in_bytes")
        && let Ok(val) = content.trim().parse::<u64>()
        && val > 0
        && val < (1u64 << 58)
    {
        return Some(val);
    }
    None
}

fn read_linux_cgroup_memory_current() -> Option<u64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    if let Ok(content) = std::fs::read_to_string("/sys/fs/cgroup/memory.current")
        && let Ok(val) = content.trim().parse::<u64>()
    {
        return Some(val);
    }
    if let Ok(content) = std::fs::read_to_string("/sys/fs/cgroup/memory/memory.usage_in_bytes")
        && let Ok(val) = content.trim().parse::<u64>()
    {
        return Some(val);
    }
    None
}

fn detect_aes_ni() -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        std::arch::is_x86_feature_detected!("aes")
    }
    #[cfg(target_arch = "aarch64")]
    {
        std::arch::is_aarch64_feature_detected!("aes")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")))]
    {
        false
    }
}

fn detect_simd() -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        std::arch::is_x86_feature_detected!("avx2") || std::arch::is_x86_feature_detected!("sse4.2")
    }
    #[cfg(target_arch = "aarch64")]
    {
        std::arch::is_aarch64_feature_detected!("neon")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")))]
    {
        false
    }
}

fn detect_gpu() -> bool {
    if let Ok(gpus) = Gpus::new_with_refreshed_list()
        && !gpus.is_empty()
    {
        return true;
    }
    if cfg!(target_os = "linux")
        && let Ok(entries) = std::fs::read_dir("/sys/class/drm")
    {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let text = name.to_string_lossy();
            if text.starts_with("renderD") {
                return true;
            }
        }
    }
    false
}

pub(crate) fn detect_os_limits() -> OsLimits {
    let max_open_fds = read_max_open_fds();
    let ephemeral_ports = read_ephemeral_ports();
    OsLimits {
        max_open_fds,
        ephemeral_ports,
    }
}

fn read_max_open_fds() -> Option<u64> {
    if cfg!(target_os = "linux")
        && let Ok(content) = std::fs::read_to_string("/proc/self/limits")
    {
        for line in content.lines() {
            if let Some(rest) = line.strip_prefix("Max open files") {
                let first = rest.split_whitespace().next()?;
                if first == "unlimited" {
                    return None;
                }
                if let Ok(val) = first.parse::<u64>() {
                    return Some(val);
                }
            }
        }
    }
    #[cfg(unix)]
    {
        let rlim = rustix::process::getrlimit(rustix::process::Resource::Nofile);
        if let Some(cur) = rlim.current {
            return Some(cur);
        }
    }
    System::open_files_limit().ok().map(|v| v as u64)
}

fn read_ephemeral_ports() -> Option<u32> {
    if cfg!(target_os = "linux")
        && let Ok(content) = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
    {
        let mut parts = content.split_whitespace();
        let low: u32 = parts.next()?.parse().ok()?;
        let high: u32 = parts.next()?.parse().ok()?;
        if high >= low {
            return Some(high - low + 1);
        }
    }
    None
}

fn detect_capabilities() -> HostCapabilities {
    let candidates: &[(&str, &str)] = &[
        ("chromium", "chromium"),
        ("chromium-browser", "chromium"),
        ("google-chrome", "chromium"),
        ("google-chrome-stable", "chromium"),
        ("brave-browser", "chromium"),
        ("microsoft-edge", "chromium"),
        ("firefox", "firefox"),
        ("firefox-esr", "firefox"),
    ];

    for (binary, family) in candidates {
        if check_browser_binary(binary) {
            return HostCapabilities {
                js_render: true,
                browser_family: Some((*family).to_owned()),
            };
        }
    }

    if cfg!(target_os = "macos") {
        let mac_candidates: &[(&str, &str)] = &[
            (
                "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                "chromium",
            ),
            (
                "/Applications/Chromium.app/Contents/MacOS/Chromium",
                "chromium",
            ),
            (
                "/Applications/Firefox.app/Contents/MacOS/firefox",
                "firefox",
            ),
            ("/Applications/Safari.app/Contents/MacOS/Safari", "webkit"),
        ];
        for (path, family) in mac_candidates {
            if Path::new(path).is_file() {
                return HostCapabilities {
                    js_render: true,
                    browser_family: Some((*family).to_owned()),
                };
            }
        }
    }

    HostCapabilities {
        js_render: false,
        browser_family: None,
    }
}

fn check_browser_binary(binary: &str) -> bool {
    let Some(resolved) = find_executable_in_path(binary) else {
        return false;
    };
    let mut child = match Command::new(resolved)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };
    let deadline = Instant::now() + BROWSER_VERSION_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn find_executable_in_path(binary: &str) -> Option<std::path::PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

struct LinuxMemInfo {
    page_cache_mb: Option<u64>,
    dirty_writeback_mb: Option<u64>,
}

fn read_linux_meminfo() -> Option<LinuxMemInfo> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let content = std::fs::read_to_string("/proc/meminfo").ok()?;
    let mut cached_kb: Option<u64> = None;
    let mut buffers_kb: Option<u64> = None;
    let mut sreclaimable_kb: Option<u64> = None;
    let mut dirty_kb: Option<u64> = None;
    let mut writeback_kb: Option<u64> = None;

    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let Some(val_str) = parts.next() else {
            continue;
        };
        let Ok(val) = val_str.parse::<u64>() else {
            continue;
        };
        match key {
            "Cached:" => cached_kb = Some(val),
            "Buffers:" => buffers_kb = Some(val),
            "SReclaimable:" => sreclaimable_kb = Some(val),
            "Dirty:" => dirty_kb = Some(val),
            "Writeback:" => writeback_kb = Some(val),
            _ => {}
        }
    }

    let page_cache_mb = cached_kb.map(|c| {
        let total_kb = c
            .saturating_add(buffers_kb.unwrap_or(0))
            .saturating_add(sreclaimable_kb.unwrap_or(0));
        total_kb / 1024
    });
    let dirty_writeback_mb = match (dirty_kb, writeback_kb) {
        (Some(d), Some(w)) => Some(d.saturating_add(w) / 1024),
        (Some(d), None) => Some(d / 1024),
        (None, Some(w)) => Some(w / 1024),
        (None, None) => None,
    };

    Some(LinuxMemInfo {
        page_cache_mb,
        dirty_writeback_mb,
    })
}

fn read_linux_swap_counters() -> Option<SwapCounters> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let content = std::fs::read_to_string("/proc/vmstat").ok()?;
    let mut pswpin: Option<u64> = None;
    let mut pswpout: Option<u64> = None;
    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let Some(val_str) = parts.next() else {
            continue;
        };
        let Ok(val) = val_str.parse::<u64>() else {
            continue;
        };
        match key {
            "pswpin" => pswpin = Some(val),
            "pswpout" => pswpout = Some(val),
            _ => {}
        }
    }
    Some(SwapCounters {
        pswpin: pswpin?,
        pswpout: pswpout?,
    })
}

fn compute_available_socket_slots(os_limits: &OsLimits) -> Option<u32> {
    let fd_slots = os_limits.max_open_fds.map(|max_fds| {
        let open_fds = count_linux_open_fds().unwrap_or(0);
        max_fds.saturating_sub(open_fds)
    });
    let port_slots = os_limits.ephemeral_ports.map(|ephemeral| {
        let used_tcp = read_linux_tcp_sockets_in_use().unwrap_or(0);
        u64::from(ephemeral).saturating_sub(used_tcp)
    });
    let min_slots = match (fd_slots, port_slots) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    min_slots.map(|v| u32::try_from(v).unwrap_or(u32::MAX))
}

fn count_linux_open_fds() -> Option<u64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let entries = std::fs::read_dir("/proc/self/fd").ok()?;
    Some(entries.count() as u64)
}

fn read_linux_tcp_sockets_in_use() -> Option<u64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let content = std::fs::read_to_string("/proc/net/sockstat").ok()?;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("TCP:") {
            let tokens: Vec<&str> = rest.split_whitespace().collect();
            let mut inuse = 0u64;
            let mut tw = 0u64;
            for pair in tokens.chunks(2) {
                if pair.len() == 2 {
                    match pair[0] {
                        "inuse" => inuse = pair[1].parse().unwrap_or(0),
                        "tw" => tw = pair[1].parse().unwrap_or(0),
                        _ => {}
                    }
                }
            }
            return Some(inuse.saturating_add(tw));
        }
    }
    None
}
