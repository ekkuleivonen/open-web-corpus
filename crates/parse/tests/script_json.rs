#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use std::sync::OnceLock;

use owc_parse::{Dom, Format, JsonKind, JsonRow, NodeKind, parse};
use saved_responses::saved_responses;
use url::Url;

const XHTML: &str = "http://www.w3.org/1999/xhtml";

fn page_url() -> Url {
    Url::parse("http://example.com/").unwrap()
}

struct Page {
    id: String,
    dom: Dom,
    json: Vec<JsonRow>,
}

fn pages() -> &'static [Page] {
    static PAGES: OnceLock<Vec<Page>> = OnceLock::new();
    PAGES.get_or_init(|| {
        let url = page_url();
        saved_responses()
            .iter()
            .filter(|saved| saved.is_text())
            .filter_map(|saved| {
                let format = saved.format();
                if !matches!(format, Format::Html | Format::Xml) {
                    return None;
                }
                let parsed =
                    parse(&saved.body, format, saved.content_type.as_deref(), &url).ok()?;
                Some(Page {
                    id: saved.id.clone(),
                    dom: parsed.dom?,
                    json: parsed.json,
                })
            })
            .collect()
    })
}

fn is_html(dom: &Dom, index: usize, name: &str) -> bool {
    let node = &dom.nodes[index];
    node.kind == NodeKind::Element
        && node.name.as_deref() == Some(name)
        && node.namespace.as_deref() == Some(XHTML)
}

fn in_a_template(dom: &Dom, index: usize) -> bool {
    let mut parent = dom.nodes[index].parent_index;
    while let Some(at) = parent {
        if is_html(dom, at, "template") {
            return true;
        }
        parent = dom.nodes[at].parent_index;
    }
    false
}

fn scripts(dom: &Dom) -> Vec<(usize, String)> {
    (0..dom.nodes.len())
        .filter(|&index| is_html(dom, index, "script") && !in_a_template(dom, index))
        .map(|script| {
            let text = dom
                .nodes
                .iter()
                .filter(|node| node.parent_index == Some(script) && node.kind.is_piece_of_text())
                .map(|node| node.value.as_deref().unwrap())
                .collect();
            (script, text)
        })
        .collect()
}

#[test]
fn a_script_in_a_saved_page_gives_the_rows_its_text_gives_as_a_document() {
    let url = page_url();
    let (mut scripts_seen, mut json_scripts) = (0, 0);
    for page in pages() {
        let mut expected = Vec::new();
        for (script, text) in scripts(&page.dom) {
            scripts_seen += 1;
            if let Ok(found) = parse(text.as_bytes(), Format::Json, None, &url) {
                json_scripts += 1;
                let first = expected.len();
                expected.extend(found.json.into_iter().map(|row| JsonRow {
                    node_index: Some(script),
                    value_index: row.value_index + first,
                    parent_index: row.parent_index.map(|parent| parent + first),
                    ..row
                }));
            }
        }
        assert!(page.json == expected, "{}", page.id);
    }
    assert_eq!((json_scripts, scripts_seen), (106, 1_245));
}

struct ParsedPage {
    dom: Dom,
    json: Vec<JsonRow>,
}

fn html(page: &str) -> ParsedPage {
    let parsed = parse(page.as_bytes(), Format::Html, None, &page_url()).unwrap();
    ParsedPage {
        dom: parsed.dom.unwrap(),
        json: parsed.json,
    }
}

fn xml(page: &str) -> ParsedPage {
    let parsed = parse(page.as_bytes(), Format::Xml, None, &page_url()).unwrap();
    ParsedPage {
        dom: parsed.dom.unwrap(),
        json: parsed.json,
    }
}

fn page_rows(page: &ParsedPage) -> &[JsonRow] {
    &page.json
}

fn script_index(page: &ParsedPage, nth: usize) -> usize {
    (0..page.dom.nodes.len())
        .filter(|&index| page.dom.nodes[index].name.as_deref() == Some("script"))
        .nth(nth)
        .unwrap()
}

type Expected<'a> = (
    usize,
    usize,
    Option<usize>,
    &'a str,
    &'a [usize],
    JsonKind,
    Option<&'a str>,
    Option<&'a str>,
);

fn written(expected: &[Expected<'_>]) -> Vec<JsonRow> {
    expected
        .iter()
        .map(
            |&(node_index, value_index, parent_index, path, array_indices, kind, raw, string)| {
                JsonRow {
                    node_index: Some(node_index),
                    value_index,
                    parent_index,
                    path: path.to_owned(),
                    array_indices: array_indices.to_vec(),
                    kind,
                    raw: raw.map(str::to_owned),
                    string_value: string.map(str::to_owned),
                }
            },
        )
        .collect()
}

#[test]
fn value_and_parent_indices_carry_on_from_one_script_to_the_next() {
    use JsonKind::*;
    let dom = html(r#"<script>{"a":[1]}</script><p>x</p><script type="text/x">["b"]</script>"#);
    let (first, second) = (script_index(&dom, 0), script_index(&dom, 1));
    assert_eq!(
        page_rows(&dom),
        written(&[
            (first, 0, None, "[]", &[], Object, None, None),
            (first, 1, Some(0), r#"["a"]"#, &[], Array, None, None),
            (
                first,
                2,
                Some(1),
                r#"["a",null]"#,
                &[0],
                Number,
                Some("1"),
                None
            ),
            (second, 3, None, "[]", &[], Array, None, None),
            (
                second,
                4,
                Some(3),
                "[null]",
                &[0],
                String,
                Some(r#""b""#),
                Some("b")
            ),
        ])
    );
}

#[test]
fn a_script_inside_a_template_gives_no_rows() {
    use JsonKind::*;
    for page in [
        "<template><script>[1]</script></template><script>{}</script>",
        "<template><div><template><p><script>[1]</script></p></template></div></template><script>{}</script>",
        "<table><template><script>[1]</script></template></table><script>{}</script>",
    ] {
        let dom = html(page);
        let outside = script_index(&dom, 1);
        assert_eq!(
            page_rows(&dom),
            written(&[(outside, 0, None, "[]", &[], Object, None, None)]),
            "{page}"
        );
    }
}

#[test]
fn a_script_inside_an_xhtml_template_read_as_xml_gives_no_rows() {
    let dom = xml(&format!(
        "<html xmlns='{XHTML}'><body><template><script>[1]</script></template></body></html>"
    ));
    assert_eq!(page_rows(&dom), []);
}

#[test]
fn an_xhtml_script_whose_json_is_in_cdata_gives_rows() {
    use JsonKind::*;
    let dom = xml(&format!(
        "<html xmlns='{XHTML}'><head><script>\n<![CDATA[{{\"a\":\"<b>\"}}]]>\n</script></head></html>"
    ));
    let script = script_index(&dom, 0);
    assert_eq!(
        page_rows(&dom),
        written(&[
            (script, 0, None, "[]", &[], Object, None, None),
            (
                script,
                1,
                Some(0),
                r#"["a"]"#,
                &[],
                String,
                Some(r#""<b>""#),
                Some("<b>")
            ),
        ])
    );
}

#[test]
fn a_script_split_into_several_nodes_is_read_as_one_text() {
    use JsonKind::*;
    let dom = xml(&format!(
        "<script xmlns='{XHTML}'>[1,<![CDATA[2]]><!-- x -->,3<?p i?>]</script>"
    ));
    let script = script_index(&dom, 0);
    assert_eq!(
        page_rows(&dom)
            .iter()
            .map(|row| (row.node_index, row.kind, row.raw.as_deref()))
            .collect::<Vec<_>>(),
        [
            (Some(script), Array, None),
            (Some(script), Number, Some("1")),
            (Some(script), Number, Some("2")),
            (Some(script), Number, Some("3")),
        ]
    );
}

#[test]
fn text_inside_a_child_element_is_not_the_scripts_own_text() {
    let dom = xml(&format!(
        "<script xmlns='{XHTML}'>[1<x>ignored</x>2]</script>"
    ));
    assert_eq!(
        page_rows(&dom)
            .iter()
            .map(|row| row.raw.as_deref())
            .collect::<Vec<_>>(),
        [None, Some("12")]
    );
}

#[test]
fn a_script_may_not_start_with_a_byte_order_mark() {
    assert_eq!(page_rows(&html("<script>\u{FEFF}{}</script>")), []);
}

#[test]
fn a_script_with_a_number_or_a_string_at_the_top_gives_no_rows() {
    assert_eq!(page_rows(&html("<script>42</script>")), []);
    assert_eq!(page_rows(&html(r#"<script>"text"</script>"#)), []);
}

#[test]
fn an_svg_script_gives_no_rows() {
    assert_eq!(page_rows(&html("<svg><script>[1]</script></svg>")), []);
    let dom = xml("<svg xmlns='http://www.w3.org/2000/svg'><script>[1]</script></svg>");
    assert_eq!(page_rows(&dom), []);
}

#[test]
fn scripts_that_are_not_json_do_not_disturb_the_one_between_them() {
    use JsonKind::*;
    let dom = html(
        "<script>window.x = [1];</script><script>[true]</script><script>[1,]</script><script>[null]</script>",
    );
    let (second, fourth) = (script_index(&dom, 1), script_index(&dom, 3));
    assert_eq!(
        page_rows(&dom),
        written(&[
            (second, 0, None, "[]", &[], Array, None, None),
            (
                second,
                1,
                Some(0),
                "[null]",
                &[0],
                Boolean,
                Some("true"),
                None
            ),
            (fourth, 2, None, "[]", &[], Array, None, None),
            (fourth, 3, Some(2), "[null]", &[0], Null, Some("null"), None),
        ])
    );
}
