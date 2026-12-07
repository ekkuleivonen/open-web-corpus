use std::sync::LazyLock;

use scraper::{ElementRef, Html, Selector};
use url::Url;

static NAVIGABLE: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("a[href], area[href], iframe[src], frame[src], meta[http-equiv], base[href]")
        .expect("the selector is valid")
});

fn inside_a_template(element: &ElementRef) -> bool {
    element
        .ancestors()
        .filter_map(ElementRef::wrap)
        .any(|ancestor| ancestor.value().name() == "template")
}

pub fn refresh_target(value: &str) -> Option<&str> {
    let rest = value
        .trim_start()
        .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    if !rest.starts_with([';', ',']) && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest
        .trim_start()
        .trim_start_matches([';', ','])
        .trim_start();
    let after_url = rest
        .get(..3)
        .filter(|url| url.eq_ignore_ascii_case("url"))
        .and_then(|_| rest[3..].trim_start().strip_prefix('='))
        .map(str::trim_start);
    let rest = after_url.unwrap_or(rest);
    let target = match rest.chars().next() {
        Some(quote @ ('\'' | '"')) => rest[1..].split(quote).next().unwrap_or_default(),
        _ => rest.trim_end(),
    };
    (!target.is_empty()).then_some(target)
}

pub fn resolve(page: &Url, written: &str) -> Option<Url> {
    let address = page.join(written.trim()).ok()?;
    matches!(address.scheme(), "http" | "https").then_some(address)
}

pub struct Found {
    pub links: Vec<Url>,
    pub jumps: Vec<Url>,
}

pub fn html_links(document: &[u8], page: &Url) -> Found {
    let html = Html::parse_document(&String::from_utf8_lossy(document));
    let mut base = None;
    let mut written = Vec::new();
    let mut refreshes = Vec::new();
    for element in html
        .select(&NAVIGABLE)
        .filter(|element| !inside_a_template(element))
    {
        let tag = element.value();
        match tag.name() {
            "base" if &*tag.name.ns == "http://www.w3.org/1999/xhtml" => {
                if base.is_none() {
                    base = Some(
                        tag.attr("href")
                            .and_then(|href| resolve(page, href))
                            .unwrap_or_else(|| page.clone()),
                    );
                }
            }
            "base" => {}
            "meta" => {
                if tag
                    .attr("http-equiv")
                    .is_some_and(|value| value.eq_ignore_ascii_case("refresh"))
                {
                    refreshes.extend(tag.attr("content").and_then(refresh_target));
                }
            }
            "iframe" | "frame" => written.extend(tag.attr("src")),
            _ => written.extend(tag.attr("href")),
        }
    }
    let base = base.unwrap_or_else(|| page.clone());
    let resolved = |written: Vec<&str>| {
        written
            .into_iter()
            .filter_map(|written| resolve(&base, written))
            .collect()
    };
    Found {
        links: resolved(written),
        jumps: resolved(refreshes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links(html: &str) -> Vec<String> {
        let page = Url::parse("http://example.com/dir/page.html").unwrap();
        let found = html_links(html.as_bytes(), &page);
        found
            .links
            .iter()
            .chain(&found.jumps)
            .map(Url::to_string)
            .collect()
    }

    #[test]
    fn every_kind_of_link_a_browser_navigates_to_is_found() {
        assert_eq!(
            links(concat!(
                r#"<a href="/root">x</a><a href="rel">x</a><a href="//other.example/s">x</a>"#,
                r#"<map><area href="https://example.com/area"></map>"#,
                r#"<iframe src="/frame"></iframe>"#,
                r#"<meta http-equiv="Refresh" content="0; URL='/moved'">"#,
                r#"<a href="?q=1&amp;r=2">x</a>"#,
            )),
            [
                "http://example.com/root",
                "http://example.com/dir/rel",
                "http://other.example/s",
                "https://example.com/area",
                "http://example.com/frame",
                "http://example.com/dir/page.html?q=1&r=2",
                "http://example.com/moved",
            ]
        );
    }

    #[test]
    fn the_frames_of_a_frameset_page_are_found() {
        assert_eq!(
            links(r#"<frameset><frame src="left"><frame src="/right"></frameset>"#),
            ["http://example.com/dir/left", "http://example.com/right"]
        );
    }

    #[test]
    fn what_a_browser_would_not_navigate_to_is_left_alone() {
        assert!(
            links(concat!(
                r#"<img src="/i.png"><script src="/s.js"></script><link rel="stylesheet" href="/c.css">"#,
                r#"<form action="/f"></form><a name="x">no href</a>"#,
                r#"<a href="mailto:a@example.com">m</a><a href="javascript:void(0)">j</a><a href="tel:+1">t</a>"#,
                r#"<!-- <a href="/commented">c</a> -->"#,
            ))
            .is_empty()
        );
    }

    #[test]
    fn text_that_only_looks_like_a_link_is_not_read() {
        for element in [
            "script", "style", "textarea", "title", "xmp", "noembed", "noframes",
        ] {
            let html = format!(
                r#"<{element}>document.write('<a href="/fake">')</{element}><a href="/real">r</a>"#
            );
            assert_eq!(links(&html), ["http://example.com/real"], "{element}");
        }
        assert!(links(r#"<plaintext><a href="/fake">"#).is_empty());
    }

    #[test]
    fn the_first_base_href_applies_to_every_link_even_earlier_ones() {
        assert_eq!(
            links(
                r#"<a href="a">x</a><base href="http://base.example/b/"><base href="/ignored/"><a href="c">x</a>"#
            ),
            ["http://base.example/b/a", "http://base.example/b/c"]
        );
    }

    #[test]
    fn what_sits_in_a_template_is_neither_a_link_nor_a_base() {
        assert_eq!(
            links(concat!(
                r#"<template><a href="/fake">f</a><base href="http://elsewhere.example/"></template>"#,
                r#"<template><template><a href="/deeper">d</a></template></template>"#,
                r#"<a href="real">r</a>"#,
            )),
            ["http://example.com/dir/real"]
        );
    }

    #[test]
    fn only_the_first_html_base_counts_and_only_if_it_is_a_web_address() {
        assert_eq!(
            links(r#"<svg><base href="http://svg.example/"></svg><a href="x">x</a>"#),
            ["http://example.com/dir/x"]
        );
        assert_eq!(
            links(
                r#"<base href="javascript:void(0)"><base href="http://second.example/"><a href="/real">r</a>"#
            ),
            ["http://example.com/real"]
        );
    }

    #[test]
    fn links_inside_svg_are_read_as_a_browser_reads_them() {
        assert_eq!(
            links(
                r#"<svg><title><a href="/in-svg-title">t</a></title></svg><a href="/after">a</a>"#
            ),
            [
                "http://example.com/in-svg-title",
                "http://example.com/after"
            ]
        );
    }

    #[test]
    fn refresh_values_give_their_target() {
        assert_eq!(
            refresh_target("0; url=http://x.example/"),
            Some("http://x.example/")
        );
        assert_eq!(refresh_target("5;URL='/a b'"), Some("/a b"));
        assert_eq!(refresh_target("0;/plain"), Some("/plain"));
        assert_eq!(refresh_target("30"), None);
        assert_eq!(refresh_target("0; urlshortener/x"), Some("urlshortener/x"));
        assert_eq!(refresh_target("0 url=/x"), Some("/x"));
        assert_eq!(refresh_target("0;url='/a'b'"), Some("/a"));
    }
}
