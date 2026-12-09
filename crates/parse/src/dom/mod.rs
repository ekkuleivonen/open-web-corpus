mod html;
mod rows;
mod tree;
mod xml;

#[cfg(test)]
mod tests;

pub use html::html;
pub use xml::xml;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dom {
    pub text: String,
    pub nodes: Vec<Node>,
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
}
