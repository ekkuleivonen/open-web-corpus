#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use std::time::{Duration, Instant};

use owc_parse::{Format, JsonKind, JsonRow, Limits, characters, format, is_json, json_rows};
use saved_responses::{Saved, saved_responses};
use serde_json::{Map, Value};

const UNLIMITED: Limits = Limits {
    rows: usize::MAX,
    text_bytes: usize::MAX,
    depth: usize::MAX,
};

fn saved_json() -> Vec<(&'static Saved, String)> {
    saved_responses()
        .iter()
        .filter(|saved| saved.is_text())
        .filter(|saved| format(&saved.body, saved.declared.as_deref()) == Format::Json)
        .map(|saved| {
            let text = characters(&saved.body, Format::Json, saved.content_type.as_deref()).text;
            (saved, text)
        })
        .collect()
}

fn last_name(path: &str) -> String {
    let steps: Vec<Value> = serde_json::from_str(path).unwrap();
    steps.last().unwrap().as_str().unwrap().to_owned()
}

fn rebuild(rows: &[JsonRow], at: &mut usize) -> Value {
    let row = &rows[*at];
    *at += 1;
    let children = |at: &mut usize| {
        let mut children = Vec::new();
        while *at < rows.len() && rows[*at].parent_index == Some(row.value_index) {
            children.push((last_name_or_none(&rows[*at]), rebuild(rows, at)));
        }
        children
    };
    match row.kind {
        JsonKind::Object => Value::Object(
            children(at)
                .into_iter()
                .map(|(name, value)| (name.unwrap(), value))
                .collect::<Map<String, Value>>(),
        ),
        JsonKind::Array => Value::Array(children(at).into_iter().map(|(_, value)| value).collect()),
        _ => {
            let raw = row.raw.as_deref().unwrap();
            let value: Value = serde_json::from_str(raw).unwrap();
            if row.kind == JsonKind::String {
                assert_eq!(row.string_value.as_deref(), value.as_str());
            } else {
                assert_eq!(row.string_value, None);
            }
            value
        }
    }
}

fn last_name_or_none(row: &JsonRow) -> Option<String> {
    row.path.ends_with("\"]").then(|| last_name(&row.path))
}

#[test]
fn every_saved_json_document_rebuilds_from_its_rows_with_every_value_as_written() {
    let saved = saved_json();
    assert_eq!(saved.len(), 22);
    for (response, text) in saved {
        let rows = json_rows(&text, 0, &UNLIMITED)
            .unwrap_or_else(|| panic!("{}: proven JSON has no rows", response.id));
        let mut at = 0;
        let rebuilt = rebuild(&rows, &mut at);
        assert_eq!(at, rows.len(), "{}", response.id);
        let expected: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(rebuilt, expected, "{}", response.id);
        let mut cursor = 0;
        for raw in rows.iter().filter_map(|row| row.raw.as_deref()) {
            let found = text[cursor..]
                .find(raw)
                .unwrap_or_else(|| panic!("{}: {raw} is not in the text", response.id));
            cursor += found + raw.len();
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
            json_rows(&text, 0, &UNLIMITED).is_some(),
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
            depth: usize::MAX,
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
