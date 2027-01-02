use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use owc_body::{Gzip, MAX_BODY, is_gzip};
use owc_browser::{BrowserRunner, RenderedPage};
use owc_parse::{Format, SNIFFED_BYTES, format, is_binary_type, is_text, media_type_essence};
use reqwest::header::{self, HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect;
use tokio::time::{Instant, timeout};
use url::{Host, Url};

use crate::address::{AddressCheck, PublicOnly, refuse_url};
use crate::assess;
use crate::capture::{Capture, Flag, RenderHint, RenderObservation, Transfer};
use crate::compare;
use crate::html;
use crate::lookup::{Lookup, SystemLookup};
use crate::rate::{Outcome, Pace, PeerSites, Sites, retry_after};
use crate::site::site;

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
    lookup: Arc<L>,
    check: Arc<C>,
    limits: Limits,
    sites: Sites,
    peer_sites: PeerSites,
    tls: Option<rustls::ClientConfig>,
    browser: Option<BrowserRunner>,
    use_system_proxy: bool,
}

struct FetcherProxyLookup<L>(Arc<L>);

impl<L: Lookup> owc_browser::ProxyLookup for FetcherProxyLookup<L> {
    fn lookup<'a>(&'a self, host: &'a str, port: u16) -> owc_browser::LookupFuture<'a> {
        Box::pin(async move {
            if let Ok(ip) = host.parse::<std::net::IpAddr>() {
                return Ok(vec![SocketAddr::new(ip, port)]);
            }
            self.0.lookup(host, port).await
        })
    }
}

impl Fetcher {
    pub fn new() -> Fetcher {
        let mut fetcher =
            Fetcher::with(SystemLookup, PublicOnly, Limits::default(), Pace::default());
        fetcher.use_system_proxy = true;
        fetcher
    }
}

impl Default for Fetcher {
    fn default() -> Fetcher {
        Fetcher::new()
    }
}

#[derive(Default)]
pub struct SiteClock(AtomicI64);

impl SiteClock {
    pub fn date(&self, now: i64, saved: &[i64]) -> i64 {
        let limit = now.saturating_add(owc_browser::CLOCK_LIMIT as i64 * 1_000_000_000);
        let newest = saved
            .iter()
            .copied()
            .filter(|&t| t <= limit)
            .fold(now, i64::max);
        let advance = |last: i64| {
            if last > limit {
                newest
            } else {
                last.max(newest)
            }
        };
        advance(self.0.update(Ordering::Relaxed, Ordering::Relaxed, advance))
    }
}

#[derive(Clone)]
pub enum CaptureClock {
    Dispatcher(Arc<SiteClock>),
    Local,
    Loan { lent: SystemTime, received: Instant },
}

impl CaptureClock {
    fn now(&self) -> SystemTime {
        match self {
            Self::Local => SystemTime::now(),
            Self::Dispatcher(clock) => {
                let now = SystemTime::UNIX_EPOCH
                    .elapsed()
                    .unwrap_or_default()
                    .as_nanos();
                let date = clock.date(now.try_into().unwrap_or(i64::MAX), &[]);
                SystemTime::UNIX_EPOCH + Duration::from_nanos(date as u64)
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
            lookup: Arc::new(lookup),
            check: Arc::new(check),
            limits,
            sites: Sites::new(pace),
            peer_sites: PeerSites::new(pace.longest_wait),
            tls: trusted_tls(),
            browser: None,
            use_system_proxy: false,
        }
    }

    pub fn has_browser(&self) -> bool {
        self.browser.is_some()
    }

    pub fn with_browser(mut self, browser: BrowserRunner) -> Self {
        self.browser = Some(browser);
        self
    }

    pub fn with_browsers(self, browsers: owc_browser::Browsers) -> Self {
        let check = Arc::clone(&self.check);
        let lookup = Arc::new(FetcherProxyLookup(Arc::clone(&self.lookup)));
        let policy = owc_browser::RenderPolicy {
            user_agent: USER_AGENT.to_owned(),
            max_document_bytes: self.limits.max_document_bytes,
            address_policy: owc_browser::AddressPolicy::custom(move |addr| check.allows(addr)),
            restrict_connect_ports: self.check.restricts_connect_ports(),
            use_system_proxy: self.use_system_proxy,
            lookup,
            ..owc_browser::RenderPolicy::default()
        };
        self.with_browser(BrowserRunner::new(browsers, policy))
    }

    pub async fn shutdown_browser(&self) {
        if let Some(browser) = &self.browser {
            browser.shutdown().await;
        }
    }

    pub fn fetch_timeout(&self) -> Duration {
        let base = self.limits.connect + self.limits.response;
        if self.browser.is_some() {
            base + Duration::from_secs(90)
        } else {
            base
        }
    }

    pub fn site_cooldown(&self, site: &str) -> Option<Duration> {
        self.peer_sites.cooldown(site)
    }

    pub fn try_take_site(&self, site: &str) -> Result<(), Duration> {
        self.peer_sites.try_take(site)
    }

    pub async fn fetch(&self, url: &Url) -> Capture {
        self.measured(url).await.0
    }

    pub async fn fetch_with_hint(
        &self,
        url: &Url,
        hint: RenderHint,
    ) -> (Capture, Option<RenderObservation>) {
        let (capture, _, observation) = self.request(url, false, CaptureClock::Local, hint).await;
        (capture, observation)
    }

    pub async fn measured(&self, url: &Url) -> (Capture, Outcome) {
        let (capture, result, _) = self
            .request(url, false, CaptureClock::Local, RenderHint::MustRender)
            .await;
        (capture, result)
    }

    pub async fn lent(&self, url: &Url, clock: CaptureClock) -> (Capture, Outcome) {
        let (capture, result, _) = self.request(url, true, clock, RenderHint::MustRender).await;
        (capture, result)
    }

    pub async fn lent_with_hint(
        &self,
        url: &Url,
        clock: CaptureClock,
        hint: RenderHint,
    ) -> (Capture, Outcome, Option<RenderObservation>) {
        self.request(url, true, clock, hint).await
    }

    async fn request(
        &self,
        url: &Url,
        lent: bool,
        clock: CaptureClock,
        hint: RenderHint,
    ) -> (Capture, Outcome, Option<RenderObservation>) {
        let asked = Instant::now();
        let mut capture = Capture::new(url, request_headers(), clock.now());
        let Some(site) = site(url).filter(|_| refuse_url(url).is_none()) else {
            return (capture.flagged(Flag::Refused), Outcome::Neutral, None);
        };
        let slot = if lent {
            None
        } else {
            Some(self.sites.slot(&site).await)
        };
        capture.waited = asked.elapsed();
        let proxied = self.proxied(url);
        let addresses = match self.addresses(url, proxied).await {
            Ok(addresses) => addresses,
            Err(Unreachable::Refused) => {
                if let Some(slot) = slot {
                    slot.unused();
                }
                return (capture.flagged(Flag::Refused), Outcome::Neutral, None);
            }
            Err(Unreachable::NotFound) => {
                if let Some(slot) = slot {
                    slot.finish(Outcome::NetworkError);
                } else {
                    self.peer_sites.record(&site, Outcome::NetworkError, false);
                }
                return (
                    capture.flagged(Flag::NetworkError),
                    Outcome::NetworkError,
                    None,
                );
            }
        };
        let (capture, answered_after) = self.exchange(capture, &addresses, proxied, clock).await;
        let (capture, observation) = match &self.browser {
            Some(runner) => self.maybe_render(runner, capture, hint).await,
            None => (capture, None),
        };
        let raw = outcome(&capture, answered_after);
        let result = if let Some(slot) = slot {
            slot.finish(raw);
            raw
        } else {
            let forbidden = capture.http_status == Some(403) && capture.flag != Some(Flag::Blocked);
            self.peer_sites.record(&site, raw, forbidden)
        };
        (capture, result, observation)
    }

    async fn maybe_render(
        &self,
        runner: &BrowserRunner,
        mut capture: Capture,
        hint: RenderHint,
    ) -> (Capture, Option<RenderObservation>) {
        if capture.flag == Some(Flag::HttpError)
            && capture.format == Some(Format::Html)
            && let Some(doc_bytes) = capture.document.as_deref()
        {
            let content_type = header_text(&capture.response_headers, header::CONTENT_TYPE);
            let analysis = html::analyze(doc_bytes, content_type.as_deref(), &capture.url);
            if assess::assess_http(
                &capture.url,
                capture.http_status,
                &capture.response_headers,
                &analysis,
                &analysis.decoded_text,
            ) == Some(Flag::Blocked)
            {
                capture.flag = Some(Flag::Blocked);
            }
            return (capture, None);
        }

        if capture.flag.is_some()
            || !capture
                .http_status
                .is_some_and(|status| (200..300).contains(&status))
            || capture.format != Some(Format::Html)
        {
            return (capture, None);
        }

        let Some(doc_bytes) = capture.document.as_deref() else {
            return (capture, None);
        };
        let http_bytes = doc_bytes.len() as u64;
        let content_type = header_text(&capture.response_headers, header::CONTENT_TYPE);
        let analysis = html::analyze(doc_bytes, content_type.as_deref(), &capture.url);

        if let Some(flag) = assess::assess_http(
            &capture.url,
            capture.http_status,
            &capture.response_headers,
            &analysis,
            &analysis.decoded_text,
        ) {
            return (capture.flagged(flag), None);
        }

        if !analysis.can_run_code && !html::has_refresh_header(&capture.response_headers) {
            return (capture, None);
        }

        if analysis.placeholders == 0
            && matches!(
                hint,
                RenderHint::SkipIfUsual {
                    typical_bytes,
                    canary: false,
                } if usual_bytes(http_bytes, typical_bytes)
            )
        {
            return (capture, None);
        }

        let already_http_safe = matches!(
            hint,
            RenderHint::SkipIfUsual {
                typical_bytes,
                canary: true,
            } if usual_bytes(http_bytes, typical_bytes)
        );

        let render_started = Instant::now();
        let rendered = match runner.render(capture.url.as_str()).await {
            Ok(rendered) => rendered,
            Err(_) => {
                if already_http_safe {
                    return (capture, None);
                }
                clear_payload(&mut capture);
                capture.http_status = None;
                capture.took += render_started.elapsed();
                return (capture.flagged(Flag::NetworkError), None);
            }
        };
        let render_elapsed = render_started.elapsed();
        reconcile_rendered(
            capture,
            &analysis,
            http_bytes,
            already_http_safe,
            self.limits.max_document_bytes,
            rendered,
            render_elapsed,
        )
    }

    fn proxied(&self, url: &Url) -> bool {
        if !self.use_system_proxy {
            return false;
        }
        let Ok(uri) = url.as_str().parse::<http::Uri>() else {
            return false;
        };
        hyper_util::client::proxy::matcher::Matcher::from_system()
            .intercept(&uri)
            .is_some()
    }

    async fn addresses(&self, url: &Url, proxied: bool) -> Result<Vec<SocketAddr>, Unreachable> {
        let port = url.port_or_known_default().ok_or(Unreachable::Refused)?;
        let found = match url.host().ok_or(Unreachable::Refused)? {
            Host::Ipv4(ip) => vec![SocketAddr::new(ip.into(), port)],
            Host::Ipv6(ip) => vec![SocketAddr::new(ip.into(), port)],
            Host::Domain(name) => {
                if proxied && owc_address::is_local_domain(name) {
                    return Err(Unreachable::Refused);
                }
                match timeout(self.limits.connect, self.lookup.lookup(name, port)).await {
                    Ok(Ok(addrs)) => addrs,
                    Ok(Err(_)) | Err(_) if proxied => return Ok(Vec::new()),
                    Ok(Err(_)) | Err(_) => return Err(Unreachable::NotFound),
                }
            }
        };
        if found.is_empty() {
            if proxied && matches!(url.host(), Some(Host::Domain(_))) {
                return Ok(Vec::new());
            }
            return Err(Unreachable::NotFound);
        }
        if proxied
            && found
                .iter()
                .any(|&address| address.port() != port || !self.check.allows(address))
        {
            return Err(Unreachable::Refused);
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
        proxied: bool,
        clock: CaptureClock,
    ) -> (Capture, Option<Duration>) {
        let Ok(client) = self.client(&capture.url, addresses, proxied) else {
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
        if capture.media_type.as_deref().is_some_and(is_binary_type) {
            capture.took = sent.elapsed();
            return not_text(capture);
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
            Err(Flag::NotText) => return not_text(capture),
            Err(flag) => return capture.flagged(flag),
        };
        capture.body = Some(body);
        capture.byte_length = Some(document.len() as u64);
        let content_type = header_text(&capture.response_headers, header::CONTENT_TYPE);
        capture.format = Some(format(&document, content_type.as_deref(), &capture.url));
        capture.document = Some(document);
        if status.is_client_error() || status.is_server_error() {
            return capture.flagged(Flag::HttpError);
        }
        capture
    }

    fn client(
        &self,
        url: &Url,
        addresses: &[SocketAddr],
        proxied: bool,
    ) -> reqwest::Result<reqwest::Client> {
        let mut builder = reqwest::Client::builder()
            .redirect(redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .pool_max_idle_per_host(0)
            .connect_timeout(self.limits.connect)
            .timeout(self.limits.response);
        if !proxied {
            builder = builder.no_proxy();
            if let Some(Host::Domain(name)) = url.host() {
                builder = builder.resolve_to_addrs(name, addresses);
            }
        }
        if let Some(tls) = &self.tls {
            builder = builder.tls_backend_preconfigured(tls.clone());
        }
        builder.build()
    }

    async fn read_document(&self, mut response: reqwest::Response) -> Result<(Bytes, Bytes), Flag> {
        let limit = self.limits.max_document_bytes;
        let unreadable = |error: io::Error| match error.kind() {
            io::ErrorKind::FileTooLarge => Flag::DocumentTooLarge,
            _ => Flag::NetworkError,
        };
        let mut raw = Vec::new();
        let mut gzip = gzip_encoded(response.headers()).then(|| Gzip::new(limit));
        let mut judged = false;
        while let Some(chunk) = response.chunk().await.map_err(|_| Flag::NetworkError)? {
            if raw.len() as u64 + chunk.len() as u64 > limit {
                return Err(Flag::DocumentTooLarge);
            }
            raw.extend_from_slice(&chunk);
            if let Some(decoder) = &mut gzip {
                decoder.push(&chunk).map_err(unreadable)?;
            }
            if !judged {
                let document = gzip.as_ref().map_or(raw.as_slice(), Gzip::document);
                if !is_text(document) {
                    return Err(Flag::NotText);
                }
                judged = document.len() >= SNIFFED_BYTES;
            }
        }
        let body = Bytes::from(raw);
        let document = match gzip {
            Some(decoder) if !body.is_empty() => Bytes::from(decoder.finish().map_err(unreadable)?),
            _ => body.clone(),
        };
        if !is_text(&document) {
            return Err(Flag::NotText);
        }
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
    if capture.flag == Some(Flag::Refused) {
        return Outcome::Neutral;
    }
    if capture.http_status == Some(429) {
        return Outcome::RateLimited(retry_after(&capture.response_headers, SystemTime::now()));
    }
    if matches!(capture.http_status, Some(502..=504)) {
        return Outcome::Overloaded(retry_after(&capture.response_headers, SystemTime::now()));
    }
    if capture.flag == Some(Flag::Blocked) {
        return Outcome::Blocked;
    }
    match (capture.flag, capture.http_status, answered_after) {
        (Some(Flag::NetworkError), _, _) | (_, _, None) => Outcome::NetworkError,
        (_, Some(status), _) if status >= 500 => Outcome::ServerError,
        (_, Some(status), _) if (400..500).contains(&status) => Outcome::Neutral,
        (Some(_), _, _) => Outcome::Neutral,
        (None, _, Some(answered_after)) => Outcome::Answered(answered_after),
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

fn usual_bytes(http_bytes: u64, typical_bytes: u64) -> bool {
    typical_bytes == 0
        || (http_bytes.saturating_mul(2) >= typical_bytes
            && http_bytes <= typical_bytes.saturating_mul(2))
}

fn reconcile_rendered(
    mut capture: Capture,
    analysis: &html::HtmlAnalysis,
    http_bytes: u64,
    already_http_safe: bool,
    max_document_bytes: u64,
    rendered: RenderedPage,
    render_elapsed: Duration,
) -> (Capture, Option<RenderObservation>) {
    if rendered.navigation_error.is_none()
        && !rendered.final_url.is_empty()
        && !rendered.final_url.starts_with("about:")
        && !rendered.final_url.starts_with("chrome-error://")
    {
        match Url::parse(&rendered.final_url) {
            Err(_) => {
                clear_payload(&mut capture);
                capture.http_status = None;
                capture.took += render_elapsed;
                return (capture.flagged(Flag::Refused), None);
            }
            Ok(final_url) if refuse_url(&final_url).is_some() => {
                clear_payload(&mut capture);
                capture.http_status = None;
                capture.took += render_elapsed;
                return (capture.flagged(Flag::Refused), None);
            }
            Ok(final_url)
                if owc_parse::normal_form(&final_url) != owc_parse::normal_form(&capture.url) =>
            {
                clear_payload(&mut capture);
                capture.redirect_url = Some(final_url);
                capture.flag = None;
                capture.took += render_elapsed;
                return (capture, None);
            }
            Ok(_) => {}
        }
    }

    if let Some(flag) = assess::assess_rendered(&capture.url, &rendered, max_document_bytes) {
        if already_http_safe && flag == Flag::NetworkError {
            return (capture, None);
        }
        let keep = match flag {
            Flag::NetworkError | Flag::Refused | Flag::DocumentTooLarge => false,
            Flag::TransferLimit => {
                rendered.navigation_error.is_none()
                    && !rendered.final_url.starts_with("chrome-error://")
                    && !rendered.visible_text.trim().is_empty()
            }
            _ => !rendered.html.trim().is_empty(),
        };
        if flag == Flag::TransferLimit {
            capture.transfer = Some(Transfer {
                bytes: rendered.bytes_transferred,
                largest: rendered.largest_downloads.clone(),
            });
        }
        if keep && valid_browser_name(&rendered.browser) {
            apply_rendered(&mut capture, rendered, render_elapsed);
            return (capture.flagged(flag), None);
        }
        clear_payload(&mut capture);
        if matches!(flag, Flag::NetworkError | Flag::Refused) {
            capture.http_status = None;
        }
        capture.took += render_elapsed;
        return (capture.flagged(flag), None);
    }

    let text_sufficient = if rendered.clutter_stripped_text.trim().is_empty()
        && !rendered.visible_text.trim().is_empty()
    {
        false
    } else {
        let http_set = compare::http_shingles(&analysis.visible_spaced, &analysis.visible_glued);
        let coverage = compare::coverage(&http_set, &rendered.clutter_stripped_text);
        let filled = compare::placeholders(&rendered.visible_text) < analysis.placeholders;
        coverage >= compare::SUFFICIENT_COVERAGE && !(filled && coverage < 1.0)
    };
    let injected_iframes = rendered
        .content_iframes
        .iter()
        .any(|src| !analysis.plain_iframe_srcs.contains(src));
    let sufficient = text_sufficient && rendered.iframes_inspected && !injected_iframes;

    if sufficient {
        return (
            capture,
            Some(RenderObservation {
                rendered: true,
                http_sufficient: true,
                http_bytes,
                exact_only: false,
            }),
        );
    }

    if !valid_browser_name(&rendered.browser) {
        clear_payload(&mut capture);
        capture.http_status = None;
        capture.took += render_elapsed;
        return (capture.flagged(Flag::NetworkError), None);
    }

    let iframes_inspected = rendered.iframes_inspected;
    apply_rendered(&mut capture, rendered, render_elapsed);
    let observation = iframes_inspected.then_some(RenderObservation {
        rendered: true,
        http_sufficient: false,
        http_bytes,
        exact_only: text_sufficient && injected_iframes,
    });
    (capture, observation)
}

fn valid_browser_name(name: &str) -> bool {
    !name.trim().is_empty() && !name.chars().any(char::is_control)
}

fn not_text(mut capture: Capture) -> Capture {
    capture.body = None;
    capture.document = None;
    capture.byte_length = None;
    capture.format = None;
    if capture.redirect_url.is_some() {
        return capture;
    }
    capture.flagged(Flag::NotText)
}

fn clear_payload(capture: &mut Capture) {
    capture.fetch_method = "http".to_owned();
    capture.fetch_browser = None;
    capture.body = None;
    capture.document = None;
    capture.byte_length = None;
    capture.format = None;
    capture.media_type = None;
}

fn convert_headers(pairs: &[(String, String)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        if let (Ok(header_name), Ok(header_value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_bytes(value.as_bytes()),
        ) {
            map.append(header_name, header_value);
        }
    }
    map
}

fn apply_rendered(capture: &mut Capture, rendered: RenderedPage, render_elapsed: Duration) {
    capture.fetch_method = "browser".to_owned();
    capture.fetch_browser = Some(rendered.browser);
    let bytes = Bytes::from(rendered.html.into_bytes());
    capture.byte_length = Some(bytes.len() as u64);
    capture.body = Some(bytes.clone());
    capture.document = Some(bytes);
    capture.format = Some(Format::Html);
    capture.media_type = Some("text/html".to_owned());
    if let Some(status) = rendered.http_status
        && reqwest::StatusCode::from_u16(status).is_ok()
    {
        capture.http_status = Some(status);
        capture.response_headers = convert_headers(&rendered.response_headers);
    }
    capture.response_headers.remove(header::CONTENT_ENCODING);
    capture.response_headers.remove(header::CONTENT_LENGTH);
    capture.took += render_elapsed;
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

    #[test]
    fn the_site_clock_forgets_a_date_more_than_five_minutes_ahead() {
        let clock = SiteClock::default();
        let now = 1_800_000_000_000_000_000;
        let ahead = now + 300_000_000_000;
        assert_eq!(clock.date(ahead, &[]), ahead);
        assert_eq!(clock.date(now, &[]), ahead);
        assert_eq!(clock.date(now - 1, &[]), now - 1);
        assert_eq!(clock.date(now, &[ahead + 1, now + 10]), now + 10);
        assert_eq!(clock.date(now, &[]), now + 10);
    }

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
        let Ok(addresses) = fetcher.addresses(&url("https://example.com/"), false).await else {
            panic!("a public answer was offered");
        };
        assert_eq!(addresses, ["93.184.215.14:443".parse().unwrap()]);
    }

    #[tokio::test]
    async fn an_address_written_as_an_ip_skips_the_lookup_and_is_checked() {
        let fetcher = fetcher(&[[93, 184, 215, 14]]);
        let result = fetcher
            .addresses(&url("http://[::ffff:7f00:1]:8082/"), false)
            .await;
        assert!(matches!(result, Err(Unreachable::Refused)));
        let Ok(addresses) = fetcher.addresses(&url("http://1.1.1.1/"), false).await else {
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

    fn http_html_capture(page_url: &Url, body: &str) -> (Capture, html::HtmlAnalysis) {
        let mut capture = Capture::new(page_url, request_headers(), SystemTime::UNIX_EPOCH);
        let bytes = Bytes::from(body.as_bytes().to_vec());
        capture.http_status = Some(200);
        capture.byte_length = Some(bytes.len() as u64);
        capture.body = Some(bytes.clone());
        capture.document = Some(bytes);
        capture.format = Some(Format::Html);
        capture.media_type = Some("text/html".to_owned());
        let analysis = html::analyze_str(body, page_url);
        (capture, analysis)
    }

    fn sample_rendered(page_url: &Url, html: &str, visible: &str, stripped: &str) -> RenderedPage {
        RenderedPage {
            browser: "HeadlessChrome/147.0.0.0".to_owned(),
            final_url: page_url.to_string(),
            http_status: Some(200),
            response_headers: Vec::new(),
            html: html.to_owned(),
            visible_text: visible.to_owned(),
            clutter_stripped_text: stripped.to_owned(),
            content_iframes: Vec::new(),
            iframes_inspected: true,
            has_empty_mount: false,
            has_loading_placeholders: false,
            document_too_large: false,
            transfer_capped: false,
            bytes_transferred: html.len() as u64,
            largest_downloads: Vec::new(),
            proxy_blocked_requests: 0,
            data_requests: Vec::new(),
            navigation_error: None,
            took: Duration::from_millis(25),
        }
    }

    #[test]
    fn a_render_past_the_transfer_limit_keeps_only_what_the_page_showed() {
        let page_url = url("https://example.com/capped");
        let raw_html = "<html><body><p>Static copy</p><script>1</script></body></html>";
        for (visible, navigation_error, kept) in [
            ("Static copy", None, true),
            ("", None, false),
            ("This site can't be reached", Some("net::ERR_FAILED"), false),
        ] {
            let (capture, analysis) = http_html_capture(&page_url, raw_html);
            let mut rendered = sample_rendered(&page_url, raw_html, visible, visible);
            rendered.transfer_capped = true;
            rendered.navigation_error = navigation_error.map(str::to_owned);
            rendered.largest_downloads = vec![("https://example.com/big.js".to_owned(), 900)];

            let (result, obs) = reconcile_rendered(
                capture,
                &analysis,
                raw_html.len() as u64,
                false,
                1024 * 1024,
                rendered,
                Duration::from_millis(10),
            );
            assert_eq!(result.flag, Some(Flag::TransferLimit));
            assert_eq!(result.http_status, Some(200));
            assert_eq!(result.document.is_some(), kept, "{visible}");
            assert_eq!(result.body.is_some(), kept, "{visible}");
            assert_eq!(result.transfer.unwrap().largest[0].1, 900);
            assert!(obs.is_none());
        }
    }

    #[test]
    fn empty_rendered_html_is_flagged_empty_shell() {
        let page_url = url("https://example.com/empty");
        let raw_html = "<html><body><script>1</script></body></html>";
        let (capture, analysis) = http_html_capture(&page_url, raw_html);
        let rendered = sample_rendered(&page_url, "", "Ghost text", "Ghost text");

        let (result, obs) = reconcile_rendered(
            capture,
            &analysis,
            raw_html.len() as u64,
            false,
            1024 * 1024,
            rendered,
            Duration::from_millis(10),
        );
        assert_eq!(result.flag, Some(Flag::EmptyShell));
        assert!(result.document.is_none());
        assert!(obs.is_none());
    }

    #[test]
    fn empty_clutter_stripped_text_with_visible_text_never_marks_http_sufficient() {
        let page_url = url("https://example.com/nav-heavy");
        let raw_html = "<html><body><div id=\"app\"></div><script>1</script></body></html>";
        let (capture, analysis) = http_html_capture(&page_url, raw_html);
        let rendered = sample_rendered(
            &page_url,
            "<html><body><nav>Navigation Menu Links And Search Bar Items</nav></body></html>",
            "Navigation Menu Links And Search Bar Items",
            "   ",
        );

        let (result, obs) = reconcile_rendered(
            capture,
            &analysis,
            raw_html.len() as u64,
            false,
            1024 * 1024,
            rendered,
            Duration::from_millis(10),
        );
        assert!(result.flag.is_none());
        assert_eq!(result.fetch_method, "browser");
        assert_eq!(
            obs,
            Some(RenderObservation {
                rendered: true,
                http_sufficient: false,
                http_bytes: raw_html.len() as u64,
                exact_only: false,
            })
        );
    }

    #[test]
    fn a_render_that_fills_in_a_placeholder_replaces_the_plain_page() {
        let page_url = url("https://example.com/population");
        let words = (0..400).map(|n| format!("word{n}")).collect::<Vec<_>>();
        let article = words.join(" ");
        let page = |figure: &str| {
            format!(
                "<html><body><p>{article}</p><div>Births today</div><div><span>{figure}</span></div><script>1</script></body></html>"
            )
        };
        let text = |figure: &str| format!("{article}\nBirths today\n{figure}");
        for (plain, rendered, method) in [
            ("retrieving data...", "333,813", "browser"),
            ("retrieving data...", "retrieving data...", "http"),
            ("retrieving data...", "", "http"),
            ("310,002", "333,813", "http"),
        ] {
            let (capture, analysis) = http_html_capture(&page_url, &page(plain));
            let visible = text(rendered);
            let (result, obs) = reconcile_rendered(
                capture,
                &analysis,
                100,
                false,
                1024 * 1024,
                sample_rendered(&page_url, &page(rendered), &visible, &visible),
                Duration::from_millis(10),
            );
            assert_eq!(result.fetch_method, method, "{plain} -> {rendered}");
            assert_eq!(obs.unwrap().http_sufficient, method == "http");
        }
    }

    #[test]
    fn invalid_browser_name_on_unflagged_render_fails_without_http_fallback() {
        let page_url = url("https://example.com/spa");
        let raw_html = "<html><body><div id=\"app\"></div><script>1</script></body></html>";
        let (capture, analysis) = http_html_capture(&page_url, raw_html);
        let mut rendered = sample_rendered(
            &page_url,
            "<html><body><main><h1>Dynamic</h1><p>Loaded via script</p></main></body></html>",
            "Dynamic Loaded via script",
            "Dynamic Loaded via script",
        );
        rendered.browser = "HeadlessChrome\nInjected".to_owned();

        let (result, obs) = reconcile_rendered(
            capture,
            &analysis,
            raw_html.len() as u64,
            false,
            1024 * 1024,
            rendered,
            Duration::from_millis(10),
        );
        assert_eq!(result.flag, Some(Flag::NetworkError));
        assert!(result.document.is_none());
        assert!(result.http_status.is_none());
        assert!(obs.is_none());
    }

    #[test]
    fn final_url_redirect_records_redirect_capture_without_archiving_target_dom() {
        let start_url = url("https://example.com/start");
        let raw_html = "<html><body><script>location = '/other';</script></body></html>";
        let (capture, analysis) = http_html_capture(&start_url, raw_html);
        let rendered = sample_rendered(
            &url("https://example.com/other"),
            "<html><body><h1>Other Page Content</h1><p>This belongs to /other, not /start.</p></body></html>",
            "Other Page Content This belongs to /other, not /start.",
            "Other Page Content This belongs to /other, not /start.",
        );

        let (result, obs) = reconcile_rendered(
            capture,
            &analysis,
            raw_html.len() as u64,
            false,
            1024 * 1024,
            rendered,
            Duration::from_millis(10),
        );
        assert!(result.flag.is_none());
        assert_eq!(result.redirect_url, Some(url("https://example.com/other")));
        assert_eq!(result.http_status, Some(200));
        assert_eq!(result.fetch_method, "http");
        assert_eq!(result.fetch_browser, None);
        assert!(result.body.is_none());
        assert!(result.document.is_none());
        assert!(result.byte_length.is_none());
        assert!(result.format.is_none());
        assert!(result.media_type.is_none());
        assert!(obs.is_none());
    }

    #[test]
    fn refused_final_url_is_flagged_refused_without_body() {
        let start_url = url("https://example.com/start");
        let raw_html = "<html><body><script>1</script></body></html>";
        let (capture, analysis) = http_html_capture(&start_url, raw_html);
        let mut rendered = sample_rendered(
            &start_url,
            "<html><body>secret</body></html>",
            "secret content visible here",
            "secret content visible here",
        );
        rendered.final_url = "file:///etc/passwd".to_owned();

        let (result, obs) = reconcile_rendered(
            capture,
            &analysis,
            raw_html.len() as u64,
            false,
            1024 * 1024,
            rendered,
            Duration::from_millis(10),
        );
        assert_eq!(result.flag, Some(Flag::Refused));
        assert!(result.body.is_none());
        assert!(result.document.is_none());
        assert!(obs.is_none());
    }

    #[test]
    fn document_too_large_render_is_flagged_and_returns_no_observation() {
        let page_url = url("https://example.com/huge");
        let raw_html = "<html><body><p>Static copy</p><script>1</script></body></html>";
        let (capture, analysis) = http_html_capture(&page_url, raw_html);
        let mut rendered = sample_rendered(
            &page_url,
            "<html><body><p>Huge rendered page content</p></body></html>",
            "Huge rendered page content",
            "Huge rendered page content",
        );
        rendered.document_too_large = true;

        let (result, obs) = reconcile_rendered(
            capture,
            &analysis,
            raw_html.len() as u64,
            false,
            1024 * 1024,
            rendered,
            Duration::from_millis(10),
        );
        assert_eq!(result.flag, Some(Flag::DocumentTooLarge));
        assert!(result.body.is_none());
        assert!(result.document.is_none());
        assert!(obs.is_none());
    }

    #[test]
    fn canary_hitting_blocked_is_flagged_blocked_without_http_fallback() {
        let page_url = url("https://example.com/canary");
        let raw_html = "<html><body><article><p>Cached SSR article body text.</p></article><script>1</script></body></html>";
        let (capture, analysis) = http_html_capture(&page_url, raw_html);
        let mut rendered = sample_rendered(
            &page_url,
            "<html><head><title>Just a moment...</title></head><body>Checking browser</body></html>",
            "Checking browser",
            "Checking browser",
        );
        rendered.http_status = Some(403);
        rendered
            .response_headers
            .push(("cf-mitigated".to_owned(), "challenge".to_owned()));

        let (result, obs) = reconcile_rendered(
            capture,
            &analysis,
            raw_html.len() as u64,
            true,
            1024 * 1024,
            rendered,
            Duration::from_millis(10),
        );
        assert_eq!(result.flag, Some(Flag::Blocked));
        assert_eq!(result.fetch_method, "browser");
        assert!(obs.is_none());
    }

    #[test]
    fn rendered_capture_strips_content_encoding_and_content_length_headers() {
        let page_url = url("https://example.com/spa");
        let raw_html = "<html><body><div id=\"app\"></div><script>1</script></body></html>";
        let (capture, analysis) = http_html_capture(&page_url, raw_html);
        let mut rendered = sample_rendered(
            &page_url,
            "<html><body><main><h1>Rendered</h1><p>Full rendered text from browser.</p></main></body></html>",
            "Rendered Full rendered text from browser.",
            "Rendered Full rendered text from browser.",
        );
        rendered.response_headers = vec![
            (
                "content-type".to_owned(),
                "text/html; charset=utf-8".to_owned(),
            ),
            ("content-encoding".to_owned(), "gzip".to_owned()),
            ("content-length".to_owned(), "42".to_owned()),
            ("x-custom".to_owned(), "keep".to_owned()),
        ];

        let (result, _obs) = reconcile_rendered(
            capture,
            &analysis,
            raw_html.len() as u64,
            false,
            1024 * 1024,
            rendered,
            Duration::from_millis(10),
        );
        assert!(result.flag.is_none());
        assert_eq!(result.fetch_method, "browser");
        assert!(
            !result
                .response_headers
                .contains_key(header::CONTENT_ENCODING)
        );
        assert!(!result.response_headers.contains_key(header::CONTENT_LENGTH));
        assert_eq!(
            result
                .response_headers
                .get("x-custom")
                .and_then(|v| v.to_str().ok()),
            Some("keep")
        );
    }

    #[test]
    fn blocked_503_and_truncated_503_preserve_overloaded_retry_after() {
        let page_url = url("https://example.com/busy");
        for flag in [Flag::Blocked, Flag::NetworkError] {
            let mut capture = Capture::new(&page_url, HeaderMap::new(), SystemTime::now());
            capture.http_status = Some(503);
            capture.flag = Some(flag);
            capture
                .response_headers
                .insert(header::RETRY_AFTER, HeaderValue::from_static("12"));
            assert_eq!(
                outcome(&capture, Some(Duration::from_millis(50))),
                Outcome::Overloaded(Some(Duration::from_secs(12)))
            );
        }
    }

    struct StubLookup(Result<Vec<SocketAddr>, io::ErrorKind>);

    impl Lookup for StubLookup {
        async fn lookup(&self, _host: &str, _port: u16) -> io::Result<Vec<SocketAddr>> {
            match &self.0 {
                Ok(addrs) => Ok(addrs.clone()),
                Err(kind) => Err(io::Error::from(*kind)),
            }
        }
    }

    #[tokio::test]
    async fn proxied_address_check_refuses_private_ips_local_domains_and_mixed_dns_while_allowing_proxy_dns()
     {
        assert!(owc_address::is_local_domain("localhost"));
        assert!(owc_address::is_local_domain("LOCALHOST."));
        assert!(owc_address::is_local_domain("app.localhost"));
        assert!(owc_address::is_local_domain("printer.local"));
        assert!(owc_address::is_local_domain("metadata.google.internal"));
        assert!(!owc_address::is_local_domain("example.com"));

        let no_dns = Fetcher::with(
            StubLookup(Err(io::ErrorKind::NotFound)),
            PublicOnly,
            Limits::default(),
            Pace::default(),
        );
        assert!(matches!(
            no_dns.addresses(&url("https://127.0.0.1/"), true).await,
            Err(Unreachable::Refused)
        ));
        assert!(matches!(
            no_dns.addresses(&url("https://10.0.0.1/"), true).await,
            Err(Unreachable::Refused)
        ));
        assert!(matches!(
            no_dns.addresses(&url("https://localhost/"), true).await,
            Err(Unreachable::Refused)
        ));
        assert!(matches!(
            no_dns
                .addresses(&url("https://intranet.internal/"), true)
                .await,
            Err(Unreachable::Refused)
        ));
        assert_eq!(
            no_dns
                .addresses(&url("https://example.com/"), true)
                .await
                .ok(),
            Some(Vec::new())
        );

        let mixed_dns = Fetcher::with(
            StubLookup(Ok(vec![
                "10.0.0.5:443".parse().unwrap(),
                "93.184.216.34:443".parse().unwrap(),
            ])),
            PublicOnly,
            Limits::default(),
            Pace::default(),
        );
        assert!(matches!(
            mixed_dns
                .addresses(&url("https://dual.example/"), true)
                .await,
            Err(Unreachable::Refused)
        ));
        assert_eq!(
            mixed_dns
                .addresses(&url("https://dual.example/"), false)
                .await
                .ok(),
            Some(vec!["93.184.216.34:443".parse().unwrap()])
        );
    }
}
