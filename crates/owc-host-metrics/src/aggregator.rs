use std::collections::{BTreeMap, VecDeque};

use crate::config::HostMetricsConfig;
use crate::hardware::HardwareSample;
use crate::network::LocalNetworkSample;
use crate::power::{PowerSample, derive_host_state};
use crate::probes::InternetProbeObservation;
use crate::storage::StorageVolumeSample;
use crate::types::{
    HardwareProfile, HeadroomBand, HostCapabilities, HostEvent, HostHeadroom, HostHealth,
    HostProfile, HostState, IpStability, NetworkHealth, NetworkProfile, NetworkType,
    OptionalBinaryPressure, OsLimits, Platform, ProtocolReachability, RamPressure, StorageAlert,
    StorageHeadroom, StorageHealth, StorageProfile,
};

const MAX_WINDOW_SAMPLES: usize = 1024;
const DEFAULT_DWELL_SAMPLES: u8 = 3;
const BAND_DEADBAND_PCT: f64 = 5.0;
const SWAP_THRASH_ENTER_PAGES_PER_SEC: f64 = 256.0;
const SWAP_THRASH_EXIT_PAGES_PER_SEC: f64 = 64.0;

#[derive(Debug, Clone)]
pub(crate) struct LocalObservation {
    pub observed_at_unix_s: u64,
    pub platform: Platform,
    pub hardware: HardwareProfile,
    pub os_limits: OsLimits,
    pub capabilities: HostCapabilities,
    pub network: LocalNetworkSample,
    pub power: PowerSample,
    pub hardware_headroom: HardwareSample,
    pub storage: BTreeMap<String, StorageVolumeSample>,
}

#[derive(Debug, Clone)]
struct RollingWindow {
    window_seconds: u64,
    entries: VecDeque<(u64, f64)>,
}

impl RollingWindow {
    fn new(window_seconds: u64) -> Self {
        Self {
            window_seconds,
            entries: VecDeque::new(),
        }
    }

    fn push(&mut self, observed_at_unix_s: u64, value: f64) {
        if !value.is_finite() {
            return;
        }
        self.prune(observed_at_unix_s);
        if self.entries.len() >= MAX_WINDOW_SAMPLES {
            self.entries.pop_front();
        }
        self.entries.push_back((observed_at_unix_s, value));
    }

    fn prune(&mut self, now_unix_s: u64) {
        let cutoff = now_unix_s.saturating_sub(self.window_seconds);
        while let Some(&(ts, _)) = self.entries.front() {
            if ts < cutoff {
                self.entries.pop_front();
            } else {
                break;
            }
        }
    }

    fn percentile(&mut self, now_unix_s: u64, pct: f64) -> Option<f64> {
        self.prune(now_unix_s);
        if self.entries.is_empty() {
            return None;
        }
        let mut values: Vec<f64> = self.entries.iter().map(|&(_, v)| v).collect();
        values.sort_by(|a, b| a.total_cmp(b));
        let idx = (((values.len() - 1) as f64) * pct.clamp(0.0, 1.0)).round() as usize;
        Some(round2(values[idx.min(values.len() - 1)]))
    }
}

#[derive(Debug, Clone)]
struct RollingRateWindow {
    window_seconds: u64,
    entries: VecDeque<(u64, u64, u64)>,
}

impl RollingRateWindow {
    fn new(window_seconds: u64) -> Self {
        Self {
            window_seconds,
            entries: VecDeque::new(),
        }
    }

    fn push(&mut self, observed_at_unix_s: u64, numer: u64, denom: u64) {
        self.prune(observed_at_unix_s);
        if denom == 0 {
            return;
        }
        if self.entries.len() >= MAX_WINDOW_SAMPLES {
            self.entries.pop_front();
        }
        self.entries.push_back((observed_at_unix_s, numer, denom));
    }

    fn prune(&mut self, now_unix_s: u64) {
        let cutoff = now_unix_s.saturating_sub(self.window_seconds);
        while let Some(&(ts, _, _)) = self.entries.front() {
            if ts < cutoff {
                self.entries.pop_front();
            } else {
                break;
            }
        }
    }

    fn rate(&mut self, now_unix_s: u64) -> Option<f64> {
        self.prune(now_unix_s);
        let mut numer_sum = 0u64;
        let mut denom_sum = 0u64;
        for &(_, n, d) in &self.entries {
            numer_sum = numer_sum.saturating_add(n);
            denom_sum = denom_sum.saturating_add(d);
        }
        if denom_sum == 0 {
            return None;
        }
        let ratio = ((numer_sum as f64) / (denom_sum as f64)).clamp(0.0, 1.0);
        Some(round4(ratio))
    }
}

#[derive(Debug, Clone)]
pub(crate) struct HysteresisBand {
    current: Option<HeadroomBand>,
    pending: Option<(HeadroomBand, u8)>,
    dwell: u8,
}

impl HysteresisBand {
    pub(crate) fn new(dwell: u8) -> Self {
        Self {
            current: None,
            pending: None,
            dwell: dwell.max(1),
        }
    }

    pub(crate) fn update(&mut self, busy_pct: f64) -> HeadroomBand {
        let clamped = busy_pct.clamp(0.0, 100.0);
        let Some(curr) = self.current else {
            let initial = raw_band_from_busy(clamped);
            self.current = Some(initial);
            self.pending = None;
            return initial;
        };

        let candidate = band_with_deadband(curr, clamped);
        if candidate == curr {
            self.pending = None;
            return curr;
        }

        let count = match self.pending {
            Some((prev_cand, c)) if prev_cand == candidate => c.saturating_add(1),
            _ => 1,
        };
        if count >= self.dwell {
            self.current = Some(candidate);
            self.pending = None;
            candidate
        } else {
            self.pending = Some((candidate, count));
            curr
        }
    }

    pub(crate) fn current_or(&self, fallback: HeadroomBand) -> HeadroomBand {
        self.current.unwrap_or(fallback)
    }
}

fn raw_band_from_busy(busy_pct: f64) -> HeadroomBand {
    if busy_pct >= 85.0 {
        HeadroomBand::Busy
    } else if busy_pct >= 65.0 {
        HeadroomBand::Low
    } else if busy_pct >= 35.0 {
        HeadroomBand::Medium
    } else {
        HeadroomBand::High
    }
}

fn band_with_deadband(current: HeadroomBand, busy_pct: f64) -> HeadroomBand {
    match current {
        HeadroomBand::High => raw_band_from_busy(busy_pct),
        HeadroomBand::Medium => {
            if busy_pct < 35.0 - BAND_DEADBAND_PCT {
                HeadroomBand::High
            } else if busy_pct >= 85.0 {
                HeadroomBand::Busy
            } else if busy_pct >= 65.0 {
                HeadroomBand::Low
            } else {
                HeadroomBand::Medium
            }
        }
        HeadroomBand::Low => {
            if busy_pct >= 85.0 {
                HeadroomBand::Busy
            } else if busy_pct < 35.0 - BAND_DEADBAND_PCT {
                HeadroomBand::High
            } else if busy_pct < 65.0 - BAND_DEADBAND_PCT {
                HeadroomBand::Medium
            } else {
                HeadroomBand::Low
            }
        }
        HeadroomBand::Busy => {
            if busy_pct < 35.0 - BAND_DEADBAND_PCT {
                HeadroomBand::High
            } else if busy_pct < 65.0 - BAND_DEADBAND_PCT {
                HeadroomBand::Medium
            } else if busy_pct < 85.0 - BAND_DEADBAND_PCT {
                HeadroomBand::Low
            } else {
                HeadroomBand::Busy
            }
        }
    }
}

#[derive(Debug, Clone)]
struct HysteresisState<T: Copy + PartialEq> {
    current: Option<T>,
    pending: Option<(T, u8)>,
    dwell: u8,
}

impl<T: Copy + PartialEq> HysteresisState<T> {
    fn new(dwell: u8) -> Self {
        Self {
            current: None,
            pending: None,
            dwell: dwell.max(1),
        }
    }

    fn update(&mut self, candidate: T) -> T {
        let Some(curr) = self.current else {
            self.current = Some(candidate);
            self.pending = None;
            return candidate;
        };
        if candidate == curr {
            self.pending = None;
            return curr;
        }
        let count = match self.pending {
            Some((prev, c)) if prev == candidate => c.saturating_add(1),
            _ => 1,
        };
        if count >= self.dwell {
            self.current = Some(candidate);
            self.pending = None;
            candidate
        } else {
            self.pending = Some((candidate, count));
            curr
        }
    }

    fn current(&self) -> Option<T> {
        self.current
    }
}

pub(crate) fn quantise_mb_256(mb: u64) -> u64 {
    (mb / 256) * 256
}

pub(crate) fn quantise_gb(gb: u64) -> u64 {
    let step = if gb < 16 {
        1
    } else if gb < 64 {
        4
    } else if gb < 256 {
        16
    } else {
        64
    };
    (gb / step) * step
}

struct StorageMetricWindows {
    fsync_ms: RollingWindow,
    baseline_fsync_p50: Option<f64>,
    baseline_fsync_p95: Option<f64>,
    read_ms: RollingWindow,
    write_ms: RollingWindow,
    io_band: HysteresisBand,
}

impl StorageMetricWindows {
    fn new(health_window_seconds: u64) -> Self {
        Self {
            fsync_ms: RollingWindow::new(health_window_seconds),
            baseline_fsync_p50: None,
            baseline_fsync_p95: None,
            read_ms: RollingWindow::new(health_window_seconds),
            write_ms: RollingWindow::new(health_window_seconds),
            io_band: HysteresisBand::new(DEFAULT_DWELL_SAMPLES),
        }
    }
}

pub(crate) struct MetricsAggregator {
    profile_ttl_seconds: u64,
    health_window_seconds: u64,
    headroom_window_seconds: u64,
    profile: Option<HostProfile>,
    health: Option<HostHealth>,
    headroom: Option<HostHeadroom>,
    last_internet: InternetProbeObservation,
    baseline_rtt_ms: RollingWindow,
    dns_ms: RollingWindow,
    dns_err_rate: RollingRateWindow,
    tcp_retransmit_rate: RollingRateWindow,
    downlink_mbps_est: Option<f64>,
    uplink_mbps_est: Option<f64>,
    cpu_band: HysteresisBand,
    network_band: HysteresisBand,
    ram_pressure: HysteresisState<RamPressure>,
    writeback_pressure: HysteresisState<OptionalBinaryPressure>,
    swap_thrashing: HysteresisState<Option<bool>>,
    storage_windows: BTreeMap<String, StorageMetricWindows>,
    last_storage_alerts: BTreeMap<String, StorageAlert>,
}

impl MetricsAggregator {
    pub(crate) fn new(config: &HostMetricsConfig) -> Self {
        Self {
            profile_ttl_seconds: config.internet_probes.refresh_interval_seconds,
            health_window_seconds: config.health_window_seconds,
            headroom_window_seconds: config.headroom_window_seconds,
            profile: None,
            health: None,
            headroom: None,
            last_internet: InternetProbeObservation::default(),
            baseline_rtt_ms: RollingWindow::new(config.health_window_seconds),
            dns_ms: RollingWindow::new(config.health_window_seconds),
            dns_err_rate: RollingRateWindow::new(config.health_window_seconds),
            tcp_retransmit_rate: RollingRateWindow::new(config.health_window_seconds),
            downlink_mbps_est: None,
            uplink_mbps_est: None,
            cpu_band: HysteresisBand::new(DEFAULT_DWELL_SAMPLES),
            network_band: HysteresisBand::new(DEFAULT_DWELL_SAMPLES),
            ram_pressure: HysteresisState::new(DEFAULT_DWELL_SAMPLES),
            writeback_pressure: HysteresisState::new(DEFAULT_DWELL_SAMPLES),
            swap_thrashing: HysteresisState::new(DEFAULT_DWELL_SAMPLES),
            storage_windows: BTreeMap::new(),
            last_storage_alerts: BTreeMap::new(),
        }
    }

    pub(crate) fn apply_local(&mut self, obs: LocalObservation) -> Vec<HostEvent> {
        let mut events = Vec::new();
        let now = obs.observed_at_unix_s;

        let storage_profiles: BTreeMap<String, StorageProfile> = obs
            .storage
            .iter()
            .map(|(k, v)| (k.clone(), v.profile.clone()))
            .collect();

        let candidate_profile = HostProfile {
            revision: self.profile.as_ref().map_or(1, |p| p.revision),
            ttl_seconds: self.profile_ttl_seconds,
            observed_at_unix_s: now,
            platform: obs.platform,
            hardware: obs.hardware.clone(),
            os_limits: obs.os_limits.clone(),
            capabilities: obs.capabilities.clone(),
            network: NetworkProfile {
                link_type: obs.network.link_type,
                link_speed_tier: obs.network.link_speed_tier,
                has_private_ipv4: obs.network.has_private_ipv4,
                has_local_ipv6: obs.network.has_local_ipv6,
                dns_mode: obs.network.dns_mode,
                ip_country: self.last_internet.ip_country.clone(),
                network_type: self.last_internet.network_type,
                ip_stability: self.last_internet.ip_stability,
                behind_nat: self.last_internet.behind_nat,
                egress_ip_count: self.last_internet.egress_ip_count,
                protocols: self.last_internet.protocols.clone(),
            },
            storage: storage_profiles,
        };

        let profile_revision = self.update_profile(candidate_profile, &mut events);

        if let (Some(out), Some(retrans)) = (
            obs.network.tcp_out_segs_delta,
            obs.network.tcp_retrans_segs_delta,
        ) {
            self.tcp_retransmit_rate.push(now, retrans, out);
        }

        let new_state = derive_host_state(&obs.power, &obs.hardware, obs.network.metered_network);

        let mut storage_health = BTreeMap::new();
        let mut storage_headroom = BTreeMap::new();
        let mut current_alerts = BTreeMap::new();

        let wb_candidate = classify_writeback_pressure(
            obs.hardware_headroom.dirty_writeback_mb,
            obs.hardware_headroom.total_ram_mb,
            self.writeback_pressure.current(),
        );
        let writeback_pressure = self.writeback_pressure.update(wb_candidate);

        let swap_candidate = classify_swap_thrashing(
            obs.hardware_headroom.swap_in_pages_delta,
            obs.hardware_headroom.swap_out_pages_delta,
            obs.hardware_headroom.elapsed_seconds,
            self.swap_thrashing.current().flatten(),
        );
        let swap_thrashing = self.swap_thrashing.update(swap_candidate);

        for (key, vol) in &obs.storage {
            let win = self
                .storage_windows
                .entry(key.clone())
                .or_insert_with(|| StorageMetricWindows::new(self.health_window_seconds));

            for &sample_ms in &vol.fsync_ms_samples {
                win.fsync_ms.push(now, sample_ms);
            }
            if !vol.fsync_ms_samples.is_empty() {
                win.baseline_fsync_p50 = win.fsync_ms.percentile(now, 0.50);
                win.baseline_fsync_p95 = win.fsync_ms.percentile(now, 0.95);
            }
            if let Some(read_ms) = vol.read_ms_sample {
                win.read_ms.push(now, read_ms);
            }
            if let Some(write_ms) = vol.write_ms_sample {
                win.write_ms.push(now, write_ms);
            }

            let io_band = match vol.io_busy_pct {
                Some(pct) => win.io_band.update(pct),
                None => win.io_band.current_or(HeadroomBand::High),
            };

            let sh = StorageHealth {
                writable: vol.writable,
                drive_health: vol.drive_health,
                ssd_wear_band: vol.ssd_wear_band,
                thermal: vol.thermal,
                io_errors_recent: vol.io_errors_recent,
                space_pressure: vol.space_pressure,
                inode_pressure: vol.inode_pressure,
                fsync_ms_p50: win
                    .fsync_ms
                    .percentile(now, 0.50)
                    .or(win.baseline_fsync_p50),
                fsync_ms_p95: win
                    .fsync_ms
                    .percentile(now, 0.95)
                    .or(win.baseline_fsync_p95),
                read_ms_p50: win.read_ms.percentile(now, 0.50),
                write_ms_p50: win.write_ms.percentile(now, 0.50),
            };
            current_alerts.insert(key.clone(), StorageAlert::from_health(&sh));
            storage_health.insert(key.clone(), sh);

            storage_headroom.insert(
                key.clone(),
                StorageHeadroom {
                    available_gb_bucket: quantise_gb(vol.available_gb),
                    io: io_band,
                    writeback_pressure,
                    swap_thrashing,
                },
            );
        }

        let new_health = HostHealth {
            profile_revision,
            window_seconds: self.health_window_seconds,
            observed_at_unix_s: now,
            state: new_state,
            network: NetworkHealth {
                downlink_mbps_est: self.downlink_mbps_est,
                uplink_mbps_est: self.uplink_mbps_est,
                baseline_rtt_ms_p50: self.baseline_rtt_ms.percentile(now, 0.50),
                dns_ms_p50: self.dns_ms.percentile(now, 0.50),
                dns_err_rate: self.dns_err_rate.rate(now),
                tcp_retransmit_rate: self.tcp_retransmit_rate.rate(now),
            },
            storage: storage_health,
        };

        if let Some(prev_health) = self.health.as_ref() {
            let changed_fields = diff_health_state(
                &prev_health.state,
                &new_health.state,
                &self.last_storage_alerts,
                &current_alerts,
            );
            if !changed_fields.is_empty() {
                let mut storage_alerts = BTreeMap::new();
                for (key, alert) in &current_alerts {
                    let prev_alert = self.last_storage_alerts.get(key);
                    if alert.is_alerting() || prev_alert != Some(alert) {
                        storage_alerts.insert(key.clone(), alert.clone());
                    }
                }
                events.push(HostEvent::HealthStateChanged {
                    profile_revision,
                    changed_fields,
                    state: new_health.state.clone(),
                    storage_alerts,
                });
            }
        }
        self.last_storage_alerts = current_alerts;
        self.health = Some(new_health);

        let cpu_band = self.cpu_band.update(obs.hardware_headroom.cpu_busy_pct);
        let network_band = match obs.network.network_busy_pct {
            Some(pct) => self.network_band.update(pct),
            None => self.network_band.current_or(HeadroomBand::High),
        };
        let ram_candidate = classify_ram_pressure(
            obs.hardware_headroom.total_ram_mb,
            obs.hardware_headroom.available_ram_mb,
            self.ram_pressure.current(),
        );
        let ram_pressure = self.ram_pressure.update(ram_candidate);

        let new_headroom = HostHeadroom {
            profile_revision,
            window_seconds: self.headroom_window_seconds,
            observed_at_unix_s: now,
            cpu: cpu_band,
            network: network_band,
            ram_pressure,
            available_ram_mb_bucket: quantise_mb_256(obs.hardware_headroom.available_ram_mb),
            page_cache_mb_bucket: obs.hardware_headroom.page_cache_mb.map(quantise_mb_256),
            available_socket_slots: obs.hardware_headroom.available_socket_slots,
            storage: storage_headroom,
        };

        if let Some(prev_headroom) = self.headroom.as_ref()
            && headroom_bands_changed(prev_headroom, &new_headroom)
        {
            events.push(HostEvent::HeadroomBandChanged {
                profile_revision,
                headroom: new_headroom.clone(),
            });
        }
        self.headroom = Some(new_headroom);

        events
    }

    pub(crate) fn apply_internet_probe(
        &mut self,
        observed_at_unix_s: u64,
        obs: InternetProbeObservation,
    ) -> Vec<HostEvent> {
        let mut events = Vec::new();

        if let Some(rtt) = obs.baseline_rtt_ms {
            self.baseline_rtt_ms.push(observed_at_unix_s, rtt);
        }
        if let Some(dns_ms) = obs.dns_ms {
            self.dns_ms.push(observed_at_unix_s, dns_ms);
            self.dns_err_rate.push(observed_at_unix_s, 0, 1);
        } else if obs.dns_failed {
            self.dns_err_rate.push(observed_at_unix_s, 1, 1);
        }
        if let Some(down) = obs.downlink_mbps_est {
            self.downlink_mbps_est = Some(down);
        }
        if let Some(up) = obs.uplink_mbps_est {
            self.uplink_mbps_est = Some(up);
        }

        self.last_internet = InternetProbeObservation {
            ip_country: obs
                .ip_country
                .or_else(|| self.last_internet.ip_country.clone()),
            network_type: if obs.network_type != NetworkType::Unknown {
                obs.network_type
            } else {
                self.last_internet.network_type
            },
            ip_stability: if obs.ip_stability != IpStability::Unknown {
                obs.ip_stability
            } else {
                self.last_internet.ip_stability
            },
            behind_nat: obs.behind_nat.or(self.last_internet.behind_nat),
            egress_ip_count: obs.egress_ip_count.or(self.last_internet.egress_ip_count),
            protocols: ProtocolReachability {
                ipv6: obs.protocols.ipv6.or(self.last_internet.protocols.ipv6),
                http2: obs.protocols.http2.or(self.last_internet.protocols.http2),
                http3_quic: obs
                    .protocols
                    .http3_quic
                    .or(self.last_internet.protocols.http3_quic),
            },
            baseline_rtt_ms: obs.baseline_rtt_ms,
            dns_ms: obs.dns_ms,
            dns_failed: obs.dns_failed,
            downlink_mbps_est: self.downlink_mbps_est,
            uplink_mbps_est: self.uplink_mbps_est,
            bandwidth_probe_attempted: obs.bandwidth_probe_attempted,
        };

        if let Some(current_profile) = self.profile.clone() {
            let mut candidate = current_profile;
            candidate.observed_at_unix_s = observed_at_unix_s;
            candidate.network.ip_country = self.last_internet.ip_country.clone();
            candidate.network.network_type = self.last_internet.network_type;
            candidate.network.ip_stability = self.last_internet.ip_stability;
            candidate.network.behind_nat = self.last_internet.behind_nat;
            candidate.network.egress_ip_count = self.last_internet.egress_ip_count;
            candidate.network.protocols = self.last_internet.protocols.clone();

            let profile_revision = self.update_profile(candidate, &mut events);

            if let Some(health) = self.health.as_mut() {
                health.profile_revision = profile_revision;
                health.observed_at_unix_s = observed_at_unix_s;
                health.network.downlink_mbps_est = self.downlink_mbps_est;
                health.network.uplink_mbps_est = self.uplink_mbps_est;
                health.network.baseline_rtt_ms_p50 =
                    self.baseline_rtt_ms.percentile(observed_at_unix_s, 0.50);
                health.network.dns_ms_p50 = self.dns_ms.percentile(observed_at_unix_s, 0.50);
                health.network.dns_err_rate = self.dns_err_rate.rate(observed_at_unix_s);
            }
            if let Some(headroom) = self.headroom.as_mut() {
                headroom.profile_revision = profile_revision;
            }
        }

        events
    }

    pub(crate) fn snapshot(&self) -> Option<(HostProfile, HostHealth, HostHeadroom)> {
        Some((
            self.profile.clone()?,
            self.health.clone()?,
            self.headroom.clone()?,
        ))
    }

    fn update_profile(&mut self, mut candidate: HostProfile, events: &mut Vec<HostEvent>) -> u64 {
        match self.profile.as_ref() {
            None => {
                candidate.revision = 1;
                self.profile = Some(candidate);
                1
            }
            Some(existing) => {
                if existing.content_eq(&candidate) {
                    let rev = existing.revision;
                    candidate.revision = rev;
                    self.profile = Some(candidate);
                    rev
                } else {
                    let next_rev = existing.revision.saturating_add(1);
                    candidate.revision = next_rev;
                    self.profile = Some(candidate);
                    events.push(HostEvent::ProfileChanged {
                        profile_revision: next_rev,
                    });
                    next_rev
                }
            }
        }
    }
}

fn classify_ram_pressure(
    total_mb: u64,
    available_mb: u64,
    current: Option<RamPressure>,
) -> RamPressure {
    if total_mb == 0 {
        return RamPressure::Normal;
    }
    let ratio = (available_mb as f64) / (total_mb as f64);
    match current {
        Some(RamPressure::High) => {
            if ratio >= 0.20 && available_mb >= 768 {
                RamPressure::Normal
            } else {
                RamPressure::High
            }
        }
        _ => {
            if ratio < 0.15 || available_mb < 512 {
                RamPressure::High
            } else {
                RamPressure::Normal
            }
        }
    }
}

fn classify_writeback_pressure(
    dirty_writeback_mb: Option<u64>,
    total_ram_mb: u64,
    current: Option<OptionalBinaryPressure>,
) -> OptionalBinaryPressure {
    let Some(dirty_mb) = dirty_writeback_mb else {
        return OptionalBinaryPressure::Unavailable;
    };
    let enter_threshold = (total_ram_mb / 10).max(256);
    let exit_threshold = (total_ram_mb / 20).max(128);
    match current {
        Some(OptionalBinaryPressure::High) => {
            if dirty_mb <= exit_threshold {
                OptionalBinaryPressure::Normal
            } else {
                OptionalBinaryPressure::High
            }
        }
        _ => {
            if dirty_mb >= enter_threshold {
                OptionalBinaryPressure::High
            } else {
                OptionalBinaryPressure::Normal
            }
        }
    }
}

fn classify_swap_thrashing(
    swap_in_delta: Option<u64>,
    swap_out_delta: Option<u64>,
    elapsed_seconds: f64,
    current: Option<bool>,
) -> Option<bool> {
    let (Some(sin), Some(sout)) = (swap_in_delta, swap_out_delta) else {
        return None;
    };
    if elapsed_seconds <= 0.1 {
        return current.or(Some(false));
    }
    let pages_per_sec = (sin.saturating_add(sout) as f64) / elapsed_seconds;
    match current {
        Some(true) => Some(pages_per_sec >= SWAP_THRASH_EXIT_PAGES_PER_SEC),
        _ => Some(pages_per_sec >= SWAP_THRASH_ENTER_PAGES_PER_SEC),
    }
}

fn diff_health_state(
    prev: &HostState,
    next: &HostState,
    prev_alerts: &BTreeMap<String, StorageAlert>,
    next_alerts: &BTreeMap<String, StorageAlert>,
) -> Vec<String> {
    let mut changed = Vec::new();
    if prev.power != next.power {
        changed.push("state.power".to_owned());
    }
    if prev.battery_band != next.battery_band {
        changed.push("state.battery_band".to_owned());
    }
    if prev.low_power_mode != next.low_power_mode {
        changed.push("state.low_power_mode".to_owned());
    }
    if prev.metered_network != next.metered_network {
        changed.push("state.metered_network".to_owned());
    }
    if prev.thermal != next.thermal {
        changed.push("state.thermal".to_owned());
    }
    if prev.clock_sync != next.clock_sync {
        changed.push("state.clock_sync".to_owned());
    }
    if prev.availability_class != next.availability_class {
        changed.push("state.availability_class".to_owned());
    }

    for (key, next_alert) in next_alerts {
        match prev_alerts.get(key) {
            None => {
                if next_alert.is_alerting() {
                    changed.push(format!("storage.{key}"));
                }
            }
            Some(prev_alert) => {
                if prev_alert.writable != next_alert.writable {
                    changed.push(format!("storage.{key}.writable"));
                }
                if prev_alert.drive_health != next_alert.drive_health {
                    changed.push(format!("storage.{key}.drive_health"));
                }
                if prev_alert.space_pressure != next_alert.space_pressure {
                    changed.push(format!("storage.{key}.space_pressure"));
                }
                if prev_alert.inode_pressure != next_alert.inode_pressure {
                    changed.push(format!("storage.{key}.inode_pressure"));
                }
                if prev_alert.thermal != next_alert.thermal {
                    changed.push(format!("storage.{key}.thermal"));
                }
                if prev_alert.io_errors_recent != next_alert.io_errors_recent {
                    changed.push(format!("storage.{key}.io_errors_recent"));
                }
            }
        }
    }

    changed
}

fn headroom_bands_changed(prev: &HostHeadroom, next: &HostHeadroom) -> bool {
    if prev.cpu != next.cpu
        || prev.network != next.network
        || prev.ram_pressure != next.ram_pressure
        || prev.storage.len() != next.storage.len()
    {
        return true;
    }
    for (key, next_vol) in &next.storage {
        let Some(prev_vol) = prev.storage.get(key) else {
            return true;
        };
        if prev_vol.io != next_vol.io
            || prev_vol.writeback_pressure != next_vol.writeback_pressure
            || prev_vol.swap_thrashing != next_vol.swap_thrashing
        {
            return true;
        }
    }
    false
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}
