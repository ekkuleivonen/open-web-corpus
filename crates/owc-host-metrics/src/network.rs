use std::ffi::OsStr;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::time::Instant;

use netdev::interface::types::InterfaceType;
use sysinfo::Networks;

use crate::types::{DnsMode, LinkSpeedTier, LinkType};

#[derive(Debug, Clone)]
pub(crate) struct LocalNetworkSample {
    pub link_type: LinkType,
    pub link_speed_tier: LinkSpeedTier,
    pub has_private_ipv4: bool,
    pub has_local_ipv6: bool,
    pub dns_mode: DnsMode,
    pub metered_network: Option<bool>,
    pub tcp_out_segs_delta: Option<u64>,
    pub tcp_retrans_segs_delta: Option<u64>,
    pub network_busy_pct: Option<f64>,
    pub local_ipv4_addrs: Vec<Ipv4Addr>,
}

#[derive(Debug, Clone, Copy)]
struct TcpSnmpSnapshot {
    out_segs: u64,
    retrans_segs: u64,
}

pub(crate) struct NetworkCollector {
    networks: Option<Networks>,
    last_snmp: Option<TcpSnmpSnapshot>,
    last_sample_at: Option<Instant>,
}

impl NetworkCollector {
    pub(crate) fn new() -> Self {
        let networks = Networks::new_with_refreshed_list().ok();
        let last_snmp = read_linux_tcp_snmp();
        Self {
            networks,
            last_snmp,
            last_sample_at: None,
        }
    }

    pub(crate) fn sample(&mut self) -> LocalNetworkSample {
        let now = Instant::now();
        let elapsed_secs = self
            .last_sample_at
            .map(|prev| now.saturating_duration_since(prev).as_secs_f64())
            .unwrap_or(0.0);
        self.last_sample_at = Some(now);

        let interfaces = netdev::get_interfaces();
        let default_iface = netdev::get_default_interface().ok().or_else(|| {
            interfaces
                .iter()
                .find(|i| {
                    !matches!(i.if_type, InterfaceType::Loopback)
                        && (!i.ipv4.is_empty() || !i.ipv6.is_empty())
                })
                .cloned()
        });

        let mut has_private_ipv4 = false;
        let mut has_local_ipv6 = false;
        let mut local_ipv4_addrs = Vec::new();
        let mut dns_servers = Vec::new();

        for iface in &interfaces {
            if matches!(iface.if_type, InterfaceType::Loopback) {
                continue;
            }
            for net in &iface.ipv4 {
                let ip = net.addr();
                if !ip.is_loopback() && !ip.is_unspecified() {
                    local_ipv4_addrs.push(ip);
                    if is_private_or_cgnat_ipv4(ip) {
                        has_private_ipv4 = true;
                    }
                }
            }
            for net in &iface.ipv6 {
                let ip = net.addr();
                if is_routable_or_ula_ipv6(ip) {
                    has_local_ipv6 = true;
                }
            }
            for dns in &iface.dns_servers {
                dns_servers.push(*dns);
            }
        }

        let (link_type, link_speed_mbps, default_iface_name, dhcp_enabled) = match default_iface {
            Some(ref iface) => {
                let lt = classify_link_type(&iface.name, iface.if_type);
                let speed_mbps = detect_link_speed_mbps(iface);
                (
                    lt,
                    speed_mbps,
                    Some(iface.name.clone()),
                    iface.dhcp_v4_enabled,
                )
            }
            None => (LinkType::Unknown, None, None, None),
        };

        let link_speed_tier = classify_link_speed_tier(link_speed_mbps);
        let dns_mode = detect_dns_mode(&dns_servers, dhcp_enabled);
        let metered_network = detect_metered_network(link_type);

        let current_snmp = read_linux_tcp_snmp();
        let (tcp_out_segs_delta, tcp_retrans_segs_delta) = match (self.last_snmp, current_snmp) {
            (Some(prev), Some(curr)) => (
                Some(curr.out_segs.saturating_sub(prev.out_segs)),
                Some(curr.retrans_segs.saturating_sub(prev.retrans_segs)),
            ),
            _ => (None, None),
        };
        self.last_snmp = current_snmp;

        let network_busy_pct = self.measure_network_busy_pct(
            default_iface_name.as_deref(),
            link_speed_mbps,
            elapsed_secs,
        );

        LocalNetworkSample {
            link_type,
            link_speed_tier,
            has_private_ipv4,
            has_local_ipv6,
            dns_mode,
            metered_network,
            tcp_out_segs_delta,
            tcp_retrans_segs_delta,
            network_busy_pct,
            local_ipv4_addrs,
        }
    }

    fn measure_network_busy_pct(
        &mut self,
        default_iface_name: Option<&str>,
        link_speed_mbps: Option<f64>,
        elapsed_secs: f64,
    ) -> Option<f64> {
        let networks = self.networks.as_mut()?;
        networks.refresh(false);
        if elapsed_secs <= 0.1 {
            return None;
        }
        let mut total_bytes: u64 = 0;
        if let Some(target_name) = default_iface_name {
            if let Some(data) = networks.get(OsStr::new(target_name)) {
                total_bytes = data.received().saturating_add(data.transmitted());
            }
        } else {
            for (name, data) in networks.iter() {
                let name_str = name.to_string_lossy();
                if name_str != "lo" && !name_str.starts_with("lo") {
                    total_bytes = total_bytes
                        .saturating_add(data.received())
                        .saturating_add(data.transmitted());
                }
            }
        }
        let capacity_mbps = link_speed_mbps.unwrap_or(100.0).max(1.0);
        let observed_mbps = ((total_bytes as f64) * 8.0) / (elapsed_secs * 1_000_000.0);
        Some(((observed_mbps / capacity_mbps) * 100.0).clamp(0.0, 100.0))
    }
}

pub(crate) fn classify_link_speed_tier(speed_mbps: Option<f64>) -> LinkSpeedTier {
    let Some(mbps) = speed_mbps else {
        return LinkSpeedTier::Unknown;
    };
    if mbps < 10.0 {
        LinkSpeedTier::Under10Mbps
    } else if mbps < 100.0 {
        LinkSpeedTier::Mbps10To100
    } else if mbps < 1000.0 {
        LinkSpeedTier::Mbps100To1000
    } else if mbps < 10_000.0 {
        LinkSpeedTier::Gbps1To10
    } else {
        LinkSpeedTier::Over10Gbps
    }
}

fn classify_link_type(name: &str, if_type: InterfaceType) -> LinkType {
    match if_type {
        InterfaceType::Ethernet
        | InterfaceType::FastEthernetT
        | InterfaceType::FastEthernetFx
        | InterfaceType::GigabitEthernet
        | InterfaceType::Ethernet3Megabit => {
            if is_linux_wireless(name) {
                LinkType::Wifi
            } else {
                LinkType::Ethernet
            }
        }
        InterfaceType::Wireless80211 | InterfaceType::PeerToPeerWireless => LinkType::Wifi,
        InterfaceType::Wwan
        | InterfaceType::Wwanpp
        | InterfaceType::Wwanpp2
        | InterfaceType::Wman
        | InterfaceType::GenericModem => LinkType::Cellular,
        InterfaceType::Loopback => LinkType::Loopback,
        InterfaceType::Tunnel | InterfaceType::Ppp | InterfaceType::ProprietaryVirtual => {
            LinkType::Tunnel
        }
        InterfaceType::Unknown | InterfaceType::UnknownWithValue(_) => {
            if is_linux_wireless(name) {
                LinkType::Wifi
            } else if name.starts_with("ww") || name.starts_with("rmnet") {
                LinkType::Cellular
            } else if name.starts_with("wg")
                || name.starts_with("tun")
                || name.starts_with("tap")
                || name.starts_with("tailscale")
            {
                LinkType::Tunnel
            } else if name == "lo" {
                LinkType::Loopback
            } else {
                LinkType::Unknown
            }
        }
        _ => LinkType::Other,
    }
}

fn is_linux_wireless(name: &str) -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    Path::new(&format!("/sys/class/net/{name}/wireless")).exists()
}

fn detect_link_speed_mbps(iface: &netdev::Interface) -> Option<f64> {
    let bps = iface.transmit_speed.or(iface.receive_speed);
    if let Some(speed_bps) = bps
        && speed_bps > 0
        && speed_bps < u64::MAX / 2
    {
        return Some((speed_bps as f64) / 1_000_000.0);
    }
    if cfg!(target_os = "linux")
        && let Ok(raw) = std::fs::read_to_string(format!("/sys/class/net/{}/speed", iface.name))
        && let Ok(mbps) = raw.trim().parse::<i64>()
        && mbps > 0
    {
        return Some(mbps as f64);
    }
    None
}

fn is_private_or_cgnat_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    ip.is_private() || (octets[0] == 100 && (octets[1] & 0b1100_0000) == 64)
}

fn is_routable_or_ula_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    let seg0 = ip.segments()[0];
    let is_link_local = (seg0 & 0xffc0) == 0xfe80;
    !is_link_local
}

fn detect_dns_mode(iface_dns: &[IpAddr], dhcp_enabled: Option<bool>) -> DnsMode {
    let mut resolvers: Vec<IpAddr> = iface_dns.to_vec();
    if cfg!(target_os = "linux")
        && let Ok(content) = std::fs::read_to_string("/etc/resolv.conf")
    {
        for line in content.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("nameserver")
                && let Some(token) = rest.split_whitespace().next()
                && let Ok(ip) = token.parse::<IpAddr>()
            {
                resolvers.push(ip);
            }
        }
    }

    if cfg!(target_os = "linux")
        && let Ok(content) = std::fs::read_to_string("/etc/systemd/resolved.conf")
    {
        for line in content.lines() {
            let trimmed = line.trim();
            if let Some(val) = trimmed.strip_prefix("DNSOverTLS=")
                && val.trim().eq_ignore_ascii_case("yes")
            {
                return DnsMode::PublicEncrypted;
            }
        }
    }

    if resolvers.is_empty() {
        return DnsMode::Unknown;
    }
    if resolvers.iter().any(|ip| ip.is_loopback()) {
        return DnsMode::LocalStub;
    }
    if dhcp_enabled == Some(true) {
        return DnsMode::DhcpOrIsp;
    }
    if resolvers.iter().any(|ip| match ip {
        IpAddr::V4(v4) => is_private_or_cgnat_ipv4(*v4),
        IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00) == 0xfc00,
    }) {
        return DnsMode::DhcpOrIsp;
    }
    DnsMode::Static
}

fn detect_metered_network(link_type: LinkType) -> Option<bool> {
    if link_type == LinkType::Cellular {
        return Some(true);
    }
    None
}

fn read_linux_tcp_snmp() -> Option<TcpSnmpSnapshot> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let content = std::fs::read_to_string("/proc/net/snmp").ok()?;
    let mut header_tokens: Option<Vec<&str>> = None;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("Tcp:") {
            let tokens: Vec<&str> = rest.split_whitespace().collect();
            if let Some(headers) = header_tokens.take() {
                let mut out_segs: Option<u64> = None;
                let mut retrans_segs: Option<u64> = None;
                for (h, v) in headers.iter().zip(tokens.iter()) {
                    match *h {
                        "OutSegs" => out_segs = v.parse().ok(),
                        "RetransSegs" => retrans_segs = v.parse().ok(),
                        _ => {}
                    }
                }
                return Some(TcpSnmpSnapshot {
                    out_segs: out_segs?,
                    retrans_segs: retrans_segs?,
                });
            } else {
                header_tokens = Some(tokens);
            }
        }
    }
    None
}
