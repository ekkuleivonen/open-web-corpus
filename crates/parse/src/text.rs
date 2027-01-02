pub const SNIFFED_BYTES: usize = 1445;

const BINARY_APPLICATIONS: [&str; 12] = [
    "application/epub+zip",
    "application/java-archive",
    "application/msword",
    "application/pdf",
    "application/vnd.android.package-archive",
    "application/vnd.ms-powerpoint",
    "application/vnd.rar",
    "application/wasm",
    "application/x-7z-compressed",
    "application/x-rar-compressed",
    "application/x-zip-compressed",
    "application/zip",
];

pub fn is_binary_type(media_type: &str) -> bool {
    if media_type.ends_with("+xml") {
        return false;
    }
    [
        "image/",
        "audio/",
        "video/",
        "font/",
        "application/vnd.oasis.opendocument.",
        "application/vnd.openxmlformats-officedocument.",
    ]
    .iter()
    .any(|start| media_type.starts_with(start))
        || BINARY_APPLICATIONS.contains(&media_type)
}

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
    fn types_that_can_hold_text_are_left_to_their_bytes() {
        for refused in [
            "image/png",
            "video/mp4",
            "font/woff2",
            "application/pdf",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ] {
            assert!(is_binary_type(refused), "{refused}");
        }
        for judged in [
            "",
            "image/svg+xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
            "application/octet-stream",
            "application/vnd.ms-excel",
            "application/x-gzip",
            "application/json",
            "text/html",
        ] {
            assert!(!is_binary_type(judged), "{judged}");
        }
    }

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
