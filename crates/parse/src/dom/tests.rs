use super::{Dom, html, xml};
use crate::{Characters, Limits};

const NO_LIMITS: Limits = Limits {
    rows: usize::MAX,
    text_bytes: usize::MAX,
    json_rows: usize::MAX,
    json_text_bytes: usize::MAX,
    depth: usize::MAX,
    attributes_or_cells: usize::MAX,
    csv_cells: usize::MAX,
};

const XHTML: &str = "http://www.w3.org/1999/xhtml";
const SVG: &str = "http://www.w3.org/2000/svg";
const MATHML: &str = "http://www.w3.org/1998/Math/MathML";

fn characters(text: &str) -> Characters {
    Characters {
        text: text.to_owned(),
        replaced: false,
        character_set: encoding_rs::UTF_8,
    }
}

fn html_dom(page: &str) -> Dom {
    html(&characters(page), &NO_LIMITS).unwrap()
}

fn xml_dom(document: &str) -> Dom {
    xml(&characters(document), &NO_LIMITS).unwrap()
}

fn refused(document: &str) -> bool {
    xml(&characters(document), &NO_LIMITS).is_none()
}

fn line(dom: &Dom, index: usize) -> String {
    let node = &dom.nodes[index];
    let mut line = format!(
        "{} {} {} {} {} {}",
        node.parent_index
            .map_or("-".to_owned(), |parent| parent.to_string()),
        node.subtree_end_index,
        node.sibling_index,
        node.depth,
        node.kind.as_str(),
        node.name.as_deref().unwrap_or("-"),
    );
    let namespace = match node.namespace.as_deref() {
        None => "-",
        Some(XHTML) => "xhtml",
        Some(SVG) => "svg",
        Some(MATHML) => "mathml",
        Some(other) => other,
    };
    line.push_str(&format!(" {namespace}"));
    if let Some(value) = &node.value {
        line.push_str(&format!(" value={value:?}"));
    }
    if let Some(attributes) = &node.attributes {
        let written: Vec<String> = attributes
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        line.push_str(&format!(" [{}]", written.join(" ")));
    }
    if let Some(direct) = &node.text_direct {
        line.push_str(&format!(" direct={direct:?}"));
    }
    line.push_str(&format!(" {}..{}", node.text_start, node.text_end));
    line
}

fn lines(dom: &Dom) -> Vec<String> {
    (0..dom.nodes.len()).map(|index| line(dom, index)).collect()
}

fn texts(dom: &Dom) -> Vec<&str> {
    (0..dom.nodes.len())
        .map(|index| dom.text_of(index))
        .collect()
}

#[test]
fn a_small_page_gives_every_column_as_written_by_hand() {
    let dom = html_dom("<!DOCTYPE html><p id=y class=x>a<b>x</b>c</p>");
    assert_eq!(dom.text, "a x c");
    assert_eq!(
        lines(&dom),
        [
            "- 9 0 0 document - - direct=\"\" 0..5",
            "0 1 0 1 doctype html - 0..0",
            "0 9 1 1 element html xhtml [] direct=\"\" 0..5",
            "2 3 0 2 element head xhtml [] direct=\"\" 0..0",
            "2 9 1 2 element body xhtml [] direct=\"\" 0..5",
            "4 9 0 3 element p xhtml [class=x id=y] direct=\"a c\" 0..5",
            "5 6 0 4 text - - value=\"a\" 0..1",
            "5 8 1 4 element b xhtml [] direct=\"x\" 2..3",
            "7 8 0 5 text - - value=\"x\" 2..3",
            "5 9 2 4 text - - value=\"c\" 4..5",
        ]
    );
}

#[test]
fn the_content_of_a_noscript_is_text() {
    let dom = html_dom(
        "<head><noscript><img src=a></noscript></head><body><noscript><a href=b>x</a></noscript>",
    );
    assert_eq!(
        lines(&dom)[2..],
        [
            "1 4 0 2 element head xhtml [] direct=\"\" 0..11",
            "2 4 0 3 element noscript xhtml [] direct=\"<img src=a>\" 0..11",
            "3 4 0 4 text - - value=\"<img src=a>\" 0..11",
            "1 7 1 2 element body xhtml [] direct=\"\" 12..27",
            "5 7 0 3 element noscript xhtml [] direct=\"<a href=b>x</a>\" 12..27",
            "6 7 0 4 text - - value=\"<a href=b>x</a>\" 12..27",
        ]
    );
}

#[test]
fn what_sits_in_a_template_hangs_under_a_fragment_and_is_text() {
    let dom = html_dom("<body>a<template><p>b</p>c</template>d");
    assert_eq!(dom.text, "a b c d");
    assert_eq!(
        lines(&dom)[3..],
        [
            "1 10 1 2 element body xhtml [] direct=\"a d\" 0..7",
            "3 4 0 3 text - - value=\"a\" 0..1",
            "3 9 1 3 element template xhtml [] direct=\"\" 2..5",
            "5 9 0 4 document_fragment - - direct=\"c\" 2..5",
            "6 8 0 5 element p xhtml [] direct=\"b\" 2..3",
            "7 8 0 6 text - - value=\"b\" 2..3",
            "6 9 1 5 text - - value=\"c\" 4..5",
            "3 10 2 3 text - - value=\"d\" 6..7",
        ]
    );
}

#[test]
fn pieces_of_text_join_as_decision_47_says() {
    let body_text = |page: &str| {
        let dom = html_dom(page);
        let body = dom
            .nodes
            .iter()
            .position(|node| node.name.as_deref() == Some("body"))
            .unwrap();
        dom.text_of(body).to_owned()
    };
    assert_eq!(body_text("<p>Foo<b>bar</b>baz</p>"), "Foo bar baz");
    assert_eq!(body_text("a<!-- x -->b"), "a b");
    assert_eq!(
        body_text("<table><tr><td>12</td><td>34</td></tr></table>"),
        "12 34"
    );
    assert_eq!(body_text("Foo<span></span>bar"), "Foo bar");
    assert_eq!(body_text("<p>  two  spaces\n</p>"), "  two  spaces\n");
    assert_eq!(
        body_text("<body><script>var a = 1;</script><style>p {}</style>"),
        "var a = 1; p {}"
    );
    assert_eq!(body_text("H<sub>2</sub>O"), "H 2 O");
    assert_eq!(xml_dom("<a>Foo<![CDATA[]]>bar</a>").text, "Foobar");
    assert_eq!(xml_dom("<a>x<![CDATA[y]]>z</a>").text, "xyz");
    assert_eq!(xml_dom("<a>x<?pi?>y</a>").text, "x y");
    assert_eq!(xml_dom("<a>x<b/><![CDATA[]]>y</a>").text, "x y");
}

#[test]
fn a_node_without_text_sits_where_the_text_before_it_ends() {
    let dom = html_dom("<p>Foo<span></span>bar</p><br>");
    let at = |name: &str| {
        let node = dom
            .nodes
            .iter()
            .find(|node| node.name.as_deref() == Some(name))
            .unwrap();
        (node.text_start, node.text_end)
    };
    assert_eq!(at("span"), (3, 3));
    assert_eq!(at("br"), (7, 7));
    assert_eq!(at("head"), (0, 0));
}

#[test]
fn a_nodes_text_has_no_space_at_its_edges() {
    let dom = html_dom("<div><b>x</b>y<i>z</i></div><p>w");
    let div = dom
        .nodes
        .iter()
        .position(|node| node.name.as_deref() == Some("div"))
        .unwrap();
    assert_eq!(dom.text_of(div), "x y z");
    assert_eq!(dom.nodes[div].text_direct.as_deref(), Some("y"));
}

#[test]
fn text_direct_joins_only_a_nodes_own_text() {
    let dom = xml_dom("<p>a<b>x</b><![CDATA[c]]>d<!--n-->e<![CDATA[]]>f</p>");
    assert_eq!(dom.nodes[1].text_direct.as_deref(), Some("a cd ef"));
    assert_eq!(dom.text, "a x cd ef");
}

#[test]
fn places_count_code_points() {
    let dom = html_dom("<p>é😀</p><p>x\u{0301}y</p>");
    assert_eq!(dom.text, "é😀 x\u{0301}y");
    let paragraphs: Vec<(usize, usize, &str)> = dom
        .nodes
        .iter()
        .filter(|node| node.name.as_deref() == Some("p"))
        .map(|node| (node.text_start, node.text_end, dom.text_of(node.node_index)))
        .collect();
    assert_eq!(paragraphs, [(0, 2, "é😀"), (3, 6, "x\u{0301}y")]);
}

#[test]
fn line_endings_become_line_feeds() {
    let page = html_dom("<p title='a\r\nb\rc'>1\r\n2\r3</p><!--4\r\n5-->");
    assert_eq!(texts(&page)[5], "1\n2\n3");
    assert_eq!(
        page.nodes[4].attributes,
        Some(vec![("title".to_owned(), "a\nb\nc".to_owned())])
    );
    assert_eq!(page.nodes[6].value.as_deref(), Some("4\n5"));
    let document = xml_dom(
        "<?xml version='1.0'?>\r\n<a b='1\r\n2'>3\r\n4\r5<![CDATA[6\r\n7]]><!--8\r9--><?pi 10\r\n11?>&#13;</a>",
    );
    let values: Vec<Option<&str>> = document
        .nodes
        .iter()
        .map(|node| node.value.as_deref())
        .collect();
    assert_eq!(
        values,
        [
            None,
            None,
            Some("3\n4\n5"),
            Some("6\n7"),
            Some("8\n9"),
            Some("10\n11"),
            Some("\r")
        ]
    );
    assert_eq!(
        document.nodes[1].attributes,
        Some(vec![("b".to_owned(), "1 2".to_owned())])
    );
}

#[test]
fn names_and_namespaces_in_html_and_foreign_content() {
    let dom = html_dom(
        "<svg viewBox='0 0 1 1' xlink:href=x xml:lang=en><foreignObject><p>a</p></foreignObject></svg><math><mi>b</mi></math><DIV>",
    );
    assert_eq!(
        lines(&dom)[4..],
        [
            "3 7 0 3 element svg svg [viewBox=0 0 1 1 xlink:href=x xml:lang=en] direct=\"\" 0..1",
            "4 7 0 4 element foreignObject svg [] direct=\"\" 0..1",
            "5 7 0 5 element p xhtml [] direct=\"a\" 0..1",
            "6 7 0 6 text - - value=\"a\" 0..1",
            "3 10 1 3 element math mathml [] direct=\"\" 2..3",
            "8 10 0 4 element mi mathml [] direct=\"b\" 2..3",
            "9 10 0 5 text - - value=\"b\" 2..3",
            "3 11 2 3 element div xhtml [] direct=\"\" 3..3",
        ]
    );
}

#[test]
fn html_inside_an_annotation_xml_that_allows_it_stays_there() {
    let dom =
        html_dom("<math><annotation-xml encoding='text/html'><p>x</p></annotation-xml></math>");
    let paragraph = dom
        .nodes
        .iter()
        .find(|node| node.name.as_deref() == Some("p"))
        .unwrap();
    assert_eq!(paragraph.parent_index, Some(paragraph.node_index - 1));
    assert_eq!(
        dom.nodes[paragraph.node_index - 1].name.as_deref(),
        Some("annotation-xml")
    );
    assert_eq!(paragraph.namespace.as_deref(), Some(XHTML));
}

#[test]
fn names_and_namespaces_in_xml_with_prefixes() {
    let dom = xml_dom(
        "<?xml version='1.0'?><!DOCTYPE feed SYSTEM 'feed.dtd'><?xml-stylesheet href='s'?><feed xmlns='urn:a' xmlns:m='urn:m'><m:entry m:id='1' xml:lang='en' plain='2'><m:x xmlns:m='urn:m'/><y xmlns=''/></m:entry></feed>",
    );
    assert_eq!(
        lines(&dom),
        [
            "- 6 0 0 document - - direct=\"\" 0..0",
            "0 1 0 1 doctype feed - 0..0",
            "0 2 1 1 processing_instruction xml-stylesheet - value=\"href='s'\" 0..0",
            "0 6 2 1 element feed urn:a [xmlns=urn:a xmlns:m=urn:m] direct=\"\" 0..0",
            "3 6 0 2 element entry urn:m [m:id=1 plain=2 xml:lang=en] direct=\"\" 0..0",
            "4 5 0 3 element x urn:m [xmlns:m=urn:m] direct=\"\" 0..0",
            "4 6 1 3 element y - [xmlns=] direct=\"\" 0..0",
        ]
    );
}

#[test]
fn attributes_come_in_the_order_of_their_names() {
    let dom = xml_dom("<a c='1' b='2' B='3' aa='4' a='5' xmlns:z='u' z:a='6'/>");
    let names: Vec<&str> = dom.nodes[1]
        .attributes
        .as_ref()
        .unwrap()
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(names, ["B", "a", "aa", "b", "c", "xmlns:z", "z:a"]);
}

#[test]
fn a_cdata_section_is_its_own_node() {
    let dom = xml_dom("<a>x<![CDATA[<y>]]></a>");
    assert_eq!(
        lines(&dom)[2..],
        [
            "1 2 0 2 text - - value=\"x\" 0..1",
            "1 3 1 2 cdata - - value=\"<y>\" 1..4",
        ]
    );
}

#[test]
fn xml_that_is_not_well_formed_is_refused() {
    assert!(!refused("<a><b/></a>"));
    assert!(refused("<a><b></a>"));
    assert!(refused("<a><b></b>"));
    assert!(refused("<a><b></a></b>"));
    assert!(refused("<a:b xmlns:a='u' xmlns:c='u'></c:b>"));
    assert!(refused("<a/><b/>"));
    assert!(refused("<a x='1' x='2'/>"));
    assert!(refused("<a>\u{1}</a>"));
    assert!(refused("<a>x</a>y"));
    assert!(refused(" <?xml version='1.0'?><a/>"));
    assert!(refused("<?XML version='1.0'?><a/>"));
    assert!(refused("<a><?p:i?></a>"));
    assert!(refused("<a><?p!?></a>"));
    assert!(!refused("<a><?p?><?p\tx?></a>"));
    assert!(refused("<a></:a>"));
    assert!(refused(""));
}

#[test]
fn the_declaration_and_the_document_type_are_checked_against_their_forms() {
    assert!(!refused(
        "<?xml version='1.10' encoding='ISO-8859_1.x'?><a/>"
    ));
    assert!(refused("<?xml version='1.'?><a/>"));
    assert!(refused("<?xml version='1.0' encoding=''?><a/>"));
    assert!(refused("<?xml version='1.0' encoding='9abc'?><a/>"));
    assert!(!refused(
        "<!DOCTYPE a PUBLIC \"-//W3C//DTD X 1.0//EN'\" 'http://x/é'><a/>"
    ));
    assert!(refused("<!DOCTYPE a PUBLIC \"é\" \"x\"><a/>"));
    assert!(refused("<!DOCTYPE a PUBLIC \"p\" \"\u{0}\"><a/>"));
    assert!(refused("<!DOCTYPE a SYSTEM \"\u{0}\"><a/>"));
}

#[test]
fn references_are_read_and_only_the_five_named_ones_exist() {
    let dom = xml_dom("<a b='&#9;&lt;\t&#10;'>&amp;&#x1F600;&#65;&gt;</a>");
    assert_eq!(dom.text, "&\u{1F600}A>");
    assert_eq!(
        dom.nodes[1].attributes,
        Some(vec![("b".to_owned(), "\t< \n".to_owned())])
    );
    for broken in [
        "<a>&nbsp;</a>",
        "<a>a&b</a>",
        "<a>&amp</a>",
        "<a>&#0;</a>",
        "<a>&#xD800;</a>",
        "<a>&#xFFFE;</a>",
        "<a>&#+65;</a>",
        "<a>&#x;</a>",
        "<a b='&nbsp;'/>",
    ] {
        assert!(refused(broken), "{broken}");
    }
}

#[test]
fn xml_that_breaks_the_rules_of_namespaces_is_refused() {
    for broken in [
        "<p:a/>",
        "<a p:x='1'/>",
        "<a xmlns:p=''/>",
        "<a xmlns:p='u' xmlns:q='u' p:x='1' q:x='2'/>",
        "<a xmlns:p='u' xmlns:p='v'/>",
        "<a xmlns='u' xmlns='v'/>",
        "<a xmlns:xml='urn:other'/>",
        "<a xmlns:p='http://www.w3.org/XML/1998/namespace'/>",
        "<a xmlns='http://www.w3.org/XML/1998/namespace'/>",
        "<p:a xmlns:p='http://www.w3.org/2000/xmlns/'/>",
        "<a xmlns='http://www.w3.org/2000/xmlns/'/>",
        "<a xmlns:xmlns='urn:x'/>",
        "<xmlns:a/>",
        "<a:b:c xmlns:a='u'/>",
        "<:a/>",
        "<a :b='1'/>",
        "<a><b xmlns:p='u'/><p:c/></a>",
    ] {
        assert!(refused(broken), "{broken}");
    }
}

#[test]
fn legal_uses_of_namespaces_are_accepted() {
    let namespaces = |document: &str| -> Vec<(String, Option<String>)> {
        xml_dom(document)
            .nodes
            .iter()
            .filter(|node| node.name.is_some())
            .map(|node| (node.name.clone().unwrap(), node.namespace.clone()))
            .collect()
    };
    let named = |pairs: &[(&str, Option<&str>)]| -> Vec<(String, Option<String>)> {
        pairs
            .iter()
            .map(|(name, namespace)| (name.to_string(), namespace.map(str::to_owned)))
            .collect()
    };
    assert_eq!(
        namespaces("<xml:a xmlns:xml='http://www.w3.org/XML/1998/namespace'/>"),
        named(&[("a", Some("http://www.w3.org/XML/1998/namespace"))])
    );
    assert_eq!(namespaces("<a xmlns='xml'/>"), named(&[("a", Some("xml"))]));
    assert_eq!(
        namespaces("<a xmlns='xmlns'/>"),
        named(&[("a", Some("xmlns"))])
    );
    assert_eq!(
        namespaces("<a xmlns='u'><b xmlns=''/><c/></a>"),
        named(&[("a", Some("u")), ("b", None), ("c", Some("u"))])
    );
    assert_eq!(
        namespaces("<p:a xmlns:p='u'><p:b xmlns:p='v'/><p:c/></p:a>"),
        named(&[("a", Some("u")), ("b", Some("v")), ("c", Some("u"))])
    );
    assert!(!refused("<a xmlns:p='u' x='1' p:x='2'/>"));
    assert!(!refused("<a xmlns:p='u' xmlns:q='v' p:x='1' q:x='2'/>"));
}

#[test]
fn a_document_type_may_name_the_type_and_nothing_more() {
    let dom = xml_dom("<!DOCTYPE feed PUBLIC '-//p//EN' 'feed.dtd'><feed/>");
    assert_eq!(dom.nodes[1].name.as_deref(), Some("feed"));
    assert!(!refused("<!DOCTYPE a []><a/>"));
    assert!(!refused("<!DOCTYPE a [ \n ]><a/>"));
    for declaring in [
        "<!DOCTYPE a [<!ENTITY e 'x'>]><a/>",
        "<!DOCTYPE a [<!ENTITY e 'x'>]><a>&e;</a>",
        "<!DOCTYPE a [<!ENTITY % e 'x'>]><a/>",
        "<!DOCTYPE a [<!ELEMENT a ANY>]><a/>",
        "<!DOCTYPE a [<!ATTLIST a x CDATA 'y'>]><a/>",
        "<!DOCTYPE a [<!NOTATION n SYSTEM 'x'>]><a/>",
        "<!DOCTYPE a [<!-- c -->]><a/>",
        "<!DOCTYPE a [<?p x?>]><a/>",
        "<!DOCTYPE a PUBLIC 'p' 's' [<!ELEMENT a ANY>]><a/>",
    ] {
        assert!(refused(declaring), "{declaring}");
    }
}

#[test]
fn nothing_a_document_type_points_to_is_read() {
    let directory = std::env::temp_dir().join(format!("owc-parse-dtd-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let dtd = directory.join("entities.dtd");
    std::fs::write(&dtd, "<!ENTITY secret 'read'>").unwrap();
    let address = format!("file://{}", dtd.display());
    let pointing = format!("<!DOCTYPE a SYSTEM '{address}'><a>&secret;</a>");
    assert!(refused(&pointing));
    let entity = format!("<!DOCTYPE a [<!ENTITY secret SYSTEM '{address}'>]><a>&secret;</a>");
    assert!(refused(&entity));
    let dom = xml_dom(&format!("<!DOCTYPE a SYSTEM '{address}'><a>kept</a>"));
    assert_eq!(dom.text, "kept");
    assert_eq!(dom.nodes[1].name.as_deref(), Some("a"));
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn xml_whose_bytes_did_not_all_decode_is_refused() {
    let broken = Characters {
        text: "<a>\u{FFFD}</a>".to_owned(),
        replaced: true,
        character_set: encoding_rs::UTF_8,
    };
    assert!(xml(&broken, &NO_LIMITS).is_none());
    assert!(xml(&characters("<a>\u{FFFD}</a>"), &NO_LIMITS).is_some());
}

#[test]
fn the_xml_declaration_is_not_a_node_and_other_instructions_are() {
    let dom = xml_dom("<?xml version='1.0' encoding='windows-1252'?><a>é</a><?pi  d ?>");
    assert_eq!(
        lines(&dom),
        [
            "- 3 0 0 document - - direct=\"\" 0..1",
            "0 2 0 1 element a - [] direct=\"é\" 0..1",
            "1 2 0 2 text - - value=\"é\" 0..1",
            "0 3 1 1 processing_instruction pi - value=\"d \" 1..1",
        ]
    );
}

#[test]
fn two_pieces_of_text_never_sit_side_by_side() {
    for page in [
        "<table>a<tr>b<td>c</table>",
        "<a>1<p>2</a>3</p>",
        "<b>1<p>2</b>3<i>4</p>5",
        "x<table><tr>y</table>z",
    ] {
        let dom = html_dom(page);
        for pair in dom.nodes.windows(2) {
            assert!(
                !(pair[0].kind == super::NodeKind::Text
                    && pair[1].kind == super::NodeKind::Text
                    && pair[0].parent_index == pair[1].parent_index),
                "{page}: {:?}",
                lines(&dom)
            );
        }
    }
}

const DEEP: usize = 100_000;

fn on_a_one_mebibyte_stack(work: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(work)
        .unwrap()
        .join()
        .unwrap();
}

fn deepest(dom: &Dom) -> usize {
    dom.nodes.iter().map(|node| node.depth).max().unwrap()
}

const SHALLOW: Limits = Limits {
    depth: 64,
    ..NO_LIMITS
};

#[test]
fn a_page_nested_100000_deep_gives_its_rows_or_none_on_a_small_stack() {
    on_a_one_mebibyte_stack(|| {
        for (open, levels) in [("<b>", 1), ("<table><tr><td>", 4)] {
            let page = characters(&open.repeat(DEEP));
            let dom = html(&page, &NO_LIMITS).unwrap();
            assert_eq!(deepest(&dom), DEEP * levels + 2, "{open}");
            assert!(html(&page, &SHALLOW).is_none(), "{open}");
        }
        assert!(html(&characters(&"<div>".repeat(DEEP)), &SHALLOW).is_none());
        let document = characters(&("<a>".repeat(DEEP) + &"</a>".repeat(DEEP)));
        assert!(xml(&document, &SHALLOW).is_none());
    });
}

#[test]
#[ignore]
fn deep_plain_elements_give_their_rows_on_a_small_stack() {
    on_a_one_mebibyte_stack(|| {
        let page = html(&characters(&"<div>".repeat(DEEP)), &NO_LIMITS).unwrap();
        assert_eq!(deepest(&page), DEEP + 2);
        let document = characters(&("<a>".repeat(DEEP) + &"</a>".repeat(DEEP)));
        assert_eq!(deepest(&xml(&document, &NO_LIMITS).unwrap()), DEEP);
    });
}

#[test]
fn a_text_deeper_than_the_limit_refuses_the_document() {
    let at_most = |depth: usize| Limits { depth, ..NO_LIMITS };
    let document = characters("<a><b>x</b></a>");
    assert!(xml(&document, &at_most(3)).is_some());
    assert!(xml(&document, &at_most(2)).is_none());
}

#[test]
fn a_node_the_parser_drops_still_counts_toward_the_rows() {
    let page = characters("<b><frameset>");
    assert_eq!(html(&page, &NO_LIMITS).unwrap().nodes.len(), 4);
    let rows = |rows: usize| Limits { rows, ..NO_LIMITS };
    assert!(html(&page, &rows(5)).is_none());
    assert!(html(&page, &rows(6)).is_some());
}

#[test]
fn attributes_a_repeated_body_adds_are_kept_once_and_the_first_value_wins() {
    let dom = html_dom("<body a=1><body a=2 b=3><body b=4 c=5>");
    let body = dom
        .nodes
        .iter()
        .find(|node| node.name.as_deref() == Some("body"))
        .unwrap();
    assert_eq!(
        body.attributes,
        Some(vec![
            ("a".to_owned(), "1".to_owned()),
            ("b".to_owned(), "3".to_owned()),
            ("c".to_owned(), "5".to_owned()),
        ])
    );
}

fn at_most_attributes(attributes_or_cells: usize) -> Limits {
    Limits {
        attributes_or_cells,
        ..NO_LIMITS
    }
}

#[test]
fn attributes_a_repeated_body_adds_count_toward_the_limit() {
    let page = characters("<body a=1><body a=2 b=3><body b=4 c=5>");
    assert!(html(&page, &at_most_attributes(3)).is_some());
    assert!(html(&page, &at_most_attributes(2)).is_none());
}

#[test]
fn the_xmlns_attributes_count_toward_the_limit() {
    let document = characters("<a xmlns='u' xmlns:p='v' p:b='1' c='2'/>");
    assert!(xml(&document, &at_most_attributes(4)).is_some());
    assert!(xml(&document, &at_most_attributes(3)).is_none());
}

#[test]
#[ignore]
fn attributes_added_by_repeated_body_tags_cost_linear_time() {
    let timed = |size: usize| {
        let page: String = (0..size).map(|index| format!("<body a{index}>")).collect();
        let started = std::time::Instant::now();
        assert!(html(&characters(&page), &NO_LIMITS).is_some());
        started.elapsed()
    };
    let small = timed(10_000);
    let large = timed(160_000);
    assert!(large < small * 64, "{small:?} then {large:?}");
}
