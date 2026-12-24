use std::fmt;
use std::mem::size_of;

use cssparser::ToCss;
use datafusion::arrow::array::{Array, ArrayRef, AsArray, Int64Array, MapArray, StringArray};
use datafusion::arrow::datatypes::Int64Type;
use precomputed_hash::PrecomputedHash;
use selectors::attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint};
use selectors::bloom::BloomFilter;
use selectors::matching::{
    ElementSelectorFlags, MatchingContext, MatchingForInvalidation, MatchingMode,
    NeedsSelectorFlags, QuirksMode, SelectorCaches, matches_selector,
};
use selectors::parser::{
    NonTSPseudoClass, ParseRelative, Parser, PseudoElement, SelectorImpl, SelectorList,
    SelectorParseErrorKind,
};
use selectors::{Element, OpaqueElement};

const XHTML: &str = "http://www.w3.org/1999/xhtml";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Text(String);

impl From<&str> for Text {
    fn from(value: &str) -> Text {
        Text(value.to_owned())
    }
}

impl AsRef<str> for Text {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl ToCss for Text {
    fn to_css<W: fmt::Write>(&self, dest: &mut W) -> fmt::Result {
        cssparser::serialize_string(&self.0, dest)
    }
}

impl PrecomputedHash for Text {
    fn precomputed_hash(&self) -> u32 {
        self.0.bytes().fold(5381, |hash: u32, byte| {
            hash.wrapping_mul(33) ^ u32::from(byte)
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Unsupported {}

impl ToCss for Unsupported {
    fn to_css<W: fmt::Write>(&self, _dest: &mut W) -> fmt::Result {
        match *self {}
    }
}

impl NonTSPseudoClass for Unsupported {
    fn is_active_or_hover(&self) -> bool {
        match *self {}
    }

    fn is_user_action_state(&self) -> bool {
        match *self {}
    }
}

impl PseudoElement for Unsupported {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Saved;

impl SelectorImpl for Saved {
    type ExtraMatchingData<'a> = ();
    type AttrValue = Text;
    type Identifier = Text;
    type LocalName = Text;
    type NamespaceUrl = Text;
    type NamespacePrefix = Text;
    type BorrowedNamespaceUrl = Text;
    type BorrowedLocalName = Text;
    type NonTSPseudoClass = Unsupported;
    type PseudoElement = Unsupported;
}

struct Rules;

impl Parser<'_> for Rules {
    type Impl = Saved;
    type Error = SelectorParseErrorKind;

    fn parse_nth_child_of(&self) -> bool {
        true
    }

    fn parse_is_and_where(&self) -> bool {
        true
    }

    fn parse_has(&self) -> bool {
        true
    }

    fn allow_forgiving_selectors(&self) -> bool {
        false
    }
}

pub(crate) type Selector = SelectorList<Saved>;

pub(crate) fn selector(text: &str) -> Result<Selector, String> {
    use cssparser::ParseErrorKind::Custom;
    let mut parser = cssparser::Parser::new(text);
    SelectorList::parse(&Rules, &mut parser, ParseRelative::No).map_err(|error| {
        let reason = match error.kind {
            Custom(SelectorParseErrorKind::EmptySelector) => "it is empty or has an empty part",
            Custom(SelectorParseErrorKind::DanglingCombinator) => {
                "it ends where another part is expected"
            }
            Custom(SelectorParseErrorKind::UnsupportedPseudoClassOrElement) => {
                "saved pages have no such state or generated part, as in :hover or ::before"
            }
            Custom(SelectorParseErrorKind::ExpectedNamespace) => {
                "it uses a namespace prefix, which SQL cannot declare"
            }
            _ => "it is not valid CSS",
        };
        format!("css cannot use the selector '{text}': {reason}")
    })
}

pub(crate) fn no_format(capture_id: &str) -> String {
    format!(
        "the index has no capture row for the page {capture_id}, so css cannot tell HTML from XML"
    )
}

#[derive(Debug, Default)]
struct Node {
    index: i64,
    name: Text,
    namespace: Text,
    attributes: Vec<(String, String)>,
    parent: Option<usize>,
    previous: Option<usize>,
    next: Option<usize>,
    first_child: Option<usize>,
    last_child: Option<usize>,
    has_text: bool,
}

pub(crate) struct Page {
    xml: bool,
    nodes: i64,
    elements: Vec<Node>,
    open: Vec<(i64, Option<usize>)>,
    skip_to: i64,
    text_bytes: usize,
}

const CHECK_EVERY: usize = 1024;

impl Page {
    pub fn new(xml: bool) -> Page {
        Page {
            xml,
            nodes: 0,
            elements: Vec::new(),
            open: Vec::new(),
            skip_to: -1,
            text_bytes: 0,
        }
    }

    pub fn bytes(&self) -> usize {
        self.elements.capacity() * size_of::<Node>() + self.text_bytes
    }

    pub fn add(&mut self, rows: &NodeRows, row: usize) {
        let index = rows.node_index.value(row);
        self.nodes = index + 1;
        if index <= self.skip_to {
            return;
        }
        let end = rows.subtree_end_index.value(row);
        while self.open.last().is_some_and(|(end, _)| *end < index) {
            self.open.pop();
        }
        let parent = self.open.last().and_then(|(_, element)| *element);
        match rows.kind.value(row) {
            "document" => self.open.push((end, None)),
            "document_fragment" => self.skip_to = end,
            "element" => {
                let element = self.elements.len();
                let previous = parent.and_then(|parent| self.elements[parent].last_child);
                if let Some(previous) = previous {
                    self.elements[previous].next = Some(element);
                }
                if let Some(parent) = parent {
                    let parent = &mut self.elements[parent];
                    parent.first_child.get_or_insert(element);
                    parent.last_child = Some(element);
                }
                let attributes = rows.attributes_of(row);
                let (name, namespace) = (present(&rows.name, row), present(&rows.namespace, row));
                self.text_bytes += name.len() + namespace.len();
                self.text_bytes += attributes.capacity() * size_of::<(String, String)>();
                for (name, value) in &attributes {
                    self.text_bytes += name.len() + value.len();
                }
                self.elements.push(Node {
                    index,
                    name: Text::from(name),
                    namespace: Text::from(namespace),
                    attributes,
                    parent,
                    previous,
                    ..Node::default()
                });
                self.open.push((end, Some(element)));
            }
            "text" | "cdata" if !present(&rows.value, row).is_empty() => {
                if let Some(parent) = parent {
                    self.elements[parent].has_text = true;
                }
            }
            _ => {}
        }
    }

    pub fn finish(&mut self) {
        self.open = Vec::new();
        self.elements.shrink_to_fit();
    }

    pub fn matching(&self) -> Matching<'_> {
        Matching {
            page: self,
            caches: SelectorCaches::default(),
        }
    }

    pub fn matches(&self, selector: &Selector, stop: &dyn Fn() -> bool) -> Vec<i64> {
        let mut matching = self.matching();
        let mut found = Vec::new();
        for (at, node) in self.elements.iter().enumerate() {
            if at.is_multiple_of(CHECK_EVERY) && stop() {
                break;
            }
            if matching.element(at, selector) {
                found.push(node.index);
            }
        }
        found
    }
}

pub(crate) struct Matching<'a> {
    page: &'a Page,
    caches: SelectorCaches,
}

impl Matching<'_> {
    pub fn node(&mut self, index: i64, selector: &Selector) -> Option<bool> {
        if !(0..self.page.nodes).contains(&index) {
            return None;
        }
        let elements = &self.page.elements;
        let at = elements.binary_search_by_key(&index, |node| node.index);
        Some(at.is_ok_and(|at| self.element(at, selector)))
    }

    fn element(&mut self, at: usize, selector: &Selector) -> bool {
        let mut context = MatchingContext::new(
            MatchingMode::Normal,
            None,
            &mut self.caches,
            QuirksMode::NoQuirks,
            NeedsSelectorFlags::No,
            MatchingForInvalidation::No,
        );
        let page = self.page;
        let mut any = selector.slice().iter();
        any.any(|one| matches_selector(one, 0, None, At { page, at }, &mut context))
    }
}

fn present(values: &StringArray, row: usize) -> &str {
    if values.is_valid(row) {
        values.value(row)
    } else {
        ""
    }
}

pub(crate) struct NodeRows {
    pub node_index: Int64Array,
    subtree_end_index: Int64Array,
    kind: StringArray,
    name: StringArray,
    namespace: StringArray,
    value: StringArray,
    attributes: MapArray,
}

impl NodeRows {
    pub const COLUMNS: [&'static str; 7] = [
        "node_index",
        "subtree_end_index",
        "kind",
        "name",
        "namespace",
        "value",
        "attributes",
    ];

    pub fn new(columns: &[ArrayRef]) -> Option<NodeRows> {
        let [
            node_index,
            subtree_end_index,
            kind,
            name,
            namespace,
            value,
            attributes,
            ..,
        ] = columns
        else {
            return None;
        };
        let integers = |column: &ArrayRef| {
            let integers = column.as_primitive_opt::<Int64Type>()?;
            (integers.null_count() == 0).then(|| integers.clone())
        };
        let texts = |column: &ArrayRef| column.as_string_opt::<i32>().cloned();
        let attributes = attributes.as_map_opt()?.clone();
        attributes.keys().as_string_opt::<i32>()?;
        attributes.values().as_string_opt::<i32>()?;
        Some(NodeRows {
            node_index: integers(node_index)?,
            subtree_end_index: integers(subtree_end_index)?,
            kind: texts(kind).filter(|kind| kind.null_count() == 0)?,
            name: texts(name)?,
            namespace: texts(namespace)?,
            value: texts(value)?,
            attributes,
        })
    }

    pub fn bytes(&self) -> usize {
        let used = |texts: &StringArray, from: usize, to: usize| {
            let offsets = texts.value_offsets();
            (offsets[to] - offsets[from]) as usize
        };
        let rows = self.node_index.len();
        let offsets = self.attributes.value_offsets();
        let (from, to) = (offsets[0] as usize, offsets[rows] as usize);
        rows * size_of::<Node>()
            + (to - from) * size_of::<(String, String)>()
            + used(&self.name, 0, rows)
            + used(&self.namespace, 0, rows)
            + used(self.attributes.keys().as_string(), from, to)
            + used(self.attributes.values().as_string(), from, to)
    }

    fn attributes_of(&self, row: usize) -> Vec<(String, String)> {
        if self.attributes.is_null(row) {
            return Vec::new();
        }
        let names = self.attributes.keys().as_string::<i32>();
        let values = self.attributes.values().as_string::<i32>();
        let offsets = self.attributes.value_offsets();
        (offsets[row] as usize..offsets[row + 1] as usize)
            .map(|at| (names.value(at).to_owned(), present(values, at).to_owned()))
            .collect()
    }
}

#[derive(Clone, Copy)]
struct At<'a> {
    page: &'a Page,
    at: usize,
}

impl<'a> At<'a> {
    fn node(&self) -> &'a Node {
        &self.page.elements[self.at]
    }

    fn other(&self, at: Option<usize>) -> Option<Self> {
        at.map(|at| At {
            page: self.page,
            at,
        })
    }

    fn local_in_a_namespace(&self, name: &'a str) -> Option<&'a str> {
        let foreign = self.node().namespace.0 != XHTML;
        if name == "xmlns" {
            return (self.page.xml || foreign).then_some(name);
        }
        let (prefix, local) = name.split_once(':')?;
        let has_one = self.page.xml
            || foreign
                && match prefix {
                    "xlink" => [
                        "actuate", "arcrole", "href", "role", "show", "title", "type",
                    ]
                    .contains(&local),
                    "xml" => ["lang", "space"].contains(&local),
                    "xmlns" => local == "xlink",
                    _ => false,
                };
        has_one.then_some(local)
    }

    fn attribute(&self, name: &str) -> Option<&'a str> {
        let attributes = &self.node().attributes;
        attributes
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, value)| value.as_str())
    }
}

impl fmt::Debug for At<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:?}", self.node())
    }
}

impl Element for At<'_> {
    type Impl = Saved;

    fn opaque(&self) -> OpaqueElement {
        OpaqueElement::new(self.node())
    }

    fn parent_element(&self) -> Option<Self> {
        self.other(self.node().parent)
    }

    fn parent_node_is_shadow_root(&self) -> bool {
        false
    }

    fn containing_shadow_host(&self) -> Option<Self> {
        None
    }

    fn is_pseudo_element(&self) -> bool {
        false
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        self.other(self.node().previous)
    }

    fn next_sibling_element(&self) -> Option<Self> {
        self.other(self.node().next)
    }

    fn first_element_child(&self) -> Option<Self> {
        self.other(self.node().first_child)
    }

    fn is_html_element_in_html_document(&self) -> bool {
        !self.page.xml && self.node().namespace.0 == XHTML
    }

    fn has_local_name(&self, name: &Text) -> bool {
        self.node().name == *name
    }

    fn has_namespace(&self, namespace: &Text) -> bool {
        self.node().namespace == *namespace
    }

    fn is_same_type(&self, other: &Self) -> bool {
        let (one, other) = (self.node(), other.node());
        one.name == other.name && one.namespace == other.namespace
    }

    fn attr_matches(
        &self,
        namespace: &NamespaceConstraint<&Text>,
        name: &Text,
        operation: &AttrSelectorOperation<&Text>,
    ) -> bool {
        let any = matches!(namespace, NamespaceConstraint::Any);
        self.node().attributes.iter().any(|(known, value)| {
            let same = match self.local_in_a_namespace(known) {
                Some(local) => any && local == name.0,
                None => *known == name.0,
            };
            same && operation.eval_str(value)
        })
    }

    fn match_non_ts_pseudo_class(
        &self,
        class: &Unsupported,
        _context: &mut MatchingContext<Saved>,
    ) -> bool {
        match *class {}
    }

    fn match_pseudo_element(
        &self,
        element: &Unsupported,
        _context: &mut MatchingContext<Saved>,
    ) -> bool {
        match *element {}
    }

    fn apply_selector_flags(&self, _flags: ElementSelectorFlags) {}

    fn is_link(&self) -> bool {
        false
    }

    fn is_html_slot_element(&self) -> bool {
        false
    }

    fn has_id(&self, id: &Text, case: CaseSensitivity) -> bool {
        self.attribute("id")
            .is_some_and(|value| case.eq(value.as_bytes(), id.0.as_bytes()))
    }

    fn has_class(&self, name: &Text, case: CaseSensitivity) -> bool {
        self.attribute("class").is_some_and(|value| {
            value
                .split_ascii_whitespace()
                .any(|class| case.eq(class.as_bytes(), name.0.as_bytes()))
        })
    }

    fn has_custom_state(&self, _name: &Text) -> bool {
        false
    }

    fn imported_part(&self, _name: &Text) -> Option<Text> {
        None
    }

    fn is_part(&self, _name: &Text) -> bool {
        false
    }

    fn is_empty(&self) -> bool {
        self.node().first_child.is_none() && !self.node().has_text
    }

    fn is_root(&self) -> bool {
        self.node().parent.is_none()
    }

    fn add_element_unique_hashes(&self, _filter: &mut BloomFilter) -> bool {
        false
    }
}
