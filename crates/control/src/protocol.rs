use std::fmt;

use minicbor::data::Type;
use minicbor::encode::Write;
use minicbor::{Decode, Decoder, Encode, Encoder, decode, encode};

pub const PROTOCOL_VERSION: u32 = 32;

pub const COMMAND_STATUS: u32 = 1;
pub const COMMAND_CRAWL: u32 = 2;
pub const CANCEL_CRAWLS: u8 = 3;
pub const COMMAND_STOP: u32 = 3;
pub const COMMAND_SQL: u32 = 4;
pub const COMMAND_CHECK_TARGET: u32 = 5;
pub const COMMAND_INVITE: u32 = 6;
pub const COMMAND_DOCTOR: u32 = 9;
pub const COMMAND_LOGS: u32 = 10;
pub const COMMAND_REMOVE: u32 = 11;
pub const COMMAND_FLEET: u32 = 12;
pub const COMMAND_REPORTS: u32 = 13;
pub const COMMAND_QUERY: u32 = 17;
pub const COMMAND_BROWSER_SANDBOX: u32 = 18;
pub const COMMAND_LIST_VIEWS: u32 = 19;
pub const COMMAND_SAVE_VIEW: u32 = 20;
pub const COMMAND_DELETE_VIEW: u32 = 21;
pub const COMMAND_CRAWL_STATUS: u32 = 22;
pub const COMMAND_LIST_CRAWLS: u32 = 23;
pub const COMMAND_HANDOVER: u32 = 24;
pub const COMMAND_BROWSER_REINSTALL: u32 = 25;

pub const RESPONSE_STATUS: u32 = 1;
pub const RESPONSE_CAPTURE: u32 = 2;
pub const RESPONSE_CRAWL_DONE: u32 = 3;
pub const RESPONSE_STOPPED: u32 = 4;
pub const RESPONSE_ERROR: u32 = 5;
pub const RESPONSE_ANSWER: u32 = 6;
pub const RESPONSE_ANSWER_DONE: u32 = 7;
pub const RESPONSE_INVITATION: u32 = 8;
pub const RESPONSE_DOCTOR: u32 = 11;
pub const RESPONSE_LOGS: u32 = 12;
pub const RESPONSE_REMOVED: u32 = 13;
pub const RESPONSE_FLEET: u32 = 14;
pub const RESPONSE_CRAWL: u32 = 16;
pub const RESPONSE_CRAWL_STATUS: u32 = 17;
pub const RESPONSE_CRAWLS: u32 = 18;
pub const RESPONSE_REPORTS: u32 = 15;
pub const RESPONSE_QUERY: u32 = 19;
pub const RESPONSE_BROWSER_SANDBOX: u32 = 20;
pub const RESPONSE_VIEWS: u32 = 21;
pub const RESPONSE_VIEW: u32 = 22;
pub const RESPONSE_VIEWS_DELETED: u32 = 23;
pub const RESPONSE_HANDOVER: u32 = 24;
pub const RESPONSE_BROWSER_REINSTALL: u32 = 25;

pub const MAX_LOG_ENTRIES: u16 = 250;
pub const LOG_LEVELS: [&str; 5] = ["error", "warn", "info", "debug", "trace"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    IncompatibleVersion,
    UnknownCommand,
    InvalidRequest,
    StorageFailed,
    Cancelled,
    Internal,
    Incomplete,
    CrawlNotListed,
    CrawlStatusLost,
    Unknown(u32),
}

impl ErrorCode {
    pub fn as_u32(self) -> u32 {
        match self {
            ErrorCode::IncompatibleVersion => 1,
            ErrorCode::UnknownCommand => 2,
            ErrorCode::InvalidRequest => 3,
            ErrorCode::StorageFailed => 4,
            ErrorCode::Cancelled => 5,
            ErrorCode::Internal => 6,
            ErrorCode::Incomplete => 7,
            ErrorCode::CrawlNotListed => 8,
            ErrorCode::CrawlStatusLost => 9,
            ErrorCode::Unknown(code) => code,
        }
    }

    pub fn from_u32(code: u32) -> ErrorCode {
        match code {
            1 => ErrorCode::IncompatibleVersion,
            2 => ErrorCode::UnknownCommand,
            3 => ErrorCode::InvalidRequest,
            4 => ErrorCode::StorageFailed,
            5 => ErrorCode::Cancelled,
            6 => ErrorCode::Internal,
            7 => ErrorCode::Incomplete,
            8 => ErrorCode::CrawlNotListed,
            9 => ErrorCode::CrawlStatusLost,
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
    pub network_id: String,
    #[n(5)]
    pub name: Option<String>,
    #[n(6)]
    pub contribution: Contribution,
    #[n(7)]
    pub neighbours: std::collections::BTreeMap<String, Option<Contribution>>,
    #[n(10)]
    pub sql: Option<Vec<SqlStats>>,
    #[n(11)]
    pub fleet_id: String,
    #[n(12)]
    pub fleet_ids: std::collections::BTreeMap<String, String>,
    #[n(13)]
    pub removed: Vec<String>,
    #[n(14)]
    pub board_peers: u32,
    #[n(15)]
    pub browser: Option<BrowserCheck>,
    #[n(16)]
    pub software_version: Option<String>,
    #[n(17)]
    pub solo: Option<bool>,
    #[n(18)]
    pub moving: Option<MoveStatus>,
    #[n(19)]
    #[cbor(default)]
    pub connections: std::collections::BTreeMap<String, crate::reports::Connection>,
    #[n(20)]
    pub fetch_memory: Option<FetchMemory>,
    #[n(21)]
    #[cbor(default)]
    pub damaged_files: Vec<(String, String)>,
    #[n(22)]
    pub uptime: Option<Uptime>,
    #[n(23)]
    pub contacts: Option<u32>,
    #[n(24)]
    #[cbor(default)]
    pub chunks: ChunkHealth,
    #[n(25)]
    #[cbor(default)]
    pub lock: Option<PeerLock>,
    #[n(26)]
    #[cbor(default)]
    pub can_rename: bool,
    #[n(27)]
    #[cbor(default)]
    pub disk_full: bool,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum LockReason {
    #[n(0)]
    NoInternet,
    #[n(1)]
    SandboxBlocked,
    #[n(2)]
    WrongClock,
    #[n(3)]
    RemovedFromNetwork,
    #[n(4)]
    BrowserBroken,
}

impl LockReason {
    pub const ALL: [Self; 5] = [
        Self::NoInternet,
        Self::SandboxBlocked,
        Self::WrongClock,
        Self::RemovedFromNetwork,
        Self::BrowserBroken,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoInternet => "no_internet",
            Self::SandboxBlocked => "sandbox_blocked",
            Self::WrongClock => "wrong_clock",
            Self::RemovedFromNetwork => "removed_from_network",
            Self::BrowserBroken => "browser_broken",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize)]
#[cbor(map)]
#[serde(rename_all = "camelCase")]
pub struct PeerLock {
    #[n(0)]
    pub reason: LockReason,
    #[n(1)]
    pub title: String,
    #[n(2)]
    pub advice: String,
    #[n(3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl PeerLock {
    pub fn no_internet() -> Self {
        Self {
            reason: LockReason::NoInternet,
            title: "No internet".into(),
            advice: "Connect. It unlocks by itself.".into(),
            detail: None,
        }
    }

    pub fn sandbox_blocked() -> Self {
        Self {
            reason: LockReason::SandboxBlocked,
            title: "Browser sandbox blocked".into(),
            advice: "Allow running without sandbox.".into(),
            detail: None,
        }
    }

    pub fn wrong_clock(detail: Option<String>) -> Self {
        Self {
            reason: LockReason::WrongClock,
            title: "Wrong clock".into(),
            advice: "Set the right time or time zone.".into(),
            detail,
        }
    }

    pub fn removed_from_network() -> Self {
        Self {
            reason: LockReason::RemovedFromNetwork,
            title: "Removed from the network".into(),
            advice: "Join again or start afresh.".into(),
            detail: None,
        }
    }

    pub fn browser_broken() -> Self {
        Self {
            reason: LockReason::BrowserBroken,
            title: "Browser missing or broken".into(),
            advice: "Install it again.".into(),
            detail: None,
        }
    }

    pub fn cli_hint(&self) -> Option<&'static str> {
        match self.reason {
            LockReason::SandboxBlocked => Some("Run `owc browser allow-without-sandbox`."),
            LockReason::RemovedFromNetwork => {
                Some("Run `owc join` or `owc network create --solo`.")
            }
            LockReason::BrowserBroken => Some("Run `owc browser install`."),
            LockReason::NoInternet | LockReason::WrongClock => None,
        }
    }

    pub fn refusal(&self) -> String {
        let mut parts = vec![format!("{}.", self.title)];
        if let Some(detail) = self.detail.as_deref().filter(|text| !text.is_empty()) {
            parts.push(detail.to_owned());
        }
        parts.push(self.advice.clone());
        if let Some(hint) = self.cli_hint() {
            parts.push(hint.to_owned());
        }
        parts.join(" ")
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize,
)]
#[cbor(map)]
pub struct ChunkHealth {
    #[n(0)]
    pub found: u64,
    #[n(1)]
    pub repaired: u64,
    #[n(2)]
    pub unavailable: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Uptime {
    #[n(0)]
    pub since_seconds: u64,
    #[n(1)]
    pub last_7_days: TimeOn,
    #[n(2)]
    pub last_30_days: TimeOn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct TimeOn {
    #[n(0)]
    pub on_seconds: u64,
    #[n(1)]
    pub off_seconds: u64,
}

impl TimeOn {
    pub fn share(&self) -> f64 {
        self.on_seconds as f64 / (self.on_seconds + self.off_seconds).max(1) as f64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize)]
#[cbor(map)]
#[serde(rename_all = "camelCase")]
pub struct FetchMemory {
    #[n(0)]
    pub needed_bytes: u64,
    #[n(1)]
    pub available_bytes: u64,
    #[n(2)]
    pub enough: bool,
}

impl StatusInfo {
    pub fn is_solo(&self) -> bool {
        self.solo.unwrap_or(false)
    }

    pub fn effective_lock(&self) -> Option<PeerLock> {
        self.lock
            .clone()
            .or_else(|| self.browser.as_ref().and_then(BrowserCheck::effective_lock))
    }

    pub fn is_complete(&self) -> bool {
        self.effective_lock().is_none() && self.browser.as_ref().is_some_and(BrowserCheck::complete)
    }

    pub fn waiting(&self) -> Option<&'static str> {
        if self
            .effective_lock()
            .is_some_and(|lock| lock.reason == LockReason::RemovedFromNetwork)
        {
            return None;
        }
        let contacts = self.contacts.filter(|_| self.neighbours.is_empty())?;
        Some(if contacts == 0 {
            "None of the contacts in your invitation is still in the network. Ask a member for a new invitation."
        } else {
            "None of the contacts in your invitation has answered yet. OWC keeps trying and connects by itself when one is back. You can also ask a member for a newer invitation."
        })
    }
}

#[derive(
    Clone, Debug, Default, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize,
)]
#[cbor(map)]
#[serde(rename_all = "camelCase")]
pub struct MoveStatus {
    #[n(0)]
    pub imported: u64,
    #[n(1)]
    pub total: u64,
    #[n(2)]
    pub bytes_remaining: u64,
    #[n(4)]
    pub error: Option<String>,
}

#[derive(
    Clone, Debug, Default, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize,
)]
#[cbor(map)]
#[serde(rename_all = "camelCase")]
pub struct BrowserCheck {
    #[n(0)]
    pub version: String,
    #[n(1)]
    pub page: Option<String>,
    #[n(2)]
    pub browser: Option<String>,
    #[n(3)]
    pub problem: Option<String>,
    #[n(4)]
    pub checked_at: Option<u64>,
    #[n(5)]
    #[serde(default)]
    pub sandbox_blocked: bool,
    #[n(6)]
    #[serde(default)]
    pub allow_no_sandbox: bool,
    #[n(7)]
    pub clock_problem: Option<String>,
    #[n(8)]
    pub clock_difference: Option<i64>,
    #[n(9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock: Option<PeerLock>,
}

impl BrowserCheck {
    pub fn effective_lock(&self) -> Option<PeerLock> {
        if let Some(lock) = &self.lock {
            return Some(lock.clone());
        }
        if let Some(problem) = &self.clock_problem {
            return Some(PeerLock::wrong_clock(Some(problem.clone())));
        }
        if self.page.is_none() && self.sandbox_blocked {
            return Some(PeerLock::sandbox_blocked());
        }
        None
    }

    pub fn complete(&self) -> bool {
        self.page.is_some() && self.lock.is_none() && self.clock_problem.is_none()
    }

    pub fn refusal(&self) -> String {
        if let Some(lock) = self.effective_lock() {
            return lock.refusal();
        }
        "Starting OWC. Try again in a moment.".into()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode, serde::Serialize)]
#[cbor(map)]
pub struct SqlStats {
    #[n(0)]
    pub optimiser: u8,
    #[n(1)]
    pub role: String,
    #[n(2)]
    pub pattern: String,
    #[n(3)]
    pub outcome: String,
    #[n(4)]
    pub calls: u64,
    #[n(5)]
    pub workers: u64,
    #[n(6)]
    pub rows: u64,
    #[n(7)]
    pub sent_bytes: u64,
    #[n(8)]
    pub received_bytes: u64,
    #[n(9)]
    pub elapsed_ms: u64,
    #[n(10)]
    pub peak_memory_bytes: u64,
    #[n(11)]
    pub spilled_bytes: u64,
    #[n(12)]
    pub operations: Option<std::collections::BTreeMap<String, u64>>,
    #[n(13)]
    pub limiting_resource: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode, serde::Serialize)]
pub struct DoctorReport {
    #[n(0)]
    pub peer_id: String,
    #[n(1)]
    pub captures: u64,
    #[n(2)]
    pub sql_segments: u64,
    #[n(5)]
    pub sealed: Vec<SealedFile>,
    #[n(6)]
    pub problems: Vec<Problem>,
    #[n(7)]
    #[cbor(default)]
    pub chunks: ChunkHealth,
}

impl DoctorReport {
    pub fn healthy(&self) -> bool {
        self.problems.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode, serde::Serialize)]
pub struct SealedFile {
    #[n(0)]
    pub kind: String,
    #[n(1)]
    pub path: String,
    #[n(2)]
    pub hash: String,
    #[n(3)]
    pub bytes: u64,
    #[n(4)]
    pub intact: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode, serde::Serialize)]
pub struct Problem {
    #[n(0)]
    pub what: String,
    #[n(1)]
    pub detail: String,
    #[n(2)]
    pub next: String,
}

#[derive(
    Clone, Debug, Default, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize,
)]
pub struct Contribution {
    #[n(1)]
    pub cpu_millicores: Option<u64>,
    #[n(2)]
    pub memory_bytes: Option<u64>,
    #[n(3)]
    pub disk_bytes: Option<u64>,
    #[n(4)]
    pub inbound_bytes_per_second: Option<u64>,
    #[n(5)]
    pub outbound_bytes_per_second: Option<u64>,
    #[n(6)]
    pub ip_country: Option<String>,
}

#[derive(
    Clone, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize, Copy,
)]
#[serde(rename_all = "snake_case")]
pub enum CrawlState {
    #[n(0)]
    Waiting,
    #[n(1)]
    Collecting,
    #[n(2)]
    LimitReached,
    #[n(3)]
    Finished,
    #[n(4)]
    Gone,
}

impl fmt::Display for CrawlState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Waiting => "waiting",
            Self::Collecting => "collecting",
            Self::LimitReached => "limit reached",
            Self::Finished => "finished",
            Self::Gone => "No computer has this crawl any more.",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize)]
#[cbor(map)]
pub struct CrawlStatus {
    #[n(0)]
    pub site: String,
    #[n(1)]
    pub name: String,
    #[n(2)]
    pub pattern: String,
    #[n(3)]
    pub from: String,
    #[n(4)]
    pub limit: u64,
    #[n(5)]
    pub began: i64,
    #[n(6)]
    pub ended: Option<i64>,
    #[n(7)]
    pub updated: i64,
    #[n(8)]
    pub state: CrawlState,
    #[n(9)]
    pub last_known: bool,
    #[n(10)]
    pub captures: u64,
    #[n(30)]
    pub places: u64,
    #[n(26)]
    pub redirects: u64,
    #[n(27)]
    pub flagged: u64,
    #[n(28)]
    pub moved: Option<String>,
    #[n(29)]
    pub lost: bool,
    #[n(13)]
    pub ready_captures: u64,
    #[n(14)]
    pub ready_last_known: bool,
    #[n(15)]
    pub reason: Option<String>,
    #[n(24)]
    pub text: String,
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
    #[n(6)]
    pub not_shown: u64,
    #[n(1)]
    pub captured: u64,
    #[n(7)]
    pub redirects: u64,
    #[n(8)]
    pub flagged: u64,
    #[n(9)]
    pub moved: Option<String>,
    #[n(10)]
    pub lost: bool,
    #[n(2)]
    pub capped: bool,
    #[n(4)]
    pub pattern: String,
}

impl CrawlReport {
    pub fn pages(&self) -> u64 {
        self.captured
            .saturating_sub(self.redirects)
            .saturating_sub(self.flagged)
    }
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

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize,
)]
#[cbor(map)]
pub struct CaptureCoverage {
    #[n(0)]
    pub ready: u64,
    #[n(1)]
    pub archived: u64,
}

impl fmt::Display for CaptureCoverage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn count(n: u64) -> String {
            let mut text = n.to_string();
            for i in (1..text.len()).rev().skip(2).step_by(3) {
                text.insert(i, ',');
            }
            text
        }
        let noun = if self.archived == 1 {
            "capture"
        } else {
            "captures"
        };
        write!(
            f,
            "Coverage: {} of {} archived {noun}.",
            count(self.ready),
            count(self.archived)
        )?;
        if self.ready < self.archived {
            write!(
                f,
                " {} awaiting indexing.",
                count(self.archived - self.ready)
            )?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize)]
pub enum QueryStatus {
    #[n(0)]
    Local,
    #[n(1)]
    Holders {
        #[n(0)]
        answered: u64,
        #[n(1)]
        missing: Vec<String>,
        #[n(2)]
        captures: CaptureCoverage,
        #[n(3)]
        holders: std::collections::BTreeMap<String, String>,
        #[n(4)]
        expected: u64,
        #[n(5)]
        #[cbor(default)]
        handing_over: u64,
        #[n(6)]
        #[cbor(default)]
        unconfirmed_segments: bool,
        #[n(7)]
        damaged: Option<String>,
        #[n(8)]
        #[cbor(default)]
        different_indexers: bool,
        #[n(9)]
        #[cbor(default)]
        moving: bool,
        #[n(10)]
        #[cbor(default)]
        unchecked_versions: bool,
    },
}

impl QueryStatus {
    pub fn is_complete(&self) -> bool {
        match self {
            Self::Local => true,
            Self::Holders {
                answered,
                expected,
                missing,
                captures,
                handing_over,
                unconfirmed_segments,
                different_indexers,
                moving,
                unchecked_versions,
                damaged,
                ..
            } => {
                damaged.is_none()
                    && !unconfirmed_segments
                    && !different_indexers
                    && !moving
                    && !unchecked_versions
                    && *handing_over == 0
                    && answered >= expected
                    && missing.is_empty()
                    && captures.ready >= captures.archived
            }
        }
    }

    pub fn handing_over(&self) -> u64 {
        match self {
            Self::Holders { handing_over, .. } => *handing_over,
            Self::Local => 0,
        }
    }

    pub fn damage_warning(&self) -> Option<String> {
        match self {
            Self::Holders {
                damaged: Some(site),
                ..
            } => Some(format!(
                "A file for {site} is damaged. Some pages may be missing. Unreadable text is NULL."
            )),
            _ => None,
        }
    }

    pub fn indexer_warning(&self) -> Option<&'static str> {
        matches!(
            self,
            Self::Holders {
                different_indexers: true,
                ..
            }
        )
        .then_some(
            "Computers disagree about which peers index the sites, so some pages may be missing.",
        )
    }

    pub fn moving_warning(&self) -> Option<&'static str> {
        matches!(self, Self::Holders { moving: true, .. })
            .then_some("Some computers are still moving data, so some pages may be missing.")
    }

    pub fn version_warning(&self) -> Option<&'static str> {
        matches!(
            self,
            Self::Holders {
                unchecked_versions: true,
                ..
            }
        )
        .then_some(
            "Some pages could not be checked for newer versions, so some results may show an older version of a page.",
        )
    }

    pub fn segment_warning(&self) -> Option<&'static str> {
        matches!(
            self,
            Self::Holders {
                unconfirmed_segments: true,
                ..
            }
        )
        .then_some(
            "Some computers that keep this site didn’t answer, so some pages may be missing.",
        )
    }

    pub fn handover_warning(&self) -> Option<String> {
        match self.handing_over() {
            0 => None,
            1 => Some("1 computer is still handing over its pages, so some may be missing.".into()),
            n => Some(format!(
                "{n} computers are still handing over their pages, so some may be missing."
            )),
        }
    }
}

impl fmt::Display for QueryStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Holders {
                answered,
                missing,
                captures,
                holders,
                expected,
                ..
            } => {
                write!(f, "{answered} of {expected} peers answered. ")?;
                if !missing.is_empty() {
                    write!(f, "Missing sites: {}. ", missing.join(", "))?;
                }
                if captures.archived == 0 {
                    f.write_str("No captures on the answering holders.")?;
                } else {
                    captures.fmt(f)?;
                }
                if let Some(warning) = self.damage_warning() {
                    write!(f, " {warning}")?;
                }
                if let Some(warning) = self.segment_warning() {
                    write!(f, " {warning}")?;
                }
                if let Some(warning) = self.indexer_warning() {
                    write!(f, " {warning}")?;
                }
                if let Some(warning) = self.moving_warning() {
                    write!(f, " {warning}")?;
                }
                if let Some(warning) = self.version_warning() {
                    write!(f, " {warning}")?;
                }
                if let Some(warning) = self.handover_warning() {
                    write!(f, " {warning}")?;
                }
                for (site, id) in holders {
                    write!(f, " Holder for {site}: {id}.")?;
                }
                Ok(())
            }
            Self::Local => f.write_str("No collection data read."),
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

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum QueryMode {
    #[n(0)]
    Navigation,
    #[n(1)]
    Search,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize)]
#[cbor(map)]
#[serde(rename_all = "camelCase")]
pub struct QueryHit {
    #[n(0)]
    pub url: String,
    #[n(1)]
    pub site: String,
    #[n(2)]
    pub title: Option<String>,
    #[n(3)]
    pub format: String,
    #[n(4)]
    pub observed_at: String,
    #[n(5)]
    pub captures: u64,
    #[n(6)]
    pub snippet: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize)]
#[cbor(map)]
#[serde(rename_all = "camelCase")]
pub struct QueryReply {
    #[n(0)]
    pub mode: QueryMode,
    #[n(1)]
    pub target_url: Option<String>,
    #[n(2)]
    pub results: Vec<QueryHit>,
    #[n(3)]
    pub status: QueryStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize)]
#[cbor(map)]
pub struct ViewColumn {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub data_type: String,
    #[n(2)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize)]
#[cbor(map)]
pub struct ViewInfo {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub sql: String,
    #[n(2)]
    pub description: String,
    #[n(3)]
    pub updated_at: u64,
    #[n(5)]
    pub columns: Vec<ViewColumn>,
    #[n(6)]
    pub uses: Vec<String>,
    #[n(7)]
    pub used_by: Vec<String>,
    #[n(8)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize)]
#[cbor(map)]
pub struct SaveViewRequest {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub sql: String,
    #[n(2)]
    pub description: String,
    #[n(3)]
    pub column_descriptions: std::collections::BTreeMap<String, String>,
    #[n(4)]
    pub dry_run: bool,
    #[n(5)]
    #[serde(default)]
    pub create_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, serde::Serialize, serde::Deserialize)]
#[cbor(map)]
pub struct DeleteViewRequest {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub cascade: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Request {
    #[n(9)]
    pub crawl: Option<String>,
    #[n(0)]
    pub version: u32,
    #[n(1)]
    pub command: u32,
    #[n(2)]
    pub crawls: Option<Vec<CrawlArgs>>,
    #[n(3)]
    pub sql: Option<String>,
    #[n(6)]
    pub logs: Option<u16>,
    #[n(7)]
    pub peer_id: Option<String>,
    #[n(8)]
    pub fleet: Option<crate::fleet::Operation>,
    #[n(10)]
    pub query: Option<String>,
    #[n(11)]
    pub query_limit: Option<u32>,
    #[n(12)]
    pub allow_no_sandbox: Option<bool>,
    #[n(13)]
    pub save_view: Option<SaveViewRequest>,
    #[n(14)]
    pub delete_view: Option<DeleteViewRequest>,
    #[n(15)]
    pub log_level: Option<String>,
    #[n(16)]
    pub network_name: Option<String>,
}

impl Request {
    fn base(command: u32) -> Request {
        Request {
            version: PROTOCOL_VERSION,
            command,
            crawl: None,
            crawls: None,
            sql: None,
            logs: None,
            peer_id: None,
            fleet: None,
            query: None,
            query_limit: None,
            allow_no_sandbox: None,
            save_view: None,
            delete_view: None,
            log_level: None,
            network_name: None,
        }
    }

    pub fn logs(limit: u16, at_least: Option<&str>) -> Request {
        let mut req = Request::base(COMMAND_LOGS);
        req.logs = Some(limit);
        req.log_level = at_least.map(str::to_owned);
        req
    }

    pub fn list_crawls() -> Request {
        Request::base(COMMAND_LIST_CRAWLS)
    }
    pub fn crawl_status(name: String) -> Request {
        let mut req = Request::base(COMMAND_CRAWL_STATUS);
        req.crawl = Some(name);
        req
    }

    pub fn reports() -> Request {
        Request::base(COMMAND_REPORTS)
    }

    pub fn doctor() -> Request {
        Request::base(COMMAND_DOCTOR)
    }

    pub fn check_target() -> Request {
        Request::base(COMMAND_CHECK_TARGET)
    }

    pub fn fleet(peer_id: String, operation: crate::fleet::Operation) -> Request {
        let mut req = Request::base(COMMAND_FLEET);
        req.peer_id = Some(peer_id);
        req.fleet = Some(operation);
        req
    }

    pub fn remove(peer_id: String) -> Request {
        let mut req = Request::base(COMMAND_REMOVE);
        req.peer_id = Some(peer_id);
        req
    }

    pub fn invite(name: Option<String>) -> Request {
        let mut req = Request::base(COMMAND_INVITE);
        req.network_name = name;
        req
    }

    pub fn status() -> Request {
        Request::base(COMMAND_STATUS)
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

    pub fn sql(sql: String) -> Request {
        let mut req = Request::base(COMMAND_SQL);
        req.sql = Some(sql);
        req
    }

    pub fn query(input: String, limit: Option<u32>) -> Request {
        let mut req = Request::base(COMMAND_QUERY);
        req.query = Some(input);
        req.query_limit = limit;
        req
    }

    pub fn browser_sandbox(allow_no_sandbox: bool) -> Request {
        let mut req = Request::base(COMMAND_BROWSER_SANDBOX);
        req.allow_no_sandbox = Some(allow_no_sandbox);
        req
    }

    pub fn browser_reinstall() -> Request {
        Request::base(COMMAND_BROWSER_REINSTALL)
    }

    pub fn list_views() -> Request {
        Request::base(COMMAND_LIST_VIEWS)
    }

    pub fn save_view(request: SaveViewRequest) -> Request {
        let mut req = Request::base(COMMAND_SAVE_VIEW);
        req.save_view = Some(request);
        req
    }

    pub fn delete_view(request: DeleteViewRequest) -> Request {
        let mut req = Request::base(COMMAND_DELETE_VIEW);
        req.delete_view = Some(request);
        req
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct LogEntry {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub line: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct RecentLogs {
    #[n(0)]
    pub peer_id: String,
    #[n(1)]
    pub entries: Vec<LogEntry>,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Response {
    #[n(16)]
    pub crawl_status: Option<Box<CrawlStatus>>,
    #[n(17)]
    pub crawls: Option<Vec<CrawlStatus>>,
    #[n(15)]
    pub crawl: Option<String>,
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
    pub answer: Option<QueryAnswer>,
    #[n(7)]
    pub invitation: Option<String>,
    #[n(10)]
    pub query_status: Option<QueryStatus>,
    #[n(11)]
    pub doctor: Option<DoctorReport>,
    #[n(12)]
    pub logs: Option<RecentLogs>,
    #[n(13)]
    pub fleet: Option<crate::fleet::Reply>,
    #[n(14)]
    pub reports: Option<crate::reports::NetworkView>,
    #[n(18)]
    pub query: Option<QueryReply>,
    #[n(19)]
    pub browser: Option<BrowserCheck>,
    #[n(20)]
    pub views: Option<Vec<ViewInfo>>,
    #[n(21)]
    pub view: Option<ViewInfo>,
    #[n(22)]
    pub deleted_views: Option<Vec<String>>,
}

impl Response {
    fn base(kind: u32) -> Response {
        Response {
            version: PROTOCOL_VERSION,
            kind,
            crawl_status: None,
            crawls: None,
            status: None,
            crawl: None,
            capture: None,
            crawl_done: None,
            error: None,
            answer: None,
            invitation: None,
            query_status: None,
            doctor: None,
            reports: None,
            fleet: None,
            logs: None,
            query: None,
            browser: None,
            views: None,
            view: None,
            deleted_views: None,
        }
    }

    pub fn reports(view: crate::reports::NetworkView) -> Response {
        let mut resp = Response::base(RESPONSE_REPORTS);
        resp.reports = Some(view);
        resp
    }

    pub fn doctor(report: DoctorReport) -> Response {
        let mut resp = Response::base(RESPONSE_DOCTOR);
        resp.doctor = Some(report);
        resp
    }

    pub fn logs(logs: RecentLogs) -> Response {
        let mut resp = Response::base(RESPONSE_LOGS);
        resp.logs = Some(logs);
        resp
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

    pub fn crawl_status(status: CrawlStatus) -> Response {
        let mut resp = Response::base(RESPONSE_CRAWL_STATUS);
        resp.crawl_status = Some(Box::new(status));
        resp
    }
    pub fn crawls(crawls: Vec<CrawlStatus>) -> Response {
        let mut resp = Response::base(RESPONSE_CRAWLS);
        resp.crawls = Some(crawls);
        resp
    }
    pub fn crawl(message: String) -> Response {
        let mut resp = Response::base(RESPONSE_CRAWL);
        resp.crawl = Some(message);
        resp
    }

    pub fn crawl_failed(error: ControlError) -> Response {
        let mut resp = Response::base(RESPONSE_CRAWL_DONE);
        resp.error = Some(error);
        resp
    }

    pub fn crawl_done(report: CrawlReport) -> Response {
        let mut resp = Response::base(RESPONSE_CRAWL_DONE);
        resp.crawl_done = Some(report);
        resp
    }

    pub fn invitation(ticket: String) -> Response {
        let mut resp = Response::base(RESPONSE_INVITATION);
        resp.invitation = Some(ticket);
        resp
    }

    pub fn handover() -> Response {
        Response::base(RESPONSE_HANDOVER)
    }

    pub fn fleet(reply: crate::fleet::Reply) -> Response {
        let mut response = Response::base(RESPONSE_FLEET);
        response.fleet = Some(reply);
        response
    }

    pub fn removed() -> Response {
        Response::base(RESPONSE_REMOVED)
    }

    pub fn stopped() -> Response {
        Response::base(RESPONSE_STOPPED)
    }

    pub fn answer(answer: QueryAnswer) -> Response {
        let mut resp = Response::base(RESPONSE_ANSWER);
        resp.answer = Some(answer);
        resp
    }

    pub fn answer_done(status: QueryStatus) -> Response {
        let mut response = Response::base(RESPONSE_ANSWER_DONE);
        response.query_status = Some(status);
        response
    }

    pub fn query(reply: QueryReply) -> Response {
        let mut response = Response::base(RESPONSE_QUERY);
        response.query = Some(reply);
        response
    }

    pub fn browser_sandbox(check: BrowserCheck) -> Response {
        let mut response = Response::base(RESPONSE_BROWSER_SANDBOX);
        response.browser = Some(check);
        response
    }

    pub fn browser_reinstall(check: BrowserCheck) -> Response {
        let mut response = Response::base(RESPONSE_BROWSER_REINSTALL);
        response.browser = Some(check);
        response
    }

    pub fn views(views: Vec<ViewInfo>) -> Response {
        let mut response = Response::base(RESPONSE_VIEWS);
        response.views = Some(views);
        response
    }

    pub fn view(view: ViewInfo) -> Response {
        let mut response = Response::base(RESPONSE_VIEW);
        response.view = Some(view);
        response
    }

    pub fn views_deleted(names: Vec<String>) -> Response {
        let mut response = Response::base(RESPONSE_VIEWS_DELETED);
        response.deleted_views = Some(names);
        response
    }

    pub fn error(code: ErrorCode, message: impl Into<String>) -> Response {
        let mut resp = Response::base(RESPONSE_ERROR);
        resp.error = Some(ControlError::new(code, message));
        resp
    }
}
