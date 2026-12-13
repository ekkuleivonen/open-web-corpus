use url::Url;

use crate::is_json;
use minicbor::{Decode, Encode};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Format {
    #[n(0)]
    Html,
    #[n(1)]
    Xml,
    #[n(2)]
    Json,
    #[n(3)]
    Csv,
    #[n(4)]
    Tsv,
    #[n(5)]
    Unparsed,
}

impl Format {
    pub fn as_str(self) -> &'static str {
        match self {
            Format::Html => "html",
            Format::Xml => "xml",
            Format::Json => "json",
            Format::Csv => "csv",
            Format::Tsv => "tsv",
            Format::Unparsed => "unparsed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentEncoding {
    Identity,
    Gzip,
    Other,
}

pub fn content_encoding<'a>(headers: impl Iterator<Item = &'a [u8]>) -> ContentEncoding {
    let mut codings = headers
        .flat_map(|value| value.split(|&byte| byte == b','))
        .map(<[u8]>::trim_ascii)
        .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case(b"identity"));
    match (codings.next(), codings.next()) {
        (None, _) => ContentEncoding::Identity,
        (Some(only), None)
            if only.eq_ignore_ascii_case(b"gzip") || only.eq_ignore_ascii_case(b"x-gzip") =>
        {
            ContentEncoding::Gzip
        }
        _ => ContentEncoding::Other,
    }
}

pub fn media_type_essence(content_type: &str) -> String {
    content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

pub fn format(document: &[u8], media_type: Option<&str>, address: &Url) -> Format {
    let declared = media_type.and_then(declared_format);
    match (proven_format(document), declared) {
        (Some(Format::Xml), Some(Format::Html)) => Format::Html,
        (Some(proven), _) => proven,
        (None, Some(declared)) => declared,
        (None, None) => media_type
            .and_then(|media_type| format_by_address(media_type, address))
            .unwrap_or(Format::Unparsed),
    }
}

fn format_by_address(media_type: &str, address: &Url) -> Option<Format> {
    if !matches!(
        media_type_essence(media_type).as_str(),
        "text/plain" | "application/octet-stream"
    ) {
        return None;
    }
    let path = address.path();
    let ending = path.get(path.len().checked_sub(4)?..)?;
    if ending.eq_ignore_ascii_case(".csv") {
        Some(Format::Csv)
    } else if ending.eq_ignore_ascii_case(".tsv") {
        Some(Format::Tsv)
    } else {
        None
    }
}

fn declared_format(media_type: &str) -> Option<Format> {
    let essence = media_type_essence(media_type);
    match essence.as_str() {
        "text/html" => Some(Format::Html),
        "application/xml" | "text/xml" => Some(Format::Xml),
        "text/csv" | "application/csv" => Some(Format::Csv),
        "text/tab-separated-values" => Some(Format::Tsv),
        other if other.ends_with("+xml") => Some(Format::Xml),
        _ => None,
    }
}

const HTML_PATTERNS: [&[u8]; 17] = [
    b"<!doctype html",
    b"<html",
    b"<head",
    b"<script",
    b"<iframe",
    b"<h1",
    b"<div",
    b"<font",
    b"<table",
    b"<a",
    b"<style",
    b"<title",
    b"<b",
    b"<body",
    b"<br",
    b"<p",
    b"<!--",
];

fn proven_format(document: &[u8]) -> Option<Format> {
    let document = document.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(document);
    let start = skip_whitespace(document);
    if start.starts_with(b"<?xml") {
        return Some(Format::Xml);
    }
    if HTML_PATTERNS
        .iter()
        .any(|pattern| starts_with_tag(start, pattern))
    {
        return Some(Format::Html);
    }
    if std::str::from_utf8(document).is_ok_and(is_json) {
        return Some(Format::Json);
    }
    None
}

fn skip_whitespace(bytes: &[u8]) -> &[u8] {
    let first = bytes
        .iter()
        .position(|byte| !matches!(byte, b'\t' | b'\n' | b'\x0C' | b'\r' | b' '))
        .unwrap_or(bytes.len());
    &bytes[first..]
}

fn starts_with_tag(bytes: &[u8], pattern: &[u8]) -> bool {
    bytes.len() > pattern.len()
        && bytes[..pattern.len()].eq_ignore_ascii_case(pattern)
        && matches!(bytes[pattern.len()], b' ' | b'>')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(document: &[u8], media_type: Option<&str>) -> Format {
        super::format(document, media_type, &at("https://example.com/data"))
    }

    fn at(address: &str) -> Url {
        Url::parse(address).unwrap()
    }

    #[test]
    fn otherwise_a_csv_or_tsv_address_decides_for_plain_text_and_octet_streams() {
        let read = |media_type: Option<&str>, address: &str| {
            super::format(b"a,b\n", media_type, &at(address))
        };
        assert_eq!(
            read(Some("text/plain"), "https://x.test/a.csv"),
            Format::Csv
        );
        assert_eq!(
            read(
                Some("application/octet-stream; x=y"),
                "https://x.test/A.TsV"
            ),
            Format::Tsv
        );
        assert_eq!(
            read(Some("Text/Plain"), "https://x.test/a.CSV?b=c.tsv#d.tsv"),
            Format::Csv
        );
        assert_eq!(
            read(Some("text/plain"), "https://x.test/get?file=a.csv"),
            Format::Unparsed
        );
        assert_eq!(
            read(Some("text/plain"), "https://x.test/a.csv/"),
            Format::Unparsed
        );
        assert_eq!(
            read(Some("text/plain"), "https://x.test/acsv"),
            Format::Unparsed
        );
        assert_eq!(read(None, "https://x.test/a.csv"), Format::Unparsed);
        assert_eq!(
            read(Some("application/json"), "https://x.test/a.csv"),
            Format::Unparsed
        );
        assert_eq!(
            read(Some("text/html"), "https://x.test/a.csv"),
            Format::Html
        );
        assert_eq!(
            super::format(b"[1]", Some("text/plain"), &at("https://x.test/a.csv")),
            Format::Json
        );
    }

    #[test]
    fn proven_formats_come_first() {
        assert_eq!(
            format(b"<!DOCTYPE html><p>", Some("text/plain")),
            Format::Html
        );
        assert_eq!(format(b"\xEF\xBB\xBF \n<html>", None), Format::Html);
        assert_eq!(
            format(b"<!-- note --><div>", Some("application/octet-stream")),
            Format::Html
        );
        assert_eq!(
            format(b"<?xml version=\"1.0\"?><a/>", Some("text/plain")),
            Format::Xml
        );
        assert_eq!(format(b"{\"a\": [1, 2]}", Some("text/html")), Format::Json);
        assert_eq!(format(b"\xEF\xBB\xBF[1]", Some("text/plain")), Format::Json);
        assert_eq!(format(b"<html>", Some("application/json")), Format::Html);
    }

    #[test]
    fn html_patterns_need_a_closing_byte() {
        assert_eq!(format(b"<abbr>", None), Format::Unparsed);
        assert_eq!(format(b"<pre>", None), Format::Unparsed);
        assert_eq!(format(b"<a href=x>", None), Format::Html);
        assert_eq!(format(b"<P>", None), Format::Html);
        assert_eq!(format(b"<html", None), Format::Unparsed);
    }

    #[test]
    fn a_page_declared_as_html_that_looks_like_xml_stays_html() {
        assert_eq!(
            format(
                b"<?xml version=\"1.0\"?><html>",
                Some("text/html; charset=utf-8")
            ),
            Format::Html
        );
        assert_eq!(
            format(
                b"<?xml version=\"1.0\"?><html>",
                Some("application/xhtml+xml")
            ),
            Format::Xml
        );
    }

    #[test]
    fn otherwise_the_media_type_decides() {
        assert_eq!(
            format(b"a,b\n1,2\n", Some("text/csv; charset=utf-8")),
            Format::Csv
        );
        assert_eq!(format(b"a,b\n1,2\n", Some("application/csv")), Format::Csv);
        assert_eq!(
            format(b"a\tb\n", Some("Text/Tab-Separated-Values")),
            Format::Tsv
        );
        assert_eq!(format(b"Moved", Some("text/html")), Format::Html);
        assert_eq!(
            format(b"<rss version=\"2.0\">", Some("application/rss+xml")),
            Format::Xml
        );
        assert_eq!(format(b"a,b\n", Some("text/plain")), Format::Unparsed);
        assert_eq!(format(b"a,b\n", None), Format::Unparsed);
    }

    #[test]
    fn json_is_never_taken_on_the_media_type_alone() {
        assert_eq!(
            format(b"{\"a\": ", Some("application/json")),
            Format::Unparsed
        );
        assert_eq!(format(b"42", Some("application/json")), Format::Unparsed);
        assert_eq!(
            format(b"\"text\"", Some("application/json")),
            Format::Unparsed
        );
        assert_eq!(
            format(b"{\"a\":1}\n{\"a\":2}\n", Some("application/x-ndjson")),
            Format::Unparsed
        );
    }
}
