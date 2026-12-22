use std::fmt;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use anyhow::Result;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use url::Url;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const HEADER_TIMEOUT: Duration = Duration::from_secs(15);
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

impl fmt::Debug for AddressPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PublicOnly => f.write_str("AddressPolicy::PublicOnly"),
            Self::AllowLoopback => f.write_str("AddressPolicy::AllowLoopback"),
            Self::Custom(_) => f.write_str("AddressPolicy::Custom(..)"),
        }
    }
}

struct ProxyState {
    policy: AddressPolicy,
    lookup: Arc<dyn ProxyLookup>,
    max_transfer_bytes: u64,
    bytes_transferred: AtomicU64,
    transfer_capped: AtomicBool,
    capped_notify: Notify,
    blocked_requests: AtomicU64,
}

impl ProxyState {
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
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let state = Arc::new(ProxyState {
            policy,
            lookup,
            max_transfer_bytes,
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
        if self.state.is_capped() {
            return;
        }
        let notified = self.state.capped_notify.notified();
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
        Pin::new(&mut self.inner).poll_write(cx, buf)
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

async fn read_head<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<Option<(Vec<u8>, Vec<u8>)>> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(pos) = find_header_end(&buf) {
            let remainder = buf.split_off(pos + 4);
            return Ok(Some((buf, remainder)));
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
    let Ok(head_str) = std::str::from_utf8(&head) else {
        let _ = client.write_all(RESP_400).await;
        return Ok(());
    };
    let mut lines = head_str.split("\r\n");
    let Some(request_line) = lines.next() else {
        let _ = client.write_all(RESP_400).await;
        return Ok(());
    };
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        let _ = client.write_all(RESP_400).await;
        return Ok(());
    };
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        let _ = client.write_all(RESP_400).await;
        return Ok(());
    }

    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = parse_connect_authority(target) else {
            let _ = client.write_all(RESP_400).await;
            return Ok(());
        };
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
        let Some(mut upstream) = connect_any(&addrs).await else {
            let _ = client.write_all(RESP_502).await;
            let _ = client.shutdown().await;
            return Ok(());
        };
        client.write_all(RESP_200_CONNECT).await?;
        if !remainder.is_empty() {
            upstream.write_all(&remainder).await?;
        }
        let mut capped = CappedStream::new(upstream, Arc::clone(&state));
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
        return Ok(());
    };
    let lookup_host = raw_host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(raw_host);
    let port = url.port_or_known_default().unwrap_or(80);
    if port == 0 {
        let _ = client.write_all(RESP_400).await;
        return Ok(());
    }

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

    let Some(mut upstream) = connect_any(&addrs).await else {
        let _ = client.write_all(RESP_502).await;
        let _ = client.shutdown().await;
        return Ok(());
    };

    let mut origin_target = if url.path().is_empty() {
        "/".to_owned()
    } else {
        url.path().to_owned()
    };
    if let Some(query) = url.query() {
        origin_target.push('?');
        origin_target.push_str(query);
    }

    let mut out = String::with_capacity(head.len() + 64);
    out.push_str(method);
    out.push(' ');
    out.push_str(&origin_target);
    out.push_str(" HTTP/1.1\r\n");

    let mut has_host = false;
    let mut content_length: Option<u64> = None;
    let mut is_chunked = false;

    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let lower = name.trim().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "proxy-connection" | "proxy-authorization" | "connection" | "keep-alive" | "te"
        ) {
            continue;
        }
        if lower == "host" {
            has_host = true;
        } else if lower == "content-length" {
            content_length = value.trim().parse().ok();
        } else if lower == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
            is_chunked = true;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    if !has_host {
        if port == 80 {
            out.push_str(&format!("Host: {raw_host}\r\n"));
        } else {
            out.push_str(&format!("Host: {raw_host}:{port}\r\n"));
        }
    }
    out.push_str("Connection: close\r\n\r\n");

    upstream.write_all(out.as_bytes()).await?;
    if is_chunked {
        forward_chunked_body(&mut client, &mut upstream, &remainder).await?;
    } else if let Some(expected) = content_length {
        forward_fixed_body(&mut client, &mut upstream, &remainder, expected).await?;
    } else if !remainder.is_empty() {
        upstream.write_all(&remainder).await?;
    }
    upstream.flush().await?;

    let mut capped = CappedStream::new(upstream, Arc::clone(&state));
    let forward = async {
        loop {
            let Some((resp_head, resp_rem)) = read_head(&mut capped).await? else {
                break;
            };
            let status_code = parse_status_code(&resp_head);
            if matches!(status_code, Some(100..=199)) && status_code != Some(101) {
                client.write_all(&resp_head).await?;
                if !resp_rem.is_empty() {
                    client.write_all(&resp_rem).await?;
                }
                continue;
            }
            let rewritten = rewrite_response_head(&resp_head);
            client.write_all(&rewritten).await?;
            if !resp_rem.is_empty() {
                client.write_all(&resp_rem).await?;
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
    let remaining = expected.saturating_sub(initial as u64);
    if remaining > 0 {
        let mut limited = client.take(remaining);
        tokio::io::copy(&mut limited, upstream).await?;
    }
    Ok(())
}

async fn forward_chunked_body<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    client: &mut R,
    upstream: &mut W,
    remainder: &[u8],
) -> io::Result<()> {
    let mut buf = remainder.to_vec();
    let mut chunk = [0u8; 4096];
    loop {
        if !buf.is_empty() {
            upstream.write_all(&buf).await?;
            if buf.ends_with(b"0\r\n\r\n") {
                return Ok(());
            }
            buf.clear();
        }
        let read = tokio::time::timeout(HEADER_TIMEOUT, client.read(&mut chunk))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "chunk body timeout"))??;
        if read == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..read]);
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
}
