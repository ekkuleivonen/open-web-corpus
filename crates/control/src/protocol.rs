use std::fmt;

use minicbor::data::Type;
use minicbor::encode::Write;
use minicbor::{Decode, Decoder, Encode, Encoder, decode, encode};

pub const PROTOCOL_VERSION: u32 = 2;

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
    pub error: Option<String>,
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
pub struct Request {
    #[n(0)]
    pub version: u32,
    #[n(1)]
    pub command: u32,
    #[n(2)]
    pub crawl: Option<CrawlArgs>,
    #[n(3)]
    pub line_query: Option<LineQueryArgs>,
    #[n(4)]
    pub message: Option<SendMessageArgs>,
    #[n(5)]
    pub sql: Option<String>,
}

impl Request {
    pub fn status() -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command: COMMAND_STATUS,
            crawl: None,
            line_query: None,
            message: None,
            sql: None,
        }
    }

    pub fn crawl(args: CrawlArgs) -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command: COMMAND_CRAWL,
            crawl: Some(args),
            line_query: None,
            message: None,
            sql: None,
        }
    }

    pub fn stop() -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command: COMMAND_STOP,
            crawl: None,
            line_query: None,
            message: None,
            sql: None,
        }
    }

    pub fn find_lines(args: LineQueryArgs) -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command: COMMAND_FIND_LINES,
            crawl: None,
            line_query: Some(args),
            message: None,
            sql: None,
        }
    }

    pub fn send_message(args: SendMessageArgs) -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command: COMMAND_SEND_MESSAGE,
            crawl: None,
            line_query: None,
            message: Some(args),
            sql: None,
        }
    }

    pub fn send_direct(args: SendMessageArgs) -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command: COMMAND_SEND_DIRECT,
            crawl: None,
            line_query: None,
            message: Some(args),
            sql: None,
        }
    }

    pub fn callback(args: LineQueryArgs) -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command: COMMAND_CALLBACK,
            crawl: None,
            line_query: Some(args),
            message: None,
            sql: None,
        }
    }

    pub fn sql(sql: String) -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command: COMMAND_SQL,
            crawl: None,
            line_query: None,
            message: None,
            sql: Some(sql),
        }
    }

    pub fn punch(args: LineQueryArgs) -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command: COMMAND_PUNCH,
            crawl: None,
            line_query: Some(args),
            message: None,
            sql: None,
        }
    }

    pub fn take_messages() -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command: COMMAND_TAKE_MESSAGES,
            crawl: None,
            line_query: None,
            message: None,
            sql: None,
        }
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
}

impl Response {
    pub fn status(info: StatusInfo) -> Response {
        Response {
            version: PROTOCOL_VERSION,
            kind: RESPONSE_STATUS,
            status: Some(info),
            capture: None,
            crawl_done: None,
            error: None,
            lines: None,
            messages: None,
            reach: None,
            answer: None,
        }
    }

    pub fn capture(event: CaptureEvent) -> Response {
        Response {
            version: PROTOCOL_VERSION,
            kind: RESPONSE_CAPTURE,
            status: None,
            capture: Some(event),
            crawl_done: None,
            error: None,
            lines: None,
            messages: None,
            reach: None,
            answer: None,
        }
    }

    pub fn crawl_done(report: CrawlReport) -> Response {
        Response {
            version: PROTOCOL_VERSION,
            kind: RESPONSE_CRAWL_DONE,
            status: None,
            capture: None,
            crawl_done: Some(report),
            error: None,
            lines: None,
            messages: None,
            reach: None,
            answer: None,
        }
    }

    pub fn stopped() -> Response {
        Response {
            version: PROTOCOL_VERSION,
            kind: RESPONSE_STOPPED,
            status: None,
            capture: None,
            crawl_done: None,
            error: None,
            lines: None,
            messages: None,
            reach: None,
            answer: None,
        }
    }

    pub fn ok() -> Response {
        Response {
            version: PROTOCOL_VERSION,
            kind: RESPONSE_OK,
            status: None,
            capture: None,
            crawl_done: None,
            error: None,
            lines: None,
            messages: None,
            reach: None,
            answer: None,
        }
    }

    pub fn lines(reach: String, holders: Vec<LineHolderInfo>) -> Response {
        Response {
            version: PROTOCOL_VERSION,
            kind: RESPONSE_LINES,
            status: None,
            capture: None,
            crawl_done: None,
            error: None,
            lines: Some(holders),
            messages: None,
            reach: Some(reach),
            answer: None,
        }
    }

    pub fn messages(items: Vec<InboxMessage>) -> Response {
        Response {
            version: PROTOCOL_VERSION,
            kind: RESPONSE_MESSAGES,
            status: None,
            capture: None,
            crawl_done: None,
            error: None,
            lines: None,
            messages: Some(items),
            reach: None,
            answer: None,
        }
    }

    pub fn answer(answer: QueryAnswer) -> Response {
        Response {
            version: PROTOCOL_VERSION,
            kind: RESPONSE_ANSWER,
            status: None,
            capture: None,
            crawl_done: None,
            error: None,
            lines: None,
            messages: None,
            reach: None,
            answer: Some(answer),
        }
    }

    pub fn answer_done() -> Response {
        Response {
            version: PROTOCOL_VERSION,
            kind: RESPONSE_ANSWER_DONE,
            status: None,
            capture: None,
            crawl_done: None,
            error: None,
            lines: None,
            messages: None,
            reach: None,
            answer: None,
        }
    }

    pub fn error(code: ErrorCode, message: impl Into<String>) -> Response {
        Response {
            version: PROTOCOL_VERSION,
            kind: RESPONSE_ERROR,
            status: None,
            capture: None,
            crawl_done: None,
            error: Some(ControlError::new(code, message)),
            lines: None,
            messages: None,
            reach: None,
            answer: None,
        }
    }

    pub fn error_with_kind(
        code: ErrorCode,
        kind: impl Into<String>,
        message: impl Into<String>,
    ) -> Response {
        Response {
            version: PROTOCOL_VERSION,
            kind: RESPONSE_ERROR,
            status: None,
            capture: None,
            crawl_done: None,
            error: Some(ControlError::with_kind(code, kind, message)),
            lines: None,
            messages: None,
            reach: None,
            answer: None,
        }
    }
}
