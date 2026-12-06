use psl::{List, Psl, Type};
use url::{Host, Url};

pub fn site(url: &Url) -> Option<String> {
    Some(match url.host()? {
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => ip.to_string(),
        Host::Domain(name) => registered_domain(name),
    })
}

pub fn registered_domain(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let suffix = registry_suffix_len(&host);
    if suffix >= host.len() {
        return host;
    }
    let before_suffix = &host[..host.len() - suffix - 1];
    let label = before_suffix.rsplit('.').next().unwrap_or_default();
    host[before_suffix.len() - label.len()..].to_owned()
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
        for (host, site) in [
            ("example.com", "example.com"),
            ("www.example.com", "example.com"),
            ("a.b.c.example.com", "example.com"),
            ("en.wikipedia.org", "wikipedia.org"),
            ("news.bbc.co.uk", "bbc.co.uk"),
            ("small.co.uk", "small.co.uk"),
            ("news.small.co.uk", "small.co.uk"),
            ("someone.github.io", "github.io"),
            ("shop.someone.blogspot.com", "blogspot.com"),
            ("strict.rate.test", "rate.test"),
            ("load.rate.test", "rate.test"),
            ("big.test", "big.test"),
            ("docs.big.test", "big.test"),
            ("www.example.com.", "example.com"),
            ("co.uk", "co.uk"),
            ("localhost", "localhost"),
        ] {
            assert_eq!(registered_domain(host), site, "{host}");
        }
    }

    #[test]
    fn an_address_written_as_an_ip_is_its_own_site() {
        let url = Url::parse("http://93.184.215.14:8080/").unwrap();
        assert_eq!(site(&url).as_deref(), Some("93.184.215.14"));
        let url = Url::parse("http://[2606:4700::1]/").unwrap();
        assert_eq!(site(&url).as_deref(), Some("2606:4700::1"));
    }
}
