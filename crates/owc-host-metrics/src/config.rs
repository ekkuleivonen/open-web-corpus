use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::types::HostMetricsError;

pub const DEFAULT_REFRESH_INTERVAL_SECONDS: u64 = 3600;
pub const DEFAULT_HEALTH_WINDOW_SECONDS: u64 = 300;
pub const DEFAULT_HEADROOM_WINDOW_SECONDS: u64 = 60;
pub const DEFAULT_SAMPLE_INTERVAL_SECONDS: u64 = 5;
pub const DEFAULT_DNS_PROBE_HOST: &str = "example.com";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostMetricsConfig {
    pub storage_paths: BTreeMap<String, PathBuf>,
    pub internet_probes: InternetProbeConfig,
    pub storage_benchmark_enabled: bool,
    pub health_window_seconds: u64,
    pub headroom_window_seconds: u64,
    pub sample_interval_seconds: u64,
}

impl Default for HostMetricsConfig {
    fn default() -> Self {
        Self {
            storage_paths: BTreeMap::new(),
            internet_probes: InternetProbeConfig::default(),
            storage_benchmark_enabled: true,
            health_window_seconds: DEFAULT_HEALTH_WINDOW_SECONDS,
            headroom_window_seconds: DEFAULT_HEADROOM_WINDOW_SECONDS,
            sample_interval_seconds: DEFAULT_SAMPLE_INTERVAL_SECONDS,
        }
    }
}

impl HostMetricsConfig {
    pub fn validate(&self) -> Result<(), HostMetricsError> {
        if self.sample_interval_seconds == 0 {
            return Err(HostMetricsError::InvalidConfig(
                "sample_interval_seconds must be at least 1".to_owned(),
            ));
        }
        if self.health_window_seconds == 0 {
            return Err(HostMetricsError::InvalidConfig(
                "health_window_seconds must be at least 1".to_owned(),
            ));
        }
        if self.headroom_window_seconds == 0 {
            return Err(HostMetricsError::InvalidConfig(
                "headroom_window_seconds must be at least 1".to_owned(),
            ));
        }
        if self.internet_probes.refresh_interval_seconds == 0 {
            return Err(HostMetricsError::InvalidConfig(
                "internet_probes.refresh_interval_seconds must be at least 1".to_owned(),
            ));
        }
        for key in self.storage_paths.keys() {
            if key.trim().is_empty() {
                return Err(HostMetricsError::InvalidConfig(
                    "storage_paths keys must not be empty".to_owned(),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InternetProbeConfig {
    pub enabled: bool,
    pub refresh_interval_seconds: u64,
    pub bandwidth_probe_enabled: bool,
    pub geoip_db_path: Option<PathBuf>,
    pub asn_db_path: Option<PathBuf>,
    pub echo_urls: Vec<String>,
    pub dns_probe_host: String,
    pub bandwidth_probe_url: Option<String>,
}

impl Default for InternetProbeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            refresh_interval_seconds: DEFAULT_REFRESH_INTERVAL_SECONDS,
            bandwidth_probe_enabled: false,
            geoip_db_path: None,
            asn_db_path: None,
            echo_urls: vec![
                "https://1.1.1.1/cdn-cgi/trace".to_owned(),
                "https://api64.ipify.org".to_owned(),
            ],
            dns_probe_host: DEFAULT_DNS_PROBE_HOST.to_owned(),
            bandwidth_probe_url: None,
        }
    }
}
