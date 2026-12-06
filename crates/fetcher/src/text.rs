use serde::de::IgnoredAny;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Html,
    Xml,
    Json,
    Csv,
    Tsv,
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

pub fn is_text(document: &[u8]) -> bool {
    !document.iter().any(|&byte| is_binary_data_byte(byte))
}

fn is_binary_data_byte(byte: u8) -> bool {
    matches!(byte, 0x00..=0x08 | 0x0B | 0x0E..=0x1A | 0x1C..=0x1F)
}

pub fn media_type_essence(content_type: &str) -> String {
    content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

pub fn format(document: &[u8], media_type: Option<&str>) -> Format {
    let declared = media_type.and_then(declared_format);
    match (proven_format(document), declared) {
        (Some(Format::Xml), Some(Format::Html)) => Format::Html,
        (Some(proven), _) => proven,
        (None, Some(declared)) => declared,
        (None, None) => Format::Unparsed,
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
    let start = skip_whitespace(document.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(document));
    if start.starts_with(b"<?xml") {
        return Some(Format::Xml);
    }
    if HTML_PATTERNS
        .iter()
        .any(|pattern| starts_with_tag(start, pattern))
    {
        return Some(Format::Html);
    }
    if matches!(start.first(), Some(b'{' | b'['))
        && serde_json::from_slice::<IgnoredAny>(start).is_ok()
    {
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

    #[test]
    fn control_bytes_anywhere_make_a_document_binary() {
        assert!(is_text(b""));
        assert!(is_text(
            b"plain\ttext\r\nwith a form feed \x0C and escape \x1B"
        ));
        assert!(is_text("na\u{ef}ve caf\u{e9}".as_bytes()));
        assert!(is_text(b"\x82\xa0 shift_jis \xe3\x81\x82 and latin-1 \xe9"));
        assert!(!is_text(b"\x00"));
        assert!(!is_text(b"text with one vertical tab \x0B in it"));
        let mut late = vec![b'a'; 5000];
        late.push(0x01);
        assert!(!is_text(&late));
        assert!(!is_text(b"\xff\xfeh\x00i\x00"));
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

    #[test]
    fn media_type_essence_drops_parameters_and_case() {
        assert_eq!(media_type_essence("Text/HTML; Charset=UTF-8"), "text/html");
        assert_eq!(
            media_type_essence("  application/json  "),
            "application/json"
        );
    }
}
