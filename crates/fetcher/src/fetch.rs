use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use owc_body::{Gzip, MAX_BODY, is_gzip};
use owc_parse::{format, media_type_essence};
use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::redirect;
use tokio::time::{Instant, timeout};
use url::{Host, Url};

use crate::address::{AddressCheck, PublicOnly, refuse_url};
use crate::capture::{Capture, Flag};
use crate::lookup::{Lookup, SystemLookup};
use crate::rate::{Outcome, Pace, Sites, retry_after};
use crate::site::site;
use crate::text::is_text;

pub const USER_AGENT: &str = concat!(
    "OWCBot/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/ekkuleivonen/open-web-corpus)"
);

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_document_bytes: u64,
    pub connect: Duration,
    pub response: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_document_bytes: MAX_BODY,
            connect: Duration::from_secs(10),
            response: Duration::from_secs(30),
        }
    }
}

pub struct Fetcher<L = SystemLookup, C = PublicOnly> {
    lookup: L,
    check: C,
    limits: Limits,
    sites: Sites,
    tls: Option<rustls::ClientConfig>,
}

impl Fetcher {
    pub fn new() -> Fetcher {
        Fetcher::with(SystemLookup, PublicOnly, Limits::default(), Pace::default())
    }
}

impl Default for Fetcher {
    fn default() -> Fetcher {
        Fetcher::new()
    }
}

pub fn dispatcher_date(clock: &AtomicI64) -> i64 {
    let now = SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_nanos()
        .try_into()
        .unwrap_or(i64::MAX);
    clock.fetch_max(now, Ordering::Relaxed).max(now)
}

#[derive(Clone)]
pub enum CaptureClock {
    Dispatcher(Arc<AtomicI64>),
    Local,
    Loan { lent: SystemTime, received: Instant },
}

impl CaptureClock {
    fn now(&self) -> SystemTime {
        match self {
            Self::Local => SystemTime::now(),
            Self::Dispatcher(clock) => {
                SystemTime::UNIX_EPOCH + Duration::from_nanos(dispatcher_date(clock) as u64)
            }
            Self::Loan { lent, received } => *lent + received.elapsed(),
        }
    }
}

enum Unreachable {
    Refused,
    NotFound,
}

impl<L: Lookup, C: AddressCheck> Fetcher<L, C> {
    pub fn with(lookup: L, check: C, limits: Limits, pace: Pace) -> Fetcher<L, C> {
        Fetcher {
            lookup,
            check,
            limits,
            sites: Sites::new(pace),
            tls: trusted_tls(),
        }
    }

    pub fn fetch_timeout(&self) -> Duration {
        self.limits.connect + self.limits.response
    }

    pub fn ready(&self, site: &str) -> bool {
        self.sites.ready(site)
    }

    pub async fn wait_ready(&self, site: &str) {
        self.sites.slot(site).await.unused();
    }

    pub async fn fetch(&self, url: &Url) -> Capture {
        self.measured(url).await.0
    }

    pub async fn measured(&self, url: &Url) -> (Capture, Outcome) {
        self.request(url, false, CaptureClock::Local).await
    }

    pub async fn lent(&self, url: &Url, clock: CaptureClock) -> (Capture, Outcome) {
        self.request(url, true, clock).await
    }

    async fn request(&self, url: &Url, lent: bool, clock: CaptureClock) -> (Capture, Outcome) {
        let asked = Instant::now();
        let mut capture = Capture::new(url, request_headers(), clock.now());
        let Some(site) = site(url).filter(|_| refuse_url(url).is_none()) else {
            return (capture.flagged(Flag::Refused), Outcome::Strained(None));
        };
        let slot = if lent {
            None
        } else {
            Some(self.sites.slot(&site).await)
        };
        capture.waited = asked.elapsed();
        let addresses = match self.addresses(url).await {
            Ok(addresses) => addresses,
            Err(Unreachable::Refused) => {
                if let Some(slot) = slot {
                    slot.unused();
                }
                return (capture.flagged(Flag::Refused), Outcome::Strained(None));
            }
            Err(Unreachable::NotFound) => {
                if let Some(slot) = slot {
                    slot.finish(Outcome::Strained(None));
                }
                return (capture.flagged(Flag::NetworkError), Outcome::Strained(None));
            }
        };
        let (capture, answered_after) = self.exchange(capture, &addresses, clock).await;
        let result = outcome(&capture, answered_after);
        if let Some(slot) = slot {
            slot.finish(result);
        }
        (capture, result)
    }

    async fn addresses(&self, url: &Url) -> Result<Vec<SocketAddr>, Unreachable> {
        let port = url.port_or_known_default().ok_or(Unreachable::Refused)?;
        let found = match url.host().ok_or(Unreachable::Refused)? {
            Host::Ipv4(ip) => vec![SocketAddr::new(ip.into(), port)],
            Host::Ipv6(ip) => vec![SocketAddr::new(ip.into(), port)],
            Host::Domain(name) => timeout(self.limits.connect, self.lookup.lookup(name, port))
                .await
                .map_err(|_| Unreachable::NotFound)?
                .map_err(|_| Unreachable::NotFound)?,
        };
        if found.is_empty() {
            return Err(Unreachable::NotFound);
        }
        let allowed: Vec<SocketAddr> = found
            .into_iter()
            .filter(|&address| address.port() == port && self.check.allows(address))
            .collect();
        if allowed.is_empty() {
            return Err(Unreachable::Refused);
        }
        Ok(allowed)
    }

    async fn exchange(
        &self,
        capture: Capture,
        addresses: &[SocketAddr],
        clock: CaptureClock,
    ) -> (Capture, Option<Duration>) {
        let Ok(client) = self.client(&capture.url, addresses) else {
            return (capture.flagged(Flag::NetworkError), None);
        };
        let mut capture = capture;
        capture.observed_at = clock.now();
        let sent = Instant::now();
        let request = client
            .get(capture.url.clone())
            .headers(capture.request_headers.clone());
        let response = request.send().await;
        if matches!(clock, CaptureClock::Loan { .. }) {
            capture.observed_at = clock.now();
        }
        let Ok(response) = response else {
            capture.took = sent.elapsed();
            return (capture.flagged(Flag::NetworkError), None);
        };
        let answered_after = sent.elapsed();
        (
            self.read(capture, response, sent).await,
            Some(answered_after),
        )
    }

    async fn read(
        &self,
        mut capture: Capture,
        response: reqwest::Response,
        sent: Instant,
    ) -> Capture {
        let status = response.status();
        capture.http_status = Some(status.as_u16());
        capture.response_headers = response.headers().clone();
        capture.media_type = header_text(&capture.response_headers, header::CONTENT_TYPE)
            .map(|value| media_type_essence(&value));
        if status.is_redirection() {
            capture.redirect_url = redirect_target(&capture.url, &capture.response_headers);
        }
        if response
            .content_length()
            .is_some_and(|length| length > self.limits.max_document_bytes)
        {
            capture.took = sent.elapsed();
            return capture.flagged(Flag::DocumentTooLarge);
        }
        let document = self.read_document(response).await;
        capture.took = sent.elapsed();
        let (body, document) = match document {
            Ok(pair) => pair,
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => {
                return capture.flagged(Flag::DocumentTooLarge);
            }
            Err(_) => return capture.flagged(Flag::NetworkError),
        };
        capture.body = Some(body);
        capture.byte_length = Some(document.len() as u64);
        if !is_text(&document) {
            return capture.flagged(Flag::NotText);
        }
        let content_type = header_text(&capture.response_headers, header::CONTENT_TYPE);
        capture.format = Some(format(&document, content_type.as_deref(), &capture.url));
        capture.document = Some(document);
        if status.is_client_error() || status.is_server_error() {
            return capture.flagged(Flag::HttpError);
        }
        capture
    }

    fn client(&self, url: &Url, addresses: &[SocketAddr]) -> reqwest::Result<reqwest::Client> {
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .pool_max_idle_per_host(0)
            .connect_timeout(self.limits.connect)
            .timeout(self.limits.response);
        if let Some(tls) = &self.tls {
            builder = builder.tls_backend_preconfigured(tls.clone());
        }
        if let Some(Host::Domain(name)) = url.host() {
            builder = builder.resolve_to_addrs(name, addresses);
        }
        builder.build()
    }

    async fn read_document(&self, mut response: reqwest::Response) -> io::Result<(Bytes, Bytes)> {
        let limit = self.limits.max_document_bytes;
        let mut raw = Vec::new();
        let mut gzip = gzip_encoded(response.headers()).then(|| Gzip::new(limit));
        while let Some(chunk) = response.chunk().await.map_err(io::Error::other)? {
            if raw.len() as u64 + chunk.len() as u64 > limit {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            raw.extend_from_slice(&chunk);
            if let Some(decoder) = &mut gzip {
                decoder.push(&chunk)?;
            }
        }
        let body = Bytes::from(raw);
        let document = match gzip {
            Some(decoder) if !body.is_empty() => Bytes::from(decoder.finish()?),
            _ => body.clone(),
        };
        Ok((body, document))
    }
}

fn trusted_tls() -> Option<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = rustls_platform_verifier::Verifier::new(provider.clone()).ok()?;
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Some(tls)
}

fn outcome(capture: &Capture, answered_after: Option<Duration>) -> Outcome {
    match (capture.flag, capture.http_status, answered_after) {
        (Some(Flag::NetworkError), _, _) | (_, _, None) => Outcome::Strained(None),
        (_, Some(status), _) if status == 429 || status >= 500 => {
            Outcome::Strained(retry_after(&capture.response_headers, SystemTime::now()))
        }
        (_, _, Some(answered_after)) => Outcome::Answered(answered_after),
    }
}

fn request_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::USER_AGENT, HeaderValue::from_static(USER_AGENT));
    headers.insert(header::ACCEPT, HeaderValue::from_static("*/*"));
    headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
    headers
}

fn header_text(headers: &HeaderMap, name: header::HeaderName) -> Option<String> {
    headers
        .get(name)
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
}

fn redirect_target(url: &Url, headers: &HeaderMap) -> Option<Url> {
    url.join(&header_text(headers, header::LOCATION)?).ok()
}

fn gzip_encoded(headers: &HeaderMap) -> bool {
    is_gzip(
        headers
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .map(|value| value.as_bytes()),
    )
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use super::*;

    struct Answers(Vec<IpAddr>);

    impl Lookup for Answers {
        async fn lookup(&self, _name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
            Ok(self.0.iter().map(|&ip| SocketAddr::new(ip, port)).collect())
        }
    }

    fn fetcher(answers: &[[u8; 4]]) -> Fetcher<Answers, PublicOnly> {
        let answers = answers
            .iter()
            .map(|&octets| IpAddr::V4(Ipv4Addr::from(octets)))
            .collect();
        Fetcher::with(
            Answers(answers),
            PublicOnly,
            Limits::default(),
            Pace::default(),
        )
    }

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[tokio::test]
    async fn only_the_allowed_answers_are_handed_to_the_client() {
        let fetcher = fetcher(&[[10, 0, 0, 1], [93, 184, 215, 14], [127, 0, 0, 1]]);
        let Ok(addresses) = fetcher.addresses(&url("https://example.com/")).await else {
            panic!("a public answer was offered");
        };
        assert_eq!(addresses, ["93.184.215.14:443".parse().unwrap()]);
    }

    #[tokio::test]
    async fn a_name_with_only_private_answers_is_refused() {
        let fetcher = fetcher(&[[10, 0, 0, 1], [169, 254, 169, 254]]);
        let result = fetcher.addresses(&url("http://example.com/")).await;
        assert!(matches!(result, Err(Unreachable::Refused)));
    }

    #[tokio::test]
    async fn a_name_with_no_answers_is_not_found() {
        let fetcher = fetcher(&[]);
        let result = fetcher.addresses(&url("http://example.com/")).await;
        assert!(matches!(result, Err(Unreachable::NotFound)));
    }

    #[tokio::test]
    async fn an_address_written_as_an_ip_skips_the_lookup_and_is_checked() {
        let fetcher = fetcher(&[[93, 184, 215, 14]]);
        let result = fetcher
            .addresses(&url("http://[::ffff:7f00:1]:8082/"))
            .await;
        assert!(matches!(result, Err(Unreachable::Refused)));
        let Ok(addresses) = fetcher.addresses(&url("http://1.1.1.1/")).await else {
            panic!("a public address was refused");
        };
        assert_eq!(addresses, ["1.1.1.1:80".parse().unwrap()]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_name_that_does_not_resolve_slows_the_site_down() {
        let fetcher = fetcher(&[]);
        let start = tokio::time::Instant::now();
        let mut waited = Vec::new();
        for _ in 0..3 {
            let capture = fetcher.fetch(&url("http://example.com/")).await;
            assert_eq!(capture.flag, Some(Flag::NetworkError));
            waited.push(capture.waited.as_secs());
        }
        assert_eq!(start.elapsed(), Duration::from_secs(2 + 4));
        assert_eq!(waited, [0, 2, 4]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_name_does_not_hold_the_site_back() {
        let fetcher = fetcher(&[[10, 0, 0, 1]]);
        let start = tokio::time::Instant::now();
        for _ in 0..3 {
            let capture = fetcher.fetch(&url("http://example.com/")).await;
            assert_eq!(capture.flag, Some(Flag::Refused));
        }
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

    #[test]
    fn a_location_in_raw_utf8_still_gives_the_redirect_target() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::LOCATION,
            HeaderValue::from_bytes(b"/caf\xc3\xa9?q=\xe2\x82\xac").unwrap(),
        );
        let target = redirect_target(&url("http://example.com/a/b"), &headers).unwrap();
        assert_eq!(target.as_str(), "http://example.com/caf%C3%A9?q=%E2%82%AC");
    }

    #[test]
    fn only_plain_gzip_is_undone() {
        let headers = |value: &'static str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static(value));
            headers
        };
        assert!(!gzip_encoded(&HeaderMap::new()));
        assert!(!gzip_encoded(&headers("identity")));
        assert!(gzip_encoded(&headers("GZIP")));
        assert!(gzip_encoded(&headers("x-gzip")));
        assert!(gzip_encoded(&headers("gzip, identity")));
        assert!(!gzip_encoded(&headers("br")));
        assert!(!gzip_encoded(&headers("gzip, gzip")));
    }
}
