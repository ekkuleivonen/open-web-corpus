use std::fmt;

use minicbor::{Decode, Encode};

pub const PROTOCOL_VERSION: u32 = 1;

pub const COMMAND_STATUS: u32 = 1;
pub const COMMAND_CRAWL: u32 = 2;
pub const COMMAND_STOP: u32 = 3;

pub const RESPONSE_STATUS: u32 = 1;
pub const RESPONSE_CAPTURE: u32 = 2;
pub const RESPONSE_CRAWL_DONE: u32 = 3;
pub const RESPONSE_STOPPED: u32 = 4;
pub const RESPONSE_ERROR: u32 = 5;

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
}

impl ControlError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> ControlError {
        ControlError {
            code: code.as_u32(),
            message: message.into(),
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
}

impl PeerReach {
    pub fn as_str(self) -> &'static str {
        match self {
            PeerReach::Unknown => "unknown",
            PeerReach::Open => "open",
            PeerReach::Closed => "closed",
        }
    }

    pub fn parse(raw: &str) -> Option<PeerReach> {
        match raw {
            "unknown" => Some(PeerReach::Unknown),
            "open" => Some(PeerReach::Open),
            "closed" => Some(PeerReach::Closed),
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
pub struct Request {
    #[n(0)]
    pub version: u32,
    #[n(1)]
    pub command: u32,
    #[n(2)]
    pub crawl: Option<CrawlArgs>,
}

impl Request {
    pub fn status() -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command: COMMAND_STATUS,
            crawl: None,
        }
    }

    pub fn crawl(args: CrawlArgs) -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command: COMMAND_CRAWL,
            crawl: Some(args),
        }
    }

    pub fn stop() -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command: COMMAND_STOP,
            crawl: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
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
        }
    }
}
