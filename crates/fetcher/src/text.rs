pub fn is_text(document: &[u8]) -> bool {
    !document.iter().any(|&byte| is_binary_data_byte(byte))
}

fn is_binary_data_byte(byte: u8) -> bool {
    matches!(byte, 0x00..=0x08 | 0x0B | 0x0E..=0x1A | 0x1C..=0x1F)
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
}
