use std::borrow::Cow;

use encoding_rs::Encoding;
use minicbor::{Decode, Encode};

mod html;
mod rows;
mod tree;
mod xml;

#[cfg(test)]
mod tests;

pub use html::html;
pub use xml::xml;

pub(crate) const XHTML: &str = "http://www.w3.org/1999/xhtml";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum NodeKind {
    #[n(0)]
    Document,
    #[n(1)]
    Doctype,
    #[n(2)]
    Element,
    #[n(3)]
    Text,
    #[n(4)]
    Cdata,
    #[n(5)]
    Comment,
    #[n(6)]
    ProcessingInstruction,
    #[n(7)]
    DocumentFragment,
}

impl NodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NodeKind::Document => "document",
            NodeKind::Doctype => "doctype",
            NodeKind::Element => "element",
            NodeKind::Text => "text",
            NodeKind::Cdata => "cdata",
            NodeKind::Comment => "comment",
            NodeKind::ProcessingInstruction => "processing_instruction",
            NodeKind::DocumentFragment => "document_fragment",
        }
    }

    pub fn has_children(self) -> bool {
        matches!(
            self,
            NodeKind::Document | NodeKind::Element | NodeKind::DocumentFragment
        )
    }

    pub fn is_piece_of_text(self) -> bool {
        matches!(self, NodeKind::Text | NodeKind::Cdata)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Node {
    #[n(0)]
    pub node_index: usize,
    #[n(1)]
    pub parent_index: Option<usize>,
    #[n(2)]
    pub subtree_end_index: usize,
    #[n(3)]
    pub sibling_index: usize,
    #[n(4)]
    pub depth: usize,
    #[n(5)]
    pub kind: NodeKind,
    #[n(6)]
    pub name: Option<String>,
    #[n(7)]
    pub namespace: Option<String>,
    #[n(8)]
    pub value: Option<String>,
    #[n(9)]
    pub attributes: Option<Vec<(String, String)>>,
    #[n(10)]
    pub text_direct: Option<String>,
    #[n(11)]
    pub text_start: usize,
    #[n(12)]
    pub text_end: usize,
}

impl Node {
    pub(crate) fn is_element(&self, namespace: &str, name: &str) -> bool {
        self.kind == NodeKind::Element
            && self.namespace.as_deref() == Some(namespace)
            && self.name.as_deref() == Some(name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Dom {
    #[n(0)]
    pub text: String,
    #[n(1)]
    pub nodes: Vec<Node>,
    #[cbor(n(2), with = "crate::wire::character_set")]
    pub character_set: &'static Encoding,
    #[n(3)]
    byte_ranges: Vec<(usize, usize)>,
}

impl Dom {
    pub fn text_of(&self, node_index: usize) -> &str {
        let (start, end) = self.byte_ranges[node_index];
        &self.text[start..end]
    }

    pub(crate) fn byte_range(&self, node_index: usize) -> (usize, usize) {
        self.byte_ranges[node_index]
    }

    pub(crate) fn own_text(&self, node_index: usize) -> Cow<'_, str> {
        let last = self.nodes[node_index].subtree_end_index;
        let mut pieces = Vec::new();
        let mut child = node_index + 1;
        while child <= last {
            let node = &self.nodes[child];
            if node.kind.is_piece_of_text() {
                pieces.push(node.value.as_deref().unwrap_or_default());
            }
            child = node.subtree_end_index + 1;
        }
        match pieces.as_slice() {
            [] => Cow::Borrowed(""),
            [only] => Cow::Borrowed(only),
            _ => Cow::Owned(pieces.concat()),
        }
    }
}
