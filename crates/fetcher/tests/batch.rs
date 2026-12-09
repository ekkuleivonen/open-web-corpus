use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use encoding_rs::Encoding;
use owc_fetcher::text::{Format, format, is_text};
use owc_parse::characters;
use serde_json::Value;

const BINARY_FORMATS: [&str; 5] = ["pdf", "jpeg", "zip", "ico", "png"];

fn unpacked_batch() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let into = root
        .join("target/test-batches")
        .join(std::process::id().to_string());
    std::fs::create_dir_all(&into).unwrap();
    let status = Command::new("tar")
        .arg("-xzf")
        .arg(root.join("testdata/batch-001.tar.gz"))
        .arg("-C")
        .arg(&into)
        .status()
        .unwrap();
    assert!(status.success());
    into.join("batch-001")
}

struct Saved {
    id: String,
    actual: Option<String>,
    declared: Option<String>,
    content_type: Option<String>,
    charset: Option<String>,
    tags: Vec<String>,
    body: Vec<u8>,
}

fn saved_responses() -> &'static [Saved] {
    static SAVED: OnceLock<Vec<Saved>> = OnceLock::new();
    SAVED.get_or_init(read_saved_responses)
}

fn read_saved_responses() -> Vec<Saved> {
    let batch = unpacked_batch();
    let manifest = std::fs::read_to_string(batch.join("manifest.jsonl")).unwrap();
    let saved = manifest
        .lines()
        .map(|line| {
            let entry: Value = serde_json::from_str(line).unwrap();
            let text = |field: &str| entry[field].as_str().map(str::to_owned);
            Saved {
                id: text("id").unwrap(),
                actual: text("actual_format"),
                declared: text("declared_media_type"),
                content_type: entry["response_headers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|header| {
                        header[0]
                            .as_str()
                            .unwrap()
                            .eq_ignore_ascii_case("content-type")
                    })
                    .map(|header| header[1].as_str().unwrap().to_owned()),
                charset: text("charset_actual"),
                tags: entry["tags"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|tag| tag.as_str().unwrap().to_owned())
                    .collect(),
                body: text("body_file")
                    .map(|file| std::fs::read(batch.join(file)).unwrap())
                    .unwrap_or_default(),
            }
        })
        .collect();
    std::fs::remove_dir_all(batch.parent().unwrap()).unwrap();
    saved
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
        Some("tsv") if declared_is(saved, &["text/tab-separated-values"]) => Format::Tsv,
        _ if declared_is(saved, &["text/html"]) => Format::Html,
        None if declared_is(saved, &["application/xml", "text/xml"]) => Format::Xml,
        _ => Format::Unparsed,
    }
}

#[test]
fn the_text_check_agrees_with_every_saved_response() {
    let saved = saved_responses();
    assert_eq!(saved.len(), 248);
    for response in saved {
        let binary = response.tags.iter().any(|tag| tag == "not-text");
        let binary_format = response
            .actual
            .as_deref()
            .is_some_and(|actual| BINARY_FORMATS.contains(&actual));
        assert_eq!(
            binary, binary_format,
            "{}: tag and format disagree",
            response.id
        );
        assert_eq!(is_text(&response.body), !binary, "{}", response.id);
    }
}

#[test]
fn every_saved_text_response_gets_the_format_decision_29_gives_it() {
    let saved = saved_responses();
    let text: Vec<&Saved> = saved
        .iter()
        .filter(|response| is_text(&response.body))
        .collect();
    assert_eq!(text.len(), 240);
    let wrong: Vec<String> = text
        .iter()
        .filter_map(|response| {
            let got = format(&response.body, response.declared.as_deref());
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
        .filter(|response| is_text(&response.body))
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
            let format = format(&response.body, response.declared.as_deref());
            let got = characters(&response.body, format, response.content_type.as_deref());
            (got.text != expected).then_some(response.id.as_str())
        })
        .collect();
    assert!(compared > 200, "{compared}");
    assert!(wrong.is_empty(), "{wrong:?}");
}
