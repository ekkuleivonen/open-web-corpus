#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use std::time::{Duration, Instant};

use owc_parse::{Format, JsonKind, JsonOutcome, JsonRow, Limits, characters, is_json, json_rows};
use saved_responses::{Saved, saved_responses};
use serde_json::Value;

const UNLIMITED: Limits = Limits {
    rows: usize::MAX,
    text_bytes: usize::MAX,
    depth: 0,
    attributes_or_cells: usize::MAX,
};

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
    assert_eq!(saved.len(), 22);
    for (response, text) in saved {
        let JsonOutcome::Rows(rows) = json_rows(&text, 0, &UNLIMITED) else {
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
        assert_eq!(
            is_json(&text),
            matches!(json_rows(&text, 0, &UNLIMITED), JsonOutcome::Rows(_)),
            "{}",
            saved.id
        );
    }
}

fn read_in_bounded_time(text: &str) -> Duration {
    let started = Instant::now();
    is_json(text);
    json_rows(
        text,
        0,
        &Limits {
            rows: 1_000_000,
            text_bytes: 64 << 20,
            depth: 0,
            attributes_or_cells: usize::MAX,
        },
    );
    started.elapsed()
}

#[test]
fn ten_mebibytes_of_nesting_or_of_values_is_read_in_bounded_time() {
    let size = 10 << 20;
    let deep = "[".repeat(size);
    assert!(!is_json(&deep));
    let mut wide = String::from("[0");
    wide.push_str(&",0".repeat(size / 2 - 2));
    wide.push(']');
    assert!(is_json(&wide));
    let limit = Duration::from_secs(if cfg!(debug_assertions) { 30 } else { 3 });
    assert!(read_in_bounded_time(&deep) < limit);
    assert!(read_in_bounded_time(&wide) < limit);
}
