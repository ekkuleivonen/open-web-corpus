use std::borrow::Cow;

use url::Url;

use crate::normal::normal_form;
use crate::{Dom, Format, Limits, Node, NodeKind};

const XHTML: &str = "http://www.w3.org/1999/xhtml";
const SVG: &str = "http://www.w3.org/2000/svg";
const ATOM: &str = "http://www.w3.org/2005/Atom";
const SITEMAP: &str = "http://www.sitemaps.org/schemas/sitemap/0.9";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const RSS_1: &str = "http://purl.org/rss/1.0/";
const ANCHOR_TEXT_LENGTH: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Refresh,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkRow {
    pub node_index: usize,
    pub raw_href: String,
    pub anchor_text: Option<String>,
    pub target_url: String,
    pub target_host: String,
    pub fragment: Option<String>,
    pub kind: LinkKind,
    pub resolved: Url,
}

impl LinkRow {
    pub fn text_bytes(&self) -> usize {
        self.raw_href.len()
            + self.anchor_text.as_ref().map_or(0, String::len)
            + self.target_url.len()
            + self.target_host.len()
            + self.fragment.as_ref().map_or(0, String::len)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadAgainst {
    Base,
    Page,
}

struct Written<'a> {
    raw_href: Cow<'a, str>,
    against: ReadAgainst,
    kind: LinkKind,
    is_anchor: bool,
}

pub fn links(dom: &Dom, format: Format, page: &Url, limits: &Limits) -> Option<Vec<LinkRow>> {
    let root = dom
        .nodes
        .iter()
        .find(|node| node.kind == NodeKind::Element && node.parent_index == Some(0));
    let base = base(dom, page);
    let mut rows = Vec::new();
    let mut text_bytes = 0usize;
    let mut index = 0;
    while let Some(node) = dom.nodes.get(index) {
        if is(node, XHTML, "template") {
            index = node.subtree_end_index + 1;
            continue;
        }
        index += 1;
        let Some(link) = written_link(dom, format, node, root) else {
            continue;
        };
        let against = match link.against {
            ReadAgainst::Base => &base,
            ReadAgainst::Page => page,
        };
        let Some(resolved) = resolve(against, &link.raw_href) else {
            continue;
        };
        let target_url = normal_form(&resolved).to_string();
        text_bytes = text_bytes
            .checked_add(link.raw_href.len())?
            .checked_add(target_url.len())?
            .checked_add(resolved.host_str().map_or(0, str::len))?
            .checked_add(resolved.fragment().map_or(0, str::len))?;
        if rows.len() >= limits.rows || text_bytes > limits.text_bytes {
            return None;
        }
        rows.push(LinkRow {
            node_index: node.node_index,
            raw_href: link.raw_href.into_owned(),
            anchor_text: link.is_anchor.then(String::new),
            target_url,
            target_host: resolved.host_str().unwrap_or_default().to_owned(),
            fragment: resolved.fragment().map(str::to_owned),
            kind: link.kind,
            resolved,
        });
    }
    let anchors = rows
        .iter()
        .filter(|row| row.anchor_text.is_some())
        .flat_map(|row| {
            let (start, end) = dom.byte_range(row.node_index);
            [start, end]
        })
        .collect::<Vec<_>>();
    if anchors.is_empty() {
        return Some(rows);
    }
    let collapsed = Collapsed::new(&dom.text, anchors);
    for row in rows.iter_mut().filter(|row| row.anchor_text.is_some()) {
        let anchor_text = collapsed.anchor_text(dom.byte_range(row.node_index));
        text_bytes = text_bytes.checked_add(anchor_text.len())?;
        if text_bytes > limits.text_bytes {
            return None;
        }
        row.anchor_text = Some(anchor_text);
    }
    Some(rows)
}

fn base(dom: &Dom, page: &Url) -> Url {
    let mut index = 0;
    while let Some(node) = dom.nodes.get(index) {
        if is(node, XHTML, "template") {
            index = node.subtree_end_index + 1;
            continue;
        }
        index += 1;
        if !is(node, XHTML, "base") {
            continue;
        }
        if let Some(href) = attribute(node, "href") {
            return page
                .join(href)
                .ok()
                .filter(|base| matches!(base.scheme(), "http" | "https"))
                .unwrap_or_else(|| page.clone());
        }
    }
    page.clone()
}

pub fn resolve(base: &Url, raw_href: &str) -> Option<Url> {
    let address = base.join(raw_href).ok()?;
    let followable = matches!(address.scheme(), "http" | "https")
        && address.username().is_empty()
        && address.password().is_none();
    followable.then_some(address)
}

fn written_link<'a>(
    dom: &'a Dom,
    format: Format,
    node: &'a Node,
    root: Option<&Node>,
) -> Option<Written<'a>> {
    if node.kind != NodeKind::Element {
        return None;
    }
    let name = node.name.as_deref()?;
    let namespace = node.namespace.as_deref();
    let link = |raw_href: Cow<'a, str>, against, kind, is_anchor| Written {
        raw_href,
        against,
        kind,
        is_anchor,
    };
    let in_attribute = |attribute_name| {
        attribute(node, attribute_name).map(|value| {
            link(
                Cow::Borrowed(value),
                ReadAgainst::Base,
                LinkKind::Other,
                false,
            )
        })
    };
    match (namespace, name) {
        (Some(SVG), "a") if format != Format::Html => None,
        (Some(XHTML | SVG), "a") => attribute(node, "href").map(|href| {
            link(
                Cow::Borrowed(href),
                ReadAgainst::Base,
                LinkKind::Other,
                true,
            )
        }),
        (Some(XHTML), "area") => in_attribute("href"),
        (Some(XHTML), "iframe" | "frame") => in_attribute("src"),
        (Some(XHTML), "meta") => {
            let refreshes = attribute(node, "http-equiv")
                .is_some_and(|value| value.eq_ignore_ascii_case("refresh"));
            let address = attribute(node, "content")
                .filter(|_| refreshes)
                .and_then(refresh_address)?;
            Some(link(
                Cow::Borrowed(address),
                ReadAgainst::Base,
                LinkKind::Refresh,
                false,
            ))
        }
        (Some(ATOM), "link") => attribute(node, "href").map(|href| {
            link(
                Cow::Borrowed(href),
                ReadAgainst::Page,
                LinkKind::Other,
                false,
            )
        }),
        (_, "loc") if is_sitemap_loc(dom, node, root?) => Some(link(
            own_text(dom, node),
            ReadAgainst::Page,
            LinkKind::Other,
            false,
        )),
        (_, "link") if is_rss_link(dom, node, root?) => Some(link(
            own_text(dom, node),
            ReadAgainst::Page,
            LinkKind::Other,
            false,
        )),
        _ => None,
    }
}

fn is(node: &Node, namespace: &str, name: &str) -> bool {
    node.kind == NodeKind::Element
        && node.namespace.as_deref() == Some(namespace)
        && node.name.as_deref() == Some(name)
}

fn attribute<'a>(node: &'a Node, name: &str) -> Option<&'a str> {
    node.attributes
        .as_ref()?
        .iter()
        .find(|(attribute, _)| attribute == name)
        .map(|(_, value)| value.as_str())
}

fn parent<'a>(dom: &'a Dom, node: &Node) -> Option<&'a Node> {
    dom.nodes.get(node.parent_index?)
}

fn is_sitemap_loc(dom: &Dom, loc: &Node, root: &Node) -> bool {
    let Some(entry) = parent(dom, loc) else {
        return false;
    };
    let Some(list) = parent(dom, entry) else {
        return false;
    };
    let namespace = loc.namespace.as_deref();
    let shape = (list.name.as_deref(), entry.name.as_deref());
    list.node_index == root.node_index
        && matches!(namespace, None | Some(SITEMAP))
        && entry.namespace.as_deref() == namespace
        && list.namespace.as_deref() == namespace
        && matches!(
            shape,
            (Some("urlset"), Some("url")) | (Some("sitemapindex"), Some("sitemap"))
        )
}

fn is_rss_link(dom: &Dom, link: &Node, root: &Node) -> bool {
    let Some(holder) = parent(dom, link) else {
        return false;
    };
    let namespace = link.namespace.as_deref();
    let rss_root = match namespace {
        None => root.namespace.is_none() && root.name.as_deref() == Some("rss"),
        Some(RSS_1) => {
            root.namespace.as_deref() == Some(RDF) && root.name.as_deref() == Some("RDF")
        }
        Some(_) => false,
    };
    rss_root
        && holder.namespace.as_deref() == namespace
        && matches!(holder.name.as_deref(), Some("channel" | "item"))
}

fn own_text<'a>(dom: &'a Dom, node: &Node) -> Cow<'a, str> {
    let mut text = Cow::Borrowed("");
    let mut child = node.node_index + 1;
    while child <= node.subtree_end_index {
        let piece = &dom.nodes[child];
        if piece.kind.is_piece_of_text() {
            let value = piece.value.as_deref().unwrap_or_default();
            if text.is_empty() {
                text = Cow::Borrowed(value);
            } else {
                text.to_mut().push_str(value);
            }
        }
        child = piece.subtree_end_index + 1;
    }
    text
}

struct Collapsed {
    text: String,
    offsets: Vec<(usize, usize)>,
}

impl Collapsed {
    fn new(text: &str, mut wanted: Vec<usize>) -> Collapsed {
        wanted.sort_unstable();
        wanted.dedup();
        let mut wanted = wanted.into_iter().peekable();
        let mut collapsed = Collapsed {
            text: String::with_capacity(text.len()),
            offsets: Vec::new(),
        };
        let mut in_a_run = false;
        for (offset, character) in text.char_indices() {
            while let Some(at) = wanted.next_if(|at| *at <= offset) {
                collapsed.offsets.push((at, collapsed.text.len()));
            }
            if !character.is_whitespace() {
                collapsed.text.push(character);
            } else if !in_a_run {
                collapsed.text.push(' ');
            }
            in_a_run = character.is_whitespace();
        }
        for at in wanted {
            collapsed.offsets.push((at, collapsed.text.len()));
        }
        collapsed
    }

    fn offset(&self, original: usize) -> usize {
        let index = self
            .offsets
            .binary_search_by_key(&original, |(at, _)| *at)
            .expect("every offset asked for was wanted");
        self.offsets[index].1
    }

    fn anchor_text(&self, (start, end): (usize, usize)) -> String {
        let text = self.text[self.offset(start)..self.offset(end)].trim_start_matches(' ');
        let cut = text
            .char_indices()
            .nth(ANCHOR_TEXT_LENGTH)
            .map_or(text.len(), |(at, _)| at);
        let (kept, rest) = text.split_at(cut);
        match rest.trim_start_matches(' ') {
            "" => kept.trim_end_matches(' ').to_owned(),
            _ => kept.to_owned(),
        }
    }
}

fn is_ascii_whitespace(character: char) -> bool {
    matches!(character, '\t' | '\n' | '\x0C' | '\r' | ' ')
}

pub fn refresh_address(content: &str) -> Option<&str> {
    let rest = content.trim_start_matches(is_ascii_whitespace);
    let after_time = rest.trim_start_matches(|character: char| character.is_ascii_digit());
    if after_time.len() == rest.len() && !after_time.starts_with('.') {
        return None;
    }
    let mut rest = after_time
        .trim_start_matches(|character: char| character.is_ascii_digit() || character == '.');
    if !rest.is_empty() {
        if !rest.starts_with([';', ',']) && !rest.starts_with(is_ascii_whitespace) {
            return None;
        }
        rest = rest.trim_start_matches(is_ascii_whitespace);
        rest = rest.strip_prefix([';', ',']).unwrap_or(rest);
        rest = rest.trim_start_matches(is_ascii_whitespace);
    }
    let quoted = if rest.starts_with(['u', 'U']) {
        match after_url_equals(rest) {
            Some(after) => after,
            None => return Some(rest),
        }
    } else {
        rest
    };
    let address = match quoted.chars().next() {
        Some(quote @ ('\'' | '"')) => quoted[1..].split(quote).next().unwrap_or_default(),
        _ => quoted,
    };
    (!address.is_empty()).then_some(address)
}

fn after_url_equals(rest: &str) -> Option<&str> {
    let rest = rest
        .get(1..)?
        .strip_prefix(['r', 'R'])?
        .strip_prefix(['l', 'L'])?;
    let rest = rest
        .trim_start_matches(is_ascii_whitespace)
        .strip_prefix('=')?;
    Some(rest.trim_start_matches(is_ascii_whitespace))
}
