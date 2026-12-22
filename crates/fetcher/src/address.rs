use std::net::SocketAddr;

pub use owc_address::is_public;
use url::Url;

pub trait AddressCheck: Send + Sync + 'static {
    fn allows(&self, address: SocketAddr) -> bool;

    fn restricts_connect_ports(&self) -> bool {
        false
    }
}

pub struct PublicOnly;

impl AddressCheck for PublicOnly {
    fn allows(&self, address: SocketAddr) -> bool {
        is_public(address.ip())
    }

    fn restricts_connect_ports(&self) -> bool {
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Scheme,
    Credentials,
}

pub fn refuse_url(url: &Url) -> Option<Refusal> {
    if !matches!(url.scheme(), "http" | "https") {
        return Some(Refusal::Scheme);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Some(Refusal::Credentials);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn public_only_restricts_connect_ports() {
        struct CustomCheck;
        impl AddressCheck for CustomCheck {
            fn allows(&self, _address: SocketAddr) -> bool {
                true
            }
        }
        assert!(PublicOnly.restricts_connect_ports());
        assert!(!CustomCheck.restricts_connect_ports());
    }
}
