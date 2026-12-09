use std::collections::VecDeque;
use std::io;
use std::net::IpAddr;
use std::time::Duration;

use futures::prelude::*;
use libp2p::multiaddr::Protocol;
use libp2p::request_response::Codec;
use libp2p::{Multiaddr, PeerId, StreamProtocol};
use minicbor::{Decode, Decoder, Encode};
use tokio::time::Instant;

use crate::policy::DialPolicy;
use crate::reach::Reach;

pub(crate) const LINE_PROTOCOL: StreamProtocol = StreamProtocol::new("/owc/line/1.0.0");
pub(crate) const LINE_VERSION: u32 = 1;
pub(crate) const MAX_LINE_FRAME_BYTES: usize = 8192;
pub const MAX_SMALL_MESSAGE_BYTES: usize = 4096;
pub(crate) const MAX_CALLBACK_ADDRS: usize = 4;
pub(crate) const MAX_CALLBACK_INPUT_ADDRS: usize = 16;
pub(crate) const MAX_ANNOUNCED_HOLDERS: usize = 4;
pub(crate) const MAX_ADDR_LEN: usize = 128;

pub(crate) const REQ_REGISTER_LINE: u32 = 1;
pub(crate) const REQ_FIND_LINES: u32 = 2;
pub(crate) const REQ_DELIVER: u32 = 3;
pub(crate) const REQ_INCOMING_MESSAGE: u32 = 4;
pub(crate) const REQ_REQUEST_CALLBACK: u32 = 5;
pub(crate) const REQ_CALLBACK_NOTICE: u32 = 6;
pub(crate) const REQ_DIRECT_MESSAGE: u32 = 7;
pub(crate) const REQ_UNREGISTER_LINE: u32 = 8;
pub(crate) const REQ_REQUEST_PUNCH: u32 = 9;
pub(crate) const REQ_PUNCH_NOTICE: u32 = 10;
pub(crate) const REQ_LINE_CLOSED: u32 = 11;

pub(crate) const RESP_REGISTERED: u32 = 1;
pub(crate) const RESP_LINES: u32 = 2;
pub(crate) const RESP_DELIVERED: u32 = 3;
pub(crate) const RESP_ACCEPTED: u32 = 4;
pub(crate) const RESP_FORWARDED: u32 = 5;
pub(crate) const RESP_ERROR: u32 = 6;
pub(crate) const RESP_PUNCH_READY: u32 = 7;

pub(crate) const ERR_NOT_OPEN: u32 = 1;
pub(crate) const ERR_NOT_HELD: u32 = 2;
pub(crate) const ERR_TOO_LARGE: u32 = 3;
pub(crate) const ERR_INVALID: u32 = 4;
pub(crate) const ERR_OVERLOADED: u32 = 5;
pub(crate) const ERR_UNAUTHORIZED: u32 = 6;
pub(crate) const ERR_TIMED_OUT: u32 = 7;
pub(crate) const ERR_DELIVERY_FAILED: u32 = 8;
pub(crate) const ERR_CANNOT_PUNCH: u32 = 9;

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct LineHolder {
    #[n(0)]
    #[cbor(with = "minicbor::bytes")]
    pub peer_id: [u8; 32],
    #[n(1)]
    pub addrs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineLookup {
    pub reach: Reach,
    pub holders: Vec<LineHolder>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmallMessage {
    pub from: [u8; 32],
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct WireRequest {
    #[n(0)]
    pub(crate) version: u32,
    #[n(1)]
    pub(crate) kind: u32,
    #[n(2)]
    #[cbor(with = "minicbor::bytes")]
    pub(crate) peer: Option<[u8; 32]>,
    #[n(3)]
    #[cbor(with = "minicbor::bytes")]
    pub(crate) payload: Option<Vec<u8>>,
    #[n(4)]
    pub(crate) addrs: Option<Vec<String>>,
    #[n(5)]
    pub(crate) holders: Option<Vec<LineHolder>>,
    #[n(6)]
    pub(crate) reach: Option<u32>,
}

impl WireRequest {
    pub(crate) fn register_line(announced_holders: Vec<LineHolder>, reach: Reach) -> WireRequest {
        WireRequest {
            version: LINE_VERSION,
            kind: REQ_REGISTER_LINE,
            peer: None,
            payload: None,
            addrs: None,
            holders: Some(announced_holders),
            reach: Some(reach.to_wire()),
        }
    }

    pub(crate) fn find_lines(target: [u8; 32]) -> WireRequest {
        WireRequest {
            version: LINE_VERSION,
            kind: REQ_FIND_LINES,
            peer: Some(target),
            payload: None,
            addrs: None,
            holders: None,
            reach: None,
        }
    }

    pub(crate) fn deliver(target: [u8; 32], payload: Vec<u8>) -> WireRequest {
        WireRequest {
            version: LINE_VERSION,
            kind: REQ_DELIVER,
            peer: Some(target),
            payload: Some(payload),
            addrs: None,
            holders: None,
            reach: None,
        }
    }

    pub(crate) fn incoming_message(from: [u8; 32], payload: Vec<u8>) -> WireRequest {
        WireRequest {
            version: LINE_VERSION,
            kind: REQ_INCOMING_MESSAGE,
            peer: Some(from),
            payload: Some(payload),
            addrs: None,
            holders: None,
            reach: None,
        }
    }

    pub(crate) fn request_callback(target: [u8; 32], addrs: Vec<String>) -> WireRequest {
        WireRequest {
            version: LINE_VERSION,
            kind: REQ_REQUEST_CALLBACK,
            peer: Some(target),
            payload: None,
            addrs: Some(addrs),
            holders: None,
            reach: None,
        }
    }

    pub(crate) fn callback_notice(from: [u8; 32], addrs: Vec<String>) -> WireRequest {
        WireRequest {
            version: LINE_VERSION,
            kind: REQ_CALLBACK_NOTICE,
            peer: Some(from),
            payload: None,
            addrs: Some(addrs),
            holders: None,
            reach: None,
        }
    }

    pub(crate) fn direct_message(payload: Vec<u8>) -> WireRequest {
        WireRequest {
            version: LINE_VERSION,
            kind: REQ_DIRECT_MESSAGE,
            peer: None,
            payload: Some(payload),
            addrs: None,
            holders: None,
            reach: None,
        }
    }

    pub(crate) fn unregister_line() -> WireRequest {
        WireRequest {
            version: LINE_VERSION,
            kind: REQ_UNREGISTER_LINE,
            peer: None,
            payload: None,
            addrs: None,
            holders: None,
            reach: None,
        }
    }

    pub(crate) fn line_closed() -> WireRequest {
        WireRequest {
            version: LINE_VERSION,
            kind: REQ_LINE_CLOSED,
            peer: None,
            payload: None,
            addrs: None,
            holders: None,
            reach: None,
        }
    }

    pub(crate) fn request_punch(target: [u8; 32]) -> WireRequest {
        WireRequest {
            version: LINE_VERSION,
            kind: REQ_REQUEST_PUNCH,
            peer: Some(target),
            payload: None,
            addrs: None,
            holders: None,
            reach: None,
        }
    }

    pub(crate) fn punch_notice(from: [u8; 32], addr: String) -> WireRequest {
        WireRequest {
            version: LINE_VERSION,
            kind: REQ_PUNCH_NOTICE,
            peer: Some(from),
            payload: None,
            addrs: Some(vec![addr]),
            holders: None,
            reach: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct WireResponse {
    #[n(0)]
    pub(crate) version: u32,
    #[n(1)]
    pub(crate) kind: u32,
    #[n(2)]
    pub(crate) addrs: Option<Vec<String>>,
    #[n(3)]
    pub(crate) holders: Option<Vec<LineHolder>>,
    #[n(4)]
    pub(crate) error_code: Option<u32>,
    #[n(5)]
    pub(crate) error_message: Option<String>,
    #[n(6)]
    pub(crate) reach: Option<u32>,
}

impl WireResponse {
    pub(crate) fn registered(holder_addrs: Vec<String>) -> WireResponse {
        WireResponse {
            version: LINE_VERSION,
            kind: RESP_REGISTERED,
            addrs: Some(holder_addrs),
            holders: None,
            error_code: None,
            error_message: None,
            reach: None,
        }
    }

    pub(crate) fn lines(reach: Reach, holders: Vec<LineHolder>) -> WireResponse {
        WireResponse {
            version: LINE_VERSION,
            kind: RESP_LINES,
            addrs: None,
            holders: Some(holders),
            error_code: None,
            error_message: None,
            reach: Some(reach.to_wire()),
        }
    }

    pub(crate) fn delivered() -> WireResponse {
        WireResponse {
            version: LINE_VERSION,
            kind: RESP_DELIVERED,
            addrs: None,
            holders: None,
            error_code: None,
            error_message: None,
            reach: None,
        }
    }

    pub(crate) fn accepted() -> WireResponse {
        WireResponse {
            version: LINE_VERSION,
            kind: RESP_ACCEPTED,
            addrs: None,
            holders: None,
            error_code: None,
            error_message: None,
            reach: None,
        }
    }

    pub(crate) fn forwarded() -> WireResponse {
        WireResponse {
            version: LINE_VERSION,
            kind: RESP_FORWARDED,
            addrs: None,
            holders: None,
            error_code: None,
            error_message: None,
            reach: None,
        }
    }

    pub(crate) fn punch_ready(addr: String) -> WireResponse {
        WireResponse {
            version: LINE_VERSION,
            kind: RESP_PUNCH_READY,
            addrs: Some(vec![addr]),
            holders: None,
            error_code: None,
            error_message: None,
            reach: None,
        }
    }

    pub(crate) fn error(code: u32, message: impl Into<String>) -> WireResponse {
        WireResponse {
            version: LINE_VERSION,
            kind: RESP_ERROR,
            addrs: None,
            holders: None,
            error_code: Some(code),
            error_message: Some(message.into()),
            reach: None,
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct LineCodec;

pub(crate) async fn read_cbor<T, R>(io: &mut R) -> io::Result<T>
where
    T: for<'b> Decode<'b, ()>,
    R: AsyncRead + Unpin + Send,
{
    let mut header = [0u8; 4];
    io.read_exact(&mut header).await?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > MAX_LINE_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("line frame size {length} out of bounds"),
        ));
    }
    let mut buffer = vec![0u8; length];
    io.read_exact(&mut buffer).await?;
    let mut decoder = Decoder::new(&buffer);
    let value: T = decoder
        .decode()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    if decoder.position() != buffer.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "trailing bytes in line frame",
        ));
    }
    Ok(value)
}

async fn write_cbor<T, W>(io: &mut W, value: &T) -> io::Result<()>
where
    T: Encode<()>,
    W: AsyncWrite + Unpin + Send,
{
    let bytes = minicbor::to_vec(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    if bytes.is_empty() || bytes.len() > MAX_LINE_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("encoded line frame size {} out of bounds", bytes.len()),
        ));
    }
    let header = (bytes.len() as u32).to_be_bytes();
    io.write_all(&header).await?;
    io.write_all(&bytes).await?;
    io.flush().await
}

impl Codec for LineCodec {
    type Protocol = StreamProtocol;
    type Request = WireRequest;
    type Response = WireResponse;

    async fn read_request<T>(&mut self, _: &Self::Protocol, io: &mut T) -> io::Result<Self::Request>
    where
        T: AsyncRead + Unpin + Send,
    {
        read_cbor(io).await
    }

    async fn read_response<T>(
        &mut self,
        _: &Self::Protocol,
        io: &mut T,
    ) -> io::Result<Self::Response>
    where
        T: AsyncRead + Unpin + Send,
    {
        read_cbor(io).await
    }

    async fn write_request<T>(
        &mut self,
        _: &Self::Protocol,
        io: &mut T,
        req: Self::Request,
    ) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
    {
        write_cbor(io, &req).await
    }

    async fn write_response<T>(
        &mut self,
        _: &Self::Protocol,
        io: &mut T,
        res: Self::Response,
    ) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
    {
        write_cbor(io, &res).await
    }
}

pub(crate) fn validate_addr_list(addrs: &[String], max: usize) -> Result<(), String> {
    if addrs.len() > max {
        return Err(format!("too many addresses (max {max})"));
    }
    for addr in addrs {
        if addr.len() > MAX_ADDR_LEN {
            return Err(format!("address exceeds {MAX_ADDR_LEN} bytes"));
        }
    }
    Ok(())
}

pub(crate) fn validate_holders(holders: &[LineHolder]) -> Result<(), String> {
    if holders.len() > MAX_ANNOUNCED_HOLDERS {
        return Err(format!(
            "too many announced line holders (max {MAX_ANNOUNCED_HOLDERS})"
        ));
    }
    for holder in holders {
        validate_addr_list(&holder.addrs, MAX_CALLBACK_ADDRS)?;
    }
    Ok(())
}

pub(crate) fn parse_direct_quic_addr_raw(
    raw: &str,
    expected_peer: Option<PeerId>,
) -> Result<(Multiaddr, IpAddr), String> {
    if raw.len() > MAX_ADDR_LEN {
        return Err(format!("address exceeds {MAX_ADDR_LEN} bytes"));
    }
    let parsed: Multiaddr = raw
        .parse()
        .map_err(|error| format!("invalid multiaddr {raw}: {error}"))?;
    let mut iter = parsed.iter();
    let ip = match iter.next() {
        Some(Protocol::Ip4(v4)) => IpAddr::V4(v4),
        Some(Protocol::Ip6(v6)) => IpAddr::V6(v6),
        _ => return Err(format!("address must start with ip4 or ip6: {raw}")),
    };
    let port = match iter.next() {
        Some(Protocol::Udp(port)) if port != 0 => port,
        _ => return Err(format!("address must use a non-zero udp port: {raw}")),
    };
    if !matches!(iter.next(), Some(Protocol::QuicV1)) {
        return Err(format!("address must use quic-v1: {raw}"));
    }
    match iter.next() {
        None => {}
        Some(Protocol::P2p(peer)) => {
            if let Some(expected) = expected_peer
                && peer != expected
            {
                return Err(format!("embedded peer id mismatch in {raw}"));
            }
            if iter.next().is_some() {
                return Err(format!("unexpected trailing protocol in {raw}"));
            }
        }
        Some(_) => return Err(format!("unexpected trailing protocol in {raw}")),
    }
    let mut clean = Multiaddr::empty();
    match ip {
        IpAddr::V4(v4) => clean.push(Protocol::Ip4(v4)),
        IpAddr::V6(v6) => clean.push(Protocol::Ip6(v6)),
    }
    clean.push(Protocol::Udp(port));
    clean.push(Protocol::QuicV1);
    Ok((clean, ip))
}

pub(crate) fn parse_direct_quic_addr<P: DialPolicy>(
    raw: &str,
    expected_peer: Option<PeerId>,
    policy: &P,
) -> Result<(Multiaddr, IpAddr), String> {
    let (clean, ip) = parse_direct_quic_addr_raw(raw, expected_peer)?;
    if !policy.allows(ip) {
        return Err(format!("address {ip} is not allowed by policy"));
    }
    Ok((clean, ip))
}

pub(crate) struct RateWindow {
    window: Duration,
    limit: usize,
    hits: VecDeque<Instant>,
}

impl RateWindow {
    pub(crate) fn new(window: Duration, limit: usize) -> RateWindow {
        RateWindow {
            window,
            limit,
            hits: VecDeque::new(),
        }
    }

    pub(crate) fn allow(&mut self, now: Instant) -> bool {
        let cutoff = now.checked_sub(self.window);
        while let Some(&front) = self.hits.front() {
            if cutoff.is_some_and(|cut| front < cut) {
                self.hits.pop_front();
            } else {
                break;
            }
        }
        if self.hits.len() >= self.limit {
            return false;
        }
        self.hits.push_back(now);
        true
    }

    pub(crate) fn is_empty(&self, now: Instant) -> bool {
        let cutoff = now.checked_sub(self.window);
        self.hits
            .back()
            .is_none_or(|&last| cutoff.is_some_and(|cut| last < cut))
    }
}
