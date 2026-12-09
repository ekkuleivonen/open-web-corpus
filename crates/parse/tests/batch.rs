#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use encoding_rs::Encoding;
use owc_parse::{Format, characters, format};
use saved_responses::{Saved, saved_responses};
use url::Url;

const CSV_SENT_AS_PLAIN_TEXT_FROM_A_CSV_ADDRESS: [&str; 2] = ["r101", "r102"];

fn format_of(saved: &Saved) -> Format {
    format(
        &saved.body,
        saved.declared.as_deref(),
        &Url::parse(&saved.url).unwrap(),
    )
}

fn declared_is(saved: &Saved, types: &[&str]) -> bool {
    saved
        .declared
        .as_deref()
        .is_some_and(|declared| types.contains(&declared))
}

fn starts_with_a_doctype_the_standard_recognises(body: &[u8]) -> bool {
    let start = body.trim_ascii_start();
    start.len() > 14
        && start[..14].eq_ignore_ascii_case(b"<!doctype html")
        && matches!(start[14], b' ' | b'>')
}

fn expected_by_decision_29(saved: &Saved) -> Format {
    match saved.actual.as_deref() {
        Some("html") => Format::Html,
        Some("xhtml") if declared_is(saved, &["text/html"]) => Format::Html,
        Some("xhtml") if starts_with_a_doctype_the_standard_recognises(&saved.body) => Format::Html,
        Some("xhtml") => Format::Xml,
        Some("xml") => Format::Xml,
        Some("json") => Format::Json,
        Some("csv") if declared_is(saved, &["text/csv", "application/csv"]) => Format::Csv,
        Some("csv") if CSV_SENT_AS_PLAIN_TEXT_FROM_A_CSV_ADDRESS.contains(&saved.id.as_str()) => {
            Format::Csv
        }
        Some("tsv") if declared_is(saved, &["text/tab-separated-values"]) => Format::Tsv,
        _ if declared_is(saved, &["text/html"]) => Format::Html,
        None if declared_is(saved, &["application/xml", "text/xml"]) => Format::Xml,
        _ => Format::Unparsed,
    }
}

#[test]
fn every_saved_text_response_gets_the_format_decision_29_gives_it() {
    let saved = saved_responses();
    let text: Vec<&Saved> = saved.iter().filter(|response| response.is_text()).collect();
    assert_eq!(text.len(), 240);
    let wrong: Vec<String> = text
        .iter()
        .filter_map(|response| {
            let got = format_of(response);
            let expected = expected_by_decision_29(response);
            (got != expected)
                .then(|| format!("{}: got {got:?}, expected {expected:?}", response.id))
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn every_saved_text_response_comes_out_in_the_characters_its_bytes_are_in() {
    let mut compared = 0;
    let wrong: Vec<&str> = saved_responses()
        .iter()
        .filter(|response| response.is_text())
        .filter_map(|response| {
            let charset = response.charset.as_deref()?;
            compared += 1;
            let bytes = response
                .body
                .strip_prefix(b"\xEF\xBB\xBF")
                .unwrap_or(&response.body);
            let (expected, _) = Encoding::for_label(charset.as_bytes())
                .unwrap()
                .decode_without_bom_handling(bytes);
            let format = format_of(response);
            let got = characters(&response.body, format, response.content_type.as_deref());
            (got.text != expected).then_some(response.id.as_str())
        })
        .collect();
    assert!(compared > 200, "{compared}");
    assert!(wrong.is_empty(), "{wrong:?}");
}
