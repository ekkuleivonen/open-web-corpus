#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use owc_parse::{
    Characters, Dom, Format, Limits, LinkKind, LinkRow, characters, dom, links, refresh_address,
};
use saved_responses::saved_responses;
use url::Url;

const NO_LIMITS: Limits = Limits {
    rows: usize::MAX,
    text_bytes: usize::MAX,
    json_rows: usize::MAX,
    json_text_bytes: usize::MAX,
    depth: usize::MAX,
    attributes_or_cells: usize::MAX,
    csv_cells: usize::MAX,
};

const PAGE: &str = "http://example.com/dir/page.html";

#[derive(Debug, PartialEq, Eq)]
struct Row {
    element: String,
    raw_href: String,
    anchor_text: Option<String>,
    target_url: String,
    target_host: String,
    fragment: Option<String>,
    kind: LinkKind,
    resolved: String,
}

fn row(element: &str, raw_href: &str, anchor_text: Option<&str>, resolved: &str) -> Row {
    let address = Url::parse(resolved).unwrap();
    Row {
        element: element.to_owned(),
        raw_href: raw_href.to_owned(),
        anchor_text: anchor_text.map(str::to_owned),
        target_url: owc_parse::normal_form(&address).to_string(),
        target_host: address.host_str().unwrap().to_owned(),
        fragment: address.fragment().map(str::to_owned),
        kind: if element == "meta" {
            LinkKind::Refresh
        } else {
            LinkKind::Other
        },
        resolved: resolved.to_owned(),
    }
}

fn read(text: &str, format: Format) -> (Dom, Vec<LinkRow>) {
    let characters = Characters {
        text: text.to_owned(),
        replaced: false,
        character_set: encoding_rs::UTF_8,
    };
    let tree = match format {
        Format::Html => dom::html(&characters, &NO_LIMITS),
        _ => dom::xml(&characters, &NO_LIMITS),
    }
    .expect("the document is read");
    let found = links(&tree, &Url::parse(PAGE).unwrap(), &NO_LIMITS).unwrap();
    (tree, found)
}

fn rows(text: &str, format: Format) -> Vec<Row> {
    let (tree, found) = read(text, format);
    found
        .into_iter()
        .map(|link| Row {
            element: tree.nodes[link.node_index].name.clone().unwrap(),
            raw_href: link.raw_href,
            anchor_text: link.anchor_text,
            target_url: link.target_url,
            target_host: link.target_host,
            fragment: link.fragment,
            kind: link.kind,
            resolved: link.resolved.to_string(),
        })
        .collect()
}

fn html(text: &str) -> Vec<Row> {
    rows(text, Format::Html)
}

fn xml(text: &str) -> Vec<Row> {
    rows(text, Format::Xml)
}

fn targets(found: &[Row]) -> Vec<&str> {
    found.iter().map(|row| row.resolved.as_str()).collect()
}

#[test]
fn every_kind_of_link_a_browser_navigates_to_gives_its_row() {
    assert_eq!(
        html(concat!(
            r#"<a href="/root">x</a><a href="rel"> y </a><a href="//other.example/s#top">z</a>"#,
            r#"<map><area href="https://example.com/area"></map>"#,
            r#"<iframe src="/frame"></iframe>"#,
            r#"<meta http-equiv="Refresh" content="0; URL='/moved'">"#,
            r#"<a href="?q=1&amp;utm_source=x&amp;b=2">w</a>"#,
        )),
        [
            row("a", "/root", Some("x"), "http://example.com/root"),
            row("a", "rel", Some("y"), "http://example.com/dir/rel"),
            row(
                "a",
                "//other.example/s#top",
                Some("z"),
                "http://other.example/s#top"
            ),
            row(
                "area",
                "https://example.com/area",
                None,
                "https://example.com/area"
            ),
            row("iframe", "/frame", None, "http://example.com/frame"),
            row("meta", "/moved", None, "http://example.com/moved"),
            row(
                "a",
                "?q=1&utm_source=x&b=2",
                Some("w"),
                "http://example.com/dir/page.html?q=1&utm_source=x&b=2"
            ),
        ]
    );
}

#[test]
fn a_rows_target_is_in_its_normal_form_and_its_raw_href_is_untouched() {
    let found = html(r#"<a href=" HTTP://Example.COM:80/a/../b?utm_source=x&z=1&a=2#Frag ">x</a>"#);
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].raw_href,
        " HTTP://Example.COM:80/a/../b?utm_source=x&z=1&a=2#Frag "
    );
    assert_eq!(found[0].target_url, "http://example.com/b?a=2&z=1");
    assert_eq!(found[0].target_host, "example.com");
    assert_eq!(found[0].fragment.as_deref(), Some("Frag"));
    assert_eq!(
        found[0].resolved,
        "http://example.com/b?utm_source=x&z=1&a=2#Frag"
    );
}

#[test]
fn the_frames_of_a_frameset_page_are_links() {
    assert_eq!(
        targets(&html(
            r#"<frameset><frame src="left"><frame src="/right"></frameset>"#
        )),
        ["http://example.com/dir/left", "http://example.com/right"]
    );
}

#[test]
fn what_a_crawl_could_not_follow_has_no_row() {
    assert!(
        html(concat!(
            r#"<img src="/i.png"><script src="/s.js"></script><link rel="stylesheet" href="/c.css">"#,
            r#"<form action="/f"></form><a name="x">no href</a>"#,
            r#"<a href="mailto:a@example.com">m</a><a href="javascript:void(0)">j</a><a href="tel:+1">t</a>"#,
            r#"<a href="ftp://example.com/f">f</a><a href="http://[bad">b</a>"#,
            r#"<!-- <a href="/commented">c</a> -->"#,
            r#"<meta http-equiv="refresh" content="30">"#,
            r#"<meta name="refresh" content="0; url=/not-http-equiv">"#,
        ))
        .is_empty()
    );
}

#[test]
fn a_link_with_a_user_name_or_password_has_no_row() {
    assert_eq!(
        targets(&html(concat!(
            r#"<a href="http://user@example.com/a">u</a>"#,
            r#"<a href="http://user:secret@example.com/b">p</a>"#,
            r#"<a href="http://:secret@example.com/c">s</a>"#,
            r#"<a href="http://example.com/d">d</a>"#,
        ))),
        ["http://example.com/d"]
    );
}

#[test]
fn a_link_to_the_page_itself_is_a_link() {
    let found = html(r##"<a href="">empty</a><a href="#top">top</a><a href="#">bare</a>"##);
    assert_eq!(
        found,
        [
            row("a", "", Some("empty"), PAGE),
            row("a", "#top", Some("top"), &format!("{PAGE}#top")),
            row("a", "#", Some("bare"), &format!("{PAGE}#")),
        ]
    );
    assert_eq!(found[0].fragment, None);
    assert_eq!(found[2].fragment.as_deref(), Some(""));
}

#[test]
fn text_that_only_looks_like_a_link_is_not_read() {
    for element in [
        "script", "style", "textarea", "title", "xmp", "noembed", "noframes", "noscript",
    ] {
        let text = format!(
            r#"<{element}>document.write('<a href="/fake">')</{element}><a href="/real">r</a>"#
        );
        assert_eq!(
            targets(&html(&text)),
            ["http://example.com/real"],
            "{element}"
        );
    }
    assert!(html(r#"<plaintext><a href="/fake">"#).is_empty());
}

#[test]
fn the_first_base_with_an_href_applies_to_every_link_even_earlier_ones() {
    assert_eq!(
        targets(&html(concat!(
            r#"<a href="a">x</a><base target="_top"><base href="http://base.example/b/">"#,
            r#"<base href="/ignored/"><a href="c">x</a><meta http-equiv="refresh" content="0;d">"#,
        ))),
        [
            "http://base.example/b/a",
            "http://base.example/b/c",
            "http://base.example/b/d"
        ]
    );
    assert_eq!(
        targets(&html(r#"<base href="../up/"><a href="x">x</a>"#)),
        ["http://example.com/up/x"]
    );
}

#[test]
fn a_first_base_that_cannot_be_used_leaves_the_pages_address_and_hides_later_ones() {
    for unusable in [
        "javascript:void(0)",
        "ftp://files.example/",
        "http://[bad",
        "http://user@base.example/",
        "http://:secret@base.example/",
    ] {
        let text = format!(
            r#"<base href="{unusable}"><base href="http://second.example/"><a href="real">r</a>"#
        );
        assert_eq!(
            targets(&html(&text)),
            ["http://example.com/dir/real"],
            "{unusable}"
        );
    }
}

#[test]
fn a_base_that_is_not_html_is_not_a_base() {
    assert_eq!(
        targets(&html(
            r#"<svg><base href="http://svg.example/"></svg><a href="x">x</a>"#
        )),
        ["http://example.com/dir/x"]
    );
}

#[test]
fn what_sits_in_a_template_is_neither_a_link_nor_a_base() {
    assert_eq!(
        targets(&html(concat!(
            r#"<template><a href="/fake">f</a><base href="http://elsewhere.example/"></template>"#,
            r#"<template><template><a href="/deeper">d</a></template></template>"#,
            r#"<a href="real">r</a>"#,
        ))),
        ["http://example.com/dir/real"]
    );
    assert_eq!(
        targets(&xml(concat!(
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>"#,
            r#"<template><a href="/fake">f</a><base href="http://elsewhere.example/"/></template>"#,
            r#"<a href="real">r</a></body></html>"#,
        ))),
        ["http://example.com/dir/real"]
    );
}

#[test]
fn an_svg_a_is_a_link_in_html_and_its_xlink_href_is_not_read() {
    assert_eq!(
        html(concat!(
            r#"<svg><a href="/svg"><text>drawn</text></a>"#,
            r#"<a xlink:href="/xlink"><text>old</text></a></svg>"#,
            r#"<svg><title><a href="/in-svg-title">t</a></title></svg>"#,
        )),
        [
            row("a", "/svg", Some("drawn"), "http://example.com/svg"),
            row(
                "a",
                "/in-svg-title",
                Some("t"),
                "http://example.com/in-svg-title"
            ),
        ]
    );
}

#[test]
fn in_xml_the_elements_that_are_links_in_html_are_read() {
    assert_eq!(
        xml(concat!(
            r#"<doc xmlns:h="http://www.w3.org/1999/xhtml" xmlns:s="http://www.w3.org/2000/svg">"#,
            r#"<doc xmlns:x="http://www.w3.org/1999/xlink">"#,
            r#"<a href="/plain">p</a><h:a href="x">h</h:a><h:base href="/b/"/><s:a href="/svg">s</s:a>"#,
            r#"<s:a x:href="/xlink">old</s:a><s:base href="/not-a-base/"/></doc>"#,
            r#"<h:iframe src="f"/><h:meta http-equiv="refresh" content="1;url=m"/></doc>"#,
        )),
        [
            row("a", "x", Some("h"), "http://example.com/b/x"),
            row("a", "/svg", Some("s"), "http://example.com/svg"),
            row("iframe", "f", None, "http://example.com/b/f"),
            row("meta", "m", None, "http://example.com/b/m"),
        ]
    );
}

#[test]
fn anchor_text_turns_unicode_whitespace_into_one_space_and_trims_the_ends() {
    let found = html(concat!(
        "<a href=a>\u{3000} one\u{00A0}\u{2003}\t\ntwo<b>three</b><!--c-->four \u{2028}</a>",
        "<a href=b><img src=i></a>",
    ));
    assert_eq!(found[0].anchor_text.as_deref(), Some("one two three four"));
    assert_eq!(found[1].anchor_text.as_deref(), Some(""));
}

#[test]
fn anchor_text_is_cut_at_512_code_points() {
    let long = format!("{}{}", "é".repeat(510), " x  y  z");
    let found = html(&format!("<a href=a>{long}</a>"));
    let anchor = found[0].anchor_text.as_deref().unwrap();
    assert_eq!(anchor.chars().count(), 512);
    assert_eq!(anchor, format!("{} x", "é".repeat(510)));
    let ends = |text: String| {
        html(&format!("<a href=a>{text}</a>"))[0]
            .anchor_text
            .clone()
    };
    let space_at_the_cut = format!("{} x", "é".repeat(511));
    assert_eq!(
        ends(space_at_the_cut),
        Some(format!("{} ", "é".repeat(511)))
    );
    let space_at_the_end = format!("{} \u{2003} ", "é".repeat(511));
    assert_eq!(ends(space_at_the_end), Some("é".repeat(511)));
}

#[test]
fn a_sitemap_gives_its_locs_with_or_without_the_namespace() {
    let expected = [
        row("loc", "http://example.com/a", None, "http://example.com/a"),
        row("loc", "\n  /b\n", None, "http://example.com/b"),
    ];
    for namespace in [
        r#" xmlns="http://www.sitemaps.org/schemas/sitemap/0.9""#,
        "",
    ] {
        let sitemap = format!(
            "<urlset{namespace}><url><loc>http://example.com/a</loc><lastmod>2026</lastmod></url>\
             <url><loc>\n  /b\n</loc></url></urlset>"
        );
        assert_eq!(xml(&sitemap), expected, "{namespace}");
    }
    assert_eq!(
        targets(&xml(concat!(
            r#"<sitemapindex xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">"#,
            r#"<sitemap><loc>http://example.com/s1.xml</loc></sitemap></sitemapindex>"#,
        ))),
        ["http://example.com/s1.xml"]
    );
}

#[test]
fn a_sitemap_whose_elements_mix_namespaces_or_sit_elsewhere_gives_nothing() {
    for sitemap in [
        r#"<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9"><url><loc xmlns="">/a</loc></url></urlset>"#,
        r#"<urlset><url xmlns="http://www.sitemaps.org/schemas/sitemap/0.9"><loc>/a</loc></url></urlset>"#,
        r#"<s:urlset xmlns:s="http://www.sitemaps.org/schemas/sitemap/0.9"><url><s:loc>/a</s:loc></url></s:urlset>"#,
        r#"<urlset xmlns="http://example.com/other"><url><loc>/a</loc></url></urlset>"#,
        r#"<wrap><urlset><url><loc>/a</loc></url></urlset></wrap>"#,
        r#"<urlset><url><x><loc>/a</loc></x></url></urlset>"#,
        r#"<urlset><sitemap><loc>/a</loc></sitemap></urlset>"#,
        r#"<sitemapindex><url><loc>/a</loc></url></sitemapindex>"#,
    ] {
        assert!(xml(sitemap).is_empty(), "{sitemap}");
    }
}

#[test]
fn a_loc_is_its_own_text_joined_with_nothing() {
    assert_eq!(
        xml(concat!(
            "<urlset><url><loc>http://example.com/a<!-- note -->/b<![CDATA[?x=1&y=2]]>",
            "<?pi?>&amp;z=3<b>/not-own</b></loc></url></urlset>",
        )),
        [row(
            "loc",
            "http://example.com/a/b?x=1&y=2&z=3",
            None,
            "http://example.com/a/b?x=1&y=2&z=3"
        )]
    );
}

#[test]
fn an_atom_feed_gives_every_link_with_an_href() {
    assert_eq!(
        xml(concat!(
            r#"<feed xmlns="http://www.w3.org/2005/Atom" xmlns:h="http://www.w3.org/1999/xhtml">"#,
            r#"<h:base href="http://elsewhere.example/"/>"#,
            r#"<link rel="self" href="/feed.atom"/><link rel="alternate" href="index.html"/>"#,
            r#"<link rel="enclosure"/><entry><link href="post/1"/>"#,
            r#"<content><deep><link href="/anywhere"/></deep></content></entry></feed>"#,
        )),
        [
            row("link", "/feed.atom", None, "http://example.com/feed.atom"),
            row(
                "link",
                "index.html",
                None,
                "http://example.com/dir/index.html"
            ),
            row("link", "post/1", None, "http://example.com/dir/post/1"),
            row("link", "/anywhere", None, "http://example.com/anywhere"),
        ]
    );
}

#[test]
fn an_rss_2_feed_gives_the_links_of_its_channel_and_items_and_any_atom_link() {
    assert_eq!(
        xml(concat!(
            r#"<rss version="2.0" xmlns:atom="http://www.w3.org/2005/Atom"><channel>"#,
            r#"<link>http://example.com/</link>"#,
            r#"<atom:link rel="self" href="http://example.com/rss.xml"/>"#,
            r#"<image><link>http://example.com/image-page</link></image>"#,
            r#"<item><link> http://example.com/item/1 </link><guid>http://example.com/g</guid></item>"#,
            r#"<item><link><![CDATA[/item/2]]></link></item>"#,
            r#"</channel></rss>"#,
        )),
        [
            row("link", "http://example.com/", None, "http://example.com/"),
            row(
                "link",
                "http://example.com/rss.xml",
                None,
                "http://example.com/rss.xml"
            ),
            row(
                "link",
                " http://example.com/item/1 ",
                None,
                "http://example.com/item/1"
            ),
            row("link", "/item/2", None, "http://example.com/item/2"),
        ]
    );
}

#[test]
fn an_rss_1_feed_gives_the_links_of_its_channel_and_items() {
    assert_eq!(
        targets(&xml(concat!(
            r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns="http://purl.org/rss/1.0/">"#,
            r#"<channel><link>http://example.com/</link></channel>"#,
            r#"<item><link>http://example.com/one</link></item>"#,
            r#"<item><link xmlns="">http://example.com/no-namespace</link></item>"#,
            r#"</rdf:RDF>"#,
        ))),
        ["http://example.com/", "http://example.com/one"]
    );
}

#[test]
fn an_rss_link_needs_its_root() {
    for feed in [
        "<feed><channel><link>/a</link></channel></feed>",
        r#"<rss xmlns="http://purl.org/rss/1.0/"><channel><link>/a</link></channel></rss>"#,
        r#"<RDF><channel><link>/a</link></channel></RDF>"#,
        r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><channel><link>/a</link></channel></rdf:RDF>"#,
        "<rss><channel><title><link>/a</link></title></channel></rss>",
    ] {
        assert!(xml(feed).is_empty(), "{feed}");
    }
}

#[test]
fn the_row_limit_counts_rows_and_not_the_links_that_give_none() {
    let text = r#"<a href="mailto:a@example.com">m</a><a href="/a">a</a><a href="/b">b</a>"#;
    let characters = Characters {
        text: text.to_owned(),
        replaced: false,
        character_set: encoding_rs::UTF_8,
    };
    let tree = dom::html(&characters, &NO_LIMITS).unwrap();
    let page = Url::parse(PAGE).unwrap();
    let at = |rows| links(&tree, &page, &Limits { rows, ..NO_LIMITS }).map(|found| found.len());
    assert_eq!(at(2), Some(2));
    assert_eq!(at(1), None);
}

#[test]
fn each_limit_takes_every_row_from_a_saved_page_that_passes_it() {
    let mut checked = 0;
    for saved in saved_responses().iter().filter(|saved| saved.is_text()) {
        let format = saved.format();
        if !matches!(format, Format::Html | Format::Xml) {
            continue;
        }
        let characters = characters(&saved.body, format, saved.content_type.as_deref());
        let tree = match format {
            Format::Html => dom::html(&characters, &NO_LIMITS),
            _ => dom::xml(&characters, &NO_LIMITS),
        };
        let Some(tree) = tree else {
            continue;
        };
        let page = Url::parse(&saved.url).unwrap();
        let full = links(&tree, &page, &NO_LIMITS).unwrap();
        if full.len() < 2 {
            continue;
        }
        let bytes: usize = full.iter().map(LinkRow::text_bytes).sum();
        let with = |rows, text_bytes| {
            links(
                &tree,
                &page,
                &Limits {
                    rows,
                    text_bytes,
                    json_rows: 0,
                    json_text_bytes: 0,
                    depth: 0,
                    attributes_or_cells: usize::MAX,
                    csv_cells: usize::MAX,
                },
            )
        };
        assert_eq!(
            with(full.len(), bytes).as_ref(),
            Some(&full),
            "{}",
            saved.id
        );
        assert_eq!(with(full.len() - 1, bytes), None, "{}", saved.id);
        assert_eq!(with(full.len(), bytes - 1), None, "{}", saved.id);
        checked += 1;
    }
    assert!(checked > 50, "{checked}");
}

#[test]
fn a_refresh_whose_address_is_written_and_empty_is_a_link_to_the_page_itself() {
    assert_eq!(
        html(r#"<meta http-equiv="refresh" content="0; url=">"#),
        [row("meta", "", None, PAGE)]
    );
}

fn in_windows_1252(text: &str, format: Format) -> Vec<String> {
    let (document, _, _) = encoding_rs::WINDOWS_1252.encode(text);
    resolved(&document, format, "text/html; charset=windows-1252")
}

fn resolved(document: &[u8], format: Format, content_type: &str) -> Vec<String> {
    let characters = characters(document, format, Some(content_type));
    let tree = match format {
        Format::Html => dom::html(&characters, &NO_LIMITS),
        _ => dom::xml(&characters, &NO_LIMITS),
    }
    .unwrap();
    links(&tree, &Url::parse(PAGE).unwrap(), &NO_LIMITS)
        .unwrap()
        .into_iter()
        .map(|row| row.resolved.to_string())
        .collect()
}

#[test]
fn only_the_query_of_a_link_is_written_in_the_documents_character_set() {
    assert_eq!(
        in_windows_1252(
            "<a href='/h\u{e4}ku?q=\u{e4}iti#\u{e4}'>x</a><a href='?q=\u{65e5}'>y</a>",
            Format::Html
        ),
        [
            "http://example.com/h%C3%A4ku?q=%E4iti#%C3%A4",
            "http://example.com/dir/page.html?q=%26%2326085%3B",
        ]
    );
    assert_eq!(
        in_windows_1252(
            "<urlset><url><loc>http://example.com/?q=\u{e4}</loc></url></urlset>",
            Format::Xml
        ),
        ["http://example.com/?q=%E4"]
    );
    assert_eq!(
        resolved(
            "\u{feff}<a href='?q=\u{e4}'>x</a>".as_bytes(),
            Format::Html,
            "text/html; charset=windows-1252"
        ),
        ["http://example.com/dir/page.html?q=%C3%A4"]
    );
}

#[test]
fn a_refresh_is_read_by_the_html_standards_steps() {
    for (content, address) in [
        ("0; url=http://x.example/", Some("http://x.example/")),
        ("5;URL='/a b'", Some("/a b")),
        ("0;/plain", Some("/plain")),
        ("0, /comma", Some("/comma")),
        ("0 /space", Some("/space")),
        ("\t 3.5.7 ; url = \"/q\"x", Some("/q")),
        (".5;/dot", Some("/dot")),
        ("0;url='/a'b'", Some("/a")),
        ("0; urlshortener/x", Some("urlshortener/x")),
        ("0; ur", Some("ur")),
        ("0; url /no-equals", Some("url /no-equals")),
        ("0; 'quoted'", Some("quoted")),
        ("0;url='unclosed", Some("unclosed")),
        ("0; /trailing  ", Some("/trailing  ")),
        ("0;;/second-semicolon", Some(";/second-semicolon")),
        ("30", None),
        ("30;", None),
        ("0; ", None),
        ("0; url=", Some("")),
        ("0; url=''", Some("")),
        ("0; ''", Some("")),
        ("", None),
        ("; url=/no-time", None),
        ("abc", None),
        ("0abc", None),
        ("0\u{00A0}/not-ascii-whitespace", None),
    ] {
        assert_eq!(refresh_address(content), address, "{content:?}");
    }
}
