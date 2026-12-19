use std::fmt;

use url::Url;

use owc_parse::normal::{consistent_percent, normal_form};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    text: String,
    scheme: String,
    port: Option<u16>,
    any_subdomain: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadPattern(pub String);

impl fmt::Display for BadPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BadPattern {}

impl Pattern {
    pub fn parse(written: &str) -> Result<Pattern, BadPattern> {
        let bad = |why: &str| BadPattern(format!("{written}: {why}"));
        let trimmed = written.trim();
        let (scheme, rest) = match split_scheme(trimmed) {
            Some((scheme, rest))
                if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") =>
            {
                (scheme.to_ascii_lowercase(), rest)
            }
            Some(_) => return Err(bad("only http and https can be crawled")),
            None => ("https".to_owned(), trimmed),
        };
        let (any_subdomain, rest) = match rest.strip_prefix("*.") {
            Some(rest) => (true, rest),
            None => (false, rest),
        };
        if rest.is_empty() || rest.starts_with(['/', '?', '#', ':']) {
            return Err(bad("it has no host"));
        }
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if authority.contains(['@', '\\']) {
            return Err(bad("its host is not a host name"));
        }
        let address =
            Url::parse(&format!("{scheme}://{rest}")).map_err(|_| bad("it is not an address"))?;
        let name = address
            .host_str()
            .unwrap_or_default()
            .trim_end_matches('.')
            .to_owned();
        if name.is_empty() || name.contains('*') {
            return Err(bad("a host can only have * as its first label, written *."));
        }
        let port = address.port();
        let path_and_query = |address: &Url| {
            let query = address
                .query()
                .map(|query| format!("?{query}"))
                .unwrap_or_default();
            format!("{}{query}", address.path())
        };
        let written_path = path_and_query(&address);
        let text = if written_path.contains('*') {
            format!("{name}{}", consistent_percent(&written_path))
        } else {
            format!("{name}{}", path_and_query(&normal_form(&address)))
        };
        let pattern = Pattern {
            text,
            scheme,
            port,
            any_subdomain,
        };
        Url::parse(&pattern.start_text()).map_err(|_| bad("its start is not an address"))?;
        Ok(pattern)
    }

    fn name(&self) -> &str {
        self.text.split('/').next().unwrap_or_default()
    }

    fn start_text(&self) -> String {
        let fixed = if self.any_subdomain {
            format!("{}/", self.name())
        } else {
            self.text.split('*').next().unwrap_or_default().to_owned()
        };
        let (name, path) = fixed.split_once('/').unwrap_or((&fixed, ""));
        let port = self.port.map(|port| format!(":{port}")).unwrap_or_default();
        format!("{}://{name}{port}/{path}", self.scheme)
    }

    pub fn start(&self) -> Url {
        Url::parse(&self.start_text()).expect("checked when the pattern was read")
    }

    pub fn single_site(&self) -> Option<String> {
        let start = self.start();
        let site = owc_fetcher::site(&start)?;
        if self.any_subdomain {
            let mut example = start.clone();
            example
                .set_host(Some(&format!("www.{}", start.host_str()?)))
                .ok()?;
            if owc_fetcher::site(&example).as_ref() != Some(&site) {
                return None;
            }
        }
        Some(site)
    }

    pub fn may_match_site(&self, site: &str) -> bool {
        match self.single_site() {
            Some(name) => name == site,
            None => {
                site == self.name()
                    || site
                        .strip_suffix(self.name())
                        .is_some_and(|prefix| prefix.ends_with('.'))
            }
        }
    }

    pub fn has_wildcard(&self) -> bool {
        self.any_subdomain || self.text.contains('*')
    }

    pub fn matches(&self, address: &Url) -> bool {
        let Some(host) = address.host_str() else {
            return false;
        };
        if !matches!(address.scheme(), "http" | "https") {
            return false;
        }
        let query = address
            .query()
            .map(|query| format!("?{query}"))
            .unwrap_or_default();
        let subject = format!("{host}{}{query}", address.path());
        if !self.any_subdomain {
            return wildcard_match(&self.text, &subject);
        }
        if wildcard_match(&self.text, &subject) {
            return true;
        }
        let host_end = subject.find('/').unwrap_or(subject.len());
        subject[..host_end]
            .match_indices('.')
            .any(|(dot, _)| wildcard_match(&self.text, &subject[dot + 1..]))
    }
}

impl fmt::Display for Pattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let star = if self.any_subdomain { "*." } else { "" };
        let port = self.port.map(|port| format!(":{port}")).unwrap_or_default();
        let (name, path) = self.text.split_once('/').unwrap_or((&self.text, ""));
        write!(f, "{}://{star}{name}{port}/{path}", self.scheme)
    }
}

pub fn split_scheme(written: &str) -> Option<(&str, &str)> {
    written
        .split_once("://")
        .filter(|(scheme, _)| !scheme.contains(['/', '?', '#']))
}

fn wildcard_match(pattern: &str, subject: &str) -> bool {
    let pattern = pattern.as_bytes();
    let subject = subject.as_bytes();
    let (mut p, mut s) = (0, 0);
    let mut last_star: Option<(usize, usize)> = None;
    while s < subject.len() {
        if p < pattern.len() && pattern[p] == b'*' {
            last_star = Some((p, s));
            p += 1;
        } else if p < pattern.len() && pattern[p] == subject[s] {
            p += 1;
            s += 1;
        } else if let Some((star, matched)) = last_star {
            p = star + 1;
            s = matched + 1;
            last_star = Some((star, matched + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&byte| byte == b'*')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(text: &str) -> Pattern {
        Pattern::parse(text).unwrap()
    }

    fn address(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn a_crawl_starts_where_crawling_md_says() {
        for (text, start) in [
            ("*.example.com/*", "https://example.com/"),
            ("example.com/*", "https://example.com/"),
            ("example.com", "https://example.com/"),
            ("en.wikipedia.org/wiki/*", "https://en.wikipedia.org/wiki/"),
            (
                "en.wikipedia.org/wiki/*/world",
                "https://en.wikipedia.org/wiki/",
            ),
            ("example.com/foo/bar/12", "https://example.com/foo/bar/12"),
            ("small.co.uk/item?id=*", "https://small.co.uk/item?id="),
            (
                "example.com/go?to=https://other.test/*",
                "https://example.com/go?to=https://other.test/",
            ),
            ("http://*.big.test:8080/*", "http://big.test:8080/"),
            (
                "HTTP://Docs.Big.Test:8080/guide/*",
                "http://docs.big.test:8080/guide/",
            ),
        ] {
            assert_eq!(pattern(text).start().as_str(), start, "{text}");
        }
    }

    #[test]
    fn matching_ignores_scheme_and_port_and_follows_the_test_servers_rules() {
        let site = pattern("http://*.big.test:9/*");
        for text in [
            "https://big.test/",
            "http://big.test:8080/about/7",
            "http://docs.big.test:8080/guide/9/",
            "http://a.b.big.test/x",
        ] {
            assert!(site.matches(&address(text)), "{text}");
        }
        for text in [
            "http://other.test/",
            "http://notbig.test/",
            "http://big.test.evil/x",
            "ftp://big.test/x",
            "ws://big.test/x",
        ] {
            assert!(!site.matches(&address(text)), "{text}");
        }
        let section = pattern("docs.big.test/guide/*");
        assert!(section.matches(&address("http://docs.big.test:1/guide/3/")));
        assert!(!section.matches(&address("http://docs.big.test/about/3")));
        assert!(!section.matches(&address("http://big.test/guide/3/")));
        let middle = pattern("en.wikipedia.org/wiki/*/world");
        assert!(middle.matches(&address("https://en.wikipedia.org/wiki/a/b/world")));
        assert!(!middle.matches(&address("https://en.wikipedia.org/wiki/a/world/x")));
        let query = pattern("small.co.uk/item?id=*");
        assert!(query.matches(&address("http://small.co.uk/item?id=4")));
        let one = pattern("example.com/foo/bar/12");
        assert!(one.matches(&address("https://example.com/foo/bar/12")));
        assert!(!one.matches(&address("https://example.com/foo/bar/12/")));
        assert!(!one.has_wildcard());
    }

    #[test]
    fn a_pattern_path_is_compared_in_the_same_spelling_as_addresses() {
        let accented = pattern("example.com/café/*");
        assert!(accented.matches(&address("https://example.com/caf%C3%A9/x")));
        let escaped = pattern("example.com/%7euser/*");
        assert!(escaped.matches(&address("https://example.com/~user/x")));
    }

    #[test]
    fn a_single_address_pattern_always_matches_its_own_start() {
        for text in [
            "example.com/?b=2&a=1",
            "example.com/shoes?utm_source=mail",
            "example.com/shoes;jsessionid=ABC",
            "example.com/%7euser",
            "Example.COM/Path",
        ] {
            let single = pattern(text);
            let start = normal_form(&single.start());
            assert!(single.matches(&start), "{text} starts at {start}");
        }
    }

    #[test]
    fn international_host_names_match_their_ascii_form() {
        assert!(pattern("example.com./*").matches(&address("https://example.com/x")));
        let site = pattern("*.bücher.de/*");
        assert_eq!(site.start().as_str(), "https://xn--bcher-kva.de/");
        assert!(site.matches(&site.start()));
        assert!(site.matches(&address("https://shop.xn--bcher-kva.de/x")));
    }

    #[test]
    fn patterns_that_cannot_start_anywhere_are_refused() {
        for text in [
            "ex*.com/*",
            "*.*.example.com/",
            "ftp://example.com/",
            "user@example.com/*",
            "\\example.com/*",
            "/*",
            "",
        ] {
            assert!(Pattern::parse(text).is_err(), "{text}");
        }
    }
}
