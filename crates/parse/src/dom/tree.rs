pub(super) enum Data {
    Document,
    Doctype(String),
    Element {
        name: String,
        namespace: Option<String>,
        attributes: Vec<(String, String)>,
        contents: Option<usize>,
    },
    Text(String),
    Cdata(String),
    Comment(String),
    ProcessingInstruction {
        target: String,
        data: String,
    },
    DocumentFragment,
}

pub(super) struct TreeNode {
    pub data: Data,
    pub parent: Option<usize>,
    pub first_child: Option<usize>,
    pub last_child: Option<usize>,
    pub previous: Option<usize>,
    pub next: Option<usize>,
}

pub(super) struct Tree {
    pub nodes: Vec<TreeNode>,
}

pub(super) const DOCUMENT: usize = 0;

impl Tree {
    pub fn new() -> Tree {
        let mut tree = Tree { nodes: Vec::new() };
        tree.create(Data::Document);
        tree
    }

    pub fn create(&mut self, data: Data) -> usize {
        self.nodes.push(TreeNode {
            data,
            parent: None,
            first_child: None,
            last_child: None,
            previous: None,
            next: None,
        });
        self.nodes.len() - 1
    }

    pub fn detach(&mut self, node: usize) {
        let TreeNode {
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

    pub fn append(&mut self, parent: usize, child: usize) {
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

    pub fn insert_before(&mut self, sibling: usize, child: usize) {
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

    pub fn text_mut(&mut self, node: Option<usize>) -> Option<&mut String> {
        match &mut self.nodes[node?].data {
            Data::Text(text) => Some(text),
            _ => None,
        }
    }
}
