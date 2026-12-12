use std::fmt;

use minicbor::data::Type;
use minicbor::encode::Write;
use minicbor::{Decode, Decoder, Encode, Encoder, decode, encode};

pub const PROTOCOL_VERSION: u32 = 8;

pub const COMMAND_STATUS: u32 = 1;
pub const COMMAND_CRAWL: u32 = 2;
pub const COMMAND_STOP: u32 = 3;
pub const COMMAND_FIND_LINES: u32 = 4;
pub const COMMAND_SEND_MESSAGE: u32 = 5;
pub const COMMAND_SEND_DIRECT: u32 = 6;
pub const COMMAND_CALLBACK: u32 = 7;
pub const COMMAND_TAKE_MESSAGES: u32 = 8;
pub const COMMAND_PUNCH: u32 = 9;
pub const COMMAND_SQL: u32 = 10;
pub const COMMAND_NETWORK_SHOW: u32 = 11;
pub const COMMAND_NETWORK_EDIT: u32 = 12;
pub const COMMAND_MEMBER_REQUESTS: u32 = 13;
pub const COMMAND_MEMBER_APPROVE: u32 = 14;
pub const COMMAND_MEMBER_REMOVE: u32 = 15;
pub const COMMAND_MEMBER_MAKE_ADMIN: u32 = 16;
pub const COMMAND_MEMBER_REMOVE_ADMIN: u32 = 17;
pub const COMMAND_MEMBER_MAKE_OWNER: u32 = 18;
pub const COMMAND_MEMBER_STEP_DOWN: u32 = 19;
pub const COMMAND_SYNC_STATE: u32 = 20;
pub const COMMAND_REACH_PEER: u32 = 21;
pub const COMMAND_LIST: u32 = 22;
pub const COMMAND_RESTART_LIST: u32 = 23;
pub const COMMAND_CHECK_TARGET: u32 = 24;

pub const RESPONSE_STATUS: u32 = 1;
pub const RESPONSE_CAPTURE: u32 = 2;
pub const RESPONSE_CRAWL_DONE: u32 = 3;
pub const RESPONSE_STOPPED: u32 = 4;
pub const RESPONSE_ERROR: u32 = 5;
pub const RESPONSE_OK: u32 = 6;
pub const RESPONSE_LINES: u32 = 7;
pub const RESPONSE_MESSAGES: u32 = 8;
pub const RESPONSE_ANSWER: u32 = 9;
pub const RESPONSE_ANSWER_DONE: u32 = 10;
pub const RESPONSE_NETWORK_RECORD: u32 = 11;
pub const RESPONSE_ACCESS_REQUESTS: u32 = 12;
pub const RESPONSE_LIST: u32 = 13;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    IncompatibleVersion,
    UnknownCommand,
    InvalidRequest,
    Busy,
    StorageFailed,
    Cancelled,
    Internal,
    Unknown(u32),
}

impl ErrorCode {
    pub fn as_u32(self) -> u32 {
        match self {
            ErrorCode::IncompatibleVersion => 1,
            ErrorCode::UnknownCommand => 2,
            ErrorCode::InvalidRequest => 3,
            ErrorCode::Busy => 4,
            ErrorCode::StorageFailed => 5,
            ErrorCode::Cancelled => 6,
            ErrorCode::Internal => 7,
            ErrorCode::Unknown(code) => code,
        }
    }

    pub fn from_u32(code: u32) -> ErrorCode {
        match code {
            1 => ErrorCode::IncompatibleVersion,
            2 => ErrorCode::UnknownCommand,
            3 => ErrorCode::InvalidRequest,
            4 => ErrorCode::Busy,
            5 => ErrorCode::StorageFailed,
            6 => ErrorCode::Cancelled,
            7 => ErrorCode::Internal,
            other => ErrorCode::Unknown(other),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ControlError {
    #[n(0)]
    pub code: u32,
    #[n(1)]
    pub message: String,
    #[n(2)]
    pub kind: Option<String>,
}

impl ControlError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> ControlError {
        ControlError {
            code: code.as_u32(),
            message: message.into(),
            kind: None,
        }
    }

    pub fn with_kind(
        code: ErrorCode,
        kind: impl Into<String>,
        message: impl Into<String>,
    ) -> ControlError {
        ControlError {
            code: code.as_u32(),
            message: message.into(),
            kind: Some(kind.into()),
        }
    }

    pub fn error_code(&self) -> ErrorCode {
        ErrorCode::from_u32(self.code)
    }
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ControlError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerReach {
    Unknown,
    Open,
    Closed,
    Easy,
    Hard,
}

impl PeerReach {
    pub fn as_str(self) -> &'static str {
        match self {
            PeerReach::Unknown => "unknown",
            PeerReach::Open => "open",
            PeerReach::Closed => "closed",
            PeerReach::Easy => "easy",
            PeerReach::Hard => "hard",
        }
    }

    pub fn is_not_open(self) -> bool {
        matches!(self, PeerReach::Closed | PeerReach::Easy | PeerReach::Hard)
    }

    pub fn parse(raw: &str) -> Option<PeerReach> {
        match raw {
            "unknown" => Some(PeerReach::Unknown),
            "open" => Some(PeerReach::Open),
            "closed" => Some(PeerReach::Closed),
            "easy" => Some(PeerReach::Easy),
            "hard" => Some(PeerReach::Hard),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct StatusInfo {
    #[n(0)]
    pub peer_id: String,
    #[n(1)]
    pub protocol_version: u32,
    #[n(2)]
    pub active_crawls: u32,
    #[n(3)]
    pub pid: Option<u32>,
    #[n(4)]
    pub reach: Option<String>,
    #[n(5)]
    pub listen_addresses: Option<Vec<String>>,
    #[n(6)]
    pub external_addresses: Option<Vec<String>>,
    #[n(7)]
    pub mapped_port: Option<u16>,
    #[n(8)]
    pub connected_peers: Option<u32>,
    #[n(9)]
    pub port_map_status: Option<String>,
    #[n(10)]
    pub open_lines: Option<Vec<String>>,
    #[n(11)]
    pub held_lines: Option<u32>,
    #[n(12)]
    pub member_id: Option<String>,
    #[n(13)]
    pub network_id: Option<String>,
    #[n(14)]
    pub role: Option<String>,
    #[n(15)]
    pub network_record_version: Option<u64>,
    #[n(16)]
    pub peer_members: Option<Vec<(String, String)>>,
    #[n(17)]
    pub neighbours: Option<Vec<String>>,
    #[n(18)]
    pub announcements: Option<u32>,
    #[n(19)]
    pub announcements_fingerprint: Option<String>,
}

impl StatusInfo {
    pub fn peer_reach(&self) -> Option<PeerReach> {
        self.reach.as_deref().and_then(PeerReach::parse)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CrawlArgs {
    #[n(0)]
    pub pattern: String,
    #[n(1)]
    pub from: Option<String>,
    #[n(2)]
    pub limit: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CaptureEvent {
    #[n(0)]
    pub observed_at_millis: u64,
    #[n(1)]
    pub http_status: Option<u16>,
    #[n(2)]
    pub flag: Option<String>,
    #[n(3)]
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CrawlReport {
    #[n(0)]
    pub crawl: String,
    #[n(1)]
    pub captured: u64,
    #[n(2)]
    pub capped: bool,
    #[n(3)]
    pub carried_on: bool,
    #[n(4)]
    pub pattern: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct LineQueryArgs {
    #[n(0)]
    pub via: String,
    #[n(1)]
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct SendMessageArgs {
    #[n(0)]
    pub via: Option<String>,
    #[n(1)]
    pub target: String,
    #[n(2)]
    #[cbor(with = "minicbor::bytes")]
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct LineHolderInfo {
    #[n(0)]
    pub peer_id: String,
    #[n(1)]
    pub addrs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct InboxMessage {
    #[n(0)]
    pub from: String,
    #[n(1)]
    #[cbor(with = "minicbor::bytes")]
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Integer(i64),
    Float(f64),
    Boolean(bool),
    Text(String),
}

impl<C> Encode<C> for Value {
    fn encode<W: Write>(
        &self,
        encoder: &mut Encoder<W>,
        _context: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        match self {
            Value::Null => encoder.null()?,
            Value::Integer(value) => encoder.i64(*value)?,
            Value::Float(value) => encoder.f64(*value)?,
            Value::Boolean(value) => encoder.bool(*value)?,
            Value::Text(value) => encoder.str(value)?,
        };
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for Value {
    fn decode(decoder: &mut Decoder<'b>, _context: &mut C) -> Result<Value, decode::Error> {
        match decoder.datatype()? {
            Type::Null => decoder.null().map(|()| Value::Null),
            Type::Bool => decoder.bool().map(Value::Boolean),
            Type::U8
            | Type::U16
            | Type::U32
            | Type::U64
            | Type::I8
            | Type::I16
            | Type::I32
            | Type::I64 => decoder.i64().map(Value::Integer),
            Type::F32 | Type::F64 => decoder.f64().map(Value::Float),
            Type::String => decoder.str().map(|text| Value::Text(text.to_owned())),
            other => Err(decode::Error::type_mismatch(other)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct QueryAnswer {
    #[n(0)]
    pub columns: Vec<String>,
    #[n(1)]
    pub rows: Vec<Vec<Value>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct NetworkRecordView {
    #[n(0)]
    pub network_id: String,
    #[n(1)]
    pub version: u64,
    #[n(2)]
    pub name: String,
    #[n(3)]
    pub rules: String,
    #[n(4)]
    pub honour_robots_txt: bool,
    #[n(5)]
    pub browser_rendering: bool,
    #[n(6)]
    pub per_peer_requests_per_sec: u32,
    #[n(7)]
    pub per_network_requests_per_sec: u32,
    #[n(8)]
    pub max_crawl_pages: u64,
    #[n(9)]
    pub max_document_bytes: u64,
    #[n(10)]
    pub max_parse_memory_bytes: u64,
    #[n(11)]
    pub max_parse_time_secs: u64,
    #[n(12)]
    pub copies: u32,
    #[n(13)]
    pub admins: Vec<String>,
    #[n(14)]
    pub former_admins: Vec<String>,
    #[n(15)]
    pub owners: Vec<String>,
    #[n(16)]
    pub signed_by: String,
    #[n(17)]
    pub shift_secs: u64,
    #[n(18)]
    pub watchers: u32,
    #[n(19)]
    pub reliable_one_in: u32,
    #[n(20)]
    pub long_period_secs: u64,
    #[n(21)]
    pub short_period_secs: u64,
    #[n(22)]
    pub bandwidth_cap: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct NetworkSettingsInput {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub rules: String,
    #[n(2)]
    pub honour_robots_txt: bool,
    #[n(3)]
    pub browser_rendering: bool,
    #[n(4)]
    pub per_peer_requests_per_sec: u32,
    #[n(5)]
    pub per_network_requests_per_sec: u32,
    #[n(6)]
    pub max_crawl_pages: u64,
    #[n(7)]
    pub max_document_bytes: u64,
    #[n(8)]
    pub max_parse_memory_bytes: u64,
    #[n(9)]
    pub max_parse_time_secs: u64,
    #[n(10)]
    pub copies: u32,
    #[n(11)]
    pub shift_secs: u64,
    #[n(12)]
    pub watchers: u32,
    #[n(13)]
    pub reliable_one_in: u32,
    #[n(14)]
    pub long_period_secs: u64,
    #[n(15)]
    pub short_period_secs: u64,
    #[n(16)]
    pub bandwidth_cap: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct AccessRequestInfo {
    #[n(0)]
    pub member_id: String,
    #[n(1)]
    pub requested_at: i64,
    #[n(2)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Request {
    #[n(0)]
    pub version: u32,
    #[n(1)]
    pub command: u32,
    #[n(2)]
    pub crawls: Option<Vec<CrawlArgs>>,
    #[n(3)]
    pub line_query: Option<LineQueryArgs>,
    #[n(4)]
    pub message: Option<SendMessageArgs>,
    #[n(5)]
    pub sql: Option<String>,
    #[n(6)]
    pub member: Option<String>,
    #[n(7)]
    pub settings: Option<NetworkSettingsInput>,
    #[n(8)]
    pub peer: Option<String>,
    #[n(9)]
    pub shelf: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ReliablePeerInfo {
    #[n(0)]
    pub peer: String,
    #[n(1)]
    pub member: String,
    #[n(2)]
    pub score: u32,
    #[n(3)]
    pub open: bool,
    #[n(4)]
    pub bandwidth: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ListInfo {
    #[n(0)]
    pub shift: u64,
    #[n(1)]
    pub restart: u64,
    #[n(2)]
    pub fingerprint: String,
    #[n(3)]
    pub fixed: bool,
    #[n(4)]
    pub notes: u64,
    #[n(5)]
    pub watchers: Vec<String>,
    #[n(6)]
    pub ranked: u64,
    #[n(7)]
    pub reliable: Vec<ReliablePeerInfo>,
    #[n(8)]
    pub shelf: String,
    #[n(9)]
    pub librarians: Vec<String>,
}

impl Request {
    fn base(command: u32) -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command,
            crawls: None,
            line_query: None,
            message: None,
            sql: None,
            member: None,
            settings: None,
            shelf: None,
            peer: None,
        }
    }

    pub fn status() -> Request {
        Request::base(COMMAND_STATUS)
    }

    pub fn check_target() -> Request {
        Request::base(COMMAND_CHECK_TARGET)
    }

    pub fn crawl(args: CrawlArgs) -> Request {
        Request::crawls(vec![args])
    }

    pub fn crawls(args: Vec<CrawlArgs>) -> Request {
        let mut req = Request::base(COMMAND_CRAWL);
        req.crawls = Some(args);
        req
    }

    pub fn stop() -> Request {
        Request::base(COMMAND_STOP)
    }

    pub fn find_lines(args: LineQueryArgs) -> Request {
        let mut req = Request::base(COMMAND_FIND_LINES);
        req.line_query = Some(args);
        req
    }

    pub fn send_message(args: SendMessageArgs) -> Request {
        let mut req = Request::base(COMMAND_SEND_MESSAGE);
        req.message = Some(args);
        req
    }

    pub fn send_direct(args: SendMessageArgs) -> Request {
        let mut req = Request::base(COMMAND_SEND_DIRECT);
        req.message = Some(args);
        req
    }

    pub fn callback(args: LineQueryArgs) -> Request {
        let mut req = Request::base(COMMAND_CALLBACK);
        req.line_query = Some(args);
        req
    }

    pub fn sql(sql: String) -> Request {
        let mut req = Request::base(COMMAND_SQL);
        req.sql = Some(sql);
        req
    }

    pub fn punch(args: LineQueryArgs) -> Request {
        let mut req = Request::base(COMMAND_PUNCH);
        req.line_query = Some(args);
        req
    }

    pub fn reach_peer(peer: String) -> Request {
        let mut req = Request::base(COMMAND_REACH_PEER);
        req.peer = Some(peer);
        req
    }

    pub fn take_messages() -> Request {
        Request::base(COMMAND_TAKE_MESSAGES)
    }

    pub fn network_show() -> Request {
        Request::base(COMMAND_NETWORK_SHOW)
    }

    pub fn network_edit(settings: NetworkSettingsInput) -> Request {
        let mut req = Request::base(COMMAND_NETWORK_EDIT);
        req.settings = Some(settings);
        req
    }

    pub fn member_requests() -> Request {
        Request::base(COMMAND_MEMBER_REQUESTS)
    }

    pub fn member_approve(member: String) -> Request {
        let mut req = Request::base(COMMAND_MEMBER_APPROVE);
        req.member = Some(member);
        req
    }

    pub fn member_remove(member: String) -> Request {
        let mut req = Request::base(COMMAND_MEMBER_REMOVE);
        req.member = Some(member);
        req
    }

    pub fn member_make_admin(member: String) -> Request {
        let mut req = Request::base(COMMAND_MEMBER_MAKE_ADMIN);
        req.member = Some(member);
        req
    }

    pub fn member_remove_admin(member: String) -> Request {
        let mut req = Request::base(COMMAND_MEMBER_REMOVE_ADMIN);
        req.member = Some(member);
        req
    }

    pub fn member_make_owner(member: String) -> Request {
        let mut req = Request::base(COMMAND_MEMBER_MAKE_OWNER);
        req.member = Some(member);
        req
    }

    pub fn member_step_down() -> Request {
        Request::base(COMMAND_MEMBER_STEP_DOWN)
    }

    pub fn sync_state() -> Request {
        Request::base(COMMAND_SYNC_STATE)
    }

    pub fn list(shelf: String) -> Request {
        let mut request = Request::base(COMMAND_LIST);
        request.shelf = Some(shelf);
        request
    }

    pub fn restart_list() -> Request {
        Request::base(COMMAND_RESTART_LIST)
    }
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Response {
    #[n(0)]
    pub version: u32,
    #[n(1)]
    pub kind: u32,
    #[n(2)]
    pub status: Option<StatusInfo>,
    #[n(3)]
    pub capture: Option<CaptureEvent>,
    #[n(4)]
    pub crawl_done: Option<CrawlReport>,
    #[n(5)]
    pub error: Option<ControlError>,
    #[n(6)]
    pub lines: Option<Vec<LineHolderInfo>>,
    #[n(7)]
    pub messages: Option<Vec<InboxMessage>>,
    #[n(8)]
    pub reach: Option<String>,
    #[n(9)]
    pub answer: Option<QueryAnswer>,
    #[n(10)]
    pub network_record: Option<NetworkRecordView>,
    #[n(11)]
    pub access_requests: Option<Vec<AccessRequestInfo>>,
    #[n(12)]
    pub list: Option<ListInfo>,
}

impl Response {
    fn base(kind: u32) -> Response {
        Response {
            version: PROTOCOL_VERSION,
            kind,
            status: None,
            capture: None,
            crawl_done: None,
            error: None,
            lines: None,
            messages: None,
            reach: None,
            answer: None,
            network_record: None,
            access_requests: None,
            list: None,
        }
    }

    pub fn status(info: StatusInfo) -> Response {
        let mut resp = Response::base(RESPONSE_STATUS);
        resp.status = Some(info);
        resp
    }

    pub fn capture(event: CaptureEvent) -> Response {
        let mut resp = Response::base(RESPONSE_CAPTURE);
        resp.capture = Some(event);
        resp
    }

    pub fn crawl_done(report: CrawlReport) -> Response {
        let mut resp = Response::base(RESPONSE_CRAWL_DONE);
        resp.crawl_done = Some(report);
        resp
    }

    pub fn stopped() -> Response {
        Response::base(RESPONSE_STOPPED)
    }

    pub fn ok() -> Response {
        Response::base(RESPONSE_OK)
    }

    pub fn lines(reach: String, holders: Vec<LineHolderInfo>) -> Response {
        let mut resp = Response::base(RESPONSE_LINES);
        resp.lines = Some(holders);
        resp.reach = Some(reach);
        resp
    }

    pub fn messages(items: Vec<InboxMessage>) -> Response {
        let mut resp = Response::base(RESPONSE_MESSAGES);
        resp.messages = Some(items);
        resp
    }

    pub fn answer(answer: QueryAnswer) -> Response {
        let mut resp = Response::base(RESPONSE_ANSWER);
        resp.answer = Some(answer);
        resp
    }

    pub fn answer_done() -> Response {
        Response::base(RESPONSE_ANSWER_DONE)
    }

    pub fn network_record(record: NetworkRecordView) -> Response {
        let mut resp = Response::base(RESPONSE_NETWORK_RECORD);
        resp.network_record = Some(record);
        resp
    }

    pub fn access_requests(requests: Vec<AccessRequestInfo>) -> Response {
        let mut resp = Response::base(RESPONSE_ACCESS_REQUESTS);
        resp.access_requests = Some(requests);
        resp
    }

    pub fn list(list: ListInfo) -> Response {
        let mut resp = Response::base(RESPONSE_LIST);
        resp.list = Some(list);
        resp
    }

    pub fn error(code: ErrorCode, message: impl Into<String>) -> Response {
        let mut resp = Response::base(RESPONSE_ERROR);
        resp.error = Some(ControlError::new(code, message));
        resp
    }

    pub fn error_with_kind(
        code: ErrorCode,
        kind: impl Into<String>,
        message: impl Into<String>,
    ) -> Response {
        let mut resp = Response::base(RESPONSE_ERROR);
        resp.error = Some(ControlError::with_kind(code, kind, message));
        resp
    }
}
