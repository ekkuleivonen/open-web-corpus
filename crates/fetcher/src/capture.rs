use std::time::SystemTime;

use bytes::Bytes;
use reqwest::header::HeaderMap;
use url::Url;

use owc_parse::Format;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureError {
    Refused,
    NetworkError,
    DocumentTooLarge,
    NotText,
    HttpError,
}

impl CaptureError {
    pub fn as_str(self) -> &'static str {
        match self {
            CaptureError::Refused => "refused",
            CaptureError::NetworkError => "network_error",
            CaptureError::DocumentTooLarge => "document_too_large",
            CaptureError::NotText => "not_text",
            CaptureError::HttpError => "http_error",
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
    pub error: Option<CaptureError>,
    pub media_type: Option<String>,
    pub format: Option<Format>,
    pub byte_length: Option<u64>,
    pub document: Option<Bytes>,
}

impl Capture {
    pub(crate) fn new(url: &Url, request_headers: HeaderMap) -> Capture {
        Capture {
            url: url.clone(),
            observed_at: SystemTime::now(),
            request_headers,
            http_status: None,
            response_headers: HeaderMap::new(),
            redirect_url: None,
            error: None,
            media_type: None,
            format: None,
            byte_length: None,
            document: None,
        }
    }

    pub(crate) fn failed(mut self, error: CaptureError) -> Capture {
        self.error = Some(error);
        self
    }

    pub fn is_complete(&self) -> bool {
        self.error.is_none()
    }
}
