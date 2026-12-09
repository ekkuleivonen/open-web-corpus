use std::time::Instant;

use owc_parse::{Format, ParseError, ParseLimits, ParseProgram};
use url::Url;

const LARGEST_DOCUMENT: usize = 24 << 20;

fn filled(start: &str, repeated: &str, end: &str) -> String {
    let room = LARGEST_DOCUMENT - start.len() - end.len();
    format!("{start}{}{end}", repeated.repeat(room / repeated.len()))
}

fn cases() -> Vec<(&'static str, Format, String)> {
    vec![
        (
            "elements with as many attributes as fit",
            Format::Html,
            filled("", "<p a b c d><p a b c>", ""),
        ),
        ("links", Format::Html, filled("", "<a href=x>", "")),
        (
            "a script of JSON",
            Format::Html,
            filled("<script>[0", ",0", "]</script>"),
        ),
        ("XML elements", Format::Xml, filled("<r>", "<a/>", "</r>")),
        (
            "the attributes of one XML element",
            Format::Xml,
            format!(
                "<r{}/>",
                (0..2_000_000)
                    .map(|index| format!(" a{index}=''"))
                    .collect::<String>()
            ),
        ),
        (
            "JSON nested as deep as the text allows",
            Format::Json,
            format!(
                "{}{}",
                "[".repeat(LARGEST_DOCUMENT / 2),
                "]".repeat(LARGEST_DOCUMENT / 2)
            ),
        ),
        ("JSON values", Format::Json, filled("[0", ",0", "]")),
        (
            "CSV records of empty cells",
            Format::Csv,
            filled("", &format!("{}\n", ",".repeat(33)), ""),
        ),
    ]
}

#[test]
#[ignore]
fn the_worst_documents_we_could_build_end_as_rows_or_stopped_at_a_limit() {
    let program = ParseProgram::new(env!("CARGO_BIN_EXE_owc-parse"), ParseLimits::default());
    let page = Url::parse("http://example.com/").unwrap();
    for (name, format, document) in cases() {
        assert!(document.len() <= LARGEST_DOCUMENT, "{name}");
        let started = Instant::now();
        let parsed = program.parse(document.as_bytes(), format, None, &page);
        let ended = match &parsed {
            Ok(_) => "rows",
            Err(error) => error.as_str(),
        };
        println!("{name}: {ended} after {:?}", started.elapsed());
        assert!(
            matches!(
                parsed,
                Ok(_) | Err(ParseError::TimedOut | ParseError::MemoryExceeded)
            ),
            "{name}: {ended}"
        );
    }
}
