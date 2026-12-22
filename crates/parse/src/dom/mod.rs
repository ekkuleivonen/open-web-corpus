use std::borrow::Cow;

use encoding_rs::Encoding;

mod html;
mod rows;
mod tree;
mod xml;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use html::html;
pub(crate) use html::html_with_limits;
#[cfg(test)]
pub(crate) use xml::xml;
pub(crate) use xml::xml_with_limits;

pub(crate) const XHTML: &str = "http://www.w3.org/1999/xhtml";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Document,
    Doctype,
    Element,
    Text,
    Cdata,
    Comment,
    ProcessingInstruction,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub node_index: usize,
    pub parent_index: Option<usize>,
    pub subtree_end_index: usize,
    pub sibling_index: usize,
    pub depth: usize,
    pub kind: NodeKind,
    pub name: Option<String>,
    pub namespace: Option<String>,
    pub value: Option<String>,
    pub attributes: Option<Vec<(String, String)>>,
    pub text_direct: Option<String>,
    pub text_start: usize,
    pub text_end: usize,
}

impl Node {
    pub(crate) fn is_element(&self, namespace: &str, name: &str) -> bool {
        self.kind == NodeKind::Element
            && self.namespace.as_deref() == Some(namespace)
            && self.name.as_deref() == Some(name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dom {
    pub text: String,
    pub nodes: Vec<Node>,
    pub character_set: &'static Encoding,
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
