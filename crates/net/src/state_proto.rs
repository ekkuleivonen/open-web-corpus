use std::io;

use futures::prelude::*;
use libp2p::StreamProtocol;
use libp2p::request_response::Codec;
use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};
use owc_membership::{ListMark, NoteId, Ranking, SignedEnvelope};

use crate::frame::{read_framed, write_framed};

pub(crate) const STATE_PROTOCOL: StreamProtocol = StreamProtocol::new("/owc/state/3.0.0");
pub(crate) const STATE_VERSION: u32 = 3;
pub(crate) const MAX_STATE_FRAME_BYTES: usize = 1024 * 1024;
pub(crate) const STATE_ITEMS_BUDGET_BYTES: usize = 768 * 1024;
pub(crate) const MAX_RECORDS_PAGE: usize = 64;
pub(crate) const MAX_ITEMS_PAGE: usize = 256;
pub(crate) const MAX_PUSH_ITEMS: usize = 64;
pub(crate) const MAX_NUMBERS_PAGE: usize = 1024;

pub(crate) const STATE_REQ_SUMMARY: u32 = 1;
pub(crate) const STATE_REQ_RECORDS: u32 = 2;
pub(crate) const STATE_REQ_REMOVALS: u32 = 3;
pub(crate) const STATE_REQ_MEMBERS: u32 = 4;
pub(crate) const STATE_REQ_REQUESTS: u32 = 5;
pub(crate) const STATE_REQ_PUSH: u32 = 6;
pub(crate) const STATE_REQ_NEIGHBOUR: u32 = 7;
pub(crate) const STATE_REQ_LET_GO: u32 = 8;
pub(crate) const STATE_REQ_ANNOUNCEMENT_NUMBERS: u32 = 9;
pub(crate) const STATE_REQ_ANNOUNCEMENTS: u32 = 10;
pub(crate) const STATE_REQ_NOTE_IDS: u32 = 11;
pub(crate) const STATE_REQ_NOTES: u32 = 12;
pub(crate) const STATE_REQ_RESTART: u32 = 13;
pub(crate) const STATE_REQ_BASE: u32 = 14;
pub(crate) const STATE_REQ_THERE: u32 = 15;
pub(crate) const STATE_REQ_FIXED: u32 = 16;

pub(crate) const STATE_RESP_SUMMARY: u32 = 1;
pub(crate) const STATE_RESP_ITEMS: u32 = 2;
pub(crate) const STATE_RESP_ACCEPTED: u32 = 3;
pub(crate) const STATE_RESP_ERROR: u32 = 4;
pub(crate) const STATE_RESP_FULL: u32 = 5;
pub(crate) const STATE_RESP_NUMBERS: u32 = 6;
pub(crate) const STATE_RESP_NOTE_IDS: u32 = 7;
pub(crate) const STATE_RESP_BASE: u32 = 8;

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
    #[n(9)]
    pub(crate) announcements: Vec<SignedEnvelope>,
    #[n(10)]
    pub(crate) peers: Vec<ByteArray<32>>,
    #[n(11)]
    pub(crate) asker: Option<StateSummary>,
    #[n(12)]
    pub(crate) neighbour: bool,
    #[n(13)]
    pub(crate) notes: Vec<SignedEnvelope>,
    #[n(14)]
    pub(crate) restarts: Vec<SignedEnvelope>,
    #[n(15)]
    pub(crate) wanted_notes: Vec<ByteArray<32>>,
    #[n(16)]
    pub(crate) list: Option<ListMark>,
    #[n(17)]
    pub(crate) before: Option<u64>,
}

impl StateRequest {
    fn of(kind: u32) -> StateRequest {
        StateRequest {
            version: STATE_VERSION,
            kind,
            from_version: None,
            after_member: None,
            limit: None,
            records: Vec::new(),
            removals: Vec::new(),
            approvals: Vec::new(),
            access_requests: Vec::new(),
            announcements: Vec::new(),
            peers: Vec::new(),
            asker: None,
            neighbour: false,
            notes: Vec::new(),
            restarts: Vec::new(),
            wanted_notes: Vec::new(),
            list: None,
            before: None,
        }
    }

    pub(crate) fn summary() -> StateRequest {
        StateRequest::of(STATE_REQ_SUMMARY)
    }

    pub(crate) fn compare(asker: StateSummary) -> StateRequest {
        StateRequest {
            asker: Some(asker),
            ..StateRequest::of(STATE_REQ_SUMMARY)
        }
    }

    pub(crate) fn records(from_version: u64, limit: u32) -> StateRequest {
        StateRequest {
            from_version: Some(from_version),
            limit: Some(limit),
            ..StateRequest::of(STATE_REQ_RECORDS)
        }
    }

    fn paged(kind: u32, after_member: Option<[u8; 32]>, limit: u32) -> StateRequest {
        StateRequest {
            after_member: after_member.map(ByteArray::from),
            limit: Some(limit),
            ..StateRequest::of(kind)
        }
    }

    pub(crate) fn removals(after_member: Option<[u8; 32]>, limit: u32) -> StateRequest {
        StateRequest::paged(STATE_REQ_REMOVALS, after_member, limit)
    }

    pub(crate) fn members(after_member: Option<[u8; 32]>, limit: u32) -> StateRequest {
        StateRequest::paged(STATE_REQ_MEMBERS, after_member, limit)
    }

    pub(crate) fn access_requests(after_member: Option<[u8; 32]>, limit: u32) -> StateRequest {
        StateRequest::paged(STATE_REQ_REQUESTS, after_member, limit)
    }

    pub(crate) fn announcement_numbers(after_peer: Option<[u8; 32]>) -> StateRequest {
        StateRequest::paged(
            STATE_REQ_ANNOUNCEMENT_NUMBERS,
            after_peer,
            MAX_NUMBERS_PAGE as u32,
        )
    }

    pub(crate) fn announcements(peers: Vec<[u8; 32]>) -> StateRequest {
        StateRequest {
            peers: peers.into_iter().map(ByteArray::from).collect(),
            ..StateRequest::of(STATE_REQ_ANNOUNCEMENTS)
        }
    }

    pub(crate) fn note_ids() -> StateRequest {
        StateRequest::of(STATE_REQ_NOTE_IDS)
    }

    pub(crate) fn notes(wanted: Vec<[u8; 32]>) -> StateRequest {
        StateRequest {
            wanted_notes: wanted.into_iter().map(ByteArray::from).collect(),
            ..StateRequest::of(STATE_REQ_NOTES)
        }
    }

    pub(crate) fn restart() -> StateRequest {
        StateRequest::of(STATE_REQ_RESTART)
    }

    pub(crate) fn base(list: ListMark) -> StateRequest {
        StateRequest {
            list: Some(list),
            ..StateRequest::of(STATE_REQ_BASE)
        }
    }

    pub(crate) fn fixed_before(shift: u64) -> StateRequest {
        StateRequest {
            before: Some(shift),
            ..StateRequest::of(STATE_REQ_FIXED)
        }
    }

    pub(crate) fn there() -> StateRequest {
        StateRequest::of(STATE_REQ_THERE)
    }

    pub(crate) fn neighbour() -> StateRequest {
        StateRequest::of(STATE_REQ_NEIGHBOUR)
    }

    pub(crate) fn let_go() -> StateRequest {
        StateRequest::of(STATE_REQ_LET_GO)
    }

    pub(crate) fn push(news: News) -> StateRequest {
        StateRequest {
            records: news.records,
            removals: news.removals,
            approvals: news.approvals,
            access_requests: news.access_requests,
            announcements: news.announcements,
            notes: news.notes,
            restarts: news.restarts,
            ..StateRequest::of(STATE_REQ_PUSH)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct News {
    pub(crate) records: Vec<SignedEnvelope>,
    pub(crate) removals: Vec<SignedEnvelope>,
    pub(crate) approvals: Vec<SignedEnvelope>,
    pub(crate) access_requests: Vec<SignedEnvelope>,
    pub(crate) announcements: Vec<SignedEnvelope>,
    pub(crate) notes: Vec<SignedEnvelope>,
    pub(crate) restarts: Vec<SignedEnvelope>,
}

impl News {
    pub(crate) fn is_empty(&self) -> bool {
        self.records.is_empty()
            && self.removals.is_empty()
            && self.approvals.is_empty()
            && self.access_requests.is_empty()
            && self.announcements.is_empty()
            && self.notes.is_empty()
            && self.restarts.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct AnnouncementNumber {
    #[n(0)]
    pub(crate) peer: ByteArray<32>,
    #[n(1)]
    pub(crate) number: u64,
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
    pub(crate) request_digest: ByteArray<32>,
    #[n(6)]
    pub(crate) latest_record_fingerprint: Option<ByteArray<32>>,
    #[n(7)]
    pub(crate) announcement_fingerprint: ByteArray<32>,
    #[n(8)]
    pub(crate) announcement_count: u64,
    #[n(9)]
    pub(crate) notes_fingerprint: ByteArray<32>,
    #[n(10)]
    pub(crate) list: Option<ListMark>,
    #[n(11)]
    pub(crate) restart_number: u64,
    #[n(12)]
    pub(crate) restart_fingerprint: Option<ByteArray<32>>,
    #[n(13)]
    pub(crate) oldest_fixed: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct HandedBase {
    #[n(0)]
    pub(crate) shift: u64,
    #[n(1)]
    pub(crate) ranking: Ranking,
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
    #[n(7)]
    pub(crate) numbers: Vec<AnnouncementNumber>,
    #[n(8)]
    pub(crate) neighbour: Option<bool>,
    #[n(9)]
    pub(crate) note_ids: Vec<NoteId>,
    #[n(10)]
    pub(crate) base: Option<HandedBase>,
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
            numbers: Vec::new(),
            neighbour: None,
            note_ids: Vec::new(),
            base: None,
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
            numbers: Vec::new(),
            neighbour: None,
            note_ids: Vec::new(),
            base: None,
        }
    }

    pub(crate) fn full() -> StateResponse {
        StateResponse {
            kind: STATE_RESP_FULL,
            ..StateResponse::accepted()
        }
    }

    pub(crate) fn numbers(numbers: Vec<([u8; 32], u64)>, has_more: bool) -> StateResponse {
        StateResponse {
            kind: STATE_RESP_NUMBERS,
            has_more,
            numbers: numbers
                .into_iter()
                .map(|(peer, number)| AnnouncementNumber {
                    peer: ByteArray::from(peer),
                    number,
                })
                .collect(),
            ..StateResponse::accepted()
        }
    }

    pub(crate) fn note_ids(ids: Vec<NoteId>) -> StateResponse {
        StateResponse {
            kind: STATE_RESP_NOTE_IDS,
            note_ids: ids,
            ..StateResponse::accepted()
        }
    }

    pub(crate) fn base(base: Option<HandedBase>) -> StateResponse {
        StateResponse {
            kind: STATE_RESP_BASE,
            base,
            ..StateResponse::accepted()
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
            numbers: Vec::new(),
            neighbour: None,
            note_ids: Vec::new(),
            base: None,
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
            numbers: Vec::new(),
            neighbour: None,
            note_ids: Vec::new(),
            base: None,
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct StateCodec;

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
