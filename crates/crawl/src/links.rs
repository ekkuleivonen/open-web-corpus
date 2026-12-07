use std::cell::RefCell;

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{
    BufferQueue, StartTag, Tag, TagToken, Token, TokenSink, TokenSinkResult, Tokenizer,
    TokenizerOpts,
};
use url::Url;

#[derive(Default)]
struct Found {
    base: Option<String>,
    links: Vec<String>,
}

#[derive(Default)]
struct Sink {
    found: RefCell<Found>,
}

fn attribute<'a>(tag: &'a Tag, name: &str) -> Option<&'a str> {
    tag.attrs
        .iter()
        .find(|attribute| &*attribute.name.local == name)
        .map(|attribute| &*attribute.value)
}

impl TokenSink for Sink {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let TagToken(tag) = token else {
            return TokenSinkResult::Continue;
        };
        if tag.kind != StartTag {
            return TokenSinkResult::Continue;
        }
        let mut found = self.found.borrow_mut();
        match &*tag.name {
            "a" | "area" => found
                .links
                .extend(attribute(&tag, "href").map(str::to_owned)),
            "frame" | "iframe" => found
                .links
                .extend(attribute(&tag, "src").map(str::to_owned)),
            "base" if found.base.is_none() => {
                found.base = attribute(&tag, "href").map(str::to_owned)
            }
            "meta"
                if attribute(&tag, "http-equiv")
                    .is_some_and(|value| value.eq_ignore_ascii_case("refresh")) =>
            {
                found.links.extend(
                    attribute(&tag, "content")
                        .and_then(refresh_target)
                        .map(str::to_owned),
                )
            }
            _ => {}
        }
        match &*tag.name {
            "script" => TokenSinkResult::RawData(RawKind::ScriptData),
            "style" | "xmp" | "iframe" | "noembed" | "noframes" => {
                TokenSinkResult::RawData(RawKind::Rawtext)
            }
            "title" | "textarea" => TokenSinkResult::RawData(RawKind::Rcdata),
            "plaintext" => TokenSinkResult::Plaintext,
            _ => TokenSinkResult::Continue,
        }
    }
}

pub fn refresh_target(value: &str) -> Option<&str> {
    let (_, rest) = value.split_once([';', ','])?;
    let rest = rest.trim_start();
    let rest = match rest.get(..3) {
        Some(url) if url.eq_ignore_ascii_case("url") => {
            rest[3..].trim_start().strip_prefix('=')?.trim_start()
        }
        _ => rest,
    };
    let target = rest.trim_matches(|c: char| c == '\'' || c == '"' || c.is_whitespace());
    (!target.is_empty()).then_some(target)
}

pub fn resolve(page: &Url, written: &str) -> Option<Url> {
    let address = page.join(written.trim()).ok()?;
    matches!(address.scheme(), "http" | "https").then_some(address)
}

pub fn html_links(document: &[u8], page: &Url) -> Vec<Url> {
    let text = String::from_utf8_lossy(document);
    let tokenizer = Tokenizer::new(Sink::default(), TokenizerOpts::default());
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(&text));
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let found = tokenizer.sink.found.take();
    let base = found
        .base
        .as_deref()
        .and_then(|base| page.join(base.trim()).ok())
        .unwrap_or_else(|| page.clone());
    found
        .links
        .iter()
        .filter_map(|written| resolve(&base, written))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links(html: &str) -> Vec<String> {
        let page = Url::parse("http://example.com/dir/page.html").unwrap();
        html_links(html.as_bytes(), &page)
            .iter()
            .map(Url::to_string)
            .collect()
    }

    #[test]
    fn every_kind_of_link_a_browser_navigates_to_is_found() {
        assert_eq!(
            links(concat!(
                r#"<a href="/root">x</a><a href="rel">x</a><a href="//other.example/s">x</a>"#,
                r#"<map><area href="https://example.com/area"></map>"#,
                r#"<iframe src="/frame"></iframe><frameset><frame src="f2"></frameset>"#,
                r#"<meta http-equiv="Refresh" content="0; URL='/moved'">"#,
                r#"<a href="?q=1&amp;r=2">x</a>"#,
            )),
            [
                "http://example.com/root",
                "http://example.com/dir/rel",
                "http://other.example/s",
                "https://example.com/area",
                "http://example.com/frame",
                "http://example.com/dir/f2",
                "http://example.com/moved",
                "http://example.com/dir/page.html?q=1&r=2",
            ]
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
    fn refresh_values_give_their_target() {
        assert_eq!(
            refresh_target("0; url=http://x.example/"),
            Some("http://x.example/")
        );
        assert_eq!(refresh_target("5;URL='/a b'"), Some("/a b"));
        assert_eq!(refresh_target("0;/plain"), Some("/plain"));
        assert_eq!(refresh_target("30"), None);
    }
}
