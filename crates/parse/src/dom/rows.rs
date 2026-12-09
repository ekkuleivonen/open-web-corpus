use super::tree::{DOCUMENT, Data, Tree};
use super::{Dom, Node, NodeKind};
use crate::Limits;
use encoding_rs::Encoding;

struct Budget {
    left: usize,
}

impl Budget {
    fn take(&mut self, bytes: usize) -> Option<()> {
        self.left = self.left.checked_sub(bytes)?;
        Some(())
    }
}

struct Frame {
    row: usize,
    fragment: Option<usize>,
    next: Option<usize>,
    children: usize,
}

fn frame(tree: &Tree, node: usize, row: usize) -> Frame {
    let fragment = match tree.nodes[node].data {
        Data::Element { contents, .. } => contents,
        _ => None,
    };
    Frame {
        row,
        fragment,
        next: tree.nodes[node].first_child,
        children: 0,
    }
}

pub(super) fn rows(tree: &Tree, character_set: &'static Encoding, limits: &Limits) -> Option<Dom> {
    if limits.rows == 0 {
        return None;
    }
    let mut budget = Budget {
        left: limits.text_bytes,
    };
    let mut nodes = vec![row(&tree.nodes[DOCUMENT].data, None, 0, 0)];
    let mut frames = vec![frame(tree, DOCUMENT, 0)];
    while let Some(top) = frames.last_mut() {
        let child = match (top.fragment.take(), top.next) {
            (Some(fragment), _) => fragment,
            (None, Some(next)) => {
                top.next = tree.nodes[next].next;
                next
            }
            (None, None) => {
                nodes[top.row].subtree_end_index = nodes.len() - 1;
                frames.pop();
                continue;
            }
        };
        let parent = top.row;
        let sibling_index = top.children;
        top.children += 1;
        let depth = nodes[parent].depth + 1;
        if nodes.len() >= limits.rows || depth > limits.depth {
            return None;
        }
        budget.take(held(&tree.nodes[child].data))?;
        let node = row(&tree.nodes[child].data, Some(parent), sibling_index, depth);
        let index = nodes.len();
        let has_children = node.kind.has_children();
        nodes.push(Node {
            node_index: index,
            subtree_end_index: index,
            ..node
        });
        if has_children {
            frames.push(frame(tree, child, index));
        }
    }
    text(nodes, character_set, &mut budget)
}

fn held(data: &Data) -> usize {
    match data {
        Data::Document | Data::DocumentFragment => 0,
        Data::Doctype(text) | Data::Text(text) | Data::Cdata(text) | Data::Comment(text) => {
            text.len()
        }
        Data::Element {
            name,
            namespace,
            attributes,
            ..
        } => {
            name.len()
                + namespace.as_ref().map_or(0, String::len)
                + attributes
                    .iter()
                    .map(|(name, value)| name.len() + value.len())
                    .sum::<usize>()
        }
        Data::ProcessingInstruction { target, data } => target.len() + data.len(),
    }
}

fn row(data: &Data, parent_index: Option<usize>, sibling_index: usize, depth: usize) -> Node {
    let (kind, name, namespace, value, attributes) = match data {
        Data::Document => (NodeKind::Document, None, None, None, None),
        Data::Doctype(name) => (NodeKind::Doctype, Some(name.clone()), None, None, None),
        Data::Element {
            name,
            namespace,
            attributes,
            ..
        } => {
            let mut attributes = attributes.clone();
            attributes.sort();
            (
                NodeKind::Element,
                Some(name.clone()),
                namespace.clone(),
                None,
                Some(attributes),
            )
        }
        Data::Text(value) => (NodeKind::Text, None, None, Some(value.clone()), None),
        Data::Cdata(value) => (NodeKind::Cdata, None, None, Some(value.clone()), None),
        Data::Comment(value) => (NodeKind::Comment, None, None, Some(value.clone()), None),
        Data::ProcessingInstruction { target, data } => (
            NodeKind::ProcessingInstruction,
            Some(target.clone()),
            None,
            Some(data.clone()),
            None,
        ),
        Data::DocumentFragment => (NodeKind::DocumentFragment, None, None, None, None),
    };
    Node {
        node_index: 0,
        parent_index,
        subtree_end_index: 0,
        sibling_index,
        depth,
        kind,
        name,
        namespace,
        value,
        attributes,
        text_direct: None,
        text_start: 0,
        text_end: 0,
    }
}

fn is_piece(node: &Node) -> bool {
    node.kind.is_piece_of_text() && node.value.as_ref().is_some_and(|value| !value.is_empty())
}

fn breaks_a_join(node: &Node) -> bool {
    !node.kind.is_piece_of_text()
}

struct Open {
    node: usize,
    pieces_before: usize,
}

fn text(
    mut nodes: Vec<Node>,
    character_set: &'static Encoding,
    budget: &mut Budget,
) -> Option<Dom> {
    let mut text = String::new();
    let mut characters = 0;
    let mut piece_starts: Vec<(usize, usize)> = Vec::new();
    let mut joins_to: Option<usize> = None;
    let mut byte_ranges = vec![(0, 0); nodes.len()];
    let mut open: Vec<Open> = Vec::new();
    for index in 0..=nodes.len() {
        while let Some(top) = open.last()
            && (index == nodes.len() || nodes[top.node].subtree_end_index < index)
        {
            let node = top.node;
            let start = piece_starts
                .get(top.pieces_before)
                .copied()
                .unwrap_or((characters, text.len()));
            nodes[node].text_start = start.0;
            nodes[node].text_end = characters;
            byte_ranges[node] = (start.1, text.len());
            open.pop();
        }
        let Some(node) = nodes.get(index) else {
            break;
        };
        open.push(Open {
            node: index,
            pieces_before: piece_starts.len(),
        });
        if is_piece(node) {
            let value = node.value.as_deref().unwrap_or_default();
            let space = !piece_starts.is_empty() && joins_to != node.parent_index;
            budget.take(usize::from(space) + value.len())?;
            if space {
                text.push(' ');
                characters += 1;
            }
            piece_starts.push((characters, text.len()));
            text.push_str(value);
            characters += value.chars().count();
            joins_to = node.parent_index;
        } else if breaks_a_join(node) {
            joins_to = None;
        }
    }
    for index in 0..nodes.len() {
        if nodes[index].kind.has_children() {
            nodes[index].text_direct = Some(text_direct(&nodes, index, budget)?);
        }
    }
    Some(Dom {
        text,
        nodes,
        character_set,
        byte_ranges,
    })
}

fn text_direct(nodes: &[Node], parent: usize, budget: &mut Budget) -> Option<String> {
    let mut pieces: Vec<(bool, &str)> = Vec::new();
    let mut joins = false;
    let mut child = parent + 1;
    while child <= nodes[parent].subtree_end_index {
        let node = &nodes[child];
        if is_piece(node) {
            let value = node.value.as_deref().unwrap_or_default();
            pieces.push((!pieces.is_empty() && !joins, value));
            joins = true;
        } else if breaks_a_join(node) {
            joins = false;
        }
        child = node.subtree_end_index + 1;
    }
    let length = pieces
        .iter()
        .map(|(space, value)| usize::from(*space) + value.len())
        .sum();
    budget.take(length)?;
    let mut direct = String::with_capacity(length);
    for (space, value) in pieces {
        if space {
            direct.push(' ');
        }
        direct.push_str(value);
    }
    Some(direct)
}
