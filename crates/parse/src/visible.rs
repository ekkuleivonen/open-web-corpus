use crate::dom::{Dom, Node, NodeKind, XHTML};

const SVG: &str = "http://www.w3.org/2000/svg";

pub fn hides_text(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "noscript"
            | "template"
            | "title"
            | "iframe"
            | "svg"
            | "noframes"
            | "noembed"
    )
}

pub fn is_hidden_style(style: &str) -> bool {
    style.split(';').any(|declaration| {
        let Some((property, value)) = declaration.split_once(':') else {
            return false;
        };
        let property = property.trim();
        let value = value.split('!').next().unwrap_or("").trim();
        (property.eq_ignore_ascii_case("display") && value.eq_ignore_ascii_case("none"))
            || (property.eq_ignore_ascii_case("visibility") && value.eq_ignore_ascii_case("hidden"))
    })
}

fn is_hidden(node: &Node) -> bool {
    let name = node.name.as_deref().unwrap_or_default();
    match node.namespace.as_deref() {
        Some(SVG) => name == "svg",
        Some(XHTML) => {
            hides_text(name)
                || node.attributes.iter().flatten().any(|(name, value)| {
                    name == "hidden" || (name == "style" && is_hidden_style(value))
                })
        }
        _ => false,
    }
}

fn can_sit_inside_a_word(node: &Node) -> bool {
    node.namespace.as_deref() == Some(XHTML)
        && matches!(
            node.name.as_deref().unwrap_or_default(),
            "a" | "abbr"
                | "b"
                | "bdi"
                | "cite"
                | "code"
                | "del"
                | "dfn"
                | "em"
                | "font"
                | "i"
                | "ins"
                | "kbd"
                | "mark"
                | "q"
                | "s"
                | "samp"
                | "small"
                | "span"
                | "strong"
                | "sub"
                | "sup"
                | "u"
                | "var"
        )
}

pub fn title(dom: &Dom) -> Option<String> {
    let node = dom
        .nodes
        .iter()
        .find(|node| node.is_element(XHTML, "title"))?;
    let title = spaced(dom.text_of(node.node_index));
    (!title.is_empty()).then_some(title)
}

pub fn visible_text(dom: &Dom) -> String {
    let mut text = String::new();
    let mut open: Vec<&Node> = Vec::new();
    let mut tags = 0;
    let mut apart = false;
    let mut at = 0;
    while let Some(node) = dom.nodes.get(at) {
        while let Some(left) = open.pop_if(|open| open.subtree_end_index < at) {
            tags += 1;
            apart |= !can_sit_inside_a_word(left);
        }
        at += 1;
        if node.kind.is_piece_of_text() {
            if apart || tags > 1 {
                text.push(' ');
            }
            text.push_str(node.value.as_deref().unwrap_or_default());
            tags = 0;
            apart = false;
        } else if node.kind == NodeKind::Element {
            if is_hidden(node) {
                at = node.subtree_end_index + 1;
            } else if node.is_element(XHTML, "wbr") {
                continue;
            } else {
                tags += 1;
                apart |= !can_sit_inside_a_word(node);
                open.push(node);
            }
        }
    }
    spaced(&text)
}

pub(crate) fn spaced(text: &str) -> String {
    let mut spaced = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !spaced.is_empty() {
            spaced.push(' ');
        }
        spaced.extend(word.chars().filter(|&c| c != '\u{ad}'));
    }
    spaced
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Format, parse};

    fn dom(document: &str, format: Format) -> Dom {
        let page = "https://example.com/".parse().unwrap();
        parse(document.as_bytes(), format, None, &page)
            .unwrap()
            .dom
            .unwrap()
    }

    fn visible(body: &str) -> String {
        visible_text(&dom(body, Format::Html))
    }

    #[test]
    fn hidden_text_is_left_out() {
        assert_eq!(
            visible(
                "<title>Title</title><style>p{}</style><p>Shown</p><script>run()</script>\
                <noscript>Enable JS</noscript><template><p>Later</p></template>\
                <svg><title>Icon</title><text>Drawn</text></svg>\
                <div hidden>One<p>Two</p></div><p style='color:red; Display : none !important'>Three</p>\
                <p>Also shown</p>"
            ),
            "Shown Also shown"
        );
    }

    #[test]
    fn a_tag_inside_a_word_keeps_it_whole_and_neighbours_stay_apart() {
        for (body, text) in [
            (
                "<p>two <a>cat</a>s and <b>H</b>TTP</p>",
                "two cats and HTTP",
            ),
            ("<a>Home</a><a>About</a>", "Home About"),
            ("<ul><li>One</li><li>Two</li></ul>Three", "One Two Three"),
            ("one<br>two", "one two"),
            ("arbi&shy;tra<wbr>ti<!-- -->on", "arbitration"),
            ("a<span hidden>x</span>b", "ab"),
        ] {
            assert_eq!(visible(body), text, "{body}");
        }
    }

    #[test]
    fn xml_elements_named_like_hidden_html_are_text() {
        let feed = dom(
            "<rss><item><title>News</title><link>https://example.com/a</link></item></rss>",
            Format::Xml,
        );
        assert_eq!(visible_text(&feed), "News https://example.com/a");
        assert_eq!(title(&feed), None);
    }

    #[test]
    fn a_title_is_read_apart_from_the_text() {
        let page = dom("<title> A\n title </title><p>Text</p>", Format::Html);
        assert_eq!(title(&page).as_deref(), Some("A title"));
        assert_eq!(visible_text(&page), "Text");
    }
}
