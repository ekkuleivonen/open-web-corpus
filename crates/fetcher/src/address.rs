use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use url::Url;

pub trait AddressCheck: Send + Sync + 'static {
    fn allows(&self, address: SocketAddr) -> bool;
}

pub struct PublicOnly;

impl AddressCheck for PublicOnly {
    fn allows(&self, address: SocketAddr) -> bool {
        is_public(address.ip())
    }
}

pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

const NOT_PUBLIC_V4: [(Ipv4Addr, u8); 18] = [
    (Ipv4Addr::new(0, 0, 0, 0), 8),
    (Ipv4Addr::new(10, 0, 0, 0), 8),
    (Ipv4Addr::new(100, 64, 0, 0), 10),
    (Ipv4Addr::new(127, 0, 0, 0), 8),
    (Ipv4Addr::new(169, 254, 0, 0), 16),
    (Ipv4Addr::new(172, 16, 0, 0), 12),
    (Ipv4Addr::new(192, 0, 0, 0), 24),
    (Ipv4Addr::new(192, 0, 2, 0), 24),
    (Ipv4Addr::new(192, 31, 196, 0), 24),
    (Ipv4Addr::new(192, 52, 193, 0), 24),
    (Ipv4Addr::new(192, 88, 99, 0), 24),
    (Ipv4Addr::new(192, 168, 0, 0), 16),
    (Ipv4Addr::new(192, 175, 48, 0), 24),
    (Ipv4Addr::new(198, 18, 0, 0), 15),
    (Ipv4Addr::new(198, 51, 100, 0), 24),
    (Ipv4Addr::new(203, 0, 113, 0), 24),
    (Ipv4Addr::new(224, 0, 0, 0), 4),
    (Ipv4Addr::new(240, 0, 0, 0), 4),
];

const PUBLIC_V6: (Ipv6Addr, u8) = (Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0), 3);

const NOT_PUBLIC_V6: [(Ipv6Addr, u8); 5] = [
    (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 23),
    (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16),
    (Ipv6Addr::new(0x2620, 0x4f, 0x8000, 0, 0, 0, 0, 0), 48),
    (Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 0), 20),
];

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let ip = u32::from(ip);
    !NOT_PUBLIC_V4
        .iter()
        .any(|&(net, len)| in_range(ip.into(), u32::from(net).into(), len, 32))
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let ip = u128::from(ip);
    let (public, public_len) = PUBLIC_V6;
    in_range(ip, public.into(), public_len, 128)
        && !NOT_PUBLIC_V6
            .iter()
            .any(|&(net, len)| in_range(ip, net.into(), len, 128))
}

fn in_range(ip: u128, net: u128, len: u8, bits: u8) -> bool {
    let shift = bits - len;
    ip >> shift == net >> shift
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Scheme,
    Credentials,
    NoHost,
    Address,
}

pub fn refuse_url(url: &Url) -> Option<Refusal> {
    if !matches!(url.scheme(), "http" | "https") {
        return Some(Refusal::Scheme);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Some(Refusal::Credentials);
    }
    if url.host().is_none() || url.port_or_known_default().is_none() {
        return Some(Refusal::NoHost);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn public(text: &str) -> bool {
        is_public(text.parse().unwrap())
    }

    #[test]
    fn ordinary_addresses_are_public() {
        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.215.14",
            "100.63.255.255",
            "100.128.0.0",
            "172.15.255.255",
            "172.32.0.0",
            "198.17.255.255",
            "198.20.0.0",
            "192.31.195.255",
            "192.31.197.0",
            "192.175.49.0",
            "2620:4f:8001::1",
            "223.255.255.255",
            "2606:4700:4700::1111",
            "2a00:1450:4001:80b::200e",
            "2001:4860:4860::8888",
        ] {
            assert!(public(ip), "{ip} should be public");
        }
    }

    #[test]
    fn special_addresses_are_not_public() {
        for ip in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "127.255.255.254",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.8",
            "192.0.2.1",
            "192.31.196.1",
            "192.52.193.1",
            "192.175.48.1",
            "192.175.48.255",
            "192.88.99.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.255.255",
            "198.51.100.7",
            "203.0.113.9",
            "224.0.0.1",
            "239.255.255.250",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:7f00:1",
            "::ffff:8.8.8.8",
            "64:ff9b::7f00:1",
            "64:ff9b:1::1",
            "100::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "ff02::1",
            "2001::1",
            "2001:0:4136:e378:8000:63bf:3fff:fdd2",
            "2001:db8::1",
            "2002:7f00:1::1",
            "3fff::1",
            "2620:4f:8000::1",
        ] {
            assert!(!public(ip), "{ip} should not be public");
        }
    }

    fn refusal(text: &str) -> Option<Refusal> {
        refuse_url(&Url::parse(text).unwrap())
    }

    #[test]
    fn only_http_and_https_without_credentials_pass() {
        assert_eq!(refusal("http://example.com/"), None);
        assert_eq!(refusal("https://example.com:8443/a?b#c"), None);
        assert_eq!(refusal("ftp://example.com/"), Some(Refusal::Scheme));
        assert_eq!(refusal("file:///etc/passwd"), Some(Refusal::Scheme));
        assert_eq!(refusal("mailto:a@example.com"), Some(Refusal::Scheme));
        assert_eq!(refusal("javascript:alert(1)"), Some(Refusal::Scheme));
        assert_eq!(
            refusal("http://user:secret@example.com/"),
            Some(Refusal::Credentials)
        );
        assert_eq!(
            refusal("http://user@example.com/"),
            Some(Refusal::Credentials)
        );
        assert_eq!(
            refusal("http://:secret@example.com/"),
            Some(Refusal::Credentials)
        );
        assert_eq!(
            refusal("http://%75ser:%70w@example.com/"),
            Some(Refusal::Credentials)
        );
    }

    #[test]
    fn odd_spellings_of_loopback_parse_to_loopback() {
        for text in [
            "http://127.1/",
            "http://2130706433/",
            "http://0x7f000001/",
            "http://0177.0.0.1/",
            "http://0x7f.1/",
            "http://[::ffff:127.0.0.1]/",
            "http://0.0.0.0/",
        ] {
            let url = Url::parse(text).unwrap();
            let ip = match url.host().unwrap() {
                url::Host::Ipv4(ip) => IpAddr::V4(ip),
                url::Host::Ipv6(ip) => IpAddr::V6(ip),
                url::Host::Domain(name) => panic!("{text} parsed as the name {name}"),
            };
            assert!(!is_public(ip), "{text} parsed to the public {ip}");
        }
    }
}
