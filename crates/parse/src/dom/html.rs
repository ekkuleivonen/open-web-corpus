use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use html5ever::interface::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{Attribute, LocalName, Namespace, ParseOpts, QualName, parse_document};

use super::Dom;
use super::rows::rows;
use super::tree::{DOCUMENT, Data, Tree};
use crate::Characters;

pub fn html(characters: &Characters) -> Dom {
    let sink = Sink {
        tree: RefCell::new(Tree::new()),
        extras: RefCell::new(vec![Extra {
            name: None,
            integration_point: false,
        }]),
        added_names: RefCell::new(HashMap::new()),
    };
    let sink = parse_document(sink, ParseOpts::default()).one(characters.text.as_str());
    rows(&sink.tree.into_inner(), characters.character_set)
}

struct Extra {
    name: Option<QualName>,
    integration_point: bool,
}

struct Sink {
    tree: RefCell<Tree>,
    extras: RefCell<Vec<Extra>>,
    added_names: RefCell<HashMap<usize, HashSet<String>>>,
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
    fn create(&self, data: Data, name: Option<QualName>, integration_point: bool) -> usize {
        let node = self.tree.borrow_mut().create(data);
        self.extras.borrow_mut().push(Extra {
            name,
            integration_point,
        });
        node
    }

    fn text_into(&self, parent: usize, text: &str) {
        let mut tree = self.tree.borrow_mut();
        let last = tree.nodes[parent].last_child;
        if let Some(existing) = tree.text_mut(last) {
            existing.push_str(text);
            return;
        }
        drop(tree);
        let node = self.create(Data::Text(text.to_owned()), None, false);
        self.tree.borrow_mut().append(parent, node);
    }

    fn text_before(&self, sibling: usize, text: &str) {
        let mut tree = self.tree.borrow_mut();
        let previous = tree.nodes[sibling].previous;
        if let Some(existing) = tree.text_mut(previous) {
            existing.push_str(text);
            return;
        }
        drop(tree);
        let node = self.create(Data::Text(text.to_owned()), None, false);
        self.tree.borrow_mut().insert_before(sibling, node);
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
        self.create(Data::Comment(text.to_string()), None, false)
    }

    fn create_pi(&self, target: StrTendril, data: StrTendril) -> usize {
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
        name: StrTendril,
        _public: StrTendril,
        _system: StrTendril,
    ) {
        let doctype = self.create(Data::Doctype(name.to_string()), None, false);
        self.tree.borrow_mut().append(DOCUMENT, doctype);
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
        match new_node {
            NodeOrText::AppendNode(node) => self.tree.borrow_mut().insert_before(*sibling, node),
            NodeOrText::AppendText(text) => self.text_before(*sibling, &text),
        }
    }

    fn add_attrs_if_missing(&self, target: &usize, attributes: Vec<Attribute>) {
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
                existing.push((name, attribute.value.to_string()));
            }
        }
    }

    fn remove_from_parent(&self, target: &usize) {
        self.tree.borrow_mut().detach(*target);
    }

    fn reparent_children(&self, node: &usize, new_parent: &usize) {
        loop {
            let Some(child) = self.tree.borrow().nodes[*node].first_child else {
                return;
            };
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
