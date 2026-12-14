use std::fs;
use std::net::IpAddr;
use std::path::Path;
use std::thread::available_parallelism;

use iroh::EndpointAddr;
use isocountry::CountryCode;
use maxminddb::{Reader, geoip2};
use owc_control::Offer;
use owc_fetcher::address::is_public;
use rustix::process::{Resource, getrlimit};
use serde::Deserialize;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

const ROLES: [&str; 5] = [
    "compute:crawl",
    "compute:sql",
    "compute:parse",
    "storage:archive",
    "storage:index",
];
const VERSION: u8 = 1;

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Limits {
    offered_roles: Option<Vec<String>>,
    cpu_millicores: Option<u64>,
    memory_bytes: Option<u64>,
    disk_bytes: Option<u64>,
}

fn valid_roles(roles: &[String]) -> bool {
    roles.len() <= ROLES.len()
        && roles
            .iter()
            .enumerate()
            .all(|(i, role)| ROLES.contains(&role.as_str()) && !roles[..i].contains(role))
}

impl Limits {
    pub fn after_storing(mut self, bytes: u64) -> Self {
        self.disk_bytes = self.disk_bytes.map(|cap| cap.saturating_sub(bytes));
        self
    }

    pub fn allows(&self, role: &str) -> bool {
        self.offered_roles
            .as_ref()
            .is_none_or(|roles| roles.iter().any(|s| s == role))
    }

    pub fn fits_in_memory(&self, bytes: u64) -> bool {
        self.memory_bytes.is_none_or(|n| n >= bytes) && memory().is_none_or(|n| n / 2 >= bytes)
    }

    pub fn space(&self, dir: &Path) -> Option<u64> {
        disk(dir).map(|bytes| (bytes / 2).min(self.disk_bytes.unwrap_or(u64::MAX)))
    }

    pub fn read(dir: &Path) -> Result<Self, String> {
        let path = dir.join("offer.json");
        let invalid = || format!("cannot read valid offer limits from {}", path.display());
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(_) => return Err(invalid()),
        };
        let limits: Self = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if limits
            .offered_roles
            .as_deref()
            .is_some_and(|roles| !valid_roles(roles))
        {
            return Err(invalid());
        }
        Ok(limits)
    }
}

pub(crate) struct Capacity {
    cpu: Option<u64>,
    memory: Option<u64>,
    disk: Option<u64>,
}

fn memory() -> Option<u64> {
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

pub(crate) fn disk(dir: &Path) -> Option<u64> {
    rustix::fs::statvfs(dir)
        .ok()
        .map(|v| v.f_bavail.saturating_mul(v.f_frsize))
}

impl Capacity {
    pub fn measure(dir: &Path) -> Self {
        Self {
            cpu: available_parallelism().ok().map(|n| n.get() as u64 * 1000),
            memory: memory(),
            disk: disk(dir),
        }
    }

    pub fn offer(&self, limits: &Limits, ip_country: Option<String>) -> Offer {
        fn share(available: Option<u64>, cap: Option<u64>) -> Option<u64> {
            available.map(|n| (n / 2).min(cap.unwrap_or(u64::MAX)))
        }
        Offer {
            offered_roles: limits
                .offered_roles
                .clone()
                .unwrap_or_else(|| ROLES.map(String::from).into()),
            cpu_millicores: share(self.cpu, limits.cpu_millicores),
            memory_bytes: share(self.memory, limits.memory_bytes),
            disk_bytes: share(self.disk, limits.disk_bytes),
            inbound_bytes_per_second: None,
            outbound_bytes_per_second: None,
            ip_country,
        }
    }
}

pub(crate) fn country(dir: &Path, addr: &EndpointAddr) -> Option<String> {
    let db = Reader::open_readfile(dir.join("dbip-country-lite.mmdb")).ok()?;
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

pub(crate) fn encode(offer: &Offer) -> Vec<u8> {
    minicbor::to_vec((VERSION, offer)).unwrap()
}

pub(crate) fn decode(bytes: &[u8]) -> Option<Offer> {
    if bytes.len() > 256 {
        return None;
    }
    let (VERSION, offer): (u8, Offer) = minicbor::decode(bytes).ok()? else {
        return None;
    };
    (valid_roles(&offer.offered_roles)
        && offer
            .ip_country
            .as_ref()
            .is_none_or(|c| CountryCode::for_alpha2(c).is_ok())
        && bytes == encode(&offer))
    .then_some(offer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_limited_share_and_known_country_go_on_the_wire() {
        let capacity = Capacity {
            cpu: Some(8000),
            memory: Some(16 << 30),
            disk: Some(640 << 30),
        };
        let default = capacity.offer(&Limits::default(), Some("FI".into()));
        assert_eq!(default.offered_roles, ROLES);
        assert_eq!(default.cpu_millicores, Some(4000));
        assert_eq!(default.memory_bytes, Some(8 << 30));
        assert_eq!(default.disk_bytes, Some(320 << 30));
        let bytes = encode(&default);
        println!(
            "five roles, 4000 millicores, 8 GiB, 320 GiB, FI: {} bytes",
            bytes.len()
        );
        assert_eq!(decode(&bytes), Some(default));
        let limits = serde_json::from_str(r#"{"offered_roles":["compute:sql"],"cpu_millicores":500,"memory_bytes":0,"disk_bytes":999999999999}"#).unwrap();
        let mut offer = capacity.offer(&limits, None);
        assert_eq!(
            decode(&encode(&offer)),
            Some(Offer {
                offered_roles: vec!["compute:sql".into()],
                cpu_millicores: Some(500),
                memory_bytes: Some(0),
                disk_bytes: Some(320 << 30),
                ..Default::default()
            })
        );
        for invalid in ["fi", "XX", "1.2.3.4"] {
            offer.ip_country = Some(invalid.into());
            assert!(decode(&encode(&offer)).is_none());
        }
        offer.ip_country = None;
        offer.offered_roles.push("compute:sql".into());
        assert!(decode(&encode(&offer)).is_none());
        offer.offered_roles = vec!["routing".into()];
        assert!(decode(&encode(&offer)).is_none());
        assert!(decode(&minicbor::to_vec((2, Offer::default())).unwrap()).is_none());
        assert!(decode(&[bytes, vec![1]].concat()).is_none());
    }

    #[test]
    fn country_needs_agreeing_public_direct_addresses() {
        let relay = EndpointAddr::new(iroh::SecretKey::generate().public())
            .with_relay_url("https://relay.example.org".parse().unwrap())
            .with_ip_addr("192.168.1.5:1234".parse().unwrap());
        assert_eq!(agreed_country(&relay, |_| panic!()), None);
        let direct = relay.with_ip_addr("8.8.8.8:1234".parse().unwrap());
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
