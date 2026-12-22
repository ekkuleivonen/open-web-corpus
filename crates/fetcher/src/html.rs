use std::cell::RefCell;
use std::collections::BTreeSet;

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{
    BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};
use owc_parse::{Format, characters};
use reqwest::header::HeaderMap;
use url::Url;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtmlAnalysis {
    pub can_run_code: bool,
    pub visible_spaced: String,
    pub visible_glued: String,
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
    let sink = AnalysisSink::new(base_url.clone());
    let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
    let queue = BufferQueue::default();
    queue.push_back(StrTendril::from(html));
    let _ = tokenizer.feed(&queue);
    tokenizer.end();
    tokenizer.sink.finish()
}

pub fn extract_title(html: &str) -> String {
    let sink = TitleSink {
        state: RefCell::new(TitleState {
            in_title: false,
            done: false,
            title: String::new(),
        }),
    };
    let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
    let queue = BufferQueue::default();
    queue.push_back(StrTendril::from(html));
    let _ = tokenizer.feed(&queue);
    tokenizer.end();
    let title = tokenizer.sink.state.into_inner().title;
    normalize_spaces(&title).to_lowercase()
}

struct TitleState {
    in_title: bool,
    done: bool,
    title: String,
}

struct TitleSink {
    state: RefCell<TitleState>,
}

impl TokenSink for TitleSink {
    type Handle = ();

    fn process_token(&self, token: Token, _line_number: u64) -> TokenSinkResult<()> {
        let mut state = self.state.borrow_mut();
        if state.done {
            return TokenSinkResult::Continue;
        }
        match token {
            Token::TagToken(tag) => {
                let name: &str = &tag.name;
                match tag.kind {
                    TagKind::StartTag => {
                        if name.eq_ignore_ascii_case("title") {
                            state.in_title = true;
                            return TokenSinkResult::RawData(RawKind::Rcdata);
                        }
                        if name.eq_ignore_ascii_case("script") {
                            return TokenSinkResult::RawData(RawKind::ScriptData);
                        }
                        if matches!(
                            name,
                            "style" | "iframe" | "xmp" | "noembed" | "noframes" | "noscript"
                        ) {
                            return TokenSinkResult::RawData(RawKind::Rawtext);
                        }
                        if name.eq_ignore_ascii_case("textarea") {
                            return TokenSinkResult::RawData(RawKind::Rcdata);
                        }
                    }
                    TagKind::EndTag => {
                        if state.in_title && name.eq_ignore_ascii_case("title") {
                            state.in_title = false;
                            state.done = true;
                        }
                    }
                }
            }
            Token::CharacterTokens(text) if state.in_title => {
                state.title.push_str(&text);
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

struct OpenElement {
    tag: String,
    skips_text: bool,
    is_title: bool,
    is_svg: bool,
    is_math: bool,
}

struct AnalysisState {
    base_url: Url,
    resolved_base: Option<Url>,
    head_closed: bool,
    can_run_code: bool,
    visible_spaced: String,
    visible_glued: String,
    plain_iframe_srcs: BTreeSet<String>,
    title: String,
    title_done: bool,
    saw_tag_since_text: bool,
    stack: Vec<OpenElement>,
    skip_text_depth: usize,
    title_depth: usize,
    svg_depth: usize,
    math_depth: usize,
}

struct AnalysisSink {
    state: RefCell<AnalysisState>,
}

impl AnalysisSink {
    fn new(base_url: Url) -> Self {
        Self {
            state: RefCell::new(AnalysisState {
                base_url,
                resolved_base: None,
                head_closed: false,
                can_run_code: false,
                visible_spaced: String::new(),
                visible_glued: String::new(),
                plain_iframe_srcs: BTreeSet::new(),
                title: String::new(),
                title_done: false,
                saw_tag_since_text: false,
                stack: Vec::new(),
                skip_text_depth: 0,
                title_depth: 0,
                svg_depth: 0,
                math_depth: 0,
            }),
        }
    }

    fn finish(self) -> HtmlAnalysis {
        let state = self.state.into_inner();
        let visible_spaced = normalize_spaces(&state.visible_spaced);
        let visible_glued = normalize_spaces(&state.visible_glued);
        let title = normalize_spaces(&state.title).to_lowercase();
        HtmlAnalysis {
            can_run_code: state.can_run_code,
            visible_spaced,
            visible_glued,
            plain_iframe_srcs: state.plain_iframe_srcs,
            title,
            decoded_text: String::new(),
        }
    }
}

impl AnalysisState {
    fn push_element(&mut self, element: OpenElement) {
        if element.skips_text {
            self.skip_text_depth += 1;
        }
        if element.is_title {
            self.title_depth += 1;
        }
        if element.is_svg {
            self.svg_depth += 1;
        }
        if element.is_math {
            self.math_depth += 1;
        }
        self.stack.push(element);
    }

    fn pop_element(&mut self) -> Option<OpenElement> {
        let popped = self.stack.pop()?;
        if popped.skips_text {
            self.skip_text_depth = self.skip_text_depth.saturating_sub(1);
        }
        if popped.is_title {
            self.title_depth = self.title_depth.saturating_sub(1);
            self.title_done = true;
        }
        if popped.is_svg {
            self.svg_depth = self.svg_depth.saturating_sub(1);
        }
        if popped.is_math {
            self.math_depth = self.math_depth.saturating_sub(1);
        }
        Some(popped)
    }

    fn close_tag(&mut self, tag: &str) {
        if let Some(pos) = self.stack.iter().rposition(|el| el.tag == tag) {
            while self.stack.len() > pos {
                self.pop_element();
            }
        }
    }

    fn close_implicit_before(&mut self, opening: &str) {
        let Some(top) = self.stack.last() else {
            return;
        };
        let should_close = match top.tag.as_str() {
            "p" => closes_paragraph(opening),
            "li" => opening == "li",
            "dt" | "dd" => matches!(opening, "dt" | "dd"),
            "td" | "th" => matches!(opening, "td" | "th" | "tr"),
            "tr" => opening == "tr",
            "option" => matches!(opening, "option" | "optgroup"),
            _ => false,
        };
        if should_close {
            self.pop_element();
        }
    }

    fn handle_start_tag(&mut self, tag: &Tag) -> TokenSinkResult<()> {
        let name = str::to_ascii_lowercase(&tag.name);

        self.close_implicit_before(&name);

        if name == "body" {
            self.head_closed = true;
        }

        if matches!(
            name.as_str(),
            "script" | "iframe" | "fencedframe" | "frame" | "frameset" | "object" | "embed" | "svg"
        ) {
            self.can_run_code = true;
        }

        let mut is_meta_refresh = false;
        let mut hidden_attr = false;
        let mut hidden_style = false;
        let mut iframe_src: Option<String> = None;
        let mut base_href: Option<String> = None;

        for attr in &tag.attrs {
            let attr_name = str::to_ascii_lowercase(&attr.name.local);
            let attr_value: &str = &attr.value;
            if attr_name.len() > 2 && attr_name.starts_with("on") {
                self.can_run_code = true;
            }
            if name == "meta"
                && attr_name == "http-equiv"
                && attr_value.trim().eq_ignore_ascii_case("refresh")
            {
                is_meta_refresh = true;
            }
            if attr_name == "hidden" {
                hidden_attr = true;
            }
            if attr_name == "style" && is_hidden_inline_style(attr_value) {
                hidden_style = true;
            }
            if name == "iframe" && attr_name == "src" {
                iframe_src = Some(attr_value.trim().to_owned());
            }
            if name == "base" && attr_name == "href" && base_href.is_none() {
                base_href = Some(attr_value.trim().to_owned());
            }
        }

        if is_meta_refresh {
            self.can_run_code = true;
        }

        if !self.head_closed
            && self.skip_text_depth == 0
            && self.resolved_base.is_none()
            && let Some(raw_href) = base_href
            && let Ok(resolved) = self.base_url.join(&raw_href)
            && matches!(resolved.scheme(), "http" | "https")
        {
            self.resolved_base = Some(resolved);
        }

        if let Some(raw_src) = iframe_src {
            let effective_base = self.resolved_base.as_ref().unwrap_or(&self.base_url);
            if let Some(resolved) = resolve_iframe_src(effective_base, &raw_src) {
                self.plain_iframe_srcs.insert(resolved);
            }
        }

        if self.skip_text_depth == 0 {
            self.saw_tag_since_text = true;
        }

        let is_title = name == "title";
        let is_svg = name == "svg";
        let is_math = name == "math";
        let skips_text = hidden_attr
            || hidden_style
            || matches!(
                name.as_str(),
                "script"
                    | "style"
                    | "noscript"
                    | "template"
                    | "title"
                    | "iframe"
                    | "svg"
                    | "noframes"
                    | "noembed"
            );

        let in_foreign = self.svg_depth > 0 || self.math_depth > 0;
        let void_or_foreign_self_closing =
            is_void_element(&name) || (tag.self_closing && (in_foreign || is_svg || is_math));

        if !void_or_foreign_self_closing {
            self.push_element(OpenElement {
                tag: name.clone(),
                skips_text,
                is_title,
                is_svg,
                is_math,
            });
        }

        if in_foreign {
            return TokenSinkResult::Continue;
        }
        match name.as_str() {
            "script" => TokenSinkResult::RawData(RawKind::ScriptData),
            "style" | "iframe" | "xmp" | "noembed" | "noframes" | "noscript" => {
                TokenSinkResult::RawData(RawKind::Rawtext)
            }
            "title" | "textarea" => TokenSinkResult::RawData(RawKind::Rcdata),
            "plaintext" => TokenSinkResult::Plaintext,
            _ => TokenSinkResult::Continue,
        }
    }

    fn handle_end_tag(&mut self, tag: &Tag) {
        let name = str::to_ascii_lowercase(&tag.name);
        if name == "head" {
            self.head_closed = true;
        }
        if self.skip_text_depth == 0 {
            self.saw_tag_since_text = true;
        }
        self.close_tag(&name);
        if self.skip_text_depth == 0 {
            self.saw_tag_since_text = true;
        }
    }

    fn handle_text(&mut self, text: &str) {
        if self.title_depth > 0 && !self.title_done {
            self.title.push_str(text);
        }
        if self.skip_text_depth > 0 || text.is_empty() {
            return;
        }
        self.visible_glued.push_str(text);
        if self.saw_tag_since_text
            && !self.visible_spaced.is_empty()
            && !self
                .visible_spaced
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace)
            && !text.chars().next().is_some_and(char::is_whitespace)
        {
            self.visible_spaced.push(' ');
        }
        self.visible_spaced.push_str(text);
        self.saw_tag_since_text = false;
    }
}

impl TokenSink for AnalysisSink {
    type Handle = ();

    fn process_token(&self, token: Token, _line_number: u64) -> TokenSinkResult<()> {
        let mut state = self.state.borrow_mut();
        match token {
            Token::TagToken(tag) => match tag.kind {
                TagKind::StartTag => state.handle_start_tag(&tag),
                TagKind::EndTag => {
                    state.handle_end_tag(&tag);
                    TokenSinkResult::Continue
                }
            },
            Token::CharacterTokens(text) => {
                state.handle_text(&text);
                TokenSinkResult::Continue
            }
            _ => TokenSinkResult::Continue,
        }
    }
}

fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn closes_paragraph(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "details"
            | "div"
            | "dl"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hgroup"
            | "hr"
            | "main"
            | "menu"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "table"
            | "ul"
    )
}

fn is_hidden_inline_style(style: &str) -> bool {
    for decl in style.split(';') {
        let Some((prop, raw_val)) = decl.split_once(':') else {
            continue;
        };
        let prop = prop.trim();
        let val = raw_val.split('!').next().unwrap_or("").trim();
        if (prop.eq_ignore_ascii_case("display") && val.eq_ignore_ascii_case("none"))
            || (prop.eq_ignore_ascii_case("visibility") && val.eq_ignore_ascii_case("hidden"))
        {
            return true;
        }
    }
    false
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
    }
}
