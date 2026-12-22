use std::sync::atomic::AtomicBool;

use owc_parse::{
    Format, ParseError, ParseLimits, format, parse, parse_links, parse_until, parse_with_limits,
};
use url::Url;

fn page() -> Url {
    Url::parse("http://example.com/").unwrap()
}

fn one_tag_with_attributes(count: usize) -> Vec<u8> {
    let attributes: String = (0..count).map(|index| format!(" a{index}")).collect();
    format!("<p{attributes}>").into_bytes()
}

#[test]
fn one_html_tag_over_the_attribute_limit_is_stopped() {
    let document = one_tag_with_attributes(400_000);
    assert_eq!(
        parse(&document, Format::Html, None, &page()).err(),
        Some(ParseError::LimitExceeded)
    );
    let end_tag = format!(
        "</p{}>",
        (0..10_000)
            .map(|index| format!(" a{index}"))
            .collect::<String>()
    );
    assert_eq!(
        parse(end_tag.as_bytes(), Format::Html, None, &page()).err(),
        Some(ParseError::LimitExceeded)
    );
    let double_open = format!(
        "<<p{}>",
        (0..10_000)
            .map(|index| format!(" a{index}"))
            .collect::<String>()
    );
    assert_eq!(
        parse(double_open.as_bytes(), Format::Html, None, &page()).err(),
        Some(ParseError::LimitExceeded)
    );
}

#[test]
fn one_html_tag_with_a_large_quoted_attribute_still_parses() {
    let value = "M 10 20 L 30 40 ".repeat(8_000);
    let document = format!("<svg><path d=\"{value}\"/></svg>");
    let parsed = parse(document.as_bytes(), Format::Html, None, &page()).unwrap();
    let dom = parsed.dom.unwrap();
    assert!(
        dom.nodes
            .iter()
            .any(|node| node.name.as_deref() == Some("path"))
    );

    let after_script_markup = format!(
        "<script>var t = '<img alt=\"' + a;</script><p>hello</p><svg><path d=\"{value}\"/></svg>"
    );
    let parsed = parse(after_script_markup.as_bytes(), Format::Html, None, &page()).unwrap();
    assert!(
        parsed
            .dom
            .unwrap()
            .nodes
            .iter()
            .any(|node| node.name.as_deref() == Some("path"))
    );

    let words = "lorem ipsum dolor sit amet ".repeat(8_000);
    let after_script_lt =
        format!("<script>if (a<b) x = \"it</script><div data-text=\"{words}\">x</div>");
    let parsed = parse(after_script_lt.as_bytes(), Format::Html, None, &page()).unwrap();
    assert!(
        parsed
            .dom
            .unwrap()
            .nodes
            .iter()
            .any(|node| node.name.as_deref() == Some("div"))
    );
}

#[test]
fn formatting_element_reconstruction_is_bounded_by_dom_bytes() {
    let huge = "v".repeat(200_000);
    let document = format!(
        "<div><b title=\"{huge}\">x</div>{}",
        "<div>x</div>".repeat(8_000)
    );
    assert_eq!(
        parse(document.as_bytes(), Format::Html, None, &page()).err(),
        Some(ParseError::LimitExceeded)
    );
}

#[test]
fn deep_html_and_xml_nesting_is_stopped_by_dom_depth() {
    for document in [
        "<div>".repeat(20_000),
        "<b a=i>".repeat(20_000),
        "<template>".repeat(1_000),
    ] {
        assert_eq!(
            parse(document.as_bytes(), Format::Html, None, &page()).err(),
            Some(ParseError::LimitExceeded)
        );
    }
    let deep_xml = format!("{}{}", "<a>".repeat(600), "</a>".repeat(600));
    assert_eq!(
        parse(deep_xml.as_bytes(), Format::Xml, None, &page()).err(),
        Some(ParseError::LimitExceeded)
    );
}

#[test]
fn end_tag_attributes_count_toward_total_attributes() {
    let tight = ParseLimits {
        element_attributes: 4,
        total_attributes: 8,
        ..ParseLimits::default()
    };
    let document = b"</p a=1 b=2 c=3></p a=1 b=2 c=3></p a=1 b=2 c=3>";
    assert_eq!(
        parse_with_limits(document, Format::Html, None, &page(), tight).err(),
        Some(ParseError::LimitExceeded)
    );
}

#[test]
fn nested_wide_key_json_is_stopped_by_path_bytes() {
    let key = "k".repeat(1_000);
    let prefix = format!("{{\"{key}\":").repeat(60);
    let suffix = "}".repeat(60);
    let items = format!("[0{}]", ",0".repeat(4_000));
    let document = format!("{prefix}{items}{suffix}");
    assert_eq!(
        parse(document.as_bytes(), Format::Json, None, &page()).err(),
        Some(ParseError::LimitExceeded)
    );
}

#[test]
fn html_and_xml_node_and_attribute_limits_are_enforced() {
    let tight = ParseLimits {
        dom_nodes: 20,
        element_attributes: 4,
        total_attributes: 8,
        ..ParseLimits::default()
    };
    let many_nodes = "<p>x</p>".repeat(30);
    assert_eq!(
        parse_with_limits(many_nodes.as_bytes(), Format::Html, None, &page(), tight).err(),
        Some(ParseError::LimitExceeded)
    );
    let many_xml_nodes = format!("<r>{}</r>", "<a/>".repeat(30));
    assert_eq!(
        parse_with_limits(many_xml_nodes.as_bytes(), Format::Xml, None, &page(), tight).err(),
        Some(ParseError::LimitExceeded)
    );
    let too_many_on_one = b"<p a=1 b=2 c=3 d=4 e=5></p>";
    assert_eq!(
        parse_with_limits(too_many_on_one, Format::Html, None, &page(), tight).err(),
        Some(ParseError::LimitExceeded)
    );
    assert_eq!(
        parse_with_limits(
            b"<r a='1' b='2' c='3' d='4' e='5'/>",
            Format::Xml,
            None,
            &page(),
            tight
        )
        .err(),
        Some(ParseError::LimitExceeded)
    );
    let too_many_total = b"<p a=1 b=2 c=3><p a=1 b=2 c=3><p a=1 b=2 c=3>";
    assert_eq!(
        parse_with_limits(too_many_total, Format::Html, None, &page(), tight).err(),
        Some(ParseError::LimitExceeded)
    );
    assert_eq!(
        parse_with_limits(
            b"<r><a x='1' y='2' z='3'/><b x='1' y='2' z='3'/><c x='1' y='2' z='3'/></r>",
            Format::Xml,
            None,
            &page(),
            tight
        )
        .err(),
        Some(ParseError::LimitExceeded)
    );
    let duplicate_body = b"<body a=1 b=2><body c=3 d=4><body e=5>";
    assert_eq!(
        parse_with_limits(duplicate_body, Format::Html, None, &page(), tight).err(),
        Some(ParseError::LimitExceeded)
    );
}

#[test]
fn json_depth_value_and_path_byte_limits_are_enforced() {
    let depth = 100_000;
    let nested = format!("{}{}", "[".repeat(depth), "]".repeat(depth)).into_bytes();
    assert_eq!(format(&nested, None, &page()), Format::Json);
    assert_eq!(
        parse(&nested, Format::Json, None, &page()).err(),
        Some(ParseError::LimitExceeded)
    );

    let tight = ParseLimits {
        json_values: 10,
        json_depth: 5,
        json_path_bytes: 128,
        ..ParseLimits::default()
    };
    assert_eq!(
        parse_with_limits(
            b"[0,1,2,3,4,5,6,7,8,9,10]",
            Format::Json,
            None,
            &page(),
            tight
        )
        .err(),
        Some(ParseError::LimitExceeded)
    );
    assert_eq!(
        parse_with_limits(b"[[[[[[0]]]]]]", Format::Json, None, &page(), tight).err(),
        Some(ParseError::LimitExceeded)
    );
    assert_eq!(
        parse_with_limits(
            format!("{{\"{}\":[1,2,3,4]}}", "k".repeat(40)).as_bytes(),
            Format::Json,
            None,
            &page(),
            tight
        )
        .err(),
        Some(ParseError::LimitExceeded)
    );
    assert_eq!(
        parse_with_limits(
            b"<script>[0,1,2,3,4,5]</script><script>[0,1,2,3,4,5]</script>",
            Format::Html,
            None,
            &page(),
            tight
        )
        .err(),
        Some(ParseError::LimitExceeded)
    );
}

#[test]
fn csv_and_tsv_cell_limits_are_enforced() {
    let tight = ParseLimits {
        csv_cells: 6,
        ..ParseLimits::default()
    };
    assert_eq!(
        parse_with_limits(b"a,b,c\nd,e,f\ng\n", Format::Csv, None, &page(), tight).err(),
        Some(ParseError::LimitExceeded)
    );
    assert_eq!(
        parse_with_limits(b"a\tb\tc\nd\te\tf\ng\n", Format::Tsv, None, &page(), tight).err(),
        Some(ParseError::LimitExceeded)
    );
    assert!(parse_with_limits(b"a,b,c\nd,e,f\n", Format::Csv, None, &page(), tight).is_ok());
}

#[test]
fn parse_links_matches_full_parse_and_respects_limits() {
    let document = b"<html><script>[1,2,3]</script><a href='/next'>next</a></html>";
    let full = parse(document, Format::Html, None, &page()).unwrap();
    let only = parse_links(
        document,
        Format::Html,
        None,
        &page(),
        ParseLimits::default(),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(only, full.links);
    let tight = ParseLimits {
        dom_nodes: 2,
        ..ParseLimits::default()
    };
    assert_eq!(
        parse_links(document, Format::Html, None, &page(), tight, None)
            .unwrap()
            .err(),
        Some(ParseError::LimitExceeded)
    );
}

#[test]
fn parse_until_stops_when_asked() {
    let stop = AtomicBool::new(true);
    let document = b"<a href='/next'>next</a>";
    assert_eq!(
        parse_until(
            document,
            Format::Html,
            None,
            &page(),
            ParseLimits::default(),
            &stop
        ),
        None
    );
}
