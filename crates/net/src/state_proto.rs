use std::io;

use futures::prelude::*;
use libp2p::StreamProtocol;
use libp2p::request_response::Codec;
use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};
use owc_membership::{SignedEnvelope, decode_strict, encode_cbor};

pub(crate) const STATE_PROTOCOL: StreamProtocol = StreamProtocol::new("/owc/state/1.0.0");
pub(crate) const STATE_VERSION: u32 = 1;
pub(crate) const MAX_STATE_FRAME_BYTES: usize = 1024 * 1024;
pub(crate) const STATE_ITEMS_BUDGET_BYTES: usize = 768 * 1024;
pub(crate) const MAX_RECORDS_PAGE: usize = 64;
pub(crate) const MAX_ITEMS_PAGE: usize = 256;
pub(crate) const MAX_PUSH_ITEMS: usize = 64;

pub(crate) const STATE_REQ_SUMMARY: u32 = 1;
pub(crate) const STATE_REQ_RECORDS: u32 = 2;
pub(crate) const STATE_REQ_REMOVALS: u32 = 3;
pub(crate) const STATE_REQ_MEMBERS: u32 = 4;
pub(crate) const STATE_REQ_REQUESTS: u32 = 5;
pub(crate) const STATE_REQ_PUSH: u32 = 6;

pub(crate) const STATE_RESP_SUMMARY: u32 = 1;
pub(crate) const STATE_RESP_ITEMS: u32 = 2;
pub(crate) const STATE_RESP_ACCEPTED: u32 = 3;
pub(crate) const STATE_RESP_ERROR: u32 = 4;

pub(crate) const STATE_ERR_UNAUTHORIZED: u32 = 1;
pub(crate) const STATE_ERR_INVALID: u32 = 2;
pub(crate) const STATE_ERR_OVERLOADED: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct StateRequest {
    #[n(0)]
    pub(crate) version: u32,
    #[n(1)]
    pub(crate) kind: u32,
    #[n(2)]
    pub(crate) from_version: Option<u64>,
    #[n(3)]
    pub(crate) after_member: Option<ByteArray<32>>,
    #[n(4)]
    pub(crate) limit: Option<u32>,
    #[n(5)]
    pub(crate) records: Vec<SignedEnvelope>,
    #[n(6)]
    pub(crate) removals: Vec<SignedEnvelope>,
    #[n(7)]
    pub(crate) approvals: Vec<SignedEnvelope>,
    #[n(8)]
    pub(crate) access_requests: Vec<SignedEnvelope>,
}

impl StateRequest {
    pub(crate) fn summary() -> StateRequest {
        StateRequest {
            version: STATE_VERSION,
            kind: STATE_REQ_SUMMARY,
            from_version: None,
            after_member: None,
            limit: None,
            records: Vec::new(),
            removals: Vec::new(),
            approvals: Vec::new(),
            access_requests: Vec::new(),
        }
    }

    pub(crate) fn records(from_version: u64, limit: u32) -> StateRequest {
        StateRequest {
            version: STATE_VERSION,
            kind: STATE_REQ_RECORDS,
            from_version: Some(from_version),
            after_member: None,
            limit: Some(limit),
            records: Vec::new(),
            removals: Vec::new(),
            approvals: Vec::new(),
            access_requests: Vec::new(),
        }
    }

    pub(crate) fn removals(after_member: Option<[u8; 32]>, limit: u32) -> StateRequest {
        StateRequest {
            version: STATE_VERSION,
            kind: STATE_REQ_REMOVALS,
            from_version: None,
            after_member: after_member.map(ByteArray::from),
            limit: Some(limit),
            records: Vec::new(),
            removals: Vec::new(),
            approvals: Vec::new(),
            access_requests: Vec::new(),
        }
    }

    pub(crate) fn members(after_member: Option<[u8; 32]>, limit: u32) -> StateRequest {
        StateRequest {
            version: STATE_VERSION,
            kind: STATE_REQ_MEMBERS,
            from_version: None,
            after_member: after_member.map(ByteArray::from),
            limit: Some(limit),
            records: Vec::new(),
            removals: Vec::new(),
            approvals: Vec::new(),
            access_requests: Vec::new(),
        }
    }

    pub(crate) fn access_requests(after_member: Option<[u8; 32]>, limit: u32) -> StateRequest {
        StateRequest {
            version: STATE_VERSION,
            kind: STATE_REQ_REQUESTS,
            from_version: None,
            after_member: after_member.map(ByteArray::from),
            limit: Some(limit),
            records: Vec::new(),
            removals: Vec::new(),
            approvals: Vec::new(),
            access_requests: Vec::new(),
        }
    }

    pub(crate) fn push(
        records: Vec<SignedEnvelope>,
        removals: Vec<SignedEnvelope>,
        approvals: Vec<SignedEnvelope>,
        access_requests: Vec<SignedEnvelope>,
    ) -> StateRequest {
        StateRequest {
            version: STATE_VERSION,
            kind: STATE_REQ_PUSH,
            from_version: None,
            after_member: None,
            limit: None,
            records,
            removals,
            approvals,
            access_requests,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct StateSummary {
    #[n(0)]
    pub(crate) latest_record_version: u64,
    #[n(1)]
    pub(crate) member_list_digest: ByteArray<32>,
    #[n(2)]
    pub(crate) removed_list_digest: ByteArray<32>,
    #[n(3)]
    pub(crate) member_count: u64,
    #[n(4)]
    pub(crate) removed_count: u64,
    #[n(5)]
    pub(crate) request_count: u64,
    #[n(6)]
    pub(crate) latest_record_fingerprint: Option<ByteArray<32>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct StateResponse {
    #[n(0)]
    pub(crate) version: u32,
    #[n(1)]
    pub(crate) kind: u32,
    #[n(2)]
    pub(crate) summary: Option<StateSummary>,
    #[n(3)]
    pub(crate) items: Vec<SignedEnvelope>,
    #[n(4)]
    pub(crate) has_more: bool,
    #[n(5)]
    pub(crate) error_code: Option<u32>,
    #[n(6)]
    pub(crate) error_message: Option<String>,
}

impl StateResponse {
    pub(crate) fn summary(summary: StateSummary) -> StateResponse {
        StateResponse {
            version: STATE_VERSION,
            kind: STATE_RESP_SUMMARY,
            summary: Some(summary),
            items: Vec::new(),
            has_more: false,
            error_code: None,
            error_message: None,
        }
    }

    pub(crate) fn items(items: Vec<SignedEnvelope>, has_more: bool) -> StateResponse {
        StateResponse {
            version: STATE_VERSION,
            kind: STATE_RESP_ITEMS,
            summary: None,
            items,
            has_more,
            error_code: None,
            error_message: None,
        }
    }

    pub(crate) fn accepted() -> StateResponse {
        StateResponse {
            version: STATE_VERSION,
            kind: STATE_RESP_ACCEPTED,
            summary: None,
            items: Vec::new(),
            has_more: false,
            error_code: None,
            error_message: None,
        }
    }

    pub(crate) fn error(code: u32, message: impl Into<String>) -> StateResponse {
        StateResponse {
            version: STATE_VERSION,
            kind: STATE_RESP_ERROR,
            summary: None,
            items: Vec::new(),
            has_more: false,
            error_code: Some(code),
            error_message: Some(message.into()),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct StateCodec;

pub(crate) async fn read_framed<T, Dec>(io: &mut T, max_bytes: usize) -> io::Result<Dec>
where
    T: AsyncRead + Unpin + Send,
    Dec: for<'b> Decode<'b, ()>,
{
    let mut len_buf = [0u8; 4];
    io.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {len} exceeds {max_bytes}"),
        ));
    }
    let mut buf = vec![0u8; len];
    io.read_exact(&mut buf).await?;
    decode_strict(&buf, max_bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))
}

pub(crate) async fn write_framed<T, Enc>(
    io: &mut T,
    value: &Enc,
    max_bytes: usize,
) -> io::Result<()>
where
    T: AsyncWrite + Unpin + Send,
    Enc: Encode<()>,
{
    let bytes = encode_cbor(value);
    if bytes.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {} exceeds {max_bytes}", bytes.len()),
        ));
    }
    let len = (bytes.len() as u32).to_be_bytes();
    io.write_all(&len).await?;
    io.write_all(&bytes).await?;
    io.flush().await
}

impl Codec for StateCodec {
    type Protocol = StreamProtocol;
    type Request = StateRequest;
    type Response = StateResponse;

    async fn read_request<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
    ) -> io::Result<Self::Request>
    where
        T: AsyncRead + Unpin + Send,
    {
        read_framed(io, MAX_STATE_FRAME_BYTES).await
    }

    async fn read_response<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
    ) -> io::Result<Self::Response>
    where
        T: AsyncRead + Unpin + Send,
    {
        read_framed(io, MAX_STATE_FRAME_BYTES).await
    }

    async fn write_request<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
        req: Self::Request,
    ) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
    {
        write_framed(io, &req, MAX_STATE_FRAME_BYTES).await
    }

    async fn write_response<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
        res: Self::Response,
    ) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
    {
        write_framed(io, &res, MAX_STATE_FRAME_BYTES).await
    }
}
