use std::fs;
use std::net::IpAddr;
use std::path::Path;
use std::thread::available_parallelism;

use iroh::EndpointAddr;
use isocountry::CountryCode;
use maxminddb::{Reader, geoip2};
use owc_control::{
    Contribution,
    fleet::{Amounts, Limit},
};
use owc_fetcher::address::is_public;
pub(crate) use owc_query::resources::disk;
use owc_query::resources::memory;
use serde::{Deserialize, Serialize};

const VERSION: u8 = 1;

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
        Capacity::measure(dir).contribution(&Self::default(), None)
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        if *self != Self::default() {
            owc_keys::save_private(&dir.join("contribution.json"), &serde_json::to_vec(self)?)?;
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
        stored_bytes: u64,
        cpu: Limit,
        memory: Limit,
        storage: Limit,
    ) -> Result<(), String> {
        for (name, limit) in [("CPU", cpu), ("Memory", memory), ("Storage", storage)] {
            if matches!(limit, Limit::At(0)) {
                return Err(format!("{name} must be greater than zero."));
            }
        }
        for (field, limit, max) in [
            (&mut self.cpu_millicores, cpu, recommended.cpu_millicores),
            (&mut self.memory_bytes, memory, recommended.memory_bytes),
            (
                &mut self.disk_bytes,
                storage,
                recommended
                    .disk_bytes
                    .map(|n| n.saturating_add(stored_bytes)),
            ),
        ] {
            *field = match limit {
                Limit::Keep => continue,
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

    pub(crate) fn storage_offered(&self, dir: &Path) -> Option<u64> {
        disk_size(dir).map(|bytes| (bytes / 2).min(self.disk_bytes.unwrap_or(u64::MAX)))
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
            ("disk_bytes", limits.disk_bytes),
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
    failure: tokio::sync::watch::Sender<Option<String>>,
}

impl Settings {
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            failure: tokio::sync::watch::Sender::new(None),
        }
    }

    pub fn read(&self) -> anyhow::Result<Limits> {
        Limits::read(&self.dir)
            .inspect_err(|error| {
                self.failure.send_replace(Some(error.clone()));
            })
            .map_err(anyhow::Error::msg)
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

fn disk_size(dir: &Path) -> Option<u64> {
    let v = rustix::fs::statvfs(dir).ok()?;
    v.f_blocks.checked_mul(v.f_frsize)
}

pub(crate) struct Capacity {
    cpu: Option<u64>,
    memory: Option<u64>,
    disk: Option<u64>,
}

impl Capacity {
    #[cfg(test)]
    pub fn controlled(cpu: u64, memory: u64) -> Self {
        Self {
            cpu: Some(cpu),
            memory: Some(memory),
            disk: Some(4 << 30),
        }
    }

    pub fn measure(dir: &Path) -> Self {
        Self {
            cpu: available_parallelism().ok().map(|n| n.get() as u64 * 1000),
            memory: memory(),
            disk: disk(dir),
        }
    }

    pub fn check(&self) -> Result<(), String> {
        for (name, available) in [
            ("CPU", self.cpu),
            ("memory", self.memory),
            ("storage", self.disk),
        ] {
            if available.is_none_or(|n| n / 2 == 0) {
                return Err(format!(
                    "cannot measure enough {name} for a positive contribution"
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn readings(&self, dir: &Path) -> (Amounts, Amounts) {
        let (cpu_millicores, idle, memory_bytes) = owc_query::resources::host();
        let disk_bytes = disk_size(dir);
        (
            Amounts {
                cpu_millicores,
                memory_bytes,
                disk_bytes,
            },
            Amounts {
                cpu_millicores: idle.zip(self.cpu).map(|(idle, allowed)| idle.min(allowed)),
                memory_bytes: self.memory,
                disk_bytes: self.disk,
            },
        )
    }

    pub fn contribution(&self, limits: &Limits, ip_country: Option<String>) -> Contribution {
        fn share(available: Option<u64>, cap: Option<u64>) -> Option<u64> {
            available.map(|n| (n / 2).min(cap.unwrap_or(u64::MAX)))
        }
        Contribution {
            cpu_millicores: share(self.cpu, limits.cpu_millicores),
            memory_bytes: share(self.memory, limits.memory_bytes),
            disk_bytes: share(self.disk, limits.disk_bytes),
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

fn agreed_country(
    addr: &EndpointAddr,
    lookup: impl Fn(IpAddr) -> Option<String>,
) -> Option<String> {
    let mut found = None;
    for ip in addr
        .ip_addrs()
        .map(|addr| addr.ip())
        .filter(|ip| is_public(*ip))
    {
        let code = lookup(ip)?;
        if CountryCode::for_alpha2(&code).is_err() || found.as_ref().is_some_and(|old| old != &code)
        {
            return None;
        }
        found = Some(code);
    }
    found
}

pub(crate) fn digest(contribution: &Contribution) -> u64 {
    u64::from_le_bytes(
        blake3::hash(&encode(contribution)).as_bytes()[..8]
            .try_into()
            .unwrap(),
    )
}

pub(crate) fn encode(contribution: &Contribution) -> Vec<u8> {
    minicbor::to_vec((VERSION, contribution)).unwrap()
}

pub(crate) fn decode(bytes: &[u8]) -> Option<Contribution> {
    if bytes.len() > 256 {
        return None;
    }
    let (VERSION, contribution): (u8, Contribution) = minicbor::decode(bytes).ok()? else {
        return None;
    };
    (contribution
        .ip_country
        .as_ref()
        .is_none_or(|c| CountryCode::for_alpha2(c).is_ok())
        && bytes == encode(&contribution))
    .then_some(contribution)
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
                assert!(capacity.check().unwrap_err().contains(name));
            }
        }
    }

    #[test]
    fn lowering_a_saved_limit_can_exceed_the_recommendation_and_storage_includes_existing_data() {
        let gib = 1 << 30;
        let capacity = Capacity {
            cpu: Some(4000),
            memory: Some(4 * gib),
            disk: Some(40 * gib),
        };
        let mut limits = Limits {
            memory_bytes: Some(3 * gib),
            ..Limits::default()
        };
        let stored = 50 * gib;
        let recommended = capacity.contribution(&Limits::default(), None);
        let edit = |limits: &mut Limits, memory, disk| {
            limits.edit(&recommended, stored, Limit::Keep, memory, disk)
        };
        edit(&mut limits, Limit::At(5 * gib / 2), Limit::At(60 * gib)).unwrap();
        assert_eq!(limits.memory_bytes, Some(5 * gib / 2));
        let actual = capacity.contribution(&limits.clone().after_storing(stored), None);
        assert_eq!(actual.memory_bytes, Some(2 * gib));
        assert_eq!(actual.disk_bytes, Some(10 * gib));
        assert!(edit(&mut limits, Limit::At(3 * gib), Limit::Keep).is_err());
        assert!(edit(&mut limits, Limit::Keep, Limit::At(70 * gib + 1)).is_err());
    }

    #[test]
    fn only_the_limited_share_and_known_country_go_on_the_wire() {
        let capacity = Capacity {
            cpu: Some(8000),
            memory: Some(16 << 30),
            disk: Some(640 << 30),
        };
        let default = capacity.contribution(&Limits::default(), Some("FI".into()));
        assert_eq!(default.cpu_millicores, Some(4000));
        assert_eq!(default.memory_bytes, Some(8 << 30));
        assert_eq!(default.disk_bytes, Some(320 << 30));
        let bytes = encode(&default);
        println!("4000 millicores, 8 GiB, 320 GiB, FI: {} bytes", bytes.len());
        assert_eq!(decode(&bytes), Some(default));
        let limits = serde_json::from_str(
            r#"{"cpu_millicores":500,"memory_bytes":1,"disk_bytes":999999999999}"#,
        )
        .unwrap();
        let mut contribution = capacity.contribution(&limits, None);
        assert_eq!(
            decode(&encode(&contribution)),
            Some(Contribution {
                cpu_millicores: Some(500),
                memory_bytes: Some(1),
                disk_bytes: Some(320 << 30),
                ..Default::default()
            })
        );
        for invalid in ["fi", "XX", "1.2.3.4"] {
            contribution.ip_country = Some(invalid.into());
            assert!(decode(&encode(&contribution)).is_none());
        }
        assert!(decode(&minicbor::to_vec((2, Contribution::default())).unwrap()).is_none());
        assert!(decode(&[bytes, vec![1]].concat()).is_none());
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
        assert_eq!(
            agreed_country(&direct, |_| Some("FI".into())).as_deref(),
            Some("FI")
        );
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
