#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use std::time::{Duration, Instant};

use owc_parse::{Format, JsonKind, JsonRow, characters, is_json, parse};
use saved_responses::{Saved, saved_responses};
use serde_json::Value;
use url::Url;

fn json_rows(text: &str) -> Option<Vec<JsonRow>> {
    parse(
        text.as_bytes(),
        Format::Json,
        None,
        &Url::parse("http://example.com/").unwrap(),
    )
    .ok()
    .map(|rows| rows.json)
}

fn saved_json() -> Vec<(&'static Saved, String)> {
    saved_responses()
        .iter()
        .filter(|saved| saved.is_text())
        .filter(|saved| saved.format() == Format::Json)
        .map(|saved| {
            let text = characters(&saved.body, Format::Json, saved.content_type.as_deref()).text;
            (saved, text)
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
enum Token<'t> {
    Mark(char),
    Name(String),
    Value(&'t str),
}

fn tokens_of_text(text: &str) -> Vec<Token<'_>> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        match bytes[at] {
            b' ' | b'\t' | b'\n' | b'\r' => at += 1,
            mark @ (b'{' | b'}' | b'[' | b']' | b',' | b':') => {
                tokens.push(Token::Mark(char::from(mark)));
                at += 1;
            }
            b'"' => {
                at += 1;
                while bytes[at] != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at += 1;
                let string = &text[start..at];
                if text[at..].trim_start().starts_with(':') {
                    tokens.push(Token::Name(serde_json::from_str(string).unwrap()));
                } else {
                    tokens.push(Token::Value(string));
                }
            }
            _ => {
                while at < bytes.len() && !b" \t\n\r{}[],:".contains(&bytes[at]) {
                    at += 1;
                }
                tokens.push(Token::Value(&text[start..at]));
            }
        }
    }
    tokens
}

fn tokens_of_rows<'r>(rows: &'r [JsonRow], at: &mut usize, tokens: &mut Vec<Token<'r>>) {
    let row = &rows[*at];
    *at += 1;
    let (open, close) = match row.kind {
        JsonKind::Object => ('{', '}'),
        JsonKind::Array => ('[', ']'),
        _ => {
            let raw = row.raw.as_deref().unwrap();
            let read: Value = serde_json::from_str(raw).unwrap();
            assert_eq!(row.string_value.as_deref(), read.as_str(), "{raw}");
            tokens.push(Token::Value(raw));
            return;
        }
    };
    tokens.push(Token::Mark(open));
    let mut first = true;
    while *at < rows.len() && rows[*at].parent_index == Some(row.value_index) {
        if !first {
            tokens.push(Token::Mark(','));
        }
        first = false;
        if row.kind == JsonKind::Object {
            let path: Vec<Value> = serde_json::from_str(&rows[*at].path).unwrap();
            let name = path.last().unwrap().as_str().unwrap().to_owned();
            tokens.push(Token::Name(name));
            tokens.push(Token::Mark(':'));
        }
        tokens_of_rows(rows, at, tokens);
    }
    tokens.push(Token::Mark(close));
}

#[test]
fn every_saved_json_document_rebuilds_from_its_rows_with_every_value_as_written() {
    let saved = saved_json();
    assert_eq!(saved.len(), 24);
    for (response, text) in saved {
        let Some(rows) = json_rows(&text) else {
            panic!("{}: proven JSON has no rows", response.id);
        };
        let mut rebuilt = Vec::new();
        let mut at = 0;
        tokens_of_rows(&rows, &mut at, &mut rebuilt);
        assert_eq!(at, rows.len(), "{}", response.id);
        let written = tokens_of_text(&text);
        if let Some(differs) = (0..written.len().max(rebuilt.len()))
            .find(|&index| written.get(index) != rebuilt.get(index))
        {
            panic!(
                "{}: token {differs} is {:?} in the text and {:?} from the rows",
                response.id,
                written.get(differs),
                rebuilt.get(differs)
            );
        }
    }
}

#[test]
fn every_saved_response_the_proof_calls_json_has_rows_and_no_other_does() {
    for saved in saved_responses().iter().filter(|saved| saved.is_text()) {
        let text = String::from_utf8_lossy(
            saved
                .body
                .strip_prefix(b"\xEF\xBB\xBF")
                .unwrap_or(&saved.body),
        );
        assert_eq!(is_json(&text), json_rows(&text).is_some(), "{}", saved.id);
    }
}

fn fastest_proof(text: &str) -> Duration {
    (0..3)
        .map(|_| {
            let started = Instant::now();
            is_json(text);
            started.elapsed()
        })
        .min()
        .unwrap()
}

#[test]
fn the_proof_takes_time_in_line_with_the_size_of_nesting_or_of_values() {
    let deep = |size: usize| format!("{}0{}", "[".repeat(size), "]".repeat(size));
    let wide = |size: usize| format!("[0{}]", ",0".repeat(size));
    for document in [deep, wide] {
        let small = document(1 << 19);
        let large = document(24 << 19);
        assert!(is_json(&small) && is_json(&large));
        let (small, large) = (fastest_proof(&small), fastest_proof(&large));
        assert!(large < small * 96, "{small:?} then {large:?}");
    }
}
