mod html;
mod rows;
mod tree;
mod xml;

#[cfg(test)]
mod tests;

pub use html::html;
pub use xml::xml;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Document,
    Doctype,
    Element,
    Text,
    Cdata,
    Comment,
    ProcessingInstruction,
    DocumentFragment,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Document => "document",
            Kind::Doctype => "doctype",
            Kind::Element => "element",
            Kind::Text => "text",
            Kind::Cdata => "cdata",
            Kind::Comment => "comment",
            Kind::ProcessingInstruction => "processing_instruction",
            Kind::DocumentFragment => "document_fragment",
        }
    }

    pub fn has_children(self) -> bool {
        matches!(
            self,
            Kind::Document | Kind::Element | Kind::DocumentFragment
        )
    }

    pub fn is_piece_of_text(self) -> bool {
        matches!(self, Kind::Text | Kind::Cdata)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub node_index: usize,
    pub parent_index: Option<usize>,
    pub subtree_end_index: usize,
    pub sibling_index: usize,
    pub depth: usize,
    pub kind: Kind,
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
}
