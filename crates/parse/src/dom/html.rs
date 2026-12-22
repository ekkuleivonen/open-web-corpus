use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use html5ever::buffer_queue::BufferQueue;
use html5ever::interface::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{Token, TokenSink, TokenSinkResult, Tokenizer};
use html5ever::tree_builder::{TreeBuilder, TreeBuilderOpts};
use html5ever::{Attribute, LocalName, Namespace, ParseOpts, QualName, TokenizerResult};

use super::Dom;
use super::rows::rows;
use super::tree::{DOCUMENT, Data, Tree};
use crate::{Characters, ParseError, ParseLimits};

const CHUNK_BYTES: usize = 8 << 10;
const BLOCK_BYTES: usize = 64 << 10;

#[cfg(test)]
pub(crate) fn html(characters: &Characters) -> Dom {
    html_with_limits(characters, &ParseLimits::UNLIMITED, None)
        .expect("parse without stop flag cannot be stopped")
        .expect("unbounded parse cannot exceed limits")
}

pub(crate) fn html_with_limits(
    characters: &Characters,
    limits: &ParseLimits,
    stop: Option<&AtomicBool>,
) -> Option<Result<Dom, ParseError>> {
    let exceeded = Rc::new(Cell::new(false));
    let stopped = Rc::new(Cell::new(false));
    let tokens = Rc::new(Cell::new(0u64));
    let sink = Sink {
        tree: RefCell::new(Tree::new()),
        extras: RefCell::new(vec![Extra {
            name: None,
            integration_point: false,
            depth: 0,
        }]),
        added_names: RefCell::new(HashMap::new()),
        exceeded: Rc::clone(&exceeded),
        nodes_limit: limits.dom_nodes,
        depth_limit: limits.dom_depth,
        dom_bytes_limit: limits.dom_bytes,
        dom_bytes: Cell::new(0),
        element_attributes: limits.element_attributes,
        total_attributes_limit: limits.total_attributes,
        total_attributes: Cell::new(0),
    };
    let opts = ParseOpts::default();
    let tree_builder = TreeBuilder::new(
        sink,
        TreeBuilderOpts {
            ..opts.tree_builder
        },
    );
    let guarded = GuardedSink {
        inner: tree_builder,
        element_attributes: limits.element_attributes,
        total_attributes_limit: limits.total_attributes,
        seen_attributes: Cell::new(0),
        exceeded: Rc::clone(&exceeded),
        stopped: Rc::clone(&stopped),
        stop,
        tokens: Rc::clone(&tokens),
        steps: Cell::new(0),
    };
    let tokenizer = Tokenizer::new(guarded, opts.tokenizer);
    let input = BufferQueue::default();
    let text = characters.text.as_str();
    let mut at = 0;
    let mut pending_start = 0;
    let mut was_silent = false;
    let mut guard = TagGuard::Idle;
    let mut block_start = 0;
    let mut block_end = 0;
    let mut block = StrTendril::new();
    while at < text.len() {
        if stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return None;
        }
        if at >= block_end {
            block_start = at;
            block_end = slice_end(text, at, BLOCK_BYTES);
            block = StrTendril::from_slice(&text[block_start..block_end]);
        }
        let single_open = was_silent && text.as_bytes()[at] == b'<';
        let end = if single_open {
            at + 1
        } else {
            next_slice_end(text, at, block_end)
        };
        let before = tokens.get();
        input.push_back(block.subtendril((at - block_start) as u32, (end - at) as u32));
        while !matches!(tokenizer.feed(&input), TokenizerResult::Done) {}
        if stopped.get() {
            return None;
        }
        if exceeded.get() {
            return Some(Err(ParseError::LimitExceeded));
        }
        if tokens.get() != before {
            if single_open {
                pending_start = at;
                was_silent = true;
                guard = TagGuard::Idle;
            } else {
                pending_start = end;
                was_silent = false;
                guard = TagGuard::Idle;
            }
        } else {
            was_silent = true;
            if guard.advance(text, pending_start, at, end, limits.element_attributes) {
                return Some(Err(ParseError::LimitExceeded));
            }
        }
        at = end;
    }
    if stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return None;
    }
    tokenizer.end();
    if stopped.get() {
        return None;
    }
    if exceeded.get() {
        return Some(Err(ParseError::LimitExceeded));
    }
    let sink = tokenizer.sink.inner.sink;
    Some(Ok(rows(sink.tree.into_inner(), characters.character_set)))
}

fn slice_end(text: &str, start: usize, size: usize) -> usize {
    let mut end = (start + size).min(text.len());
    while end < text.len() && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn next_slice_end(text: &str, start: usize, block_end: usize) -> usize {
    let limit = slice_end(text, start, CHUNK_BYTES).min(block_end);
    if start + 1 < limit
        && let Some(offset) = text.as_bytes()[start + 1..limit]
            .iter()
            .position(|&byte| byte == b'<')
    {
        return start + 1 + offset;
    }
    limit
}

#[derive(Clone, Copy)]
enum ScanMode {
    Text,
    Comment(u8),
    Cdata(u8),
    Bang,
    TagName,
    Space,
    AttrName,
    AfterName,
    BeforeValue,
    UnquotedValue,
    QuotedValue(u8),
}

enum TagGuard {
    Idle,
    Skip,
    Inside { mode: ScanMode, attrs: usize },
}

impl TagGuard {
    fn advance(
        &mut self,
        text: &str,
        pending_start: usize,
        chunk_start: usize,
        chunk_end: usize,
        limit: usize,
    ) -> bool {
        match self {
            TagGuard::Idle => {
                if chunk_end.saturating_sub(pending_start) < 16 {
                    return false;
                }
                let (mode, attrs) = scan_slice(
                    ScanMode::Text,
                    0,
                    &text.as_bytes()[pending_start..chunk_end],
                    limit,
                );
                if attrs > limit {
                    return true;
                }
                *self = match mode {
                    ScanMode::Text | ScanMode::Comment(_) | ScanMode::Cdata(_) | ScanMode::Bang => {
                        TagGuard::Skip
                    }
                    _ => TagGuard::Inside { mode, attrs },
                };
                false
            }
            TagGuard::Skip => false,
            TagGuard::Inside { mode, attrs } => {
                let (next_mode, next_attrs) = scan_slice(
                    *mode,
                    *attrs,
                    &text.as_bytes()[chunk_start..chunk_end],
                    limit,
                );
                *mode = next_mode;
                *attrs = next_attrs;
                next_attrs > limit
            }
        }
    }
}

fn scan_slice(
    mut mode: ScanMode,
    mut attrs: usize,
    bytes: &[u8],
    limit: usize,
) -> (ScanMode, usize) {
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        match mode {
            ScanMode::Text => {
                if byte == b'<' {
                    if bytes[i..].starts_with(b"<!--") {
                        mode = ScanMode::Comment(0);
                        i += 4;
                        continue;
                    }
                    if bytes[i..].starts_with(b"<![CDATA[") {
                        mode = ScanMode::Cdata(0);
                        i += 9;
                        continue;
                    }
                    if bytes.get(i + 1).is_some_and(u8::is_ascii_alphabetic) {
                        mode = ScanMode::TagName;
                        attrs = 0;
                        i += 2;
                        continue;
                    }
                    if bytes.get(i + 1) == Some(&b'/')
                        && bytes.get(i + 2).is_some_and(u8::is_ascii_alphabetic)
                    {
                        mode = ScanMode::TagName;
                        attrs = 0;
                        i += 3;
                        continue;
                    }
                    mode = ScanMode::Bang;
                }
            }
            ScanMode::Comment(dashes) => {
                mode = match (dashes, byte) {
                    (_, b'-') => ScanMode::Comment((dashes + 1).min(2)),
                    (2, b'>') => ScanMode::Text,
                    _ => ScanMode::Comment(0),
                };
            }
            ScanMode::Cdata(brackets) => {
                mode = match (brackets, byte) {
                    (_, b']') => ScanMode::Cdata((brackets + 1).min(2)),
                    (2, b'>') => ScanMode::Text,
                    _ => ScanMode::Cdata(0),
                };
            }
            ScanMode::Bang => {
                if byte == b'>' {
                    mode = ScanMode::Text;
                }
            }
            ScanMode::TagName => {
                if byte == b'>' {
                    mode = ScanMode::Text;
                } else if byte.is_ascii_whitespace() || byte == b'/' {
                    mode = ScanMode::Space;
                }
            }
            ScanMode::Space => {
                if byte == b'>' {
                    mode = ScanMode::Text;
                } else if !byte.is_ascii_whitespace() && byte != b'/' {
                    attrs += 1;
                    if attrs > limit {
                        return (ScanMode::AttrName, attrs);
                    }
                    mode = ScanMode::AttrName;
                }
            }
            ScanMode::AttrName => {
                if byte == b'>' {
                    mode = ScanMode::Text;
                } else if byte == b'=' {
                    mode = ScanMode::BeforeValue;
                } else if byte.is_ascii_whitespace() {
                    mode = ScanMode::AfterName;
                } else if byte == b'/' {
                    mode = ScanMode::Space;
                }
            }
            ScanMode::AfterName => {
                if byte == b'>' {
                    mode = ScanMode::Text;
                } else if byte == b'=' {
                    mode = ScanMode::BeforeValue;
                } else if byte == b'/' {
                    mode = ScanMode::Space;
                } else if !byte.is_ascii_whitespace() {
                    attrs += 1;
                    if attrs > limit {
                        return (ScanMode::AttrName, attrs);
                    }
                    mode = ScanMode::AttrName;
                }
            }
            ScanMode::BeforeValue => {
                if byte == b'>' {
                    mode = ScanMode::Text;
                } else if byte == b'"' || byte == b'\'' {
                    mode = ScanMode::QuotedValue(byte);
                } else if !byte.is_ascii_whitespace() {
                    mode = ScanMode::UnquotedValue;
                }
            }
            ScanMode::UnquotedValue => {
                if byte == b'>' {
                    mode = ScanMode::Text;
                } else if byte.is_ascii_whitespace() {
                    mode = ScanMode::Space;
                }
            }
            ScanMode::QuotedValue(quote) => {
                if byte == quote {
                    mode = ScanMode::Space;
                }
            }
        }
        i += 1;
    }
    (mode, attrs)
}

struct GuardedSink<'a, S> {
    inner: S,
    element_attributes: usize,
    total_attributes_limit: usize,
    seen_attributes: Cell<usize>,
    exceeded: Rc<Cell<bool>>,
    stopped: Rc<Cell<bool>>,
    stop: Option<&'a AtomicBool>,
    tokens: Rc<Cell<u64>>,
    steps: Cell<u64>,
}

impl<S: TokenSink<Handle = usize>> TokenSink for GuardedSink<'_, S> {
    type Handle = usize;

    fn process_token(&self, token: Token, line_number: u64) -> TokenSinkResult<usize> {
        if !matches!(token, Token::ParseError(_)) {
            self.tokens.set(self.tokens.get().wrapping_add(1));
        }
        if self.stopped.get() || self.exceeded.get() {
            return TokenSinkResult::Continue;
        }
        let step = self.steps.get().wrapping_add(1);
        self.steps.set(step);
        if step & 255 == 0 && self.stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            self.stopped.set(true);
            return TokenSinkResult::Continue;
        }
        if let Token::TagToken(ref tag) = token {
            let next = self.seen_attributes.get().saturating_add(tag.attrs.len());
            if tag.attrs.len() > self.element_attributes || next > self.total_attributes_limit {
                self.exceeded.set(true);
                return TokenSinkResult::Continue;
            }
            self.seen_attributes.set(next);
        }
        self.inner.process_token(token, line_number)
    }

    fn end(&self) {
        if !self.stopped.get() && !self.exceeded.get() {
            self.inner.end();
        }
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        if self.stopped.get() || self.exceeded.get() {
            return false;
        }
        self.inner
            .adjusted_current_node_present_but_not_in_html_namespace()
    }
}

struct Extra {
    name: Option<QualName>,
    integration_point: bool,
    depth: usize,
}

struct Sink {
    tree: RefCell<Tree>,
    extras: RefCell<Vec<Extra>>,
    added_names: RefCell<HashMap<usize, HashSet<String>>>,
    exceeded: Rc<Cell<bool>>,
    nodes_limit: usize,
    depth_limit: usize,
    dom_bytes_limit: usize,
    dom_bytes: Cell<usize>,
    element_attributes: usize,
    total_attributes_limit: usize,
    total_attributes: Cell<usize>,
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

fn written(name: &QualName) -> String {
    match &name.prefix {
        Some(prefix) => format!("{prefix}:{}", name.local),
        None => name.local.to_string(),
    }
}

impl Sink {
    fn charge_bytes(&self, bytes: usize) -> bool {
        let next = self.dom_bytes.get().saturating_add(bytes);
        if next > self.dom_bytes_limit {
            self.exceeded.set(true);
            return false;
        }
        self.dom_bytes.set(next);
        true
    }

    fn set_depth(&self, root: usize, root_depth: usize) {
        if root_depth > self.depth_limit {
            self.exceeded.set(true);
            return;
        }
        let tree = self.tree.borrow();
        let mut extras = self.extras.borrow_mut();
        extras[root].depth = root_depth;
        let mut stack = Vec::new();
        if let Data::Element {
            contents: Some(contents),
            ..
        } = tree.nodes[root].data
        {
            stack.push((contents, root_depth + 1));
        }
        if let Some(first) = tree.nodes[root].first_child {
            stack.push((first, root_depth + 1));
        }
        while let Some((node, depth)) = stack.pop() {
            if depth > self.depth_limit {
                self.exceeded.set(true);
                return;
            }
            extras[node].depth = depth;
            if let Some(next) = tree.nodes[node].next {
                stack.push((next, depth));
            }
            if let Data::Element {
                contents: Some(contents),
                ..
            } = tree.nodes[node].data
            {
                stack.push((contents, depth + 1));
            }
            if let Some(first) = tree.nodes[node].first_child {
                stack.push((first, depth + 1));
            }
        }
    }

    fn create(&self, data: Data, name: Option<QualName>, integration_point: bool) -> usize {
        if self.exceeded.get() {
            return DOCUMENT;
        }
        let mut tree = self.tree.borrow_mut();
        if tree.nodes.len() >= self.nodes_limit {
            self.exceeded.set(true);
            return DOCUMENT;
        }
        let node = tree.create(data);
        self.extras.borrow_mut().push(Extra {
            name,
            integration_point,
            depth: 0,
        });
        node
    }

    fn text_into(&self, parent: usize, text: &str) {
        if self.exceeded.get() || !self.charge_bytes(text.len()) {
            return;
        }
        let mut tree = self.tree.borrow_mut();
        let last = tree.nodes[parent].last_child;
        if let Some(existing) = tree.text_mut(last) {
            existing.push_str(text);
            return;
        }
        drop(tree);
        let depth = self.extras.borrow()[parent].depth + 1;
        if depth > self.depth_limit {
            self.exceeded.set(true);
            return;
        }
        let node = self.create(Data::Text(text.to_owned()), None, false);
        if !self.exceeded.get() {
            self.extras.borrow_mut()[node].depth = depth;
            self.tree.borrow_mut().append(parent, node);
        }
    }

    fn text_before(&self, sibling: usize, text: &str) {
        if self.exceeded.get() || !self.charge_bytes(text.len()) {
            return;
        }
        let mut tree = self.tree.borrow_mut();
        let previous = tree.nodes[sibling].previous;
        if let Some(existing) = tree.text_mut(previous) {
            existing.push_str(text);
            return;
        }
        let parent = tree.nodes[sibling].parent;
        drop(tree);
        let depth = parent.map_or(0, |parent| self.extras.borrow()[parent].depth + 1);
        if depth > self.depth_limit {
            self.exceeded.set(true);
            return;
        }
        let node = self.create(Data::Text(text.to_owned()), None, false);
        if !self.exceeded.get() {
            self.extras.borrow_mut()[node].depth = depth;
            self.tree.borrow_mut().insert_before(sibling, node);
        }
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
        Name(
            self.extras.borrow()[*target]
                .name
                .clone()
                .unwrap_or_else(|| QualName::new(None, Namespace::from(""), LocalName::from(""))),
        )
    }

    fn create_element(
        &self,
        name: QualName,
        attributes: Vec<Attribute>,
        flags: ElementFlags,
    ) -> usize {
        if self.exceeded.get() {
            return DOCUMENT;
        }
        if attributes.len() > self.element_attributes
            || self.total_attributes.get().saturating_add(attributes.len())
                > self.total_attributes_limit
        {
            self.exceeded.set(true);
            return DOCUMENT;
        }
        let mut bytes = name.local.len().saturating_add(name.ns.len());
        for attribute in &attributes {
            let prefix = attribute.name.prefix.as_ref().map_or(0, |p| p.len() + 1);
            bytes = bytes
                .saturating_add(prefix)
                .saturating_add(attribute.name.local.len())
                .saturating_add(attribute.value.len());
        }
        if !self.charge_bytes(bytes) {
            return DOCUMENT;
        }
        self.total_attributes
            .set(self.total_attributes.get() + attributes.len());
        let attributes = attributes
            .iter()
            .map(|attribute| (written(&attribute.name), attribute.value.to_string()))
            .collect();
        let contents = flags
            .template
            .then(|| self.create(Data::DocumentFragment, None, false));
        self.create(
            Data::Element {
                name: name.local.to_string(),
                namespace: Some(name.ns.to_string()),
                attributes,
                contents,
            },
            Some(name),
            flags.mathml_annotation_xml_integration_point,
        )
    }

    fn create_comment(&self, text: StrTendril) -> usize {
        if self.exceeded.get() || !self.charge_bytes(text.len()) {
            return DOCUMENT;
        }
        self.create(Data::Comment(text.to_string()), None, false)
    }

    fn create_pi(&self, target: StrTendril, data: StrTendril) -> usize {
        if self.exceeded.get() || !self.charge_bytes(target.len().saturating_add(data.len())) {
            return DOCUMENT;
        }
        self.create(
            Data::ProcessingInstruction {
                target: target.to_string(),
                data: data.to_string(),
            },
            None,
            false,
        )
    }

    fn append(&self, parent: &usize, child: NodeOrText<usize>) {
        if self.exceeded.get() {
            return;
        }
        match child {
            NodeOrText::AppendNode(node) => {
                let depth = self.extras.borrow()[*parent].depth + 1;
                self.set_depth(node, depth);
                if !self.exceeded.get() {
                    self.tree.borrow_mut().append(*parent, node);
                }
            }
            NodeOrText::AppendText(text) => self.text_into(*parent, &text),
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &usize,
        previous_element: &usize,
        child: NodeOrText<usize>,
    ) {
        if self.exceeded.get() {
            return;
        }
        if self.tree.borrow().nodes[*element].parent.is_some() {
            self.append_before_sibling(element, child);
        } else {
            self.append(previous_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        name: StrTendril,
        _public: StrTendril,
        _system: StrTendril,
    ) {
        if self.exceeded.get() || !self.charge_bytes(name.len()) {
            return;
        }
        if 1 > self.depth_limit {
            self.exceeded.set(true);
            return;
        }
        let doctype = self.create(Data::Doctype(name.to_string()), None, false);
        if !self.exceeded.get() {
            self.extras.borrow_mut()[doctype].depth = 1;
            self.tree.borrow_mut().append(DOCUMENT, doctype);
        }
    }

    fn get_template_contents(&self, target: &usize) -> usize {
        match self.tree.borrow().nodes[*target].data {
            Data::Element {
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
        if self.exceeded.get() {
            return;
        }
        match new_node {
            NodeOrText::AppendNode(node) => {
                let parent = self.tree.borrow().nodes[*sibling].parent;
                if let Some(parent) = parent {
                    let depth = self.extras.borrow()[parent].depth + 1;
                    self.set_depth(node, depth);
                }
                if !self.exceeded.get() {
                    self.tree.borrow_mut().insert_before(*sibling, node);
                }
            }
            NodeOrText::AppendText(text) => self.text_before(*sibling, &text),
        }
    }

    fn add_attrs_if_missing(&self, target: &usize, attributes: Vec<Attribute>) {
        if self.exceeded.get() {
            return;
        }
        let mut tree = self.tree.borrow_mut();
        let Data::Element {
            attributes: existing,
            ..
        } = &mut tree.nodes[*target].data
        else {
            return;
        };
        let mut added_names = self.added_names.borrow_mut();
        let present = added_names
            .entry(*target)
            .or_insert_with(|| existing.iter().map(|(name, _)| name.clone()).collect());
        for attribute in attributes {
            let name = written(&attribute.name);
            if present.insert(name.clone()) {
                if existing.len() >= self.element_attributes
                    || self.total_attributes.get() >= self.total_attributes_limit
                    || !self.charge_bytes(name.len().saturating_add(attribute.value.len()))
                {
                    self.exceeded.set(true);
                    return;
                }
                self.total_attributes.set(self.total_attributes.get() + 1);
                existing.push((name, attribute.value.to_string()));
            }
        }
    }

    fn remove_from_parent(&self, target: &usize) {
        if self.exceeded.get() {
            return;
        }
        self.tree.borrow_mut().detach(*target);
    }

    fn reparent_children(&self, node: &usize, new_parent: &usize) {
        if self.exceeded.get() {
            return;
        }
        let parent_depth = self.extras.borrow()[*new_parent].depth;
        loop {
            let Some(child) = self.tree.borrow().nodes[*node].first_child else {
                return;
            };
            self.set_depth(child, parent_depth + 1);
            if self.exceeded.get() {
                return;
            }
            self.tree.borrow_mut().append(*new_parent, child);
        }
    }

    fn is_mathml_annotation_xml_integration_point(&self, handle: &usize) -> bool {
        self.extras.borrow()[*handle].integration_point
    }

    fn allow_declarative_shadow_roots(&self, _intended_parent: &usize) -> bool {
        false
    }
}
