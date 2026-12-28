use std::fs;
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, atomic::AtomicU64};
use std::thread::available_parallelism;

use iroh::EndpointAddr;
use maxminddb::{Reader, geoip2};
use owc_control::{
    Contribution,
    fleet::{Amounts, Limit},
};
use owc_fetcher::address::is_public;
use owc_sql::resources::{self, Memory, memory};
use serde::{Deserialize, Serialize};

use crate::display::{format_bytes, format_cpu_millicores};

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, clap::Args)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..), help = "The CPU to offer (1,000 millicores per core), up to all of it. Half by default")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_millicores: Option<u64>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..), help = "The memory to offer in bytes, up to all of it. Half of what is free by default")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..), help = "The storage to offer in bytes, up to all the free space. Half of it by default")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_bytes: Option<u64>,
}

impl Limits {
    pub fn recommended(data: &Path) -> Contribution {
        Capacity::near(data).recommended(0)
    }

    pub fn maximum(data: &Path) -> Amounts {
        Capacity::near(data).maximum(0)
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

    pub fn check(&self, maximum: &Amounts, saved: &Self) -> Result<(), String> {
        for (name, value, saved, max, format) in [
            (
                "CPU",
                self.cpu_millicores,
                saved.cpu_millicores,
                maximum.cpu_millicores,
                format_cpu_millicores as fn(u64) -> String,
            ),
            (
                "Memory",
                self.memory_bytes,
                saved.memory_bytes,
                maximum.memory_bytes,
                |n| format!("{} ({n} bytes)", format_bytes(n)),
            ),
            (
                "Storage",
                self.disk_bytes,
                saved.disk_bytes,
                maximum.disk_bytes,
                |n| format!("{} ({n} bytes)", format_bytes(n)),
            ),
        ] {
            if value <= saved {
                continue;
            }
            let Some(max) = max else {
                return Err(format!("{name} could not be measured on this computer."));
            };
            if value > Some(max) {
                return Err(format!(
                    "{name} can be at most {} on this computer.",
                    format(max)
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn edit(
        &mut self,
        recommended_storage: Option<u64>,
        maximum: &Amounts,
        cpu: Limit,
        memory: Limit,
        storage: Limit,
    ) -> Result<(), String> {
        let mut next = self.clone();
        for (name, field, limit) in [
            ("CPU", &mut next.cpu_millicores, cpu),
            ("Memory", &mut next.memory_bytes, memory),
            ("Storage", &mut next.disk_bytes, storage),
        ] {
            *field = match limit {
                Limit::Keep => continue,
                Limit::Recommended if name == "Storage" => Some(
                    recommended_storage
                        .filter(|n| *n > 0)
                        .ok_or("Could not measure a storage recommendation.")?,
                ),
                Limit::Recommended => None,
                Limit::At(0) => return Err(format!("{name} must be greater than zero.")),
                Limit::At(value) => Some(value),
            };
        }
        next.check(maximum, self)?;
        *self = next;
        Ok(())
    }

    pub fn after_storing(mut self, bytes: u64) -> Self {
        self.disk_bytes = self.disk_bytes.map(|cap| cap.saturating_sub(bytes));
        self
    }

    pub fn memory_allowance(&self) -> u64 {
        offered(memory().map(|m| m.available), self.memory_bytes)
            .or(self.memory_bytes)
            .unwrap_or(u64::MAX)
    }

    pub fn fits_in_memory(&self, bytes: u64) -> bool {
        self.memory_allowance() >= bytes
    }

    pub fn space(&self, dir: &Path, promised: u64) -> Option<u64> {
        disk(dir).map(|free| {
            free.saturating_sub(promised)
                .min(self.disk_bytes.unwrap_or(u64::MAX))
        })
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
    pub promised: Arc<AtomicU64>,
    failure: tokio::sync::watch::Sender<Option<String>>,
}

impl Settings {
    pub fn new(dir: &Path, storage_baseline: Option<u64>) -> Self {
        Self {
            dir: dir.to_owned(),
            storage_baseline,
            promised: Arc::default(),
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

fn offered(available: Option<u64>, saved: Option<u64>) -> Option<u64> {
    available.map(|n| saved.map_or(n / 2, |saved| saved.min(n)))
}

const KEPT_FREE: u64 = 256 << 20;
const LEAST_TO_STORE: u64 = 1 << 20;

pub(crate) fn disk(dir: &Path) -> Option<u64> {
    resources::disk(dir).map(usable)
}

fn usable(free: u64) -> u64 {
    match free.saturating_sub(KEPT_FREE) {
        ..LEAST_TO_STORE => 0,
        usable => usable,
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
    memory: Option<Memory>,
    disk: Option<u64>,
    disk_total: Option<u64>,
}

impl Capacity {
    #[cfg(test)]
    pub fn controlled(cpu: u64, memory: u64) -> Self {
        Self {
            cpu: Some(cpu),
            memory: Some(Memory {
                available: memory,
                total: memory,
            }),
            disk: Some(4 << 30),
            disk_total: Some(8 << 30),
        }
    }

    fn near(data: &Path) -> Self {
        let dir = data.ancestors().find(|p| p.exists());
        Self::measure(dir.unwrap_or(Path::new(".")))
    }

    fn free_memory(&self) -> Option<u64> {
        self.memory.map(|memory| memory.available)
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
            cpu_millicores: offered(self.cpu, None),
            memory_bytes: offered(self.free_memory(), None),
            disk_bytes: self.storage_recommendation(stored_bytes),
            inbound_bytes_per_second: None,
            outbound_bytes_per_second: None,
            ip_country: None,
        }
    }

    pub(crate) fn maximum(&self, stored_bytes: u64) -> Amounts {
        Amounts {
            cpu_millicores: self.cpu,
            memory_bytes: self.memory.map(|memory| memory.total),
            disk_bytes: self.disk.map(|free| free.saturating_add(stored_bytes)),
        }
    }

    pub fn check(&self, contribution: &Contribution) -> Result<(), String> {
        for (name, available, offered) in [
            ("CPU", self.cpu, contribution.cpu_millicores),
            ("memory", self.free_memory(), contribution.memory_bytes),
            ("storage", self.disk, contribution.disk_bytes),
        ] {
            if available.is_none() || offered.is_none_or(|n| n == 0) {
                return Err(format!(
                    "cannot measure enough {name} for a positive contribution"
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn readings(&self) -> (Amounts, Amounts) {
        let idle = owc_sql::resources::idle_cpu();
        (
            Amounts {
                disk_bytes: self.disk_total,
                ..self.maximum(0)
            },
            Amounts {
                cpu_millicores: idle.zip(self.cpu).map(|(idle, allowed)| idle.min(allowed)),
                memory_bytes: self.free_memory(),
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
        Contribution {
            cpu_millicores: offered(self.cpu, limits.cpu_millicores),
            memory_bytes: offered(self.free_memory(), limits.memory_bytes),
            disk_bytes: limits.disk_bytes.or(storage_baseline),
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
                    "memory" => {
                        capacity.memory = value.map(|available| Memory {
                            available,
                            total: 1024,
                        });
                    }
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

    fn server() -> Capacity {
        Capacity {
            cpu: Some(4000),
            memory: Some(Memory {
                available: 4 << 30,
                total: 8 << 30,
            }),
            disk: Some(40 << 30),
            disk_total: Some(200 << 30),
        }
    }

    #[test]
    fn edits_go_up_to_the_whole_computer_and_a_saved_amount_above_it_can_be_lowered() {
        let gib = 1 << 30;
        let maximum = server().maximum(50 * gib);
        let edit = |limits: &mut Limits, cpu, memory, disk| {
            limits.edit(Some(45 * gib), &maximum, cpu, memory, disk)
        };
        let mut limits = Limits::default();
        edit(
            &mut limits,
            Limit::At(4000),
            Limit::At(8 * gib),
            Limit::At(90 * gib),
        )
        .unwrap();
        let everything = limits.clone();
        for (cpu, memory, disk, message) in [
            (Limit::At(4001), Limit::Keep, Limit::Keep, "at most 4 cores"),
            (
                Limit::Keep,
                Limit::At(8 * gib + 1),
                Limit::Keep,
                "at most 8 GiB (8589934592 bytes)",
            ),
            (
                Limit::At(1),
                Limit::Keep,
                Limit::At(90 * gib + 1),
                "at most 90 GiB",
            ),
        ] {
            let error = edit(&mut limits, cpu, memory, disk).unwrap_err();
            assert!(error.contains(message), "{error}");
            assert!(limits == everything);
        }
        limits.disk_bytes = Some(120 * gib);
        edit(&mut limits, Limit::Keep, Limit::Keep, Limit::At(100 * gib)).unwrap();
        assert_eq!(limits.disk_bytes, Some(100 * gib));
        let restore = Limit::Recommended;
        edit(&mut limits, restore, restore, restore).unwrap();
        assert_eq!(limits.cpu_millicores, None);
        assert_eq!(limits.memory_bytes, None);
        assert_eq!(limits.disk_bytes, Some(45 * gib));
    }

    #[test]
    fn a_saved_disk_amount_is_not_halved_when_writing() {
        let dir = tempfile::tempdir().unwrap();
        let free = disk(dir.path()).unwrap();
        let limits = Limits {
            disk_bytes: Some(free / 4 * 3),
            ..Limits::default()
        };
        assert_eq!(limits.space(dir.path(), 0), Some(free / 4 * 3));
        let limits = Limits {
            disk_bytes: Some(u64::MAX),
            ..Limits::default()
        };
        assert!(limits.space(dir.path(), 0).unwrap() <= disk_size(dir.path()).unwrap());
    }

    #[test]
    fn the_last_free_space_is_kept_for_finishing_what_is_stored() {
        let mib = 1 << 20;
        for (free, left) in [
            (0, 0),
            (256 * mib, 0),
            (257 * mib - 1, 0),
            (257 * mib, mib),
            (1024 * mib, 768 * mib),
        ] {
            assert_eq!(usable(free), left);
        }
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Limits::default().space(dir.path(), u64::MAX), Some(0));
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
    fn half_is_offered_until_an_amount_is_saved_and_never_more_than_is_free() {
        let gib = 1 << 30;
        let baseline = server().storage_recommendation(0);
        let default = server().contribution(&Limits::default(), baseline, Some("FI".into()));
        assert_eq!(default.cpu_millicores, Some(2000));
        assert_eq!(default.memory_bytes, Some(2 * gib));
        assert_eq!(default.disk_bytes, Some(20 * gib));
        assert_eq!(default.ip_country.as_deref(), Some("FI"));
        for (saved, offered) in [
            ((500, 1), (500, 1)),
            ((3000, 3 * gib), (3000, 3 * gib)),
            ((4000, 8 * gib), (4000, 4 * gib)),
        ] {
            let limits = Limits {
                cpu_millicores: Some(saved.0),
                memory_bytes: Some(saved.1),
                disk_bytes: Some(39 * gib),
            };
            let contribution = server().contribution(&limits, baseline, None);
            assert_eq!(contribution.cpu_millicores, Some(offered.0));
            assert_eq!(contribution.memory_bytes, Some(offered.1));
            assert_eq!(contribution.disk_bytes, Some(39 * gib));
        }
    }

    #[test]
    fn a_full_disk_does_not_stop_a_peer_with_saved_storage_from_starting() {
        let capacity = Capacity {
            disk: Some(0),
            ..server()
        };
        let limits = Limits {
            disk_bytes: Some(20 << 30),
            ..Limits::default()
        };
        let offered = capacity.contribution(&limits, capacity.storage_recommendation(0), None);
        capacity.check(&offered).unwrap();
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
