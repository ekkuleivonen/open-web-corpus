use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{ParseError, ParseLimits};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonKind {
    Object,
    Array,
    String,
    Number,
    Boolean,
    Null,
}

impl JsonKind {
    pub fn as_str(self) -> &'static str {
        match self {
            JsonKind::Object => "object",
            JsonKind::Array => "array",
            JsonKind::String => "string",
            JsonKind::Number => "number",
            JsonKind::Boolean => "boolean",
            JsonKind::Null => "null",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonRow {
    pub node_index: Option<usize>,
    pub value_index: usize,
    pub parent_index: Option<usize>,
    pub path: String,
    pub array_indices: Vec<usize>,
    pub kind: JsonKind,
    pub raw: Option<String>,
    pub string_value: Option<String>,
}

pub fn is_json(text: &str) -> bool {
    read(text, &mut ()).is_ok()
}

#[cfg(test)]
pub(crate) fn json_rows(text: &str, first_value_index: usize) -> Option<Vec<JsonRow>> {
    json_rows_with_limits(text, first_value_index, &ParseLimits::UNLIMITED, None)
        .expect("parse without stop flag cannot be stopped")
        .ok()
}

pub(crate) struct JsonBudget {
    pub values: usize,
    pub path_bytes: usize,
    pub max_values: usize,
    pub max_depth: usize,
    pub max_path_bytes: usize,
}

impl JsonBudget {
    pub(crate) fn new(limits: &ParseLimits) -> JsonBudget {
        JsonBudget {
            values: 0,
            path_bytes: 0,
            max_values: limits.json_values,
            max_depth: limits.json_depth,
            max_path_bytes: limits.json_path_bytes,
        }
    }
}

pub(crate) fn json_rows_with_limits(
    text: &str,
    first_value_index: usize,
    limits: &ParseLimits,
    stop: Option<&AtomicBool>,
) -> Option<Result<Vec<JsonRow>, ParseError>> {
    let mut budget = JsonBudget::new(limits);
    json_rows_with_budget(text, first_value_index, &mut budget, stop)
}

pub(crate) fn json_rows_with_budget(
    text: &str,
    first_value_index: usize,
    budget: &mut JsonBudget,
    stop: Option<&AtomicBool>,
) -> Option<Result<Vec<JsonRow>, ParseError>> {
    let mut builder = Builder {
        rows: Vec::new(),
        first_value_index,
        open: Vec::new(),
        budget,
        stop,
    };
    match read(text, &mut builder) {
        Ok(()) => Some(Ok(builder.rows)),
        Err(ReadError::Malformed) => Some(Err(ParseError::Malformed)),
        Err(ReadError::LimitExceeded) => Some(Err(ParseError::LimitExceeded)),
        Err(ReadError::Stopped) => None,
    }
}

enum ReadError {
    Malformed,
    LimitExceeded,
    Stopped,
}

#[derive(Clone, Copy)]
enum Step<'t> {
    Top,
    Name(&'t str),
    Item,
}

trait Values {
    fn value(&mut self, step: Step<'_>, kind: JsonKind, raw: Option<&str>)
    -> Result<(), ReadError>;
    fn close(&mut self);
}

impl Values for () {
    fn value(&mut self, _: Step<'_>, _: JsonKind, _: Option<&str>) -> Result<(), ReadError> {
        Ok(())
    }

    fn close(&mut self) {}
}

struct Open {
    value_index: usize,
    path: String,
    array_indices: Vec<usize>,
    items: usize,
}

struct Builder<'b> {
    rows: Vec<JsonRow>,
    first_value_index: usize,
    open: Vec<Open>,
    budget: &'b mut JsonBudget,
    stop: Option<&'b AtomicBool>,
}

impl Values for Builder<'_> {
    fn value(
        &mut self,
        step: Step<'_>,
        kind: JsonKind,
        raw: Option<&str>,
    ) -> Result<(), ReadError> {
        if self.rows.len() & 1023 == 0 && self.stop.is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return Err(ReadError::Stopped);
        }
        if self.budget.values >= self.budget.max_values {
            return Err(ReadError::LimitExceeded);
        }
        let value_index = self.first_value_index + self.rows.len();
        let parent = self.open.last_mut();
        let parent_index = parent.as_ref().map(|parent| parent.value_index);
        let (path, array_indices) = match (step, parent) {
            (Step::Name(name), Some(parent)) => {
                let mut written = String::new();
                write_name(name, &mut written);
                let next_path_len = parent.path.len() + written.len() + 1;
                let extra_bytes =
                    next_path_len + parent.array_indices.len() * std::mem::size_of::<usize>();
                if self.budget.path_bytes.saturating_add(extra_bytes) > self.budget.max_path_bytes {
                    return Err(ReadError::LimitExceeded);
                }
                (
                    child_path(&parent.path, &written),
                    parent.array_indices.clone(),
                )
            }
            (Step::Item, Some(parent)) => {
                let next_path_len = parent.path.len() + 5;
                let extra_bytes =
                    next_path_len + (parent.array_indices.len() + 1) * std::mem::size_of::<usize>();
                if self.budget.path_bytes.saturating_add(extra_bytes) > self.budget.max_path_bytes {
                    return Err(ReadError::LimitExceeded);
                }
                let mut indices = parent.array_indices.clone();
                indices.push(parent.items);
                parent.items += 1;
                (child_path(&parent.path, "null"), indices)
            }
            _ => {
                if self.budget.path_bytes.saturating_add(2) > self.budget.max_path_bytes {
                    return Err(ReadError::LimitExceeded);
                }
                (String::from("[]"), Vec::new())
            }
        };
        if raw.is_none() {
            if self.open.len() >= self.budget.max_depth {
                return Err(ReadError::LimitExceeded);
            }
            self.open.push(Open {
                value_index,
                path: path.clone(),
                array_indices: array_indices.clone(),
                items: 0,
            });
        }
        self.budget.values += 1;
        self.budget.path_bytes += path.len() + array_indices.len() * std::mem::size_of::<usize>();
        self.rows.push(JsonRow {
            node_index: None,
            value_index,
            parent_index,
            path,
            array_indices,
            kind,
            raw: raw.map(str::to_owned),
            string_value: raw
                .filter(|_| kind == JsonKind::String)
                .and_then(string_value),
        });
        Ok(())
    }

    fn close(&mut self) {
        self.open.pop();
    }
}

fn child_path(parent: &str, step: &str) -> String {
    let inside = &parent[..parent.len() - 1];
    let mut path = String::with_capacity(parent.len() + step.len() + 1);
    path.push_str(inside);
    if inside.len() > 1 {
        path.push(',');
    }
    path.push_str(step);
    path.push(']');
    path
}

enum Piece {
    Character(char),
    Half(u16),
}

fn pieces(raw: &str, mut each: impl FnMut(Piece)) {
    let mut characters = raw[1..raw.len() - 1].chars();
    let mut waiting: Option<u16> = None;
    while let Some(character) = characters.next() {
        let unit = if character == '\\' {
            match characters.next() {
                Some('u') => {
                    let hex: String = characters.by_ref().take(4).collect();
                    u16::from_str_radix(&hex, 16).ok()
                }
                Some('b') => Some(0x08),
                Some('f') => Some(0x0C),
                Some('n') => Some(0x0A),
                Some('r') => Some(0x0D),
                Some('t') => Some(0x09),
                Some(other) => Some(other as u16),
                None => None,
            }
        } else {
            None
        };
        let unit = match unit {
            Some(unit) => unit,
            None => {
                if let Some(high) = waiting.take() {
                    each(Piece::Half(high));
                }
                each(Piece::Character(character));
                continue;
            }
        };
        match (waiting.take(), unit) {
            (Some(high), 0xDC00..=0xDFFF) => {
                let code =
                    0x10000 + ((u32::from(high) - 0xD800) << 10) + (u32::from(unit) - 0xDC00);
                each(Piece::Character(char::from_u32(code).unwrap_or_default()));
                continue;
            }
            (Some(high), _) => each(Piece::Half(high)),
            (None, _) => {}
        }
        match unit {
            0xD800..=0xDBFF => waiting = Some(unit),
            0xDC00..=0xDFFF => each(Piece::Half(unit)),
            _ => each(Piece::Character(
                char::from_u32(u32::from(unit)).unwrap_or_default(),
            )),
        }
    }
    if let Some(high) = waiting {
        each(Piece::Half(high));
    }
}

fn string_value(raw: &str) -> Option<String> {
    let mut value = String::with_capacity(raw.len());
    let mut whole = true;
    pieces(raw, |piece| match piece {
        Piece::Character(character) => value.push(character),
        Piece::Half(_) => whole = false,
    });
    whole.then_some(value)
}

fn write_name(raw: &str, into: &mut impl Write) {
    let _ = into.write_char('"');
    pieces(raw, |piece| match piece {
        Piece::Character('"') => {
            let _ = into.write_str("\\\"");
        }
        Piece::Character('\\') => {
            let _ = into.write_str("\\\\");
        }
        Piece::Character(control @ '\0'..='\u{1F}') => {
            let _ = write!(into, "\\u{:04x}", u32::from(control));
        }
        Piece::Character(character) => {
            let _ = into.write_char(character);
        }
        Piece::Half(unit) => {
            let _ = write!(into, "\\u{unit:04x}");
        }
    });
    let _ = into.write_char('"');
}

fn read(text: &str, values: &mut impl Values) -> Result<(), ReadError> {
    let mut reader = Reader {
        text,
        bytes: text.as_bytes(),
        at: 0,
    };
    reader.skip_whitespace();
    if !matches!(reader.peek(), Some(b'{' | b'[')) {
        return Err(ReadError::Malformed);
    }
    let mut ends: Vec<u8> = Vec::new();
    let mut step = Step::Top;
    loop {
        if let Some(end) = reader.value(step, values)? {
            reader.skip_whitespace();
            if !reader.eat(end) {
                ends.push(end);
                step = reader.member(end).ok_or(ReadError::Malformed)?;
                continue;
            }
            values.close();
        }
        loop {
            let Some(&end) = ends.last() else {
                reader.skip_whitespace();
                return (reader.at == reader.bytes.len())
                    .then_some(())
                    .ok_or(ReadError::Malformed);
            };
            reader.skip_whitespace();
            if reader.eat(end) {
                ends.pop();
                values.close();
                continue;
            }
            if !reader.eat(b',') {
                return Err(ReadError::Malformed);
            }
            reader.skip_whitespace();
            step = reader.member(end).ok_or(ReadError::Malformed)?;
            break;
        }
    }
}

struct Reader<'t> {
    text: &'t str,
    bytes: &'t [u8],
    at: usize,
}

impl<'t> Reader<'t> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, byte: u8) -> bool {
        let eaten = self.peek() == Some(byte);
        if eaten {
            self.at += 1;
        }
        eaten
    }

    fn value(&mut self, step: Step<'_>, values: &mut impl Values) -> Result<Option<u8>, ReadError> {
        let start = self.at;
        let kind = match self.peek().ok_or(ReadError::Malformed)? {
            b'{' => {
                values.value(step, JsonKind::Object, None)?;
                self.at += 1;
                return Ok(Some(b'}'));
            }
            b'[' => {
                values.value(step, JsonKind::Array, None)?;
                self.at += 1;
                return Ok(Some(b']'));
            }
            b'"' => {
                self.string().ok_or(ReadError::Malformed)?;
                JsonKind::String
            }
            b't' => self
                .word("true", JsonKind::Boolean)
                .ok_or(ReadError::Malformed)?,
            b'f' => self
                .word("false", JsonKind::Boolean)
                .ok_or(ReadError::Malformed)?,
            b'n' => self
                .word("null", JsonKind::Null)
                .ok_or(ReadError::Malformed)?,
            _ => {
                self.number().ok_or(ReadError::Malformed)?;
                JsonKind::Number
            }
        };
        values.value(step, kind, Some(&self.text[start..self.at]))?;
        Ok(None)
    }

    fn member(&mut self, end: u8) -> Option<Step<'t>> {
        if end == b']' {
            return Some(Step::Item);
        }
        let start = self.at;
        if self.peek() != Some(b'"') {
            return None;
        }
        self.string()?;
        let name = &self.text[start..self.at];
        self.skip_whitespace();
        if !self.eat(b':') {
            return None;
        }
        self.skip_whitespace();
        Some(Step::Name(name))
    }

    fn string(&mut self) -> Option<()> {
        self.at += 1;
        loop {
            match self.peek()? {
                b'"' => {
                    self.at += 1;
                    return Some(());
                }
                b'\\' => {
                    self.at += 1;
                    match self.peek()? {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => self.at += 1,
                        b'u' => {
                            let hex = self.bytes.get(self.at + 1..self.at + 5)?;
                            if !hex.iter().all(u8::is_ascii_hexdigit) {
                                return None;
                            }
                            self.at += 5;
                        }
                        _ => return None,
                    }
                }
                0x00..=0x1F => return None,
                _ => self.at += 1,
            }
        }
    }

    fn word(&mut self, word: &str, kind: JsonKind) -> Option<JsonKind> {
        if !self.bytes[self.at..].starts_with(word.as_bytes()) {
            return None;
        }
        self.at += word.len();
        Some(kind)
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Option<()> {
        self.eat(b'-');
        if !self.eat(b'0') && (!matches!(self.peek(), Some(b'1'..=b'9')) || self.digits() == 0) {
            return None;
        }
        if self.eat(b'.') && self.digits() == 0 {
            return None;
        }
        if self.eat(b'e') || self.eat(b'E') {
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            if self.digits() == 0 {
                return None;
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Expected<'a> = (
        usize,
        Option<usize>,
        &'a str,
        &'a [usize],
        JsonKind,
        Option<&'a str>,
        Option<&'a str>,
    );

    fn rows(text: &str) -> Vec<JsonRow> {
        json_rows(text, 0).unwrap()
    }

    fn written(expected: &[Expected<'_>]) -> Vec<JsonRow> {
        expected
            .iter()
            .map(
                |&(value_index, parent_index, path, array_indices, kind, raw, string_value)| {
                    JsonRow {
                        node_index: None,
                        value_index,
                        parent_index,
                        path: path.to_owned(),
                        array_indices: array_indices.to_vec(),
                        kind,
                        raw: raw.map(str::to_owned),
                        string_value: string_value.map(str::to_owned),
                    }
                },
            )
            .collect()
    }

    fn proof_and_rows_agree(text: &str) -> bool {
        let proven = is_json(text);
        assert_eq!(proven, json_rows(text, 0).is_some(), "{text:?}");
        proven
    }

    #[test]
    fn a_name_that_appears_twice_gives_two_rows_and_members_keep_their_order() {
        use JsonKind::*;
        assert_eq!(
            rows(r#"{"b":1,"a":true,"b":null}"#),
            written(&[
                (0, None, "[]", &[], Object, None, None),
                (1, Some(0), r#"["b"]"#, &[], Number, Some("1"), None),
                (2, Some(0), r#"["a"]"#, &[], Boolean, Some("true"), None),
                (3, Some(0), r#"["b"]"#, &[], Null, Some("null"), None),
            ])
        );
    }

    #[test]
    fn a_name_in_a_path_is_written_one_way() {
        let path = |name: &str| rows(&format!("{{{name}:0}}"))[1].path.clone();
        assert_eq!(path(r#""a\"b""#), r#"["a\"b"]"#);
        assert_eq!(path(r#""a\\b""#), r#"["a\\b"]"#);
        assert_eq!(path(r#""a\nb\u001F""#), r#"["a\u000ab\u001f"]"#);
        assert_eq!(path(r#""a\/b""#), r#"["a/b"]"#);
        assert_eq!(path(r#""h\u00e9\u00E9é""#), "[\"hééé\"]");
        assert_eq!(path(r#""\uD83D\uDE00""#), "[\"\u{1F600}\"]");
        assert_eq!(path(r#""x\uD800y""#), r#"["x\ud800y"]"#);
        assert_eq!(path(r#""\uDC00\uD800""#), r#"["\udc00\ud800"]"#);
    }

    #[test]
    fn arrays_inside_arrays_give_a_position_for_every_null() {
        use JsonKind::*;
        assert_eq!(
            rows(r#"[[],[{"a":[7]}]]"#),
            written(&[
                (0, None, "[]", &[], Array, None, None),
                (1, Some(0), "[null]", &[0], Array, None, None),
                (2, Some(0), "[null]", &[1], Array, None, None),
                (3, Some(2), "[null,null]", &[1, 0], Object, None, None),
                (4, Some(3), r#"[null,null,"a"]"#, &[1, 0], Array, None, None),
                (
                    5,
                    Some(4),
                    r#"[null,null,"a",null]"#,
                    &[1, 0, 0],
                    Number,
                    Some("7"),
                    None
                ),
            ])
        );
    }

    #[test]
    fn values_are_kept_as_written() {
        let raw = |value: &str| rows(&format!("[{value}]"))[1].raw.clone().unwrap();
        for value in [
            "1.10",
            "1e400",
            "-0",
            "2E-3",
            "123456789012345678901234567890",
            r#""aA\/""#,
        ] {
            assert_eq!(raw(value), value);
        }
    }

    #[test]
    fn a_string_value_has_its_escapes_read_unless_it_holds_half_a_character() {
        let value = |string: &str| rows(&format!("[{string}]"))[1].string_value.clone();
        assert_eq!(
            value(r#""a\"\\\/\b\f\n\r\t\u00e9\uD83D\uDE00""#).unwrap(),
            "a\"\\/\u{8}\u{c}\n\r\té\u{1F600}"
        );
        assert_eq!(value(r#""\ud800""#), None);
        assert_eq!(value(r#""\udc00\ud800""#), None);
        assert_eq!(value(r#""\ud800x""#), None);
        assert_eq!(value(r#""""#).unwrap(), "");
    }

    #[test]
    fn the_empty_object_and_array_are_one_row_each() {
        use JsonKind::*;
        assert_eq!(
            rows("{}"),
            written(&[(0, None, "[]", &[], Object, None, None)])
        );
        assert_eq!(
            rows(" [ { } ] "),
            written(&[
                (0, None, "[]", &[], Array, None, None),
                (1, Some(0), "[null]", &[0], Object, None, None),
            ])
        );
    }

    #[test]
    fn value_indices_count_on_from_where_they_are_told_to_start() {
        let rows = json_rows("[[1]]", 40).unwrap();
        let indices: Vec<_> = rows
            .iter()
            .map(|row| (row.value_index, row.parent_index))
            .collect();
        assert_eq!(indices, [(40, None), (41, Some(40)), (42, Some(41))]);
    }

    #[test]
    fn only_an_object_or_array_surrounded_by_json_whitespace_is_json() {
        assert!(proof_and_rows_agree(" \t\r\n{\"a\":[1,true,null]} \t\r\n"));
        assert!(proof_and_rows_agree(r#"["\ud800"]"#));
        assert!(proof_and_rows_agree(r#"{"\ud800":0}"#));
        for text in [
            "\u{C}{}",
            "{}\u{C}",
            "\u{A0}[]",
            "{} x",
            "[1][2]",
            "\"text\"",
            "42",
            "null",
            "",
            "[1,]",
            "{\"a\":1,}",
            "[01]",
            "[1.]",
            "[.5]",
            "[+1]",
            "[1e]",
            "[-]",
            "[tru]",
            "[\"a\u{9}\"]",
            r#"["\x"]"#,
            r#"["\u12"]"#,
            "[\"open",
            "{1:2}",
            "{\"a\"}",
            "[",
        ] {
            assert!(!proof_and_rows_agree(text), "{text:?}");
        }
    }

    #[test]
    fn objects_and_arrays_may_sit_inside_one_another_as_deep_as_the_text_goes() {
        let depth = 1_000_000;
        let nested = format!("{}0{}", "[{\"a\":".repeat(depth), "}]".repeat(depth));
        let proven = std::thread::Builder::new()
            .stack_size(64 << 10)
            .spawn(move || is_json(&nested))
            .unwrap()
            .join()
            .unwrap();
        assert!(proven);
        assert!(!proof_and_rows_agree(&format!("{}]", "[".repeat(200))));
        let rows = rows(&format!("{}0{}", "[{\"a\":".repeat(200), "}]".repeat(200)));
        assert_eq!(rows.len(), 401);
        assert_eq!(rows[400].array_indices, vec![0; 200]);
    }
}
