use std::fmt;
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use anyhow::Result;
use hyper_util::client::proxy::matcher::Matcher;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use url::Url;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const HEADER_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

const RESP_400: &[u8] =
    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const RESP_403: &[u8] = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const RESP_502: &[u8] =
    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const RESP_200_CONNECT: &[u8] = b"HTTP/1.1 200 Connection Established\r\n\r\n";

pub type LookupFuture<'a> = Pin<Box<dyn Future<Output = io::Result<Vec<SocketAddr>>> + Send + 'a>>;

pub trait ProxyLookup: Send + Sync + 'static {
    fn lookup<'a>(&'a self, host: &'a str, port: u16) -> LookupFuture<'a>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemLookup;

impl ProxyLookup for SystemLookup {
    fn lookup<'a>(&'a self, host: &'a str, port: u16) -> LookupFuture<'a> {
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host, port)).await?;
            Ok(addrs.collect())
        })
    }
}

#[derive(Clone, Default)]
pub enum AddressPolicy {
    #[default]
    PublicOnly,
    AllowLoopback,
    Custom(Arc<dyn Fn(SocketAddr) -> bool + Send + Sync>),
}

impl AddressPolicy {
    pub fn custom(allow: impl Fn(SocketAddr) -> bool + Send + Sync + 'static) -> Self {
        Self::Custom(Arc::new(allow))
    }

    pub fn allows(&self, addr: SocketAddr) -> bool {
        match self {
            Self::PublicOnly => owc_address::is_public(addr.ip()),
            Self::AllowLoopback => owc_address::is_public(addr.ip()) || addr.ip().is_loopback(),
            Self::Custom(allow) => allow(addr),
        }
    }
}

fn allows_connect_port(port: u16, restrict_connect_ports: bool) -> bool {
    if restrict_connect_ports {
        matches!(port, 80 | 443 | 8080 | 8443)
    } else {
        port != 0
    }
}

impl fmt::Debug for AddressPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PublicOnly => f.write_str("AddressPolicy::PublicOnly"),
            Self::AllowLoopback => f.write_str("AddressPolicy::AllowLoopback"),
            Self::Custom(_) => f.write_str("AddressPolicy::Custom(..)"),
        }
    }
}

#[derive(Clone)]
pub struct ProxyOptions {
    pub policy: AddressPolicy,
    pub lookup: Arc<dyn ProxyLookup>,
    pub max_transfer_bytes: u64,
    pub restrict_connect_ports: bool,
    pub use_system_proxy: bool,
}

#[derive(Clone)]
enum UpstreamMode {
    Direct,
    System,
    #[cfg(test)]
    Fixed(Arc<Matcher>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UpstreamProxy {
    host: String,
    port: u16,
    basic_auth: Option<String>,
}

struct ProxyState {
    policy: AddressPolicy,
    lookup: Arc<dyn ProxyLookup>,
    max_transfer_bytes: u64,
    restrict_connect_ports: bool,
    upstream: UpstreamMode,
    bytes_transferred: AtomicU64,
    transfer_capped: AtomicBool,
    capped_notify: Notify,
    blocked_requests: AtomicU64,
}

impl ProxyState {
    fn allows_connect_port(&self, port: u16) -> bool {
        allows_connect_port(port, self.restrict_connect_ports)
    }

    fn upstream_proxy_for(&self, scheme: &str, host: &str, port: u16) -> Option<UpstreamProxy> {
        match &self.upstream {
            UpstreamMode::Direct => None,
            UpstreamMode::System => {
                let matcher = Matcher::from_system();
                upstream_proxy_from(&matcher, scheme, host, port)
            }
            #[cfg(test)]
            UpstreamMode::Fixed(matcher) => upstream_proxy_from(matcher, scheme, host, port),
        }
    }

    fn is_capped(&self) -> bool {
        self.transfer_capped.load(Ordering::Acquire)
    }

    fn record_bytes(&self, amount: u64) -> bool {
        if amount == 0 {
            return !self.is_capped();
        }
        let previous = self.bytes_transferred.fetch_add(amount, Ordering::Relaxed);
        if previous.saturating_add(amount) > self.max_transfer_bytes {
            if !self.transfer_capped.swap(true, Ordering::AcqRel) {
                self.capped_notify.notify_waiters();
            }
            false
        } else {
            !self.is_capped()
        }
    }
}

pub struct LoopbackProxy {
    addr: SocketAddr,
    state: Arc<ProxyState>,
    shutdown: watch::Sender<bool>,
}

impl LoopbackProxy {
    pub async fn start(policy: AddressPolicy, max_transfer_bytes: u64) -> Result<Self> {
        Self::start_with_lookup(policy, Arc::new(SystemLookup), max_transfer_bytes).await
    }

    pub async fn start_with_lookup(
        policy: AddressPolicy,
        lookup: Arc<dyn ProxyLookup>,
        max_transfer_bytes: u64,
    ) -> Result<Self> {
        let restrict_connect_ports = matches!(policy, AddressPolicy::PublicOnly);
        Self::start_with_options(ProxyOptions {
            policy,
            lookup,
            max_transfer_bytes,
            restrict_connect_ports,
            use_system_proxy: false,
        })
        .await
    }

    pub async fn start_with_options(options: ProxyOptions) -> Result<Self> {
        let upstream = if options.use_system_proxy {
            UpstreamMode::System
        } else {
            UpstreamMode::Direct
        };
        Self::start_inner(options, upstream).await
    }

    async fn start_inner(options: ProxyOptions, upstream: UpstreamMode) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let state = Arc::new(ProxyState {
            policy: options.policy,
            lookup: options.lookup,
            max_transfer_bytes: options.max_transfer_bytes,
            restrict_connect_ports: options.restrict_connect_ports,
            upstream,
            bytes_transferred: AtomicU64::new(0),
            transfer_capped: AtomicBool::new(false),
            capped_notify: Notify::new(),
            blocked_requests: AtomicU64::new(0),
        });
        let (shutdown, mut shutdown_rx) = watch::channel(false);
        let loop_state = Arc::clone(&state);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _)) => {
                                let conn_state = Arc::clone(&loop_state);
                                let conn_shutdown = shutdown_rx.clone();
                                tokio::spawn(async move {
                                    let _ = handle_connection(stream, conn_state, conn_shutdown).await;
                                });
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
        });
        Ok(Self {
            addr,
            state,
            shutdown,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn proxy_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn bytes_transferred(&self) -> u64 {
        self.state.bytes_transferred.load(Ordering::Relaxed)
    }

    pub fn transfer_capped(&self) -> bool {
        self.state.is_capped()
    }

    pub async fn wait_capped(&self) {
        let notified = self.state.capped_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.state.is_capped() {
            return;
        }
        notified.await;
    }

    pub fn blocked_requests(&self) -> u64 {
        self.state.blocked_requests.load(Ordering::Relaxed)
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown.send(true);
    }
}

impl Drop for LoopbackProxy {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct CappedStream<S> {
    inner: S,
    state: Arc<ProxyState>,
}

impl<S> CappedStream<S> {
    fn new(inner: S, state: Arc<ProxyState>) -> Self {
        Self { inner, state }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for CappedStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.state.is_capped() {
            return Poll::Ready(Err(io::Error::other("transfer cap reached")));
        }
        let before = buf.filled().len();
        match Pin::new(&mut self.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                let read = buf.filled().len().saturating_sub(before) as u64;
                if !self.state.record_bytes(read) {
                    return Poll::Ready(Err(io::Error::other("transfer cap reached")));
                }
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for CappedStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.state.is_capped() {
            return Poll::Ready(Err(io::Error::other("transfer cap reached")));
        }
        match Pin::new(&mut self.inner).poll_write(cx, buf) {
            Poll::Ready(Ok(written)) => {
                if !self.state.record_bytes(written as u64) {
                    return Poll::Ready(Err(io::Error::other("transfer cap reached")));
                }
                Poll::Ready(Ok(written))
            }
            other => other,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

enum ResolveOutcome {
    Allowed(Vec<SocketAddr>),
    Refused,
    LookupFailed,
}

fn format_authority(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn is_local_domain(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
}

fn upstream_proxy_from(
    matcher: &Matcher,
    scheme: &str,
    host: &str,
    port: u16,
) -> Option<UpstreamProxy> {
    let authority = format_authority(host, port);
    let uri: http::Uri = format!("{scheme}://{authority}/").parse().ok()?;
    let intercept = matcher.intercept(&uri)?;
    if intercept.uri().scheme_str() != Some("http") {
        return None;
    }
    let proxy_host = intercept.uri().host()?.to_owned();
    let proxy_port = intercept.uri().port_u16().unwrap_or(80);
    let basic_auth = intercept
        .basic_auth()
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.contains('\r') && !value.contains('\n'))
        .map(str::to_owned);
    Some(UpstreamProxy {
        host: proxy_host,
        port: proxy_port,
        basic_auth,
    })
}

async fn resolve_and_check(host: &str, port: u16, state: &ProxyState) -> ResolveOutcome {
    let Ok(addrs) = tokio::time::timeout(CONNECT_TIMEOUT, state.lookup.lookup(host, port)).await
    else {
        return ResolveOutcome::LookupFailed;
    };
    let Ok(addrs) = addrs else {
        return ResolveOutcome::LookupFailed;
    };
    if addrs.is_empty() {
        return ResolveOutcome::Refused;
    }
    if addrs.iter().all(|&addr| state.policy.allows(addr)) {
        ResolveOutcome::Allowed(addrs)
    } else {
        ResolveOutcome::Refused
    }
}

async fn check_proxied_target(host: &str, port: u16, state: &ProxyState) -> ResolveOutcome {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return if state.policy.allows(SocketAddr::new(ip, port)) {
            ResolveOutcome::Allowed(Vec::new())
        } else {
            ResolveOutcome::Refused
        };
    }
    if is_local_domain(host) {
        return ResolveOutcome::Refused;
    }
    match tokio::time::timeout(CONNECT_TIMEOUT, state.lookup.lookup(host, port)).await {
        Ok(Ok(addrs)) if !addrs.is_empty() => {
            if addrs.iter().all(|&addr| state.policy.allows(addr)) {
                ResolveOutcome::Allowed(addrs)
            } else {
                ResolveOutcome::Refused
            }
        }
        _ => ResolveOutcome::Allowed(Vec::new()),
    }
}

async fn connect_any(addrs: &[SocketAddr]) -> Option<TcpStream> {
    for &addr in addrs {
        if let Ok(Ok(stream)) =
            tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await
        {
            return Some(stream);
        }
    }
    None
}

async fn connect_upstream_proxy(proxy: &UpstreamProxy) -> Option<TcpStream> {
    let host = proxy
        .host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(&proxy.host);
    let addrs: Vec<SocketAddr> =
        tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((host, proxy.port)))
            .await
            .ok()?
            .ok()?
            .collect();
    connect_any(&addrs).await
}

async fn connect_via_upstream_proxy(
    proxy: &UpstreamProxy,
    host: &str,
    port: u16,
) -> Option<(TcpStream, Vec<u8>)> {
    let mut stream = connect_upstream_proxy(proxy).await?;
    let authority = format_authority(host, port);
    let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(auth) = &proxy.basic_auth {
        req.push_str(&format!("Proxy-Authorization: {auth}\r\n"));
    }
    req.push_str("\r\n");
    tokio::time::timeout(IO_TIMEOUT, stream.write_all(req.as_bytes()))
        .await
        .ok()?
        .ok()?;
    let mut buf = Vec::with_capacity(2048);
    let head = read_head_with_buf(&mut stream, &mut buf).await.ok()??;
    if !matches!(parse_status_code(&head), Some(200..=299)) {
        return None;
    }
    Some((stream, buf))
}

async fn read_head<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<Option<(Vec<u8>, Vec<u8>)>> {
    let mut buf = Vec::with_capacity(2048);
    let Some(head) = read_head_with_buf(stream, &mut buf).await? else {
        return Ok(None);
    };
    Ok(Some((head, buf)))
}

async fn read_head_with_buf<S: AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut Vec<u8>,
) -> io::Result<Option<Vec<u8>>> {
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(pos) = find_header_end(buf) {
            let rest = buf.split_off(pos + 4);
            let head = std::mem::replace(buf, rest);
            return Ok(Some(head));
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "headers exceeded limit",
            ));
        }
        let read = tokio::time::timeout(HEADER_TIMEOUT, stream.read(&mut chunk))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "header timeout"))??;
        if read == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..read]);
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == b"\r\n\r\n")
}

fn has_invalid_line_endings(bytes: &[u8]) -> bool {
    bytes.iter().enumerate().any(|(idx, &byte)| {
        (byte == b'\n' && (idx == 0 || bytes[idx - 1] != b'\r'))
            || (byte == b'\r' && bytes.get(idx + 1) != Some(&b'\n'))
    })
}

fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty() && name == name.trim() && !name.bytes().any(|b| b <= 0x20 || b == 0x7f)
}

fn host_header_matches(host_value: &str, expected_host: &str, expected_port: u16) -> bool {
    if host_value.is_empty()
        || host_value.ends_with(':')
        || host_value.contains('/')
        || host_value.contains('@')
        || host_value.contains('?')
        || host_value.contains('#')
        || host_value.chars().any(char::is_whitespace)
    {
        return false;
    }
    let Ok(parsed) = Url::parse(&format!("http://{host_value}/")) else {
        return false;
    };
    parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.path() == "/"
        && parsed.query().is_none()
        && parsed.fragment().is_none()
        && parsed.host_str() == Some(expected_host)
        && parsed.port_or_known_default() == Some(expected_port)
}

fn parse_connect_authority(target: &str) -> Option<(String, u16)> {
    if target.is_empty()
        || target.contains('/')
        || target.contains('@')
        || target.chars().any(char::is_whitespace)
    {
        return None;
    }
    if let Some(rest) = target.strip_prefix('[') {
        let (host, port_str) = rest.split_once("]:")?;
        if host.is_empty() {
            return None;
        }
        let port: u16 = port_str.parse().ok()?;
        if port == 0 {
            return None;
        }
        return Some((host.to_owned(), port));
    }
    let (host, port_str) = target.rsplit_once(':')?;
    if host.is_empty() || host.contains(':') {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some((host.to_owned(), port))
}

async fn handle_connection(
    mut client: TcpStream,
    state: Arc<ProxyState>,
    mut shutdown: watch::Receiver<bool>,
) -> io::Result<()> {
    let Some((head, remainder)) = read_head(&mut client).await? else {
        return Ok(());
    };
    if state.is_capped() {
        let _ = client.write_all(RESP_403).await;
        let _ = client.shutdown().await;
        return Ok(());
    }
    if has_invalid_line_endings(&head) {
        let _ = client.write_all(RESP_400).await;
        let _ = client.shutdown().await;
        return Ok(());
    }
    let Ok(head_str) = std::str::from_utf8(&head) else {
        let _ = client.write_all(RESP_400).await;
        let _ = client.shutdown().await;
        return Ok(());
    };
    let mut lines = head_str.split("\r\n");
    let Some(request_line) = lines.next() else {
        let _ = client.write_all(RESP_400).await;
        let _ = client.shutdown().await;
        return Ok(());
    };
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        let _ = client.write_all(RESP_400).await;
        let _ = client.shutdown().await;
        return Ok(());
    };
    if method.is_empty() || (version != "HTTP/1.1" && version != "HTTP/1.0") {
        let _ = client.write_all(RESP_400).await;
        let _ = client.shutdown().await;
        return Ok(());
    }

    if method.eq_ignore_ascii_case("CONNECT") {
        for line in lines {
            if line.is_empty() {
                break;
            }
            let Some((name, _)) = line.split_once(':') else {
                let _ = client.write_all(RESP_400).await;
                let _ = client.shutdown().await;
                return Ok(());
            };
            if !is_valid_header_name(name) {
                let _ = client.write_all(RESP_400).await;
                let _ = client.shutdown().await;
                return Ok(());
            }
        }
        let Some((host, port)) = parse_connect_authority(target) else {
            let _ = client.write_all(RESP_400).await;
            let _ = client.shutdown().await;
            return Ok(());
        };
        if !state.allows_connect_port(port) {
            state.blocked_requests.fetch_add(1, Ordering::Relaxed);
            let _ = client.write_all(RESP_403).await;
            let _ = client.shutdown().await;
            return Ok(());
        }
        let (upstream, upstream_remainder) =
            if let Some(proxy) = state.upstream_proxy_for("https", &host, port) {
                if matches!(
                    check_proxied_target(&host, port, &state).await,
                    ResolveOutcome::Refused
                ) {
                    state.blocked_requests.fetch_add(1, Ordering::Relaxed);
                    let _ = client.write_all(RESP_403).await;
                    let _ = client.shutdown().await;
                    return Ok(());
                }
                let Some(pair) = connect_via_upstream_proxy(&proxy, &host, port).await else {
                    let _ = client.write_all(RESP_502).await;
                    let _ = client.shutdown().await;
                    return Ok(());
                };
                pair
            } else {
                let addrs = match resolve_and_check(&host, port, &state).await {
                    ResolveOutcome::Allowed(addrs) => addrs,
                    ResolveOutcome::Refused => {
                        state.blocked_requests.fetch_add(1, Ordering::Relaxed);
                        let _ = client.write_all(RESP_403).await;
                        let _ = client.shutdown().await;
                        return Ok(());
                    }
                    ResolveOutcome::LookupFailed => {
                        let _ = client.write_all(RESP_502).await;
                        let _ = client.shutdown().await;
                        return Ok(());
                    }
                };
                let Some(upstream) = connect_any(&addrs).await else {
                    let _ = client.write_all(RESP_502).await;
                    let _ = client.shutdown().await;
                    return Ok(());
                };
                (upstream, Vec::new())
            };
        let mut capped = CappedStream::new(upstream, Arc::clone(&state));
        client.write_all(RESP_200_CONNECT).await?;
        if !upstream_remainder.is_empty() {
            if !state.record_bytes(upstream_remainder.len() as u64) {
                let _ = client.shutdown().await;
                return Ok(());
            }
            client.write_all(&upstream_remainder).await?;
        }
        if !remainder.is_empty() {
            capped.write_all(&remainder).await?;
        }
        tokio::select! {
            biased;
            _ = shutdown.changed() => {}
            _ = tokio::io::copy_bidirectional(&mut client, &mut capped) => {}
        }
        let _ = client.shutdown().await;
        return Ok(());
    }

    let Ok(url) = Url::parse(target) else {
        let _ = client.write_all(RESP_400).await;
        let _ = client.shutdown().await;
        return Ok(());
    };
    if url.scheme() != "http" || !url.username().is_empty() || url.password().is_some() {
        state.blocked_requests.fetch_add(1, Ordering::Relaxed);
        let _ = client.write_all(RESP_403).await;
        let _ = client.shutdown().await;
        return Ok(());
    }
    let Some(raw_host) = url.host_str() else {
        let _ = client.write_all(RESP_400).await;
        let _ = client.shutdown().await;
        return Ok(());
    };
    let lookup_host = raw_host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(raw_host);
    let port = url.port_or_known_default().unwrap_or(80);
    if port == 0 {
        let _ = client.write_all(RESP_400).await;
        let _ = client.shutdown().await;
        return Ok(());
    }

    let mut origin_target = if url.path().is_empty() {
        "/".to_owned()
    } else {
        url.path().to_owned()
    };
    if let Some(query) = url.query() {
        origin_target.push('?');
        origin_target.push_str(query);
    }

    let upstream_proxy = state.upstream_proxy_for("http", lookup_host, port);
    let request_target = if upstream_proxy.is_some() {
        if port == 80 {
            format!("http://{raw_host}{origin_target}")
        } else {
            format!("http://{raw_host}:{port}{origin_target}")
        }
    } else {
        origin_target
    };

    let mut out = String::with_capacity(head.len() + 64);
    out.push_str(method);
    out.push(' ');
    out.push_str(&request_target);
    out.push_str(" HTTP/1.1\r\n");

    let mut has_host = false;
    let mut content_length: Option<u64> = None;
    let mut has_transfer_encoding = false;
    let mut is_chunked = false;

    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            let _ = client.write_all(RESP_400).await;
            let _ = client.shutdown().await;
            return Ok(());
        };
        if !is_valid_header_name(name) {
            let _ = client.write_all(RESP_400).await;
            let _ = client.shutdown().await;
            return Ok(());
        }
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "proxy-connection" | "proxy-authorization" | "connection" | "keep-alive" | "te"
        ) {
            continue;
        }
        if lower == "host" {
            if has_host || !host_header_matches(value.trim(), raw_host, port) {
                let _ = client.write_all(RESP_400).await;
                let _ = client.shutdown().await;
                return Ok(());
            }
            has_host = true;
            continue;
        }
        if lower == "content-length" {
            let trimmed = value.trim();
            let parsed = (!trimmed.is_empty() && trimmed.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| trimmed.parse::<u64>().ok())
                .flatten();
            let Some(parsed) = parsed else {
                let _ = client.write_all(RESP_400).await;
                let _ = client.shutdown().await;
                return Ok(());
            };
            if content_length.is_some() {
                let _ = client.write_all(RESP_400).await;
                let _ = client.shutdown().await;
                return Ok(());
            }
            content_length = Some(parsed);
        } else if lower == "transfer-encoding" {
            if has_transfer_encoding || !value.trim().eq_ignore_ascii_case("chunked") {
                let _ = client.write_all(RESP_400).await;
                let _ = client.shutdown().await;
                return Ok(());
            }
            has_transfer_encoding = true;
            is_chunked = true;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }

    if has_transfer_encoding && content_length.is_some() {
        let _ = client.write_all(RESP_400).await;
        let _ = client.shutdown().await;
        return Ok(());
    }
    if !is_chunked && content_length.is_none() && !remainder.is_empty() {
        let _ = client.write_all(RESP_400).await;
        let _ = client.shutdown().await;
        return Ok(());
    }
    if let Some(expected) = content_length
        && (remainder.len() as u64) > expected
    {
        let _ = client.write_all(RESP_400).await;
        let _ = client.shutdown().await;
        return Ok(());
    }

    if port == 80 {
        out.push_str(&format!("Host: {raw_host}\r\n"));
    } else {
        out.push_str(&format!("Host: {raw_host}:{port}\r\n"));
    }
    if let Some(auth) = upstream_proxy
        .as_ref()
        .and_then(|proxy| proxy.basic_auth.as_deref())
    {
        out.push_str(&format!("Proxy-Authorization: {auth}\r\n"));
    }
    out.push_str("Connection: close\r\n\r\n");

    let upstream = if let Some(proxy) = &upstream_proxy {
        if matches!(
            check_proxied_target(lookup_host, port, &state).await,
            ResolveOutcome::Refused
        ) {
            state.blocked_requests.fetch_add(1, Ordering::Relaxed);
            let _ = client.write_all(RESP_403).await;
            let _ = client.shutdown().await;
            return Ok(());
        }
        let Some(upstream) = connect_upstream_proxy(proxy).await else {
            let _ = client.write_all(RESP_502).await;
            let _ = client.shutdown().await;
            return Ok(());
        };
        upstream
    } else {
        let addrs = match resolve_and_check(lookup_host, port, &state).await {
            ResolveOutcome::Allowed(addrs) => addrs,
            ResolveOutcome::Refused => {
                state.blocked_requests.fetch_add(1, Ordering::Relaxed);
                let _ = client.write_all(RESP_403).await;
                let _ = client.shutdown().await;
                return Ok(());
            }
            ResolveOutcome::LookupFailed => {
                let _ = client.write_all(RESP_502).await;
                let _ = client.shutdown().await;
                return Ok(());
            }
        };

        let Some(upstream) = connect_any(&addrs).await else {
            let _ = client.write_all(RESP_502).await;
            let _ = client.shutdown().await;
            return Ok(());
        };
        upstream
    };

    let mut capped = CappedStream::new(upstream, Arc::clone(&state));
    capped.write_all(out.as_bytes()).await?;
    if is_chunked {
        forward_chunked_body(&mut client, &mut capped, &remainder).await?;
    } else if let Some(expected) = content_length {
        forward_fixed_body(&mut client, &mut capped, &remainder, expected).await?;
    }
    capped.flush().await?;

    let forward = async {
        let mut resp_buf = Vec::with_capacity(2048);
        loop {
            let Some(resp_head) = read_head_with_buf(&mut capped, &mut resp_buf).await? else {
                break;
            };
            let status_code = parse_status_code(&resp_head);
            if matches!(status_code, Some(100..=199)) && status_code != Some(101) {
                client.write_all(&resp_head).await?;
                client.flush().await?;
                continue;
            }
            let rewritten = rewrite_response_head(&resp_head);
            client.write_all(&rewritten).await?;
            if !resp_buf.is_empty() {
                client.write_all(&resp_buf).await?;
                resp_buf.clear();
            }
            tokio::io::copy(&mut capped, &mut client).await?;
            break;
        }
        io::Result::Ok(())
    };

    tokio::select! {
        biased;
        _ = shutdown.changed() => {}
        _ = forward => {}
    }
    let _ = client.shutdown().await;
    Ok(())
}

fn parse_status_code(head: &[u8]) -> Option<u16> {
    let text = std::str::from_utf8(head).ok()?;
    let line = text.split("\r\n").next()?;
    line.split_whitespace().nth(1)?.parse().ok()
}

fn rewrite_response_head(head: &[u8]) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(head) else {
        return head.to_vec();
    };
    let mut lines = text.split("\r\n");
    let Some(status_line) = lines.next() else {
        return head.to_vec();
    };
    let mut out = String::with_capacity(head.len() + 32);
    out.push_str(status_line);
    out.push_str("\r\n");
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, _)) = line.split_once(':') {
            let lower = name.trim().to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "connection" | "keep-alive" | "proxy-connection"
            ) {
                continue;
            }
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str("Connection: close\r\n\r\n");
    out.into_bytes()
}

async fn forward_fixed_body<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    client: &mut R,
    upstream: &mut W,
    remainder: &[u8],
    expected: u64,
) -> io::Result<()> {
    let initial = (remainder.len() as u64).min(expected) as usize;
    if initial > 0 {
        upstream.write_all(&remainder[..initial]).await?;
    }
    let mut remaining = expected.saturating_sub(initial as u64);
    let mut buf = [0u8; 8192];
    while remaining > 0 {
        let want = (buf.len() as u64).min(remaining) as usize;
        let read = tokio::time::timeout(IO_TIMEOUT, client.read(&mut buf[..want]))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "request body timeout"))??;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "unexpected eof in request body",
            ));
        }
        upstream.write_all(&buf[..read]).await?;
        remaining -= read as u64;
    }
    Ok(())
}

async fn read_more_body<R: AsyncRead + Unpin>(
    client: &mut R,
    buf: &mut Vec<u8>,
    timeout_msg: &'static str,
) -> io::Result<()> {
    let mut chunk = [0u8; 4096];
    let read = tokio::time::timeout(IO_TIMEOUT, client.read(&mut chunk))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, timeout_msg))??;
    if read == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "unexpected eof in request body",
        ));
    }
    buf.extend_from_slice(&chunk[..read]);
    Ok(())
}

async fn read_crlf_line<R: AsyncRead + Unpin>(
    client: &mut R,
    buf: &mut Vec<u8>,
    max_len: usize,
) -> io::Result<Vec<u8>> {
    loop {
        if let Some(pos) = buf.windows(2).position(|window| window == b"\r\n") {
            if buf[..pos].contains(&b'\r') || buf[..pos].contains(&b'\n') {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid line ending in chunked body",
                ));
            }
            let line = buf[..pos + 2].to_vec();
            buf.drain(..pos + 2);
            return Ok(line);
        }
        if buf
            .iter()
            .enumerate()
            .any(|(idx, &byte)| byte == b'\n' && (idx == 0 || buf[idx - 1] != b'\r'))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "bare LF in chunked body",
            ));
        }
        if buf.len() >= max_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "chunk line exceeded limit",
            ));
        }
        read_more_body(client, buf, "chunk body timeout").await?;
    }
}

fn parse_chunk_size(line: &[u8]) -> io::Result<u64> {
    let body = line
        .strip_suffix(b"\r\n")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing chunk CRLF"))?;
    let text = std::str::from_utf8(body)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-utf8 chunk size"))?;
    let size_part = match text.split_once(';') {
        Some((size, _)) => size.trim_end_matches([' ', '\t']),
        None => text,
    };
    if size_part.is_empty() || !size_part.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid chunk size",
        ));
    }
    u64::from_str_radix(size_part, 16)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "chunk size overflow"))
}

async fn forward_chunked_body<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    client: &mut R,
    upstream: &mut W,
    remainder: &[u8],
) -> io::Result<()> {
    let mut buf = remainder.to_vec();
    loop {
        let size_line = read_crlf_line(client, &mut buf, 8192).await?;
        let chunk_size = parse_chunk_size(&size_line)?;
        upstream.write_all(&size_line).await?;
        if chunk_size == 0 {
            let mut trailer_bytes = 0usize;
            loop {
                let trailer = read_crlf_line(client, &mut buf, MAX_HEADER_BYTES).await?;
                trailer_bytes = trailer_bytes.saturating_add(trailer.len());
                if trailer_bytes > MAX_HEADER_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "chunk trailers exceeded limit",
                    ));
                }
                upstream.write_all(&trailer).await?;
                if trailer == b"\r\n" {
                    return Ok(());
                }
            }
        }
        let mut remaining = chunk_size;
        while remaining > 0 {
            if buf.is_empty() {
                read_more_body(client, &mut buf, "chunk body timeout").await?;
            }
            let take = (buf.len() as u64).min(remaining) as usize;
            upstream.write_all(&buf[..take]).await?;
            buf.drain(..take);
            remaining -= take as u64;
        }
        while buf.len() < 2 {
            read_more_body(client, &mut buf, "chunk body timeout").await?;
        }
        if &buf[..2] != b"\r\n" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing CRLF after chunk data",
            ));
        }
        upstream.write_all(b"\r\n").await?;
        buf.drain(..2);
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use super::*;

    struct StaticLookup(Vec<SocketAddr>);

    impl ProxyLookup for StaticLookup {
        fn lookup<'a>(&'a self, _host: &'a str, _port: u16) -> LookupFuture<'a> {
            let addrs = self.0.clone();
            Box::pin(async move { Ok(addrs) })
        }
    }

    #[test]
    fn connect_authority_parser_handles_ipv4_ipv6_and_rejects_bad_inputs() {
        assert_eq!(
            parse_connect_authority("example.com:443"),
            Some(("example.com".to_owned(), 443))
        );
        assert_eq!(
            parse_connect_authority("[::1]:8443"),
            Some(("::1".to_owned(), 8443))
        );
        assert_eq!(parse_connect_authority("example.com:0"), None);
        assert_eq!(parse_connect_authority("user:pass@example.com:443"), None);
        assert_eq!(parse_connect_authority("example.com/path:443"), None);
        assert_eq!(parse_connect_authority("example.com"), None);
    }

    #[tokio::test]
    async fn public_only_refuses_when_any_resolved_address_is_private() {
        let lookup = Arc::new(StaticLookup(vec![
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(93, 184, 215, 14)), 80),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 80),
        ]));
        let proxy =
            LoopbackProxy::start_with_lookup(AddressPolicy::PublicOnly, lookup, 1024 * 1024)
                .await
                .unwrap();
        let mut client = TcpStream::connect(proxy.addr()).await.unwrap();
        client
            .write_all(b"GET http://dual.example/ HTTP/1.1\r\nHost: dual.example\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 403 Forbidden"), "{response}");
        assert_eq!(proxy.blocked_requests(), 1);
    }

    #[tokio::test]
    async fn proxy_enforces_transfer_byte_cap_and_refuses_subsequent_requests() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut req = [0u8; 1024];
                    let _ = stream.read(&mut req).await;
                    let body = vec![b'A'; 4096];
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                });
            }
        });

        let proxy = LoopbackProxy::start(AddressPolicy::AllowLoopback, 512)
            .await
            .unwrap();
        let mut client = TcpStream::connect(proxy.addr()).await.unwrap();
        client
            .write_all(
                format!("GET http://{server_addr}/big HTTP/1.1\r\nHost: {server_addr}\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let mut received = Vec::new();
        let _ = client.read_to_end(&mut received).await;
        assert!(proxy.transfer_capped());
        assert!(proxy.bytes_transferred() > 512);

        let mut second = TcpStream::connect(proxy.addr()).await.unwrap();
        second
            .write_all(
                format!("GET http://{server_addr}/second HTTP/1.1\r\nHost: {server_addr}\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let mut response = String::new();
        second.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 403 Forbidden"), "{response}");
    }

    async fn send_raw_request(addr: SocketAddr, payload: &[u8]) -> String {
        let mut client = TcpStream::connect(addr).await.unwrap();
        client.write_all(payload).await.unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).await.unwrap();
        response
    }

    #[tokio::test]
    async fn proxy_rejects_malformed_and_smuggled_http_request_headers() {
        let proxy = LoopbackProxy::start(AddressPolicy::AllowLoopback, 1024 * 1024)
            .await
            .unwrap();

        let te_and_cl = send_raw_request(
            proxy.addr(),
            b"POST http://127.0.0.1:80/upload HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n",
        )
        .await;
        assert!(
            te_and_cl.starts_with("HTTP/1.1 400 Bad Request"),
            "{te_and_cl}"
        );

        let dup_cl = send_raw_request(
            proxy.addr(),
            b"POST http://127.0.0.1:80/upload HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\nhello",
        )
        .await;
        assert!(dup_cl.starts_with("HTTP/1.1 400 Bad Request"), "{dup_cl}");

        let mismatched_host = send_raw_request(
            proxy.addr(),
            b"GET http://127.0.0.1:80/ HTTP/1.1\r\nHost: evil.example\r\n\r\n",
        )
        .await;
        assert!(
            mismatched_host.starts_with("HTTP/1.1 400 Bad Request"),
            "{mismatched_host}"
        );

        let mismatched_port = send_raw_request(
            proxy.addr(),
            b"GET http://127.0.0.1:8080/ HTTP/1.1\r\nHost: 127.0.0.1:80\r\n\r\n",
        )
        .await;
        assert!(
            mismatched_port.starts_with("HTTP/1.1 400 Bad Request"),
            "{mismatched_port}"
        );

        let dup_host = send_raw_request(
            proxy.addr(),
            b"GET http://127.0.0.1:80/ HTTP/1.1\r\nHost: 127.0.0.1\r\nHost: 127.0.0.1\r\n\r\n",
        )
        .await;
        assert!(
            dup_host.starts_with("HTTP/1.1 400 Bad Request"),
            "{dup_host}"
        );

        let bare_lf = send_raw_request(
            proxy.addr(),
            b"GET http://127.0.0.1:80/ HTTP/1.1\r\nHost: 127.0.0.1\nX-Injected: 1\r\n\r\n",
        )
        .await;
        assert!(bare_lf.starts_with("HTTP/1.1 400 Bad Request"), "{bare_lf}");

        let space_before_colon = send_raw_request(
            proxy.addr(),
            b"GET http://127.0.0.1:80/ HTTP/1.1\r\nHost : 127.0.0.1\r\n\r\n",
        )
        .await;
        assert!(
            space_before_colon.starts_with("HTTP/1.1 400 Bad Request"),
            "{space_before_colon}"
        );

        let unexpected_body = send_raw_request(
            proxy.addr(),
            b"GET http://127.0.0.1:80/ HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\nsmuggled",
        )
        .await;
        assert!(
            unexpected_body.starts_with("HTTP/1.1 400 Bad Request"),
            "{unexpected_body}"
        );
    }

    #[tokio::test]
    async fn proxy_forwards_split_chunked_body_containing_false_terminator_in_data() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<Vec<u8>>();
        let (part1_tx, part1_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut received = Vec::new();
            let mut buf = [0u8; 1024];
            let mut part1_tx = Some(part1_tx);
            loop {
                let n = stream.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                received.extend_from_slice(&buf[..n]);
                if part1_tx.is_some()
                    && received
                        .windows(b"prefix-0\r\n\r\n".len())
                        .any(|w| w == b"prefix-0\r\n\r\n")
                    && let Some(signal) = part1_tx.take()
                {
                    let _ = signal.send(());
                }
                if received.ends_with(b"\r\n0\r\n\r\n") {
                    break;
                }
            }
            let _ = tx.send(received);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await;
            let _ = stream.shutdown().await;
        });

        let proxy = LoopbackProxy::start(AddressPolicy::AllowLoopback, 1024 * 1024)
            .await
            .unwrap();
        let mut client = TcpStream::connect(proxy.addr()).await.unwrap();
        let payload_part_1 = b"prefix-0\r\n\r\n";
        let payload_part_2 = b"-suffix";
        let total_len = payload_part_1.len() + payload_part_2.len();
        let head = format!(
            "POST http://{server_addr}/chunked HTTP/1.1\r\nHost: {server_addr}\r\nTransfer-Encoding: chunked\r\n\r\n{total_len:x}\r\n"
        );
        client.write_all(head.as_bytes()).await.unwrap();
        client.write_all(payload_part_1).await.unwrap();
        client.flush().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), part1_rx)
            .await
            .expect("upstream did not receive first chunk part")
            .unwrap();
        client.write_all(payload_part_2).await.unwrap();
        client.write_all(b"\r\n0\r\n\r\n").await.unwrap();
        client.flush().await.unwrap();

        let mut response = String::new();
        tokio::time::timeout(Duration::from_secs(5), client.read_to_string(&mut response))
            .await
            .unwrap()
            .unwrap();
        assert!(response.ends_with("\r\n\r\nok"), "{response}");

        let upstream_raw = rx.await.unwrap();
        let upstream_text = String::from_utf8(upstream_raw).unwrap();
        let expected_chunk = format!("{total_len:x}\r\nprefix-0\r\n\r\n-suffix\r\n0\r\n\r\n");
        assert!(
            upstream_text.ends_with(&expected_chunk),
            "upstream did not receive intact chunked body: {upstream_text:?}"
        );
    }

    #[tokio::test]
    async fn proxy_handles_103_early_hints_and_200_ok_in_one_tcp_write() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_addr = listener.local_addr().unwrap();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = stream.read(&mut req).await;
            let combined = concat!(
                "HTTP/1.1 103 Early Hints\r\n",
                "Link: </style.css>; rel=preload; as=style\r\n",
                "\r\n",
                "HTTP/1.1 200 OK\r\n",
                "Connection: keep-alive\r\n",
                "Content-Length: 5\r\n",
                "\r\n",
                "hello"
            );
            let _ = stream.write_all(combined.as_bytes()).await;
            let _ = stream.flush().await;
            let _ = done_rx.await;
        });

        let proxy = LoopbackProxy::start(AddressPolicy::AllowLoopback, 1024 * 1024)
            .await
            .unwrap();
        let mut client = TcpStream::connect(proxy.addr()).await.unwrap();
        client
            .write_all(
                format!("GET http://{server_addr}/hints HTTP/1.1\r\nHost: {server_addr}\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();

        let mut response = Vec::new();
        let mut buf = [0u8; 1024];
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !response.ends_with(b"hello") {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let n = tokio::time::timeout(remaining, client.read(&mut buf))
                .await
                .expect("timed out waiting for 200 OK after 103 Early Hints")
                .unwrap();
            if n == 0 {
                break;
            }
            response.extend_from_slice(&buf[..n]);
        }
        let _ = done_tx.send(());
        let text = String::from_utf8(response).unwrap();
        assert!(text.starts_with("HTTP/1.1 103 Early Hints\r\n"), "{text}");
        assert!(text.contains("HTTP/1.1 200 OK\r\n"), "{text}");
        assert!(text.contains("Connection: close\r\n\r\nhello"), "{text}");
        assert!(!text.contains("Connection: keep-alive"), "{text}");
    }

    #[tokio::test]
    async fn proxy_meters_upload_bytes_against_transfer_cap() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut sink = [0u8; 1024];
                    while let Ok(n) = stream.read(&mut sink).await {
                        if n == 0 {
                            break;
                        }
                    }
                });
            }
        });

        let proxy = LoopbackProxy::start(AddressPolicy::AllowLoopback, 512)
            .await
            .unwrap();
        let mut client = TcpStream::connect(proxy.addr()).await.unwrap();
        let upload = vec![b'U'; 4096];
        let head = format!(
            "POST http://{server_addr}/upload HTTP/1.1\r\nHost: {server_addr}\r\nContent-Length: {}\r\n\r\n",
            upload.len()
        );
        let _ = client.write_all(head.as_bytes()).await;
        let _ = client.write_all(&upload).await;
        let _ = client.flush().await;

        tokio::time::timeout(Duration::from_secs(2), proxy.wait_capped())
            .await
            .expect("upload did not trigger transfer cap");
        assert!(proxy.transfer_capped());
        assert!(proxy.bytes_transferred() > 512);

        let after = send_raw_request(
            proxy.addr(),
            format!("GET http://{server_addr}/after HTTP/1.1\r\nHost: {server_addr}\r\n\r\n")
                .as_bytes(),
        )
        .await;
        assert!(after.starts_with("HTTP/1.1 403 Forbidden"), "{after}");
    }

    #[tokio::test]
    async fn public_only_restricts_connect_to_standard_web_ports() {
        let lookup = Arc::new(StaticLookup(vec![SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(93, 184, 215, 14)),
            22,
        )]));
        let proxy =
            LoopbackProxy::start_with_lookup(AddressPolicy::PublicOnly, lookup, 1024 * 1024)
                .await
                .unwrap();

        let ssh = send_raw_request(
            proxy.addr(),
            b"CONNECT example.com:22 HTTP/1.1\r\nHost: example.com:22\r\n\r\n",
        )
        .await;
        assert!(ssh.starts_with("HTTP/1.1 403 Forbidden"), "{ssh}");
        assert_eq!(proxy.blocked_requests(), 1);

        let smtp = send_raw_request(
            proxy.addr(),
            b"CONNECT example.com:25 HTTP/1.1\r\nHost: example.com:25\r\n\r\n",
        )
        .await;
        assert!(smtp.starts_with("HTTP/1.1 403 Forbidden"), "{smtp}");
        assert_eq!(proxy.blocked_requests(), 2);

        assert!(allows_connect_port(80, true));
        assert!(allows_connect_port(443, true));
        assert!(allows_connect_port(8080, true));
        assert!(allows_connect_port(8443, true));
        assert!(!allows_connect_port(22, true));
        assert!(allows_connect_port(54321, false));
        assert!(!allows_connect_port(0, false));
    }

    #[tokio::test]
    async fn custom_policy_with_restrict_connect_ports_refuses_non_web_port_and_allows_443() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = upstream.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = upstream.accept().await {
                let mut buf = [0u8; 4];
                if stream.read_exact(&mut buf).await.is_ok() {
                    let _ = stream.write_all(b"pong").await;
                }
            }
        });

        let lookup = Arc::new(StaticLookup(vec![upstream_addr]));
        let proxy = LoopbackProxy::start_with_options(ProxyOptions {
            policy: AddressPolicy::custom(move |addr| addr == upstream_addr),
            lookup,
            max_transfer_bytes: 1024 * 1024,
            restrict_connect_ports: true,
            use_system_proxy: false,
        })
        .await
        .unwrap();

        let refused = send_raw_request(
            proxy.addr(),
            b"CONNECT example.com:9999 HTTP/1.1\r\nHost: example.com:9999\r\n\r\n",
        )
        .await;
        assert!(refused.starts_with("HTTP/1.1 403 Forbidden"), "{refused}");
        assert_eq!(proxy.blocked_requests(), 1);

        let mut client = TcpStream::connect(proxy.addr()).await.unwrap();
        client
            .write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n")
            .await
            .unwrap();
        let mut head = [0u8; RESP_200_CONNECT.len()];
        client.read_exact(&mut head).await.unwrap();
        assert_eq!(&head, RESP_200_CONNECT);
        client.write_all(b"ping").await.unwrap();
        let mut reply = [0u8; 4];
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"pong");
        assert_eq!(proxy.blocked_requests(), 1);
    }

    struct FailingLookup;

    impl ProxyLookup for FailingLookup {
        fn lookup<'a>(&'a self, _host: &'a str, _port: u16) -> LookupFuture<'a> {
            Box::pin(async { Err(io::Error::new(io::ErrorKind::NotFound, "no local dns")) })
        }
    }

    #[tokio::test]
    async fn upstream_http_proxy_chaining_forwards_connect_and_http_while_refusing_private_targets()
    {
        let corp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let corp_addr = corp.local_addr().unwrap();
        tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut stream, _)) = corp.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let Ok(Some((head, _))) = read_head(&mut stream).await else {
                        return;
                    };
                    let head_str = std::str::from_utf8(&head).unwrap_or("");
                    if head_str.starts_with("CONNECT example.com:443 HTTP/1.1\r\n")
                        && head_str.contains("Proxy-Authorization: Basic ")
                    {
                        let _ = stream.write_all(RESP_200_CONNECT).await;
                        let mut ping = [0u8; 4];
                        if stream.read_exact(&mut ping).await.is_ok() {
                            let _ = stream.write_all(b"pong").await;
                        }
                    } else if head_str.starts_with("GET http://example.com/hello HTTP/1.1\r\n")
                        && head_str.contains("Proxy-Authorization: Basic ")
                    {
                        let _ = stream
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nworld",
                            )
                            .await;
                    }
                });
            }
        });

        let matcher = Arc::new(
            Matcher::builder()
                .all(format!("http://priya:secret@{corp_addr}"))
                .build(),
        );
        let proxy = LoopbackProxy::start_inner(
            ProxyOptions {
                policy: AddressPolicy::PublicOnly,
                lookup: Arc::new(FailingLookup),
                max_transfer_bytes: 1024 * 1024,
                restrict_connect_ports: true,
                use_system_proxy: true,
            },
            UpstreamMode::Fixed(matcher),
        )
        .await
        .unwrap();

        let refused_ip = send_raw_request(
            proxy.addr(),
            b"CONNECT 127.0.0.1:443 HTTP/1.1\r\nHost: 127.0.0.1:443\r\n\r\n",
        )
        .await;
        assert!(
            refused_ip.starts_with("HTTP/1.1 403 Forbidden"),
            "{refused_ip}"
        );

        let refused_local = send_raw_request(
            proxy.addr(),
            b"GET http://localhost/secret HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        assert!(
            refused_local.starts_with("HTTP/1.1 403 Forbidden"),
            "{refused_local}"
        );
        assert_eq!(proxy.blocked_requests(), 2);

        let mut client = TcpStream::connect(proxy.addr()).await.unwrap();
        client
            .write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n")
            .await
            .unwrap();
        let mut head = [0u8; RESP_200_CONNECT.len()];
        client.read_exact(&mut head).await.unwrap();
        assert_eq!(&head, RESP_200_CONNECT);
        client.write_all(b"ping").await.unwrap();
        let mut reply = [0u8; 4];
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"pong");

        let http_reply = send_raw_request(
            proxy.addr(),
            b"GET http://example.com/hello HTTP/1.1\r\nHost: example.com\r\n\r\n",
        )
        .await;
        assert!(http_reply.starts_with("HTTP/1.1 200 OK"), "{http_reply}");
        assert!(http_reply.ends_with("world"), "{http_reply}");
    }
}
