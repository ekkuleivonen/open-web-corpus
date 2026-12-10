use std::net::{Ipv4Addr, Ipv6Addr};

use psl::{List, Psl, Type};

pub fn site(host: &str) -> Option<String> {
    let host = name(host)?;
    if let Some(ip) = ip(&host) {
        return Some(ip);
    }
    let suffix = registry_suffix_len(&host);
    if suffix >= host.len() {
        return Some(host);
    }
    let before_suffix = &host[..host.len() - suffix - 1];
    let label = before_suffix.rsplit('.').next().unwrap_or_default();
    Some(host[before_suffix.len() - label.len()..].to_owned())
}

pub fn suffix(host: &str) -> Option<String> {
    let host = name(host)?;
    if ip(&host).is_some() {
        return None;
    }
    let suffix = registry_suffix_len(&host);
    Some(host[host.len() - suffix..].to_owned())
}

fn name(host: &str) -> Option<String> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

fn ip(host: &str) -> Option<String> {
    if let Some(inside) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return inside.parse::<Ipv6Addr>().ok().map(|ip| ip.to_string());
    }
    if let Ok(ip) = host.parse::<Ipv6Addr>() {
        return Some(ip.to_string());
    }
    host.parse::<Ipv4Addr>().ok().map(|ip| ip.to_string())
}

fn registry_suffix_len(host: &str) -> usize {
    let mut name = host;
    loop {
        let info = List.find(name.rsplit('.').map(str::as_bytes));
        if info.typ != Some(Type::Private) {
            return info.len;
        }
        match name[name.len() - info.len..].split_once('.') {
            Some((_, shorter)) => name = shorter,
            None => return info.len,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_is_the_registered_domain_under_the_registry_suffixes() {
        for (host, site_of_host, suffix_of_host) in [
            ("example.com", "example.com", "com"),
            ("www.example.com", "example.com", "com"),
            ("a.b.c.example.com", "example.com", "com"),
            ("en.wikipedia.org", "wikipedia.org", "org"),
            ("news.bbc.co.uk", "bbc.co.uk", "co.uk"),
            ("small.co.uk", "small.co.uk", "co.uk"),
            ("news.small.co.uk", "small.co.uk", "co.uk"),
            ("someone.github.io", "github.io", "io"),
            ("shop.someone.blogspot.com", "blogspot.com", "com"),
            ("strict.rate.test", "rate.test", "test"),
            ("load.rate.test", "rate.test", "test"),
            ("big.test", "big.test", "test"),
            ("docs.big.test", "big.test", "test"),
            ("www.example.com.", "example.com", "com"),
            ("Shop.Example.COM", "example.com", "com"),
            ("co.uk", "co.uk", "co.uk"),
            ("localhost", "localhost", "localhost"),
        ] {
            assert_eq!(site(host).as_deref(), Some(site_of_host), "{host}");
            assert_eq!(suffix(host).as_deref(), Some(suffix_of_host), "{host}");
        }
    }

    #[test]
    fn an_ip_is_its_own_site_and_has_no_suffix() {
        for (host, site_of_host) in [
            ("93.184.215.14", "93.184.215.14"),
            ("[2606:4700::1]", "2606:4700::1"),
            ("2606:4700::1", "2606:4700::1"),
            ("[2606:4700:0::1]", "2606:4700::1"),
            ("93.184.215.14.", "93.184.215.14"),
        ] {
            assert_eq!(site(host).as_deref(), Some(site_of_host), "{host}");
            assert_eq!(suffix(host), None, "{host}");
        }
    }

    #[test]
    fn a_name_of_only_dots_has_no_site_and_no_suffix() {
        for host in ["", ".", ".."] {
            assert_eq!(site(host), None, "{host:?}");
            assert_eq!(suffix(host), None, "{host:?}");
        }
    }
}
