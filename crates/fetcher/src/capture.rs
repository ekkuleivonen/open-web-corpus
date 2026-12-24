use std::time::{Duration, SystemTime};

use bytes::Bytes;
use reqwest::header::HeaderMap;
use serde::{Deserialize, Serialize};
use url::Url;

use owc_parse::Format;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    Refused,
    NetworkError,
    DocumentTooLarge,
    TransferLimit,
    NotText,
    HttpError,
    Blocked,
    LoginWall,
    Paywall,
    EmptyShell,
}

impl Flag {
    pub fn as_str(self) -> &'static str {
        match self {
            Flag::Refused => "refused",
            Flag::NetworkError => "network_error",
            Flag::DocumentTooLarge => "document_too_large",
            Flag::TransferLimit => "transfer_limit",
            Flag::NotText => "not_text",
            Flag::HttpError => "http_error",
            Flag::Blocked => "blocked",
            Flag::LoginWall => "login_wall",
            Flag::Paywall => "paywall",
            Flag::EmptyShell => "empty_shell",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RenderHint {
    MustRender,
    SkipIfUsual { typical_bytes: u64, canary: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderObservation {
    pub rendered: bool,
    pub http_sufficient: bool,
    pub http_bytes: u64,
    pub exact_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transfer {
    pub bytes: u64,
    pub largest: Vec<(String, u64)>,
}

#[derive(Clone, Debug)]
pub struct Capture {
    pub url: Url,
    pub observed_at: SystemTime,
    pub fetch_method: String,
    pub fetch_browser: Option<String>,
    pub request_headers: HeaderMap,
    pub http_status: Option<u16>,
    pub response_headers: HeaderMap,
    pub redirect_url: Option<Url>,
    pub flag: Option<Flag>,
    pub media_type: Option<String>,
    pub format: Option<Format>,
    pub byte_length: Option<u64>,
    pub body: Option<Bytes>,
    pub document: Option<Bytes>,
    pub transfer: Option<Transfer>,
    pub waited: Duration,
    pub took: Duration,
}

impl Capture {
    pub(crate) fn new(url: &Url, request_headers: HeaderMap, observed_at: SystemTime) -> Capture {
        Capture {
            url: url.clone(),
            observed_at,
            fetch_method: "http".to_owned(),
            fetch_browser: None,
            request_headers,
            http_status: None,
            response_headers: HeaderMap::new(),
            redirect_url: None,
            flag: None,
            media_type: None,
            format: None,
            byte_length: None,
            body: None,
            document: None,
            transfer: None,
            waited: Duration::ZERO,
            took: Duration::ZERO,
        }
    }

    pub(crate) fn flagged(mut self, flag: Flag) -> Capture {
        self.flag = Some(flag);
        self
    }

    pub fn is_flagged(&self) -> bool {
        self.flag.is_some()
    }
}
