const SNIFFED_BYTES: usize = 1445;

pub fn is_text(document: &[u8]) -> bool {
    let start = &document[..document.len().min(SNIFFED_BYTES)];
    !document.starts_with(b"%PDF-") && !start.iter().any(|&byte| is_binary_data_byte(byte))
}

fn is_binary_data_byte(byte: u8) -> bool {
    matches!(byte, 0x00..=0x08 | 0x0B | 0x0E..=0x1A | 0x1C..=0x1F)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_is_judged_by_how_it_starts() {
        assert!(is_text(b""));
        assert!(is_text(
            b"plain\ttext\r\nwith a form feed \x0C and escape \x1B"
        ));
        assert!(is_text("na\u{ef}ve caf\u{e9}".as_bytes()));
        assert!(is_text(b"\x82\xa0 shift_jis \xe3\x81\x82 and latin-1 \xe9"));
        assert!(!is_text(b"\x00"));
        assert!(!is_text(b"text with one vertical tab \x0B in it"));
        assert!(!is_text(b"\xff\xfeh\x00i\x00"));
        assert!(!is_text(b"%PDF-1.5 with no binary data near the start"));
        for (at, text) in [(1444, false), (1445, true)] {
            let mut stray = vec![b'a'; 5000];
            stray[at] = 0;
            assert_eq!(is_text(&stray), text, "{at}");
        }
    }
}
