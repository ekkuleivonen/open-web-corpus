use std::collections::BTreeSet;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::pin::Pin;
use std::time::{Duration, Instant};

use maxminddb::{Reader, geoip2};
use reqwest::{Client, Version};
use tokio::net::UdpSocket;
use url::Url;

use crate::config::InternetProbeConfig;
use crate::types::{IpStability, LinkType, NetworkType, ProtocolReachability};

pub const MAX_BANDWIDTH_PROBE_BYTES: usize = 4 * 1024 * 1024;
const PROBE_HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_DNS_TIMEOUT: Duration = Duration::from_secs(3);
const PROBE_QUIC_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_BANDWIDTH_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InternetProbeContext {
    pub link_type: LinkType,
    pub metered_network: Option<bool>,
    pub local_ipv4_addrs: Vec<Ipv4Addr>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct InternetProbeObservation {
    pub ip_country: Option<String>,
    pub network_type: NetworkType,
    pub ip_stability: IpStability,
    pub behind_nat: Option<bool>,
    pub egress_ip_count: Option<u32>,
    pub protocols: ProtocolReachability,
    pub baseline_rtt_ms: Option<f64>,
    pub dns_ms: Option<f64>,
    pub dns_failed: bool,
    pub downlink_mbps_est: Option<f64>,
    pub uplink_mbps_est: Option<f64>,
    pub bandwidth_probe_attempted: bool,
}

pub(crate) type ProbeFuture<'a> =
    Pin<Box<dyn Future<Output = InternetProbeObservation> + Send + 'a>>;

pub(crate) trait InternetProber: Send {
    fn probe<'a>(
        &'a mut self,
        config: &'a InternetProbeConfig,
        context: &'a InternetProbeContext,
    ) -> ProbeFuture<'a>;
}

pub(crate) fn should_run_bandwidth_probe(
    config: &InternetProbeConfig,
    link_type: LinkType,
    metered_network: Option<bool>,
) -> bool {
    if !config.enabled || !config.bandwidth_probe_enabled {
        return false;
    }
    if config
        .bandwidth_probe_url
        .as_deref()
        .is_none_or(|u| u.trim().is_empty())
    {
        return false;
    }
    if metered_network == Some(true) || link_type == LinkType::Cellular {
        return false;
    }
    true
}

pub(crate) struct DefaultInternetProber {
    client: Option<Client>,
    observed_ips: BTreeSet<IpAddr>,
    refresh_count: u32,
    geoip_reader: Option<Reader<Vec<u8>>>,
    asn_reader: Option<Reader<Vec<u8>>>,
}

impl DefaultInternetProber {
    pub(crate) fn new(config: &InternetProbeConfig) -> Self {
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(PROBE_HTTP_TIMEOUT)
            .build()
            .ok();
        let geoip_reader = config.geoip_db_path.as_deref().and_then(open_mmdb_reader);
        let asn_reader = config.asn_db_path.as_deref().and_then(open_mmdb_reader);
        Self {
            client,
            observed_ips: BTreeSet::new(),
            refresh_count: 0,
            geoip_reader,
            asn_reader,
        }
    }

    async fn run_probe(
        &mut self,
        config: &InternetProbeConfig,
        context: &InternetProbeContext,
    ) -> InternetProbeObservation {
        if !config.enabled {
            return InternetProbeObservation::default();
        }

        let mut obs = InternetProbeObservation::default();

        if !config.dns_probe_host.trim().is_empty() {
            let dns_start = Instant::now();
            let dns_target = format!("{}:443", config.dns_probe_host.trim());
            match tokio::time::timeout(PROBE_DNS_TIMEOUT, tokio::net::lookup_host(dns_target)).await
            {
                Ok(Ok(mut addrs)) => {
                    if addrs.next().is_some() {
                        obs.dns_ms = Some(dns_start.elapsed().as_secs_f64() * 1000.0);
                        obs.dns_failed = false;
                    } else {
                        obs.dns_failed = true;
                    }
                }
                _ => {
                    obs.dns_failed = true;
                }
            }
        }

        let Some(client) = self.client.clone() else {
            return obs;
        };

        let mut primary_ip: Option<IpAddr> = None;
        let mut saw_ipv6_egress = false;
        let mut saw_http2 = None;
        let mut saw_alt_svc_h3 = false;
        let mut quic_candidate_host: Option<String> = None;
        let mut rtt_samples: Vec<f64> = Vec::new();

        for raw_url in config.echo_urls.iter().take(2) {
            let Ok(parsed_url) = Url::parse(raw_url) else {
                continue;
            };
            if quic_candidate_host.is_none()
                && parsed_url.scheme() == "https"
                && let Some(host) = parsed_url.host_str()
            {
                quic_candidate_host = Some(host.to_owned());
            }

            let start = Instant::now();
            let Ok(resp) = client.get(parsed_url).send().await else {
                continue;
            };
            let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
            rtt_samples.push(elapsed_ms);

            if resp.version() == Version::HTTP_2 {
                saw_http2 = Some(true);
            } else if saw_http2.is_none() {
                saw_http2 = Some(false);
            }

            if let Some(alt_svc) = resp.headers().get("alt-svc")
                && let Ok(val) = alt_svc.to_str()
                && val.contains("h3")
            {
                saw_alt_svc_h3 = true;
            }

            if let Ok(body) = resp.text().await
                && let Some(ip) = parse_echo_ip(&body)
            {
                if ip.is_ipv6() {
                    saw_ipv6_egress = true;
                }
                if primary_ip.is_none() {
                    primary_ip = Some(ip);
                }
                self.observed_ips.insert(ip);
            }
        }

        if !rtt_samples.is_empty() {
            rtt_samples.sort_by(|a, b| a.total_cmp(b));
            obs.baseline_rtt_ms = Some(rtt_samples[rtt_samples.len() / 2]);
        }

        if let Some(ip) = primary_ip {
            self.refresh_count = self.refresh_count.saturating_add(1);
            obs.egress_ip_count = u32::try_from(self.observed_ips.len()).ok();
            obs.ip_stability = if self.refresh_count >= 2 {
                if self.observed_ips.len() <= 1 {
                    IpStability::Stable
                } else {
                    IpStability::Rotating
                }
            } else {
                IpStability::Unknown
            };
            obs.behind_nat = match ip {
                IpAddr::V4(pub_v4) => {
                    if context.local_ipv4_addrs.is_empty() {
                        None
                    } else {
                        Some(!context.local_ipv4_addrs.contains(&pub_v4))
                    }
                }
                IpAddr::V6(_) => None,
            };
            obs.ip_country = self
                .geoip_reader
                .as_ref()
                .and_then(|reader| lookup_country_code(reader, ip));
            obs.network_type = self
                .asn_reader
                .as_ref()
                .map(|reader| lookup_network_type(reader, ip))
                .unwrap_or(NetworkType::Unknown);
        }

        let quic_reachable = if let Some(host) = quic_candidate_host.as_deref() {
            probe_quic_udp(host)
                .await
                .or(saw_alt_svc_h3.then_some(true))
        } else {
            None
        };

        obs.protocols = ProtocolReachability {
            ipv6: if saw_ipv6_egress {
                Some(true)
            } else if primary_ip.is_some() {
                Some(false)
            } else {
                None
            },
            http2: saw_http2,
            http3_quic: quic_reachable,
        };

        if should_run_bandwidth_probe(config, context.link_type, context.metered_network)
            && let Some(bw_url) = config.bandwidth_probe_url.as_deref()
        {
            obs.bandwidth_probe_attempted = true;
            obs.downlink_mbps_est = run_bounded_bandwidth_probe(bw_url).await;
        }

        obs
    }
}

impl InternetProber for DefaultInternetProber {
    fn probe<'a>(
        &'a mut self,
        config: &'a InternetProbeConfig,
        context: &'a InternetProbeContext,
    ) -> ProbeFuture<'a> {
        Box::pin(self.run_probe(config, context))
    }
}

async fn run_bounded_bandwidth_probe(raw_url: &str) -> Option<f64> {
    let url = Url::parse(raw_url).ok()?;
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::limited(3))
        .timeout(PROBE_BANDWIDTH_TIMEOUT)
        .build()
        .ok()?;
    let start = Instant::now();
    let mut resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let mut total_bytes: usize = 0;
    while let Ok(Some(chunk)) = resp.chunk().await {
        let remaining = MAX_BANDWIDTH_PROBE_BYTES.saturating_sub(total_bytes);
        if remaining == 0 {
            break;
        }
        total_bytes = total_bytes.saturating_add(chunk.len().min(remaining));
        if total_bytes >= MAX_BANDWIDTH_PROBE_BYTES {
            break;
        }
    }
    let elapsed_secs = start.elapsed().as_secs_f64();
    if total_bytes < 16 * 1024 || elapsed_secs <= 1e-6 {
        return None;
    }
    let mbps = ((total_bytes as f64) * 8.0) / (elapsed_secs * 1_000_000.0);
    Some((mbps * 100.0).round() / 100.0)
}

async fn probe_quic_udp(host: &str) -> Option<bool> {
    let target = format!("{host}:443");
    let mut addrs = tokio::time::timeout(PROBE_DNS_TIMEOUT, tokio::net::lookup_host(target))
        .await
        .ok()?
        .ok()?;
    let remote: SocketAddr = addrs.next()?;
    let bind_addr: SocketAddr = if remote.is_ipv6() {
        "[::]:0".parse().ok()?
    } else {
        "0.0.0.0:0".parse().ok()?
    };
    let socket = UdpSocket::bind(bind_addr).await.ok()?;
    socket.connect(remote).await.ok()?;

    let mut packet = vec![0u8; 1200];
    packet[0] = 0xc3;
    packet[1] = 0x0a;
    packet[2] = 0x0a;
    packet[3] = 0x0a;
    packet[4] = 0x0a;
    packet[5] = 8;
    packet[6..14].copy_from_slice(&[0x4f, 0x57, 0x43, 0x50, 0x52, 0x4f, 0x42, 0x45]);
    packet[14] = 8;
    packet[15..23].copy_from_slice(&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]);

    socket.send(&packet).await.ok()?;
    let mut buf = [0u8; 1500];
    match tokio::time::timeout(PROBE_QUIC_TIMEOUT, socket.recv(&mut buf)).await {
        Ok(Ok(len)) if len >= 7 => {
            let is_long_header = (buf[0] & 0x80) != 0;
            Some(is_long_header)
        }
        Ok(Ok(_)) => Some(false),
        Ok(Err(_)) => Some(false),
        Err(_) => Some(false),
    }
}

pub(crate) fn parse_echo_ip(body: &str) -> Option<IpAddr> {
    let trimmed = body.trim();
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Some(ip);
    }
    if trimmed.starts_with('{')
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Some(ip_str) = val.get("ip").and_then(serde_json::Value::as_str)
        && let Ok(ip) = ip_str.trim().parse::<IpAddr>()
    {
        return Some(ip);
    }
    for line in trimmed.lines() {
        if let Some(rest) = line.strip_prefix("ip=")
            && let Ok(ip) = rest.trim().parse::<IpAddr>()
        {
            return Some(ip);
        }
    }
    None
}

fn open_mmdb_reader(path: &Path) -> Option<Reader<Vec<u8>>> {
    Reader::open_readfile(path).ok()
}

fn lookup_country_code(reader: &Reader<Vec<u8>>, ip: IpAddr) -> Option<String> {
    let lookup = reader.lookup(ip).ok()?;
    let country = lookup.decode::<geoip2::Country>().ok()??;
    country
        .country
        .iso_code
        .map(|code| code.trim().to_ascii_uppercase())
        .filter(|code| code.len() == 2)
}

fn lookup_network_type(reader: &Reader<Vec<u8>>, ip: IpAddr) -> NetworkType {
    let Ok(lookup) = reader.lookup(ip) else {
        return NetworkType::Unknown;
    };
    let Ok(Some(asn)) = lookup.decode::<geoip2::Asn>() else {
        return NetworkType::Unknown;
    };
    let Some(org) = asn.autonomous_system_organization else {
        return NetworkType::Unknown;
    };
    classify_org_network_type(org)
}

pub(crate) fn classify_org_network_type(org: &str) -> NetworkType {
    let lower = org.to_ascii_lowercase();
    let datacentre_terms = [
        "amazon",
        "aws",
        "google cloud",
        "microsoft",
        "azure",
        "hetzner",
        "digitalocean",
        "ovh",
        "linode",
        "akamai",
        "vultr",
        "scaleway",
        "oracle cloud",
        "cloudflare",
        "fastly",
        "datacenter",
        "datacentre",
        "hosting",
        "colo",
    ];
    if datacentre_terms.iter().any(|t| lower.contains(t)) {
        return NetworkType::Datacentre;
    }
    let vpn_terms = [
        "mullvad",
        "nordvpn",
        "proton",
        "expressvpn",
        "surfshark",
        "private internet access",
        "vpn",
        "proxy",
    ];
    if vpn_terms.iter().any(|t| lower.contains(t)) {
        return NetworkType::VpnOrProxy;
    }
    let education_terms = [
        "university",
        "college",
        "academic",
        "research",
        "geant",
        "funet",
        "janet",
        "edu",
    ];
    if education_terms.iter().any(|t| lower.contains(t)) {
        return NetworkType::Education;
    }
    let mobile_terms = [
        "mobile",
        "cellular",
        "wireless",
        "t-mobile",
        "vodafone",
        "verizon wireless",
        "att mobility",
        "three",
    ];
    if mobile_terms.iter().any(|t| lower.contains(t)) {
        return NetworkType::Mobile;
    }
    let residential_terms = [
        "comcast",
        "charter",
        "spectrum",
        "cox",
        "bt ",
        "virgin media",
        "sky ",
        "elisa",
        "telia",
        "dna ",
        "deutsche telekom",
        "orange",
        "broadband",
        "cable",
        "fiber",
        "fibre",
        "telecom",
    ];
    if residential_terms.iter().any(|t| lower.contains(t)) {
        return NetworkType::Residential;
    }
    if !lower.trim().is_empty() {
        return NetworkType::Business;
    }
    NetworkType::Unknown
}
