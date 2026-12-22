use std::time::Instant;

use owc_parse::{Format, ParseError, parse};
use url::Url;

const LARGEST_DOCUMENT: usize = 24 << 20;

fn filled(start: &str, repeated: &str, end: &str) -> String {
    let room = LARGEST_DOCUMENT - start.len() - end.len();
    format!("{start}{}{end}", repeated.repeat(room / repeated.len()))
}

type Build = fn() -> String;

fn cases() -> Vec<(&'static str, Format, Build)> {
    vec![
        (
            "elements with as many attributes as fit",
            Format::Html,
            || filled("", "<p a b c d><p a b c>", ""),
        ),
        ("one tag with 1.8 million attributes", Format::Html, || {
            format!(
                "<p{}>",
                (0..1_800_000)
                    .map(|index| format!(" a{index}"))
                    .collect::<String>()
            )
        }),
        ("end tags with attributes", Format::Html, || {
            let tag = format!(
                "</p{}>",
                (0..1_500)
                    .map(|index| format!(" a{index}"))
                    .collect::<String>()
            );
            filled("", &tag, "")
        }),
        (
            "formatting element reconstruction with huge attribute",
            Format::Html,
            || {
                let huge = "v".repeat(200_000);
                format!(
                    "<div><b title=\"{huge}\">x</div>{}",
                    "<div>x</div>".repeat(8_000)
                )
            },
        ),
        ("deeply nested div elements", Format::Html, || {
            "<div>".repeat(80_000)
        }),
        ("deeply nested formatting elements", Format::Html, || {
            "<b a=i>".repeat(40_000)
        }),
        ("links", Format::Html, || filled("", "<a href=x>", "")),
        ("a script of JSON", Format::Html, || {
            filled("<script>[0", ",0", "]</script>")
        }),
        ("XML elements", Format::Xml, || {
            filled("<r>", "<a/>", "</r>")
        }),
        ("the attributes of one XML element", Format::Xml, || {
            format!(
                "<r{}/>",
                (0..2_000_000)
                    .map(|index| format!(" a{index}=''"))
                    .collect::<String>()
            )
        }),
        ("JSON values", Format::Json, || filled("[0", ",0", "]")),
        ("deeply nested JSON", Format::Json, || {
            let depth = 100_000;
            format!("{}{}", "[".repeat(depth), "]".repeat(depth))
        }),
        ("nested wide-key JSON array", Format::Json, || {
            let key = "k".repeat(1_000);
            let prefix = format!("{{\"{key}\":").repeat(60);
            let suffix = "}".repeat(60);
            let items = format!("[0{}]", ",0".repeat(4_000));
            format!("{prefix}{items}{suffix}")
        }),
        ("wide-key JSON array", Format::Json, || {
            let key = "a".repeat(16 << 10);
            filled(&format!("{{\"{key}\":[0"), ",0", "]}")
        }),
        ("CSV records of empty cells", Format::Csv, || {
            filled("", &format!("{}\n", ",".repeat(33)), "")
        }),
    ]
}

#[test]
#[ignore]
fn the_worst_documents_we_could_build_end_as_rows_or_stopped_at_a_limit() {
    let page = Url::parse("http://example.com/").unwrap();
    for (name, format, build) in cases() {
        let document = build();
        assert!(document.len() <= LARGEST_DOCUMENT, "{name}");
        let started = Instant::now();
        let parsed = parse(document.as_bytes(), format, None, &page);
        let took = started.elapsed();
        let ended = match &parsed {
            Ok(_) => "rows",
            Err(error) => error.as_str(),
        };
        println!("{name}: {ended} after {took:?}");
        assert_eq!(parsed.err(), Some(ParseError::LimitExceeded), "{name}");
    }
}
