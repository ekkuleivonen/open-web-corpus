use std::fs;
use std::net::IpAddr;
use std::path::Path;
use std::thread::available_parallelism;

use iroh::EndpointAddr;
use maxminddb::{Reader, geoip2};
use owc_control::{
    Contribution,
    fleet::{Amounts, Limit},
};
use owc_fetcher::address::is_public;
pub(crate) use owc_query::resources::disk;
use owc_query::resources::memory;
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, clap::Args)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..), help = "Limit the CPU contribution (1,000 millicores per core)")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_millicores: Option<u64>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..), help = "Limit the memory contribution in bytes")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..), help = "Limit the storage contribution in bytes")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_bytes: Option<u64>,
}

impl Limits {
    pub fn recommended(data: &Path) -> Contribution {
        let dir = data
            .ancestors()
            .find(|p| p.exists())
            .unwrap_or(Path::new("."));
        Capacity::measure(dir).recommended(0)
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        if *self != Self::default() {
            owc_keys::save_private(&dir.join("contribution.json"), &serde_json::to_vec(self)?)?;
        }
        Ok(())
    }

    pub fn replace(&self, dir: &Path) -> std::io::Result<()> {
        if *self != Self::default() {
            owc_keys::replace_private(&dir.join("contribution.json"), &serde_json::to_vec(self)?)?;
        }
        Ok(())
    }

    pub fn amounts(&self) -> Amounts {
        Amounts {
            cpu_millicores: self.cpu_millicores,
            memory_bytes: self.memory_bytes,
            disk_bytes: self.disk_bytes,
        }
    }

    pub(crate) fn edit(
        &mut self,
        recommended: &Contribution,
        cpu: Limit,
        memory: Limit,
        storage: Limit,
    ) -> Result<(), String> {
        for (name, limit) in [("CPU", cpu), ("Memory", memory), ("Storage", storage)] {
            if matches!(limit, Limit::At(0)) {
                return Err(format!("{name} must be greater than zero."));
            }
        }
        for (field, limit, max, persist_recommended) in [
            (
                &mut self.cpu_millicores,
                cpu,
                recommended.cpu_millicores,
                false,
            ),
            (
                &mut self.memory_bytes,
                memory,
                recommended.memory_bytes,
                false,
            ),
            (&mut self.disk_bytes, storage, recommended.disk_bytes, true),
        ] {
            *field = match limit {
                Limit::Keep => continue,
                Limit::Recommended if persist_recommended => {
                    let Some(value) = max.filter(|n| *n > 0) else {
                        return Err("Could not measure a storage recommendation.".into());
                    };
                    Some(value)
                }
                Limit::Recommended => None,
                Limit::At(value) if max.max(*field).is_some_and(|max| value <= max) => Some(value),
                Limit::At(_) => {
                    return Err("That limit is too high. Check the peer’s current limits and recommendations.".into());
                }
            };
        }
        Ok(())
    }

    pub fn after_storing(mut self, bytes: u64) -> Self {
        self.disk_bytes = self.disk_bytes.map(|cap| cap.saturating_sub(bytes));
        self
    }

    fn share_of(&self, available: Option<u64>) -> u64 {
        self.memory_bytes
            .unwrap_or(u64::MAX)
            .min(available.map_or(u64::MAX, |n| n / 2))
    }

    pub fn memory_allowance(&self) -> u64 {
        self.share_of(memory())
    }

    pub fn fits_in_memory(&self, bytes: u64) -> bool {
        self.memory_allowance() >= bytes
    }

    pub fn space(&self, dir: &Path) -> Option<u64> {
        disk(dir).map(|bytes| (bytes / 2).min(self.disk_bytes.unwrap_or(u64::MAX)))
    }

    pub fn read(dir: &Path) -> Result<Self, String> {
        let path = dir.join("contribution.json");
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => {
                return Ok(Self::default());
            }
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        let limits: Self = serde_json::from_slice(&bytes)
            .map_err(|e| format!("invalid contribution settings in {}: {e}", path.display()))?;
        for (name, value) in [
            ("cpu_millicores", limits.cpu_millicores),
            ("memory_bytes", limits.memory_bytes),
        ] {
            if value == Some(0) {
                return Err(format!(
                    "{}: {name} must be greater than zero",
                    path.display()
                ));
            }
        }
        Ok(limits)
    }
}

#[derive(Clone)]
pub(crate) struct Settings {
    pub dir: std::path::PathBuf,
    storage_baseline: Option<u64>,
    failure: tokio::sync::watch::Sender<Option<String>>,
}

impl Settings {
    pub fn new(dir: &Path, storage_baseline: Option<u64>) -> Self {
        Self {
            dir: dir.to_owned(),
            storage_baseline,
            failure: tokio::sync::watch::Sender::new(None),
        }
    }

    pub fn storage_baseline(&self) -> Option<u64> {
        self.storage_baseline
    }

    pub fn read(&self) -> anyhow::Result<Limits> {
        Limits::read(&self.dir)
            .inspect_err(|error| {
                self.failure.send_replace(Some(error.clone()));
            })
            .map_err(anyhow::Error::msg)
    }

    pub fn write_limits(&self) -> anyhow::Result<Limits> {
        let mut limits = self.read()?;
        if limits.disk_bytes.is_none() {
            limits.disk_bytes = self.storage_baseline;
        }
        Ok(limits)
    }

    pub async fn failed(&self) -> String {
        let mut failures = self.failure.subscribe();
        failures
            .wait_for(Option::is_some)
            .await
            .unwrap()
            .clone()
            .unwrap()
    }
}

fn round_storage(bytes: u64) -> u64 {
    const GIB: u64 = 1 << 30;
    if bytes >= GIB {
        bytes / GIB * GIB
    } else {
        bytes
    }
}

fn disk_size(dir: &Path) -> Option<u64> {
    let v = rustix::fs::statvfs(dir).ok()?;
    v.f_blocks.checked_mul(v.f_frsize)
}

pub(crate) struct Capacity {
    cpu: Option<u64>,
    memory: Option<u64>,
    disk: Option<u64>,
    disk_total: Option<u64>,
}

impl Capacity {
    #[cfg(test)]
    pub fn controlled(cpu: u64, memory: u64) -> Self {
        Self {
            cpu: Some(cpu),
            memory: Some(memory),
            disk: Some(4 << 30),
            disk_total: Some(8 << 30),
        }
    }

    pub fn measure(dir: &Path) -> Self {
        Self {
            cpu: available_parallelism().ok().map(|n| n.get() as u64 * 1000),
            memory: memory(),
            disk: disk(dir),
            disk_total: disk_size(dir),
        }
    }

    pub(crate) fn storage_recommendation(&self, stored_bytes: u64) -> Option<u64> {
        self.disk
            .map(|available| round_storage(available.saturating_add(stored_bytes) / 2))
    }

    pub(crate) fn recommended(&self, stored_bytes: u64) -> Contribution {
        Contribution {
            cpu_millicores: self.cpu.map(|n| n / 2),
            memory_bytes: self.memory.map(|n| n / 2),
            disk_bytes: self.storage_recommendation(stored_bytes),
            inbound_bytes_per_second: None,
            outbound_bytes_per_second: None,
            ip_country: None,
        }
    }

    pub fn check(&self, contribution: &Contribution) -> Result<(), String> {
        for (name, available, offered, least) in [
            ("CPU", self.cpu, contribution.cpu_millicores, 1),
            ("memory", self.memory, contribution.memory_bytes, 1),
            ("storage", self.disk, contribution.disk_bytes, 0),
        ] {
            if available.is_none_or(|n| n / 2 == 0) || offered.is_none_or(|n| n < least) {
                return Err(format!(
                    "cannot measure enough {name} for a positive contribution"
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn readings(&self) -> (Amounts, Amounts) {
        let (cpu_millicores, idle, memory_bytes) = owc_query::resources::host();
        (
            Amounts {
                cpu_millicores,
                memory_bytes,
                disk_bytes: self.disk_total,
            },
            Amounts {
                cpu_millicores: idle.zip(self.cpu).map(|(idle, allowed)| idle.min(allowed)),
                memory_bytes: self.memory,
                disk_bytes: self.disk,
            },
        )
    }

    pub fn contribution(
        &self,
        limits: &Limits,
        storage_baseline: Option<u64>,
        ip_country: Option<String>,
    ) -> Contribution {
        fn share(available: Option<u64>, cap: Option<u64>) -> Option<u64> {
            available.map(|n| (n / 2).min(cap.unwrap_or(u64::MAX)))
        }
        let disk_bytes = limits.disk_bytes.or(storage_baseline);
        Contribution {
            cpu_millicores: share(self.cpu, limits.cpu_millicores),
            memory_bytes: share(self.memory, limits.memory_bytes),
            disk_bytes,
            inbound_bytes_per_second: None,
            outbound_bytes_per_second: None,
            ip_country,
        }
    }
}

pub(crate) fn country(addr: &EndpointAddr) -> Option<String> {
    country_from(include_bytes!("../dbip-country-lite.mmdb"), addr)
}

fn country_from(data: &[u8], addr: &EndpointAddr) -> Option<String> {
    let db = Reader::from_source(data).ok()?;
    agreed_country(addr, |ip| {
        let record = db.lookup(ip).ok()?.decode::<geoip2::Country>().ok()??;
        Some(record.country.iso_code?.to_string())
    })
}

pub(crate) fn public_addresses(addr: &EndpointAddr) -> impl Iterator<Item = IpAddr> {
    addr.ip_addrs()
        .map(|addr| addr.ip().to_canonical())
        .filter(|ip| is_public(*ip))
}

pub(crate) fn is_country(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase()) && code != "ZZ"
}

fn agreed_country(
    addr: &EndpointAddr,
    lookup: impl Fn(IpAddr) -> Option<String>,
) -> Option<String> {
    let mut found = None;
    for ip in public_addresses(addr) {
        let code = lookup(ip)?;
        if !is_country(&code) || found.as_ref().is_some_and(|old| old != &code) {
            return None;
        }
        found = Some(code);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_must_allow_a_positive_share_of_each_resource() {
        for value in [None, Some(0), Some(1)] {
            for name in ["CPU", "memory", "storage"] {
                let mut capacity = Capacity::controlled(1000, 1024);
                match name {
                    "CPU" => capacity.cpu = value,
                    "memory" => capacity.memory = value,
                    _ => capacity.disk = value,
                }
                let contribution = capacity.contribution(
                    &Limits::default(),
                    capacity.storage_recommendation(0),
                    None,
                );
                assert!(capacity.check(&contribution).unwrap_err().contains(name));
            }
        }
    }

    #[test]
    fn lowering_a_saved_limit_can_exceed_the_recommendation_and_storage_stays_total() {
        let gib = 1 << 30;
        let capacity = Capacity {
            cpu: Some(4000),
            memory: Some(4 * gib),
            disk: Some(40 * gib),
            disk_total: Some(200 * gib),
        };
        let mut limits = Limits {
            memory_bytes: Some(3 * gib),
            disk_bytes: Some(60 * gib),
            ..Limits::default()
        };
        let stored = 50 * gib;
        let recommended = capacity.recommended(stored);
        assert_eq!(recommended.disk_bytes, Some(45 * gib));
        let edit = |limits: &mut Limits, memory, disk| {
            limits.edit(&recommended, Limit::Keep, memory, disk)
        };
        edit(&mut limits, Limit::At(5 * gib / 2), Limit::At(55 * gib)).unwrap();
        assert_eq!(limits.memory_bytes, Some(5 * gib / 2));
        assert_eq!(limits.disk_bytes, Some(55 * gib));
        let actual = capacity.contribution(&limits, capacity.storage_recommendation(stored), None);
        assert_eq!(actual.memory_bytes, Some(2 * gib));
        assert_eq!(actual.disk_bytes, Some(55 * gib));
        assert!(edit(&mut limits, Limit::At(3 * gib), Limit::Keep).is_err());
        assert!(edit(&mut limits, Limit::Keep, Limit::At(55 * gib + 1)).is_err());
    }

    #[test]
    fn recommended_storage_rounds_to_whole_gib_when_at_least_one_gib() {
        let gib = 1 << 30;
        assert_eq!(round_storage(0), 0);
        assert_eq!(round_storage(1), 1);
        assert_eq!(round_storage(gib - 1), gib - 1);
        assert_eq!(round_storage(gib), gib);
        assert_eq!(round_storage(69 * gib + (500 << 20)), 69 * gib);
        let dir = tempfile::tempdir().unwrap();
        let disk_bytes = Limits::recommended(dir.path()).disk_bytes.unwrap();
        if disk_bytes >= gib {
            assert_eq!(disk_bytes % gib, 0);
        }
    }

    #[test]
    fn storage_edit_ceiling_stays_constant_as_data_is_stored_and_restore_persists_storage() {
        let gib = 1 << 30;
        let capacity = Capacity {
            cpu: Some(4000),
            memory: Some(4 * gib),
            disk: Some(40 * gib),
            disk_total: Some(200 * gib),
        };
        let stored = 50 * gib;
        let recommended = capacity.recommended(stored);
        let mut limits = Limits {
            disk_bytes: Some(30 * gib),
            ..Limits::default()
        };
        assert!(
            limits
                .edit(
                    &recommended,
                    Limit::Keep,
                    Limit::Keep,
                    Limit::At(45 * gib + 1)
                )
                .is_err()
        );
        limits
            .edit(&recommended, Limit::Keep, Limit::Keep, Limit::At(45 * gib))
            .unwrap();
        assert_eq!(limits.disk_bytes, Some(45 * gib));
        limits
            .edit(&recommended, Limit::Keep, Limit::Keep, Limit::Recommended)
            .unwrap();
        assert_eq!(limits.disk_bytes, Some(45 * gib));
    }

    #[test]
    fn persisted_disk_bytes_is_reported_unchanged_while_cpu_and_memory_stay_capped() {
        let capacity = Capacity {
            cpu: Some(8000),
            memory: Some(16 << 30),
            disk: Some(300 << 30),
            disk_total: Some(640 << 30),
        };
        let baseline = capacity.storage_recommendation(0);
        let default = capacity.contribution(&Limits::default(), baseline, Some("FI".into()));
        assert_eq!(default.cpu_millicores, Some(4000));
        assert_eq!(default.memory_bytes, Some(8 << 30));
        assert_eq!(default.disk_bytes, Some(150 << 30));
        assert_eq!(default.ip_country.as_deref(), Some("FI"));
        let limits = serde_json::from_str(
            r#"{"cpu_millicores":500,"memory_bytes":1,"disk_bytes":999999999999}"#,
        )
        .unwrap();
        assert_eq!(
            capacity.contribution(&limits, baseline, None),
            Contribution {
                cpu_millicores: Some(500),
                memory_bytes: Some(1),
                disk_bytes: Some(999_999_999_999),
                ..Default::default()
            }
        );
        let high = serde_json::from_str(
            r#"{"cpu_millicores":999999,"memory_bytes":999999999999,"disk_bytes":999999999999}"#,
        )
        .unwrap();
        assert_eq!(
            capacity.contribution(&high, baseline, None),
            Contribution {
                cpu_millicores: Some(4000),
                memory_bytes: Some(8 << 30),
                disk_bytes: Some(999_999_999_999),
                ..Default::default()
            }
        );
    }

    #[test]
    fn country_needs_agreeing_public_direct_addresses() {
        let relay = EndpointAddr::new(iroh::SecretKey::generate().public())
            .with_relay_url("https://relay.example.org".parse().unwrap())
            .with_ip_addr("192.168.1.5:1234".parse().unwrap());
        assert_eq!(agreed_country(&relay, |_| panic!()), None);
        let direct = relay.with_ip_addr("8.8.8.8:1234".parse().unwrap());
        assert_eq!(country_from(&[], &direct), None);
        assert!(country(&direct).is_some());
        assert_eq!(agreed_country(&direct, |_| None), None);
        for unknown in ["ZZ", "fi", "FIN", ""] {
            let country = agreed_country(&direct, |_| Some(unknown.into()));
            assert_eq!(country, None, "{unknown}");
        }
        assert_eq!(
            agreed_country(&direct, |_| Some("FI".into())).as_deref(),
            Some("FI")
        );
        let mapped = EndpointAddr::new(iroh::SecretKey::generate().public())
            .with_ip_addr("[::ffff:8.8.8.8]:1234".parse().unwrap());
        assert_eq!(country(&mapped), country(&direct));
        let changed = direct.with_ip_addr("1.1.1.1:1234".parse().unwrap());
        assert_eq!(
            agreed_country(&changed, |ip| Some(
                if ip.to_string() == "8.8.8.8" {
                    "FI"
                } else {
                    "SE"
                }
                .into()
            )),
            None
        );
        assert_eq!(
            agreed_country(&changed, |_| Some("SE".into())).as_deref(),
            Some("SE")
        );
    }
}
