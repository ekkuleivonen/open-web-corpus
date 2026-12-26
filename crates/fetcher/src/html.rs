use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;

use html5ever::interface::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{Attribute, LocalName, Namespace, ParseOpts, QualName, parse_document};
use owc_parse::{Format, characters, hides_text, is_hidden_style};
use reqwest::header::HeaderMap;
use url::Url;

use crate::compare;

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const SVG_NS: &str = "http://www.w3.org/2000/svg";
const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";
const DOCUMENT: usize = 0;
const INLINE: [&str; 25] = [
    "a", "abbr", "b", "bdi", "bdo", "cite", "code", "data", "em", "font", "i", "ins", "kbd",
    "label", "mark", "q", "s", "small", "span", "strong", "sub", "sup", "time", "u", "wbr",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtmlAnalysis {
    pub can_run_code: bool,
    pub visible_spaced: String,
    pub visible_glued: String,
    pub placeholders: usize,
    pub plain_iframe_srcs: BTreeSet<String>,
    pub title: String,
    pub decoded_text: String,
}

pub fn has_refresh_header(headers: &HeaderMap) -> bool {
    headers.contains_key("refresh")
}

pub fn analyze(document: &[u8], content_type: Option<&str>, base_url: &Url) -> HtmlAnalysis {
    let decoded = characters(document, Format::Html, content_type).text;
    let mut analysis = analyze_str(&decoded, base_url);
    analysis.decoded_text = decoded;
    analysis
}

pub fn analyze_str(html: &str, base_url: &Url) -> HtmlAnalysis {
    let (tree, can_run_code) = parse_tree(html);
    let mut visible_spaced = String::new();
    let mut visible_glued = String::new();
    let mut plain_iframe_srcs = BTreeSet::new();
    let mut resolved_base: Option<Url> = None;
    let mut title: Option<String> = None;
    let mut in_head_depth: usize = 0;
    let mut skip_text_depth: usize = 0;
    let mut saw_tag_since_text = false;
    let mut lines = String::new();

    enum Step {
        Enter(usize),
        Leave {
            skips_text: bool,
            is_head: bool,
            is_block: bool,
        },
    }

    let mut stack = vec![Step::Enter(DOCUMENT)];
    while let Some(step) = stack.pop() {
        match step {
            Step::Enter(id) => match &tree.nodes[id].data {
                NodeData::Document | NodeData::DocumentFragment => {
                    let mut child = tree.nodes[id].last_child;
                    while let Some(next) = child {
                        stack.push(Step::Enter(next));
                        child = tree.nodes[next].previous;
                    }
                }
                NodeData::Element {
                    name,
                    skips_text,
                    iframe_src,
                    base_href,
                    ..
                } => {
                    let is_html = &*name.ns == HTML_NS;
                    let local: &str = &name.local;
                    let is_head = is_html && local.eq_ignore_ascii_case("head");
                    if is_html
                        && local.eq_ignore_ascii_case("base")
                        && in_head_depth > 0
                        && skip_text_depth == 0
                        && resolved_base.is_none()
                        && let Some(raw_href) = base_href
                        && let Ok(resolved) = base_url.join(raw_href)
                        && matches!(resolved.scheme(), "http" | "https")
                    {
                        resolved_base = Some(resolved);
                    }
                    if is_html
                        && local.eq_ignore_ascii_case("iframe")
                        && let Some(raw_src) = iframe_src
                    {
                        let effective_base = resolved_base.as_ref().unwrap_or(base_url);
                        if let Some(resolved) = resolve_iframe_src(effective_base, raw_src) {
                            plain_iframe_srcs.insert(resolved);
                        }
                    }
                    if is_html
                        && local.eq_ignore_ascii_case("title")
                        && skip_text_depth == 0
                        && title.is_none()
                    {
                        let text = collect_subtree_text(&tree, id);
                        title = Some(normalize_spaces(&text).to_lowercase());
                    }
                    if skip_text_depth == 0 {
                        saw_tag_since_text = true;
                    }
                    let is_block = !INLINE.contains(&local);
                    if is_block {
                        lines.push('\n');
                    }
                    stack.push(Step::Leave {
                        skips_text: *skips_text,
                        is_head,
                        is_block,
                    });
                    if *skips_text {
                        skip_text_depth += 1;
                    }
                    if is_head {
                        in_head_depth += 1;
                    }
                    let mut child = tree.nodes[id].last_child;
                    while let Some(next) = child {
                        stack.push(Step::Enter(next));
                        child = tree.nodes[next].previous;
                    }
                }
                NodeData::Text(text) => {
                    if skip_text_depth == 0 && !text.is_empty() {
                        lines.extend(
                            text.chars()
                                .map(|ch| if ch.is_whitespace() { ' ' } else { ch }),
                        );
                        visible_glued.push_str(text);
                        if saw_tag_since_text
                            && !visible_spaced.is_empty()
                            && !visible_spaced
                                .chars()
                                .next_back()
                                .is_some_and(char::is_whitespace)
                            && !text.chars().next().is_some_and(char::is_whitespace)
                        {
                            visible_spaced.push(' ');
                        }
                        visible_spaced.push_str(text);
                        saw_tag_since_text = false;
                    }
                }
                NodeData::Other => {}
            },
            Step::Leave {
                skips_text,
                is_head,
                is_block,
            } => {
                if is_block {
                    lines.push('\n');
                }
                if is_head {
                    in_head_depth = in_head_depth.saturating_sub(1);
                }
                if skips_text {
                    skip_text_depth = skip_text_depth.saturating_sub(1);
                }
                if skip_text_depth == 0 {
                    saw_tag_since_text = true;
                }
            }
        }
    }

    HtmlAnalysis {
        can_run_code,
        visible_spaced: normalize_spaces(&visible_spaced),
        visible_glued: normalize_spaces(&visible_glued),
        placeholders: compare::placeholders(&lines),
        plain_iframe_srcs,
        title: title.unwrap_or_default(),
        decoded_text: String::new(),
    }
}

pub fn extract_title(html: &str) -> String {
    let (tree, _) = parse_tree(html);
    let mut stack = vec![DOCUMENT];
    while let Some(id) = stack.pop() {
        if let NodeData::Element { name, .. } = &tree.nodes[id].data
            && &*name.ns == HTML_NS
            && str::eq_ignore_ascii_case(&name.local, "title")
        {
            let text = collect_subtree_text(&tree, id);
            return normalize_spaces(&text).to_lowercase();
        }
        let mut child = tree.nodes[id].last_child;
        while let Some(next) = child {
            stack.push(next);
            child = tree.nodes[next].previous;
        }
    }
    String::new()
}

fn collect_subtree_text(tree: &Tree, root: usize) -> String {
    let mut out = String::new();
    let mut stack = Vec::new();
    let mut child = tree.nodes[root].last_child;
    while let Some(next) = child {
        stack.push(next);
        child = tree.nodes[next].previous;
    }
    while let Some(id) = stack.pop() {
        match &tree.nodes[id].data {
            NodeData::Text(text) => out.push_str(text),
            NodeData::Element { .. } | NodeData::Document | NodeData::DocumentFragment => {
                let mut child = tree.nodes[id].last_child;
                while let Some(next) = child {
                    stack.push(next);
                    child = tree.nodes[next].previous;
                }
            }
            NodeData::Other => {}
        }
    }
    out
}

fn parse_tree(html: &str) -> (Tree, bool) {
    let sink = Sink {
        tree: RefCell::new(Tree::new()),
        can_run_code: Cell::new(false),
    };
    let opts = ParseOpts {
        tree_builder: TreeBuilderOpts {
            scripting_enabled: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let finished = parse_document(sink, opts).one(html);
    (finished.tree.into_inner(), finished.can_run_code.get())
}

enum NodeData {
    Document,
    DocumentFragment,
    Element {
        name: QualName,
        integration_point: bool,
        skips_text: bool,
        iframe_src: Option<String>,
        base_href: Option<String>,
        contents: Option<usize>,
    },
    Text(String),
    Other,
}

struct Node {
    data: NodeData,
    parent: Option<usize>,
    first_child: Option<usize>,
    last_child: Option<usize>,
    previous: Option<usize>,
    next: Option<usize>,
}

struct Tree {
    nodes: Vec<Node>,
}

impl Tree {
    fn new() -> Self {
        let mut tree = Self { nodes: Vec::new() };
        tree.create(NodeData::Document);
        tree
    }

    fn create(&mut self, data: NodeData) -> usize {
        self.nodes.push(Node {
            data,
            parent: None,
            first_child: None,
            last_child: None,
            previous: None,
            next: None,
        });
        self.nodes.len() - 1
    }

    fn detach(&mut self, node: usize) {
        let Node {
            parent,
            previous,
            next,
            ..
        } = self.nodes[node];
        let Some(parent) = parent else {
            return;
        };
        match previous {
            Some(previous) => self.nodes[previous].next = next,
            None => self.nodes[parent].first_child = next,
        }
        match next {
            Some(next) => self.nodes[next].previous = previous,
            None => self.nodes[parent].last_child = previous,
        }
        let detached = &mut self.nodes[node];
        detached.parent = None;
        detached.previous = None;
        detached.next = None;
    }

    fn append(&mut self, parent: usize, child: usize) {
        self.detach(child);
        let previous = self.nodes[parent].last_child;
        match previous {
            Some(previous) => self.nodes[previous].next = Some(child),
            None => self.nodes[parent].first_child = Some(child),
        }
        self.nodes[parent].last_child = Some(child);
        let appended = &mut self.nodes[child];
        appended.parent = Some(parent);
        appended.previous = previous;
    }

    fn insert_before(&mut self, sibling: usize, child: usize) {
        self.detach(child);
        let Some(parent) = self.nodes[sibling].parent else {
            return;
        };
        let previous = self.nodes[sibling].previous;
        match previous {
            Some(previous) => self.nodes[previous].next = Some(child),
            None => self.nodes[parent].first_child = Some(child),
        }
        self.nodes[sibling].previous = Some(child);
        let inserted = &mut self.nodes[child];
        inserted.parent = Some(parent);
        inserted.previous = previous;
        inserted.next = Some(sibling);
    }

    fn text_mut(&mut self, node: Option<usize>) -> Option<&mut String> {
        match &mut self.nodes[node?].data {
            NodeData::Text(text) => Some(text),
            _ => None,
        }
    }
}

struct Sink {
    tree: RefCell<Tree>,
    can_run_code: Cell<bool>,
}

#[derive(Debug)]
struct Name(QualName);

impl ElemName for Name {
    fn ns(&self) -> &Namespace {
        &self.0.ns
    }

    fn local_name(&self) -> &LocalName {
        &self.0.local
    }
}

fn is_active_tag(name: &QualName) -> bool {
    if &*name.ns == SVG_NS || &*name.ns == MATHML_NS {
        return true;
    }
    let local = str::to_ascii_lowercase(&name.local);
    matches!(
        local.as_str(),
        "script"
            | "iframe"
            | "fencedframe"
            | "frame"
            | "frameset"
            | "object"
            | "embed"
            | "svg"
            | "math"
    )
}

fn is_event_handler_attr(name: &LocalName) -> bool {
    name.len() > 2 && name.as_bytes()[..2].eq_ignore_ascii_case(b"on")
}

impl Sink {
    fn text_into(&self, parent: usize, text: &str) {
        let mut tree = self.tree.borrow_mut();
        let last = tree.nodes[parent].last_child;
        if let Some(existing) = tree.text_mut(last) {
            existing.push_str(text);
            return;
        }
        let node = tree.create(NodeData::Text(text.to_owned()));
        tree.append(parent, node);
    }

    fn text_before(&self, sibling: usize, text: &str) {
        let mut tree = self.tree.borrow_mut();
        let previous = tree.nodes[sibling].previous;
        if let Some(existing) = tree.text_mut(previous) {
            existing.push_str(text);
            return;
        }
        let node = tree.create(NodeData::Text(text.to_owned()));
        tree.insert_before(sibling, node);
    }
}

impl TreeSink for Sink {
    type Handle = usize;
    type Output = Self;
    type ElemName<'a> = Name;

    fn finish(self) -> Self {
        self
    }

    fn parse_error(&self, _message: Cow<'static, str>) {}

    fn get_document(&self) -> usize {
        DOCUMENT
    }

    fn elem_name<'a>(&'a self, target: &'a usize) -> Name {
        match &self.tree.borrow().nodes[*target].data {
            NodeData::Element { name, .. } => Name(name.clone()),
            _ => Name(QualName::new(
                None,
                Namespace::from(""),
                LocalName::from(""),
            )),
        }
    }

    fn create_element(
        &self,
        name: QualName,
        attributes: Vec<Attribute>,
        flags: ElementFlags,
    ) -> usize {
        if is_active_tag(&name) {
            self.can_run_code.set(true);
        }
        let local = str::to_ascii_lowercase(&name.local);
        let mut hidden_attr = false;
        let mut hidden_style = false;
        let mut iframe_src = None;
        let mut base_href = None;

        for attr in &attributes {
            if is_event_handler_attr(&attr.name.local) {
                self.can_run_code.set(true);
            }
            let attr_name = str::to_ascii_lowercase(&attr.name.local);
            let attr_value: &str = &attr.value;
            if local == "meta"
                && attr_name == "http-equiv"
                && attr_value.trim().eq_ignore_ascii_case("refresh")
            {
                self.can_run_code.set(true);
            }
            if attr_name == "hidden" {
                hidden_attr = true;
            }
            if attr_name == "style" && is_hidden_style(attr_value) {
                hidden_style = true;
            }
            if local == "iframe" && attr_name == "src" && iframe_src.is_none() {
                iframe_src = Some(attr_value.trim().to_owned());
            }
            if local == "base" && attr_name == "href" && base_href.is_none() {
                base_href = Some(attr_value.trim().to_owned());
            }
        }

        let skips_text = hidden_attr || hidden_style || hides_text(&local);
        let mut tree = self.tree.borrow_mut();
        let contents = flags
            .template
            .then(|| tree.create(NodeData::DocumentFragment));
        tree.create(NodeData::Element {
            name,
            integration_point: flags.mathml_annotation_xml_integration_point,
            skips_text,
            iframe_src,
            base_href,
            contents,
        })
    }

    fn create_comment(&self, _text: StrTendril) -> usize {
        self.tree.borrow_mut().create(NodeData::Other)
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> usize {
        self.tree.borrow_mut().create(NodeData::Other)
    }

    fn append(&self, parent: &usize, child: NodeOrText<usize>) {
        match child {
            NodeOrText::AppendNode(node) => self.tree.borrow_mut().append(*parent, node),
            NodeOrText::AppendText(text) => self.text_into(*parent, &text),
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &usize,
        previous_element: &usize,
        child: NodeOrText<usize>,
    ) {
        if self.tree.borrow().nodes[*element].parent.is_some() {
            self.append_before_sibling(element, child);
        } else {
            self.append(previous_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public: StrTendril,
        _system: StrTendril,
    ) {
    }

    fn get_template_contents(&self, target: &usize) -> usize {
        match self.tree.borrow().nodes[*target].data {
            NodeData::Element {
                contents: Some(contents),
                ..
            } => contents,
            _ => *target,
        }
    }

    fn same_node(&self, x: &usize, y: &usize) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &usize, new_node: NodeOrText<usize>) {
        match new_node {
            NodeOrText::AppendNode(node) => self.tree.borrow_mut().insert_before(*sibling, node),
            NodeOrText::AppendText(text) => self.text_before(*sibling, &text),
        }
    }

    fn add_attrs_if_missing(&self, target: &usize, attributes: Vec<Attribute>) {
        let mut tree = self.tree.borrow_mut();
        let NodeData::Element { skips_text, .. } = &mut tree.nodes[*target].data else {
            return;
        };
        for attr in &attributes {
            if is_event_handler_attr(&attr.name.local) {
                self.can_run_code.set(true);
            }
            if str::eq_ignore_ascii_case(&attr.name.local, "hidden")
                || (str::eq_ignore_ascii_case(&attr.name.local, "style")
                    && is_hidden_style(&attr.value))
            {
                *skips_text = true;
            }
        }
    }

    fn remove_from_parent(&self, target: &usize) {
        self.tree.borrow_mut().detach(*target);
    }

    fn reparent_children(&self, node: &usize, new_parent: &usize) {
        let mut tree = self.tree.borrow_mut();
        while let Some(child) = tree.nodes[*node].first_child {
            tree.append(*new_parent, child);
        }
    }

    fn is_mathml_annotation_xml_integration_point(&self, handle: &usize) -> bool {
        matches!(
            self.tree.borrow().nodes[*handle].data,
            NodeData::Element {
                integration_point: true,
                ..
            }
        )
    }

    fn allow_declarative_shadow_roots(&self, _intended_parent: &usize) -> bool {
        false
    }
}

fn resolve_iframe_src(base_url: &Url, raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("about:") || lower.starts_with("javascript:") || lower.starts_with("data:")
    {
        return None;
    }
    let resolved = base_url.join(raw).ok()?;
    if matches!(resolved.scheme(), "http" | "https") {
        Some(resolved.to_string())
    } else {
        None
    }
}

fn normalize_spaces(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = true;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use reqwest::header::{HeaderName, HeaderValue};

    use super::*;

    fn base() -> Url {
        Url::parse("https://example.com/dir/page.html").unwrap()
    }

    #[test]
    fn static_html_without_code_or_embeds_is_provably_static() {
        let html = b"<!doctype html><html><head><title>Plain Page</title><style>body{color:red}</style></head><body><h1>Hello World</h1><p>Static article text.</p></body></html>";
        let info = analyze(html, Some("text/html; charset=utf-8"), &base());
        assert!(!info.can_run_code);
        assert_eq!(info.title, "plain page");
        assert_eq!(info.visible_spaced, "Hello World Static article text.");
        assert_eq!(info.visible_glued, "Hello WorldStatic article text.");
        assert!(info.plain_iframe_srcs.is_empty());
    }

    #[test]
    fn detects_all_active_html_triggers_for_can_run_code() {
        let cases = [
            "<p>hi</p><script>1</script>",
            "<button onclick=\"x()\">click</button>",
            "<img src=\"a.png\" onerror=\"x()\">",
            "<iframe src=\"/embed\"></iframe>",
            "<fencedframe src=\"https://example.com/f\"></fencedframe>",
            "<frameset><frame src=\"a.html\"></frameset>",
            "<object data=\"a.swf\"></object>",
            "<embed src=\"a.swf\">",
            "<meta http-equiv=\"Refresh\" content=\"0;url=/next\">",
            "<svg><circle r=\"5\"/></svg>",
            "<p>hi</p><body onload=\"x()\">",
        ];
        for snippet in cases {
            let info = analyze_str(snippet, &base());
            assert!(info.can_run_code, "expected can_run_code for: {snippet}");
        }
        let benign = analyze_str("<div data-on=\"1\" on=\"2\"><p>safe</p></div>", &base());
        assert!(!benign.can_run_code);
    }

    #[test]
    fn missing_body_and_hidden_elements_are_handled_accurately() {
        let html = "<!doctype html><head><title>No Body</title><noscript>Enable JS</noscript><template>Tmpl text</template><p>Paragraph right after head</p><div hidden>Hidden attr</div><span style=\"display: none !important\">Hidden style</span><span style=\"visibility:hidden\">Hidden vis</span><p>Visible <span>co</span><span>ok</span> don&apos;t split</p>";
        let info = analyze_str(html, &base());
        assert!(!info.can_run_code);
        assert_eq!(info.title, "no body");
        assert_eq!(
            info.visible_spaced,
            "Paragraph right after head Visible co ok don't split"
        );
        assert_eq!(
            info.visible_glued,
            "Paragraph right after headVisible cook don't split"
        );
    }

    #[test]
    fn collects_normalised_iframe_sources_and_skips_non_http() {
        let html = r#"
            <iframe src="/embed/a"></iframe>
            <iframe src="sub/b.html"></iframe>
            <iframe src="https://other.test/c"></iframe>
            <iframe src="about:blank"></iframe>
            <iframe src="javascript:void(0)"></iframe>
            <iframe src="data:text/html,hi"></iframe>
        "#;
        let info = analyze_str(html, &base());
        assert!(info.can_run_code);
        let srcs: Vec<&str> = info.plain_iframe_srcs.iter().map(String::as_str).collect();
        assert_eq!(
            srcs,
            vec![
                "https://example.com/dir/sub/b.html",
                "https://example.com/embed/a",
                "https://other.test/c",
            ]
        );
    }

    #[test]
    fn noscript_math_foreign_content_fencedframe_and_base_href_are_handled_soundly() {
        let noscript = analyze_str("<noscript><style>x</noscript><script>y()</script>", &base());
        assert!(noscript.can_run_code);
        assert_eq!(
            extract_title("<noscript><style>x</noscript><title>Real Title</title>"),
            "real title"
        );

        let math_style = analyze_str("<math><style/></math><script>y()</script>", &base());
        assert!(math_style.can_run_code);
        let math_title = analyze_str("<math><title/></math><script>y()</script>", &base());
        assert!(math_title.can_run_code);
        let math_textarea = analyze_str("<math><textarea/></math><script>y()</script>", &base());
        assert!(math_textarea.can_run_code);

        let div_foreign_breakout = analyze_str(
            "<div><math><annotation-xml></div><style><div><script>x()</script>",
            &base(),
        );
        assert!(div_foreign_breakout.can_run_code);

        let math_annotation_breakout = analyze_str(
            "<p><math><annotation-xml></p><style><div><script>x()</script>",
            &base(),
        );
        assert!(math_annotation_breakout.can_run_code);

        let fenced = analyze_str("<fencedframe></fencedframe>", &base());
        assert!(fenced.can_run_code);

        let with_base = analyze_str(
            r#"<html><head><base href="https://cdn.example.com/nested/"><base href="https://ignored.example/"></head><body><iframe src="embed/a.html"></iframe></body></html>"#,
            &base(),
        );
        let srcs: Vec<&str> = with_base
            .plain_iframe_srcs
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(srcs, vec!["https://cdn.example.com/nested/embed/a.html"]);

        let relative_base = analyze_str(
            r#"<html><head><base href="/alt/"></head><body><base href="https://body.example/"><iframe src="frame.html"></iframe></body></html>"#,
            &base(),
        );
        let rel_srcs: Vec<&str> = relative_base
            .plain_iframe_srcs
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(rel_srcs, vec!["https://example.com/alt/frame.html"]);
    }

    #[test]
    fn respects_encoding_from_header_and_meta() {
        let bytes = b"<meta charset=\"windows-1252\"><p>Caf\xE9</p>";
        let info = analyze(bytes, Some("text/html"), &base());
        assert_eq!(info.visible_spaced, "Café");
    }

    #[test]
    fn refresh_header_is_detected() {
        let mut headers = HeaderMap::new();
        assert!(!has_refresh_header(&headers));
        headers.insert(
            HeaderName::from_static("refresh"),
            HeaderValue::from_static("0; url=/other"),
        );
        assert!(has_refresh_header(&headers));
    }

    #[test]
    fn extract_title_decodes_entities_and_lowercases() {
        assert_eq!(
            extract_title("<html><head><title>  Just a Moment&hellip;  </title></head></html>"),
            "just a moment…"
        );
        assert_eq!(
            extract_title(
                "<html><body><svg><title>Icon</title></svg><title>Real Page</title></body></html>"
            ),
            "real page"
        );
    }
}
