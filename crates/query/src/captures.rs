use owc_flagger::flags;
use owc_store::{Segment, Stored};
use url::Url;

use crate::column::Column;

pub struct Capture {
    segment: Segment,
    stored: Stored,
    url: Option<Url>,
    flags: Vec<String>,
}

impl Capture {
    pub fn new(segment: Segment, stored: Stored) -> Capture {
        let url = Url::parse(&stored.record.url).ok();
        let flags = flags(&stored.record);
        Capture {
            segment,
            stored,
            url,
            flags,
        }
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub const CAPTURES: &[Column<Capture>] = &[
    Column::Text("capture_id", |c| Some(hex(&c.stored.capture_id))),
    Column::Text("url", |c| Some(c.stored.record.url.clone())),
    Column::Text("host", |c| c.url.as_ref()?.host_str().map(str::to_owned)),
    Column::Text("site", |c| {
        Some(c.segment.site.split('/').next()?.to_owned())
    }),
    Column::Text("path", |c| Some(c.url.as_ref()?.path().to_owned())),
    Column::Text("query", |c| c.url.as_ref()?.query().map(str::to_owned)),
    Column::Text("requested_url", |c| {
        Some(c.stored.record.requested_url.clone())
    }),
    Column::Text("redirect_url", |c| c.stored.record.redirect_url.clone()),
    Column::Timestamp("observed_at", |c| Some(c.stored.record.observed_at)),
    Column::Integer("response_time", |c| {
        c.stored
            .record
            .response_time
            .and_then(|millis| i64::try_from(millis).ok())
    }),
    Column::Integer("http_status", |c| {
        c.stored.record.http_status.map(i64::from)
    }),
    Column::Boolean("flagged", |c| Some(!c.flags.is_empty())),
    Column::TextList("flags", |c| c.flags.clone()),
    Column::Boolean("has_body", |c| Some(c.stored.record.fingerprint.is_some())),
    Column::Text("media_type", |c| c.stored.record.media_type.clone()),
    Column::Text("format", |c| c.stored.record.format.clone()),
    Column::Integer("byte_length", |c| {
        c.stored
            .record
            .byte_length
            .and_then(|length| i64::try_from(length).ok())
    }),
    Column::Text("content_sha256", |c| {
        c.stored
            .record
            .fingerprint
            .as_ref()
            .map(|fingerprint| hex(&fingerprint[..]))
    }),
    Column::Text("fetch_method", |c| {
        Some(c.stored.record.fetch_method.clone())
    }),
    Column::Text("fetch_browser", |c| c.stored.record.fetch_browser.clone()),
    Column::Text("crawl", |c| Some(c.stored.record.crawl.clone())),
    Column::Text("fleet_id", |c| Some(hex(&c.stored.record.fleet_id[..]))),
    Column::Text("peer", |c| Some(hex(&c.stored.record.peer[..]))),
];
