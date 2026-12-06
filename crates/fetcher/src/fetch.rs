use std::io;
use std::net::SocketAddr;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use futures_util::TryStreamExt;
use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::redirect;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::io::StreamReader;
use url::{Host, Url};

use crate::address::{AddressCheck, PublicOnly, refuse_url};
use crate::capture::{Capture, CaptureError};
use crate::lookup::{Lookup, SystemLookup};
use crate::rate::{Outcome, Pace, Sites, retry_after};
use crate::site::site;
use crate::text::{format, is_text, media_type_essence};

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
            max_document_bytes: 10 * 1024 * 1024,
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

enum Unreachable {
    Refused,
    NotFound,
}

enum Encoding {
    Identity,
    Gzip,
    Other,
}

impl<L: Lookup, C: AddressCheck> Fetcher<L, C> {
    pub fn with(lookup: L, check: C, limits: Limits, pace: Pace) -> Fetcher<L, C> {
        Fetcher {
            lookup,
            check,
            limits,
            sites: Sites::new(pace),
        }
    }

    pub async fn fetch(&self, url: &Url) -> Capture {
        let capture = Capture::new(url, request_headers());
        let Some(site) = site(url).filter(|_| refuse_url(url).is_none()) else {
            return capture.failed(CaptureError::Refused);
        };
        let slot = self.sites.slot(&site).await;
        let addresses = match self.addresses(url).await {
            Ok(addresses) => addresses,
            Err(Unreachable::Refused) => {
                slot.unused();
                return capture.failed(CaptureError::Refused);
            }
            Err(Unreachable::NotFound) => {
                slot.finish(Outcome::Strained(None));
                return capture.failed(CaptureError::NetworkError);
            }
        };
        let capture = self.exchange(capture, &addresses).await;
        let outcome = outcome(&capture, slot.elapsed());
        slot.finish(outcome);
        capture
    }

    async fn addresses(&self, url: &Url) -> Result<Vec<SocketAddr>, Unreachable> {
        let port = url.port_or_known_default().ok_or(Unreachable::Refused)?;
        let found = match url.host().ok_or(Unreachable::Refused)? {
            Host::Ipv4(ip) => vec![SocketAddr::new(ip.into(), port)],
            Host::Ipv6(ip) => vec![SocketAddr::new(ip.into(), port)],
            Host::Domain(name) => self
                .lookup
                .lookup(name, port)
                .await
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

    async fn exchange(&self, mut capture: Capture, addresses: &[SocketAddr]) -> Capture {
        let Ok(client) = self.client(&capture.url, addresses) else {
            return capture.failed(CaptureError::NetworkError);
        };
        capture.observed_at = SystemTime::now();
        let request = client
            .get(capture.url.clone())
            .headers(capture.request_headers.clone());
        let Ok(response) = request.send().await else {
            return capture.failed(CaptureError::NetworkError);
        };
        let status = response.status();
        capture.http_status = Some(status.as_u16());
        capture.response_headers = response.headers().clone();
        capture.media_type = header_text(&capture.response_headers, header::CONTENT_TYPE)
            .map(|value| media_type_essence(&value));
        if status.is_redirection() {
            capture.redirect_url = header_text(&capture.response_headers, header::LOCATION)
                .and_then(|location| capture.url.join(&location).ok());
        }
        let encoding = encoding(&capture.response_headers);
        if matches!(encoding, Encoding::Identity)
            && response
                .content_length()
                .is_some_and(|length| length > self.limits.max_document_bytes)
        {
            return capture.failed(CaptureError::TooLarge);
        }
        let document = match self.read_document(response, encoding).await {
            Ok(Some(document)) => document,
            Ok(None) => return capture.failed(CaptureError::TooLarge),
            Err(_) => return capture.failed(CaptureError::NetworkError),
        };
        capture.byte_length = Some(document.len() as u64);
        if !is_text(&document) {
            return capture.failed(CaptureError::NotText);
        }
        let content_type = header_text(&capture.response_headers, header::CONTENT_TYPE);
        capture.format = Some(format(&document, content_type.as_deref()));
        capture.document = Some(Bytes::from(document));
        if status.is_client_error() || status.is_server_error() {
            return capture.failed(CaptureError::HttpError);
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
        if let Some(Host::Domain(name)) = url.host() {
            builder = builder.resolve_to_addrs(name, addresses);
        }
        builder.build()
    }

    async fn read_document(
        &self,
        response: reqwest::Response,
        encoding: Encoding,
    ) -> io::Result<Option<Vec<u8>>> {
        let body = StreamReader::new(response.bytes_stream().map_err(io::Error::other));
        let reader: Box<dyn AsyncRead + Unpin + Send> = match encoding {
            Encoding::Gzip => {
                let mut decoder = async_compression::tokio::bufread::GzipDecoder::new(body);
                decoder.multiple_members(true);
                Box::new(decoder)
            }
            Encoding::Identity | Encoding::Other => Box::new(body),
        };
        let limit = self.limits.max_document_bytes;
        let mut document = Vec::new();
        reader.take(limit + 1).read_to_end(&mut document).await?;
        if document.len() as u64 > limit {
            return Ok(None);
        }
        Ok(Some(document))
    }
}

fn outcome(capture: &Capture, took: Duration) -> Outcome {
    match (capture.error, capture.http_status) {
        (Some(CaptureError::NetworkError), _) => Outcome::Strained(None),
        (_, Some(status)) if status == 429 || status >= 500 => {
            Outcome::Strained(retry_after(&capture.response_headers, SystemTime::now()))
        }
        _ => Outcome::Answered(took),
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
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

fn encoding(headers: &HeaderMap) -> Encoding {
    let values: Vec<String> = headers
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .flat_map(|value| value.to_str().unwrap_or("?").split(','))
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty() && value != "identity")
        .collect();
    match values.as_slice() {
        [] => Encoding::Identity,
        [only] if only == "gzip" || only == "x-gzip" => Encoding::Gzip,
        _ => Encoding::Other,
    }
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
        for _ in 0..3 {
            let capture = fetcher.fetch(&url("http://example.com/")).await;
            assert_eq!(capture.error, Some(CaptureError::NetworkError));
        }
        assert_eq!(start.elapsed(), Duration::from_secs(2 + 4));
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_name_does_not_hold_the_site_back() {
        let fetcher = fetcher(&[[10, 0, 0, 1]]);
        let start = tokio::time::Instant::now();
        for _ in 0..3 {
            let capture = fetcher.fetch(&url("http://example.com/")).await;
            assert_eq!(capture.error, Some(CaptureError::Refused));
        }
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

    #[test]
    fn only_plain_gzip_is_undone() {
        let headers = |value: &'static str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static(value));
            headers
        };
        assert!(matches!(encoding(&HeaderMap::new()), Encoding::Identity));
        assert!(matches!(encoding(&headers("identity")), Encoding::Identity));
        assert!(matches!(encoding(&headers("GZIP")), Encoding::Gzip));
        assert!(matches!(encoding(&headers("x-gzip")), Encoding::Gzip));
        assert!(matches!(encoding(&headers("br")), Encoding::Other));
        assert!(matches!(encoding(&headers("gzip, gzip")), Encoding::Other));
    }
}
