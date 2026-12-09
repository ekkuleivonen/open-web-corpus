use encoding_rs::{Encoding, REPLACEMENT, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252, X_USER_DEFINED};

use crate::Format;

const BYTE_ORDER_MARK: &[u8] = b"\xEF\xBB\xBF";
const META_WINDOW: usize = 1024;
const HTTP_WHITESPACE: [char; 4] = [' ', '\t', '\n', '\r'];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Characters {
    pub text: String,
    pub replaced: bool,
    pub character_set: &'static Encoding,
}

pub fn characters(document: &[u8], format: Format, content_type: Option<&str>) -> Characters {
    let (encoding, bytes) = match document.strip_prefix(BYTE_ORDER_MARK) {
        Some(rest) => (UTF_8, rest),
        None => (
            named(document, format, content_type).unwrap_or(UTF_8),
            document,
        ),
    };
    let (text, replaced) = encoding.decode_without_bom_handling(bytes);
    Characters {
        text: text.into_owned(),
        replaced,
        character_set: encoding,
    }
}

fn named(document: &[u8], format: Format, content_type: Option<&str>) -> Option<&'static Encoding> {
    if format == Format::Json {
        return None;
    }
    content_type
        .and_then(header_charset)
        .and_then(|label| usable(label.as_bytes()))
        .or_else(|| match format {
            Format::Html => meta_charset(&document[..document.len().min(META_WINDOW)]),
            Format::Xml => declaration_charset(document),
            _ => None,
        })
}

fn usable(label: &[u8]) -> Option<&'static Encoding> {
    Encoding::for_label(label)
        .filter(|&encoding| ![UTF_16LE, UTF_16BE, REPLACEMENT].contains(&encoding))
}

fn header_charset(content_type: &str) -> Option<String> {
    let (essence, mut rest) = content_type.trim_matches(HTTP_WHITESPACE).split_once(';')?;
    let (kind, subtype) = essence.split_once('/')?;
    if !is_token(kind) || !is_token(subtype.trim_end_matches(HTTP_WHITESPACE)) {
        return None;
    }
    loop {
        rest = rest.trim_start_matches(HTTP_WHITESPACE);
        let (name, after_name) = rest.split_at(rest.find([';', '=']).unwrap_or(rest.len()));
        let Some(after_equals) = after_name.strip_prefix('=') else {
            rest = after_name.strip_prefix(';')?;
            continue;
        };
        let (value, after_value) = match after_equals.strip_prefix('"') {
            Some(quoted) => (Some(unquoted(quoted)), after_closing_quote(quoted)),
            None => {
                let (value, after_value) =
                    after_equals.split_at(after_equals.find(';').unwrap_or(after_equals.len()));
                let value = value.trim_end_matches(HTTP_WHITESPACE);
                ((!value.is_empty()).then(|| value.to_owned()), after_value)
            }
        };
        if name.eq_ignore_ascii_case("charset")
            && let Some(value) = value
            && value.chars().all(may_be_quoted)
        {
            return Some(value);
        }
        rest = after_value.split_once(';')?.1;
    }
}

fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

fn may_be_quoted(character: char) -> bool {
    matches!(character, '\t' | ' '..='~' | '\u{80}'..='\u{FF}')
}

fn unquoted(quoted: &str) -> String {
    let mut value = String::new();
    let mut characters = quoted.chars();
    while let Some(character) = characters.next() {
        match character {
            '"' => break,
            '\\' => value.push(characters.next().unwrap_or('\\')),
            _ => value.push(character),
        }
    }
    value
}

fn after_closing_quote(quoted: &str) -> &str {
    let mut escaped = false;
    for (at, character) in quoted.char_indices() {
        match character {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return &quoted[at + 1..],
            _ => {}
        }
    }
    ""
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | 0x0C | b'\r' | b' ')
}

fn find(bytes: &[u8], wanted: &[u8]) -> Option<usize> {
    bytes
        .windows(wanted.len())
        .position(|window| window == wanted)
}

fn meta_charset(window: &[u8]) -> Option<&'static Encoding> {
    let mut at = 0;
    while at < window.len() {
        let rest = &window[at..];
        if rest.starts_with(b"<!--") {
            at += 2 + find(&rest[2..], b"-->")? + 2;
        } else if starts_a_meta(rest) {
            at += 6;
            if let Some(encoding) = meta(window, &mut at)? {
                return Some(encoding);
            }
        } else if starts_a_tag(rest) {
            at += rest
                .iter()
                .position(|&byte| is_space(byte) || byte == b'>')?;
            while attribute(window, &mut at)?.is_some() {}
        } else if [b"<!", b"</", b"<?"]
            .iter()
            .any(|start| rest.starts_with(*start))
        {
            at += rest.iter().position(|&byte| byte == b'>')?;
        }
        at += 1;
    }
    None
}

fn starts_a_meta(rest: &[u8]) -> bool {
    rest.len() > 5
        && rest[..5].eq_ignore_ascii_case(b"<meta")
        && (is_space(rest[5]) || rest[5] == b'/')
}

fn starts_a_tag(rest: &[u8]) -> bool {
    let name = rest
        .strip_prefix(b"</")
        .or_else(|| rest.strip_prefix(b"<"))
        .unwrap_or_default();
    name.first().is_some_and(u8::is_ascii_alphabetic)
}

fn meta(window: &[u8], at: &mut usize) -> Option<Option<&'static Encoding>> {
    let mut seen: Vec<Vec<u8>> = Vec::new();
    let mut has_pragma = false;
    let mut needs_pragma = None;
    let mut charset: Option<Option<&'static Encoding>> = None;
    while let Some((name, value)) = attribute(window, at)? {
        if seen.contains(&name) {
            continue;
        }
        match name.as_slice() {
            b"http-equiv" => has_pragma |= value == b"content-type",
            b"content" => {
                if charset.is_none()
                    && let Some(encoding) = content_charset(&value).and_then(usable)
                {
                    charset = Some(Some(encoding));
                    needs_pragma = Some(true);
                }
            }
            b"charset" => {
                charset = Some(usable(&value));
                needs_pragma = Some(false);
            }
            _ => {}
        }
        seen.push(name);
    }
    let encoding = match needs_pragma {
        None => None,
        Some(true) if !has_pragma => None,
        Some(_) => charset.flatten(),
    };
    Some(encoding.map(|encoding| {
        if encoding == X_USER_DEFINED {
            WINDOWS_1252
        } else {
            encoding
        }
    }))
}

fn attribute(window: &[u8], at: &mut usize) -> Option<Option<(Vec<u8>, Vec<u8>)>> {
    while is_space(*window.get(*at)?) || window[*at] == b'/' {
        *at += 1;
    }
    if window[*at] == b'>' {
        return Some(None);
    }
    let mut name = Vec::new();
    let mut value = Vec::new();
    loop {
        let byte = *window.get(*at)?;
        match byte {
            b'=' if !name.is_empty() => {
                *at += 1;
                break;
            }
            _ if is_space(byte) => {
                while is_space(*window.get(*at)?) {
                    *at += 1;
                }
                if window[*at] != b'=' {
                    return Some(Some((name, value)));
                }
                *at += 1;
                break;
            }
            b'/' | b'>' => return Some(Some((name, value))),
            _ => name.push(byte.to_ascii_lowercase()),
        }
        *at += 1;
    }
    while is_space(*window.get(*at)?) {
        *at += 1;
    }
    let first = window[*at];
    match first {
        b'"' | b'\'' => loop {
            *at += 1;
            let byte = *window.get(*at)?;
            if byte == first {
                *at += 1;
                return Some(Some((name, value)));
            }
            value.push(byte.to_ascii_lowercase());
        },
        b'>' => return Some(Some((name, value))),
        _ => {
            value.push(first.to_ascii_lowercase());
            *at += 1;
        }
    }
    loop {
        let byte = *window.get(*at)?;
        if is_space(byte) || byte == b'>' {
            return Some(Some((name, value)));
        }
        value.push(byte.to_ascii_lowercase());
        *at += 1;
    }
}

fn content_charset(content: &[u8]) -> Option<&[u8]> {
    let mut rest = content;
    loop {
        rest = &rest[find(rest, b"charset")? + 7..];
        let after_name = rest.trim_ascii_start();
        let Some(after_equals) = after_name.strip_prefix(b"=") else {
            continue;
        };
        let value = after_equals.trim_ascii_start();
        return match *value.first()? {
            quote @ (b'"' | b'\'') => {
                let quoted = &value[1..];
                Some(&quoted[..quoted.iter().position(|&byte| byte == quote)?])
            }
            _ => {
                let end = value
                    .iter()
                    .position(|&byte| is_space(byte) || byte == b';')
                    .unwrap_or(value.len());
                Some(&value[..end])
            }
        };
    }
}

fn is_xml_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

fn skip_xml_space(bytes: &[u8]) -> &[u8] {
    let first = bytes
        .iter()
        .position(|&byte| !is_xml_space(byte))
        .unwrap_or(bytes.len());
    &bytes[first..]
}

fn declaration_charset(document: &[u8]) -> Option<&'static Encoding> {
    let after_target = document.strip_prefix(b"<?xml")?;
    let declaration = &after_target[..find(after_target, b"?>")?];
    if !declaration.first().is_some_and(|&byte| is_xml_space(byte)) {
        return None;
    }
    let mut from = 1;
    loop {
        let found = from + find(&declaration[from..], b"encoding")?;
        from = found + 8;
        if !is_xml_space(declaration[found - 1]) {
            continue;
        }
        let Some(after_equals) = skip_xml_space(&declaration[from..]).strip_prefix(b"=") else {
            continue;
        };
        let value = skip_xml_space(after_equals);
        let quote = *value
            .first()
            .filter(|&&byte| matches!(byte, b'"' | b'\''))?;
        let label = &value[1..];
        return usable(&label[..label.iter().position(|&byte| byte == quote)?]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(document: &[u8], format: Format, content_type: Option<&str>) -> String {
        characters(document, format, content_type).text
    }

    #[test]
    fn a_byte_order_mark_decides_and_is_removed() {
        assert_eq!(
            text(
                b"\xEF\xBB\xBF<p>\xC3\xA9",
                Format::Html,
                Some("text/html; charset=windows-1252")
            ),
            "<p>é"
        );
        assert_eq!(text(b"\xEF\xBB\xBFa,b", Format::Csv, None), "a,b");
    }

    #[test]
    fn the_header_comes_before_what_the_document_says() {
        let page = b"<meta charset=windows-1252>\xC3\xA9";
        assert_eq!(
            text(page, Format::Html, Some("text/html; charset=utf-8")),
            "<meta charset=windows-1252>é"
        );
        assert_eq!(
            text(page, Format::Html, Some("text/html")),
            "<meta charset=windows-1252>Ã©"
        );
        let feed = b"<?xml version=\"1.0\" encoding=\"windows-1252\"?><a>\xC3\xA9</a>";
        assert!(text(feed, Format::Xml, Some("text/xml;charset=utf-8")).ends_with("<a>é</a>"));
        assert!(text(feed, Format::Xml, None).ends_with("<a>Ã©</a>"));
    }

    #[test]
    fn a_name_for_utf_16_is_skipped_in_every_step() {
        let page = b"<meta charset=unicode><meta charset=windows-1252>\xE9";
        assert!(text(page, Format::Html, Some("text/html; charset=utf-16")).ends_with('é'));
        assert_eq!(
            text(b"<meta charset=unicode><p>plain", Format::Html, None),
            "<meta charset=unicode><p>plain"
        );
        let feed = b"<?xml version='1.0' encoding='utf-16'?><a>\xC3\xA9</a>";
        assert!(text(feed, Format::Xml, None).ends_with("<a>é</a>"));
        assert_eq!(
            text(b"a,b", Format::Csv, Some("text/csv; charset=iso-2022-kr")),
            "a,b"
        );
    }

    #[test]
    fn only_a_meta_the_standard_would_find_counts() {
        let named = |page: &[u8]| text(page, Format::Html, None).ends_with('é');
        assert!(named(
            b"<META HTTP-EQUIV='Content-Type' CONTENT='text/html; charset=windows-1252'>\xE9"
        ));
        assert!(named(
            b"<!doctype html><html lang=\"en\"><head><title>x</title><meta charset=\"windows-1252\"/>\xE9"
        ));
        assert!(!named(b"<!-- <meta charset=windows-1252> -->\xE9"));
        assert!(!named(
            b"<meta content='text/html; charset=windows-1252'>\xE9"
        ));
        assert!(!named(b"<metadata charset=windows-1252>\xE9"));
        assert!(named(
            b"<meta charset=nonsense><meta charset=windows-1252>\xE9"
        ));
        let mut late = vec![b' '; META_WINDOW];
        late.extend_from_slice(b"<meta charset=windows-1252>\xE9");
        assert!(!named(&late));
    }

    #[test]
    fn the_xml_declaration_counts_only_at_the_very_start() {
        let declared = b"<?xml version='1.0' encoding='windows-1252'?><a>\xE9</a>";
        assert!(text(declared, Format::Xml, None).ends_with("<a>é</a>"));
        let mut shifted = b" ".to_vec();
        shifted.extend_from_slice(declared);
        assert!(characters(&shifted, Format::Xml, None).replaced);
    }

    #[test]
    fn each_format_reads_only_its_own_steps() {
        assert_eq!(
            text(
                b"[\"\xC3\xA9\"]",
                Format::Json,
                Some("application/json; charset=windows-1252")
            ),
            "[\"é\"]"
        );
        assert!(characters(b"<meta charset=windows-1252>\xE9", Format::Unparsed, None).replaced);
        assert!(
            characters(
                b"<?xml version='1.0' encoding='windows-1252'?>\xE9",
                Format::Html,
                None
            )
            .replaced
        );
    }

    #[test]
    fn the_header_is_read_as_a_media_type_is() {
        let latin = |content_type: &str| text(b"\xE9", Format::Csv, Some(content_type)) == "é";
        assert!(latin("text/csv;charset=\"windows-1252\""));
        assert!(latin("text/csv; header=present; charset=windows-1252"));
        assert!(latin("text/csv; charset=windows-1252; charset=utf-8"));
        assert!(latin("text/csv; charset=; charset=windows-1252"));
        assert!(latin(
            "text/csv; charset=\"utf-8\u{7F}\"; charset=windows-1252"
        ));
        assert!(!latin("text/csv; charset =windows-1252"));
        assert!(!latin("charset=windows-1252"));
        assert!(!latin("text /csv; charset=windows-1252"));
        assert!(!latin("text/csv/more; charset=windows-1252"));
    }

    #[test]
    fn bytes_that_do_not_decode_are_replaced_and_said_so() {
        let broken = characters(b"a\xFFb", Format::Unparsed, None);
        assert_eq!(broken.text, "a\u{FFFD}b");
        assert!(broken.replaced);
        assert!(!characters("aé".as_bytes(), Format::Unparsed, None).replaced);
    }
}
