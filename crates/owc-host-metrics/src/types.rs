use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum HostMetricsError {
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("failed to initialise host metrics collector: {0}")]
    StartupFailed(String),
    #[error("background metrics collector stopped unexpectedly")]
    CollectorStopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Linux,
    Macos,
    Windows,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub logical_cores: u32,
    pub effective_ram_mb: u64,
    pub aes_ni: bool,
    pub simd: bool,
    pub gpu: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsLimits {
    pub max_open_fds: Option<u64>,
    pub ephemeral_ports: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCapabilities {
    pub js_render: bool,
    pub browser_family: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkType {
    Ethernet,
    Wifi,
    Cellular,
    Loopback,
    Tunnel,
    Other,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkSpeedTier {
    Under10Mbps,
    Mbps10To100,
    Mbps100To1000,
    Gbps1To10,
    Over10Gbps,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DnsMode {
    LocalStub,
    DhcpOrIsp,
    PublicEncrypted,
    Static,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkType {
    Residential,
    Business,
    Datacentre,
    Mobile,
    VpnOrProxy,
    Education,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpStability {
    Stable,
    Rotating,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolReachability {
    pub ipv6: Option<bool>,
    pub http2: Option<bool>,
    pub http3_quic: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkProfile {
    pub link_type: LinkType,
    pub link_speed_tier: LinkSpeedTier,
    pub has_private_ipv4: bool,
    pub has_local_ipv6: bool,
    pub dns_mode: DnsMode,
    pub ip_country: Option<String>,
    pub network_type: NetworkType,
    pub ip_stability: IpStability,
    pub behind_nat: Option<bool>,
    pub egress_ip_count: Option<u32>,
    pub protocols: ProtocolReachability,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageMedium {
    Nvme,
    Ssd,
    Hdd,
    Virtual,
    Memory,
    Network,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageLocality {
    Local,
    Removable,
    Network,
    Virtual,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StorageSemantics {
    pub cow: Option<bool>,
    pub posix_locks: Option<bool>,
    pub mmap: Option<bool>,
    pub reliable_fsync: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeqWriteTier {
    Under50,
    Mb50To250,
    Mb250To1000,
    Over1000,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IopsTier {
    Under100,
    Iops100To1000,
    Iops1000To10000,
    Over10000,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageProfile {
    pub medium: StorageMedium,
    pub locality: StorageLocality,
    pub fs_family: String,
    pub semantics: StorageSemantics,
    pub effective_capacity_gb: u64,
    pub seq_write_mb_s_tier: SeqWriteTier,
    pub rand_4k_iops_tier: IopsTier,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostProfile {
    pub revision: u64,
    pub ttl_seconds: u64,
    pub observed_at_unix_s: u64,
    pub platform: Platform,
    pub hardware: HardwareProfile,
    pub os_limits: OsLimits,
    pub capabilities: HostCapabilities,
    pub network: NetworkProfile,
    pub storage: BTreeMap<String, StorageProfile>,
}

impl HostProfile {
    pub(crate) fn content_eq(&self, other: &Self) -> bool {
        self.platform == other.platform
            && self.hardware == other.hardware
            && self.os_limits == other.os_limits
            && self.capabilities == other.capabilities
            && self.network == other.network
            && self.storage == other.storage
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerSource {
    Ac,
    Battery,
    Ups,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatteryBand {
    Critical,
    Low,
    Medium,
    High,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThermalState {
    Nominal,
    Fair,
    Serious,
    Critical,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClockSyncState {
    Synced,
    Unsynced,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvailabilityClass {
    AlwaysOn,
    Desktop,
    Laptop,
    Constrained,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostState {
    pub power: PowerSource,
    pub battery_band: Option<BatteryBand>,
    pub low_power_mode: Option<bool>,
    pub metered_network: Option<bool>,
    pub thermal: ThermalState,
    pub clock_sync: ClockSyncState,
    pub availability_class: AvailabilityClass,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct NetworkHealth {
    pub downlink_mbps_est: Option<f64>,
    pub uplink_mbps_est: Option<f64>,
    pub baseline_rtt_ms_p50: Option<f64>,
    pub dns_ms_p50: Option<f64>,
    pub dns_err_rate: Option<f64>,
    pub tcp_retransmit_rate: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveHealth {
    Healthy,
    Degraded,
    Failing,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WearBand {
    Low,
    Moderate,
    High,
    Critical,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PressureLevel {
    Normal,
    Elevated,
    High,
    Critical,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionalPressureLevel {
    Normal,
    Elevated,
    High,
    Critical,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageHealth {
    pub writable: bool,
    pub drive_health: DriveHealth,
    pub ssd_wear_band: WearBand,
    pub thermal: ThermalState,
    pub io_errors_recent: Option<bool>,
    pub space_pressure: PressureLevel,
    pub inode_pressure: OptionalPressureLevel,
    pub fsync_ms_p50: Option<f64>,
    pub fsync_ms_p95: Option<f64>,
    pub read_ms_p50: Option<f64>,
    pub write_ms_p50: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostHealth {
    pub profile_revision: u64,
    pub window_seconds: u64,
    pub observed_at_unix_s: u64,
    pub state: HostState,
    pub network: NetworkHealth,
    pub storage: BTreeMap<String, StorageHealth>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeadroomBand {
    High,
    Medium,
    Low,
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RamPressure {
    Normal,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionalBinaryPressure {
    Normal,
    High,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageHeadroom {
    pub available_gb_bucket: u64,
    pub io: HeadroomBand,
    pub writeback_pressure: OptionalBinaryPressure,
    pub swap_thrashing: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostHeadroom {
    pub profile_revision: u64,
    pub window_seconds: u64,
    pub observed_at_unix_s: u64,
    pub cpu: HeadroomBand,
    pub network: HeadroomBand,
    pub ram_pressure: RamPressure,
    pub available_ram_mb_bucket: u64,
    pub page_cache_mb_bucket: Option<u64>,
    pub available_socket_slots: Option<u32>,
    pub storage: BTreeMap<String, StorageHeadroom>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Profile,
    HealthState,
    Headroom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageAlert {
    pub writable: bool,
    pub drive_health: DriveHealth,
    pub space_pressure: PressureLevel,
    pub inode_pressure: OptionalPressureLevel,
    pub thermal: ThermalState,
    pub io_errors_recent: Option<bool>,
}

impl StorageAlert {
    pub(crate) fn from_health(health: &StorageHealth) -> Self {
        Self {
            writable: health.writable,
            drive_health: health.drive_health,
            space_pressure: health.space_pressure,
            inode_pressure: health.inode_pressure,
            thermal: health.thermal,
            io_errors_recent: health.io_errors_recent,
        }
    }

    pub(crate) fn is_alerting(&self) -> bool {
        !self.writable
            || matches!(
                self.drive_health,
                DriveHealth::Degraded | DriveHealth::Failing
            )
            || matches!(
                self.space_pressure,
                PressureLevel::High | PressureLevel::Critical
            )
            || matches!(
                self.inode_pressure,
                OptionalPressureLevel::High | OptionalPressureLevel::Critical
            )
            || matches!(self.thermal, ThermalState::Serious | ThermalState::Critical)
            || self.io_errors_recent == Some(true)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum HostEvent {
    ProfileChanged {
        profile_revision: u64,
    },
    HealthStateChanged {
        profile_revision: u64,
        changed_fields: Vec<String>,
        state: HostState,
        storage_alerts: BTreeMap<String, StorageAlert>,
    },
    HeadroomBandChanged {
        profile_revision: u64,
        headroom: HostHeadroom,
    },
}

impl HostEvent {
    pub fn topic(&self) -> Topic {
        match self {
            Self::ProfileChanged { .. } => Topic::Profile,
            Self::HealthStateChanged { .. } => Topic::HealthState,
            Self::HeadroomBandChanged { .. } => Topic::Headroom,
        }
    }
}
