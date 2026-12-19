use std::time::{Duration, SystemTime};

use bytes::Bytes;
use reqwest::header::HeaderMap;
use url::Url;

use owc_parse::Format;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    Refused,
    NetworkError,
    DocumentTooLarge,
    NotText,
    HttpError,
}

impl Flag {
    pub fn as_str(self) -> &'static str {
        match self {
            Flag::Refused => "refused",
            Flag::NetworkError => "network_error",
            Flag::DocumentTooLarge => "document_too_large",
            Flag::NotText => "not_text",
            Flag::HttpError => "http_error",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Capture {
    pub url: Url,
    pub observed_at: SystemTime,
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
    pub waited: Duration,
    pub took: Duration,
}

impl Capture {
    pub(crate) fn new(url: &Url, request_headers: HeaderMap, observed_at: SystemTime) -> Capture {
        Capture {
            url: url.clone(),
            observed_at,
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
