use std::fmt::Write;

use crate::Limits;

const DEEPEST: usize = 128;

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

impl JsonRow {
    pub fn text_bytes(&self) -> usize {
        self.path.len()
            + self.raw.as_ref().map_or(0, String::len)
            + self.string_value.as_ref().map_or(0, String::len)
    }
}

pub fn is_json(text: &str) -> bool {
    read(text, &mut ()).is_some()
}

pub fn json_rows(text: &str, first_value_index: usize, limits: &Limits) -> Option<Vec<JsonRow>> {
    let mut builder = Builder {
        rows: Vec::new(),
        first_value_index,
        limits,
        text_bytes: 0,
        open: Vec::new(),
    };
    read(text, &mut builder)?;
    Some(builder.rows)
}

#[derive(Clone, Copy)]
enum Step<'t> {
    Top,
    Name(&'t str),
    Position(usize),
}

trait Values {
    fn value(&mut self, step: Step<'_>, kind: JsonKind, raw: Option<&str>) -> Option<()>;
    fn close(&mut self);
}

impl Values for () {
    fn value(&mut self, _: Step<'_>, _: JsonKind, _: Option<&str>) -> Option<()> {
        Some(())
    }

    fn close(&mut self) {}
}

struct Open {
    value_index: usize,
    path: String,
    array_indices: Vec<usize>,
}

struct Builder<'l> {
    rows: Vec<JsonRow>,
    first_value_index: usize,
    limits: &'l Limits,
    text_bytes: usize,
    open: Vec<Open>,
}

impl Values for Builder<'_> {
    fn value(&mut self, step: Step<'_>, kind: JsonKind, raw: Option<&str>) -> Option<()> {
        if self.rows.len() >= self.limits.rows {
            return None;
        }
        let parent = self.open.last();
        let (path, array_indices) = match (step, parent) {
            (Step::Name(name), Some(parent)) => {
                let mut written = String::new();
                write_name(name, &mut written);
                (
                    child_path(&parent.path, &written),
                    parent.array_indices.clone(),
                )
            }
            (Step::Position(position), Some(parent)) => {
                let mut indices = parent.array_indices.clone();
                indices.push(position);
                (child_path(&parent.path, "null"), indices)
            }
            _ => (String::from("[]"), Vec::new()),
        };
        let row = JsonRow {
            node_index: None,
            value_index: self.first_value_index + self.rows.len(),
            parent_index: parent.map(|parent| parent.value_index),
            path,
            array_indices,
            kind,
            raw: raw.map(str::to_owned),
            string_value: raw
                .filter(|_| kind == JsonKind::String)
                .and_then(string_value),
        };
        self.text_bytes += row.text_bytes();
        if self.text_bytes > self.limits.text_bytes {
            return None;
        }
        if raw.is_none() {
            self.open.push(Open {
                value_index: row.value_index,
                path: row.path.clone(),
                array_indices: row.array_indices.clone(),
            });
        }
        self.rows.push(row);
        Some(())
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

fn write_name(raw: &str, into: &mut String) {
    into.push('"');
    pieces(raw, |piece| match piece {
        Piece::Character('"') => into.push_str("\\\""),
        Piece::Character('\\') => into.push_str("\\\\"),
        Piece::Character(control @ '\0'..='\u{1F}') => {
            let _ = write!(into, "\\u{:04x}", u32::from(control));
        }
        Piece::Character(character) => into.push(character),
        Piece::Half(unit) => {
            let _ = write!(into, "\\u{unit:04x}");
        }
    });
    into.push('"');
}

fn read(text: &str, values: &mut impl Values) -> Option<()> {
    let mut reader = Reader {
        text,
        bytes: text.as_bytes(),
        at: 0,
    };
    reader.skip_whitespace();
    if !matches!(reader.peek(), Some(b'{' | b'[')) {
        return None;
    }
    reader.value(Step::Top, 0, values)?;
    reader.skip_whitespace();
    (reader.at == reader.bytes.len()).then_some(())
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

    fn value(&mut self, step: Step<'_>, depth: usize, values: &mut impl Values) -> Option<()> {
        let start = self.at;
        let kind = match self.peek()? {
            b'{' | b'[' => return self.container(step, depth + 1, values),
            b'"' => {
                self.string()?;
                JsonKind::String
            }
            b't' => self.word("true", JsonKind::Boolean)?,
            b'f' => self.word("false", JsonKind::Boolean)?,
            b'n' => self.word("null", JsonKind::Null)?,
            _ => {
                self.number()?;
                JsonKind::Number
            }
        };
        values.value(step, kind, Some(&self.text[start..self.at]))
    }

    fn container(&mut self, step: Step<'_>, depth: usize, values: &mut impl Values) -> Option<()> {
        if depth > DEEPEST {
            return None;
        }
        let is_object = self.peek() == Some(b'{');
        let (kind, end) = if is_object {
            (JsonKind::Object, b'}')
        } else {
            (JsonKind::Array, b']')
        };
        values.value(step, kind, None)?;
        self.at += 1;
        self.skip_whitespace();
        if !self.eat(end) {
            let mut position = 0;
            loop {
                let step = if is_object {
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
                    Step::Name(name)
                } else {
                    Step::Position(position)
                };
                self.value(step, depth, values)?;
                position += 1;
                self.skip_whitespace();
                if self.eat(end) {
                    break;
                }
                if !self.eat(b',') {
                    return None;
                }
                self.skip_whitespace();
            }
        }
        values.close();
        Some(())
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

    const UNLIMITED: Limits = Limits {
        rows: usize::MAX,
        text_bytes: usize::MAX,
        depth: usize::MAX,
    };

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
        json_rows(text, 0, &UNLIMITED).unwrap()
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
        assert_eq!(proven, json_rows(text, 0, &UNLIMITED).is_some(), "{text:?}");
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
        let rows = json_rows("[[1]]", 40, &UNLIMITED).unwrap();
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
    fn up_to_128_objects_and_arrays_may_sit_inside_one_another() {
        let nested = |inner: &str| format!("{}{inner}{}", "[{\"a\":".repeat(64), "}]".repeat(64));
        assert!(proof_and_rows_agree(&nested("0")));
        assert!(!proof_and_rows_agree(&nested("[]")));
        let arrays = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        assert!(proof_and_rows_agree(&arrays(128)));
        assert!(!proof_and_rows_agree(&arrays(129)));
    }

    #[test]
    fn a_document_over_a_limit_has_no_rows() {
        let text = r#"{"name":["value"]}"#;
        let text_bytes = rows(text).iter().map(JsonRow::text_bytes).sum::<usize>();
        assert_eq!(text_bytes, 2 + 8 + 13 + 7 + 5);
        let at = |rows, text_bytes| {
            json_rows(
                text,
                0,
                &Limits {
                    rows,
                    text_bytes,
                    depth: 0,
                },
            )
        };
        assert!(at(3, text_bytes).is_some());
        assert!(at(2, text_bytes).is_none());
        assert!(at(3, text_bytes - 1).is_none());
    }
}
