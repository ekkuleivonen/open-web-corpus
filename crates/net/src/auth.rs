use std::io;

use futures::prelude::*;
use libp2p::StreamProtocol;
use libp2p::request_response::Codec;
use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};
use owc_membership::{PeerPass, SignedEnvelope, decode_strict, encode_cbor};

pub(crate) const PASS_PROTOCOL: StreamProtocol = StreamProtocol::new("/owc/pass/1.0.0");
pub(crate) const PASS_VERSION: u32 = 1;
pub(crate) const MAX_PASS_FRAME_BYTES: usize = 256 * 1024;
pub(crate) const PASS_RECORDS_BUDGET_BYTES: usize = 180 * 1024;
pub(crate) const MAX_HANDSHAKE_RECORDS: usize = 64;

pub(crate) const PASS_KIND_HANDSHAKE: u32 = 1;
pub(crate) const PASS_KIND_JOIN: u32 = 2;

pub(crate) const PASS_RESP_OK: u32 = 1;
pub(crate) const PASS_RESP_NEED_RECORDS: u32 = 2;
pub(crate) const PASS_RESP_REJECTED: u32 = 3;
pub(crate) const PASS_RESP_JOIN_STATUS: u32 = 4;

pub(crate) const PASS_ERR_INVALID: u32 = 1;
pub(crate) const PASS_ERR_REMOVED: u32 = 2;
pub(crate) const PASS_ERR_NETWORK: u32 = 3;
pub(crate) const PASS_ERR_OVERLOADED: u32 = 4;
pub(crate) const PASS_ERR_PENDING: u32 = 5;

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct PassRequest {
    #[n(0)]
    pub(crate) version: u32,
    #[n(1)]
    pub(crate) kind: u32,
    #[n(2)]
    pub(crate) network_id: ByteArray<32>,
    #[n(3)]
    pub(crate) pass: Option<PeerPass>,
    #[n(4)]
    pub(crate) latest_record_version: u64,
    #[n(5)]
    pub(crate) removed_list_digest: Option<ByteArray<32>>,
    #[n(6)]
    pub(crate) records: Vec<SignedEnvelope>,
    #[n(7)]
    pub(crate) access_request: Option<SignedEnvelope>,
    #[n(8)]
    pub(crate) member_id: Option<ByteArray<32>>,
    #[n(9)]
    pub(crate) latest_record_fingerprint: Option<ByteArray<32>>,
    #[n(10)]
    pub(crate) from_version: Option<u64>,
}

impl PassRequest {
    pub(crate) fn handshake(
        network_id: [u8; 32],
        pass: PeerPass,
        latest_record_version: u64,
        latest_record_fingerprint: Option<[u8; 32]>,
        removed_list_digest: [u8; 32],
        records: Vec<SignedEnvelope>,
    ) -> PassRequest {
        PassRequest {
            version: PASS_VERSION,
            kind: PASS_KIND_HANDSHAKE,
            network_id: ByteArray::from(network_id),
            pass: Some(pass),
            latest_record_version,
            removed_list_digest: Some(ByteArray::from(removed_list_digest)),
            records,
            access_request: None,
            member_id: None,
            latest_record_fingerprint: latest_record_fingerprint.map(ByteArray::from),
            from_version: None,
        }
    }

    pub(crate) fn join(
        network_id: [u8; 32],
        member_id: [u8; 32],
        access_request: Option<SignedEnvelope>,
        from_version: u64,
    ) -> PassRequest {
        PassRequest {
            version: PASS_VERSION,
            kind: PASS_KIND_JOIN,
            network_id: ByteArray::from(network_id),
            pass: None,
            latest_record_version: 0,
            removed_list_digest: None,
            records: Vec::new(),
            access_request,
            member_id: Some(ByteArray::from(member_id)),
            latest_record_fingerprint: None,
            from_version: Some(from_version),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct PassResponse {
    #[n(0)]
    pub(crate) version: u32,
    #[n(1)]
    pub(crate) kind: u32,
    #[n(2)]
    pub(crate) pass: Option<PeerPass>,
    #[n(3)]
    pub(crate) latest_record_version: u64,
    #[n(4)]
    pub(crate) removed_list_digest: Option<ByteArray<32>>,
    #[n(5)]
    pub(crate) records: Vec<SignedEnvelope>,
    #[n(6)]
    pub(crate) need_from_version: Option<u64>,
    #[n(7)]
    pub(crate) error_code: Option<u32>,
    #[n(8)]
    pub(crate) error_message: Option<String>,
    #[n(9)]
    pub(crate) approval: Option<SignedEnvelope>,
    #[n(10)]
    pub(crate) removal: Option<SignedEnvelope>,
    #[n(11)]
    pub(crate) pending: Option<bool>,
    #[n(12)]
    pub(crate) latest_record_fingerprint: Option<ByteArray<32>>,
    #[n(13)]
    pub(crate) has_more_records: Option<bool>,
}

impl PassResponse {
    pub(crate) fn ok(
        pass: PeerPass,
        latest_record_version: u64,
        latest_record_fingerprint: Option<[u8; 32]>,
        removed_list_digest: [u8; 32],
        records: Vec<SignedEnvelope>,
    ) -> PassResponse {
        PassResponse {
            version: PASS_VERSION,
            kind: PASS_RESP_OK,
            pass: Some(pass),
            latest_record_version,
            removed_list_digest: Some(ByteArray::from(removed_list_digest)),
            records,
            need_from_version: None,
            error_code: None,
            error_message: None,
            approval: None,
            removal: None,
            pending: None,
            latest_record_fingerprint: latest_record_fingerprint.map(ByteArray::from),
            has_more_records: None,
        }
    }

    pub(crate) fn need_records(from_version: u64) -> PassResponse {
        PassResponse {
            version: PASS_VERSION,
            kind: PASS_RESP_NEED_RECORDS,
            pass: None,
            latest_record_version: 0,
            removed_list_digest: None,
            records: Vec::new(),
            need_from_version: Some(from_version),
            error_code: None,
            error_message: None,
            approval: None,
            removal: None,
            pending: None,
            latest_record_fingerprint: None,
            has_more_records: None,
        }
    }

    pub(crate) fn rejected(
        code: u32,
        message: impl Into<String>,
        removal: Option<SignedEnvelope>,
        records: Vec<SignedEnvelope>,
    ) -> PassResponse {
        PassResponse {
            version: PASS_VERSION,
            kind: PASS_RESP_REJECTED,
            pass: None,
            latest_record_version: 0,
            removed_list_digest: None,
            records,
            need_from_version: None,
            error_code: Some(code),
            error_message: Some(message.into()),
            approval: None,
            removal,
            pending: None,
            latest_record_fingerprint: None,
            has_more_records: None,
        }
    }

    pub(crate) fn join_status(
        approval: Option<SignedEnvelope>,
        removal: Option<SignedEnvelope>,
        records: Vec<SignedEnvelope>,
        has_more_records: bool,
        pending: bool,
    ) -> PassResponse {
        PassResponse {
            version: PASS_VERSION,
            kind: PASS_RESP_JOIN_STATUS,
            pass: None,
            latest_record_version: 0,
            removed_list_digest: None,
            records,
            need_from_version: None,
            error_code: None,
            error_message: None,
            approval,
            removal,
            pending: Some(pending),
            latest_record_fingerprint: None,
            has_more_records: Some(has_more_records),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct PassCodec;

async fn read_framed<T, Dec>(io: &mut T, max_bytes: usize) -> io::Result<Dec>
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
            format!("pass frame length {len} exceeds {max_bytes}"),
        ));
    }
    let mut buf = vec![0u8; len];
    io.read_exact(&mut buf).await?;
    decode_strict(&buf, max_bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))
}

async fn write_framed<T, Enc>(io: &mut T, value: &Enc, max_bytes: usize) -> io::Result<()>
where
    T: AsyncWrite + Unpin + Send,
    Enc: Encode<()>,
{
    let bytes = encode_cbor(value);
    if bytes.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("pass frame length {} exceeds {max_bytes}", bytes.len()),
        ));
    }
    let len = (bytes.len() as u32).to_be_bytes();
    io.write_all(&len).await?;
    io.write_all(&bytes).await?;
    io.flush().await
}

impl Codec for PassCodec {
    type Protocol = StreamProtocol;
    type Request = PassRequest;
    type Response = PassResponse;

    async fn read_request<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
    ) -> io::Result<Self::Request>
    where
        T: AsyncRead + Unpin + Send,
    {
        read_framed(io, MAX_PASS_FRAME_BYTES).await
    }

    async fn read_response<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
    ) -> io::Result<Self::Response>
    where
        T: AsyncRead + Unpin + Send,
    {
        read_framed(io, MAX_PASS_FRAME_BYTES).await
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
        write_framed(io, &req, MAX_PASS_FRAME_BYTES).await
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
        write_framed(io, &res, MAX_PASS_FRAME_BYTES).await
    }
}
