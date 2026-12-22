use super::tree::{DOCUMENT, Data, Tree};
use super::{Dom, Node, NodeKind};
use encoding_rs::Encoding;

struct Frame {
    row: usize,
    fragment: Option<usize>,
    next: Option<usize>,
    children: usize,
}

pub(super) fn rows(mut tree: Tree, character_set: &'static Encoding) -> Dom {
    let (root, fragment) = row(
        std::mem::replace(&mut tree.nodes[DOCUMENT].data, Data::Document),
        None,
        0,
        0,
    );
    let mut nodes = Vec::with_capacity(tree.nodes.len());
    nodes.push(root);
    let mut frames = vec![Frame {
        row: 0,
        fragment,
        next: tree.nodes[DOCUMENT].first_child,
        children: 0,
    }];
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
        let data = std::mem::replace(&mut tree.nodes[child].data, Data::Document);
        let (node, fragment) = row(data, Some(parent), sibling_index, depth);
        let index = nodes.len();
        let has_children = node.kind.has_children();
        nodes.push(Node {
            node_index: index,
            subtree_end_index: index,
            ..node
        });
        if has_children {
            frames.push(Frame {
                row: index,
                fragment,
                next: tree.nodes[child].first_child,
                children: 0,
            });
        }
    }
    drop(tree);
    text(nodes, character_set)
}

fn row(
    data: Data,
    parent_index: Option<usize>,
    sibling_index: usize,
    depth: usize,
) -> (Node, Option<usize>) {
    let (kind, name, namespace, value, attributes, contents) = match data {
        Data::Document => (NodeKind::Document, None, None, None, None, None),
        Data::Doctype(name) => (NodeKind::Doctype, Some(name), None, None, None, None),
        Data::Element {
            name,
            namespace,
            mut attributes,
            contents,
        } => {
            attributes.sort();
            (
                NodeKind::Element,
                Some(name),
                namespace,
                None,
                Some(attributes),
                contents,
            )
        }
        Data::Text(value) => (NodeKind::Text, None, None, Some(value), None, None),
        Data::Cdata(value) => (NodeKind::Cdata, None, None, Some(value), None, None),
        Data::Comment(value) => (NodeKind::Comment, None, None, Some(value), None, None),
        Data::ProcessingInstruction { target, data } => (
            NodeKind::ProcessingInstruction,
            Some(target),
            None,
            Some(data),
            None,
            None,
        ),
        Data::DocumentFragment => (NodeKind::DocumentFragment, None, None, None, None, None),
    };
    (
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
        },
        contents,
    )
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

fn text(mut nodes: Vec<Node>, character_set: &'static Encoding) -> Dom {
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
            nodes[index].text_direct = Some(text_direct(&nodes, index));
        }
    }
    Dom {
        text,
        nodes,
        character_set,
        byte_ranges,
    }
}

fn text_direct(nodes: &[Node], parent: usize) -> String {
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
    let mut direct = String::with_capacity(length);
    for (space, value) in pieces {
        if space {
            direct.push(' ');
        }
        direct.push_str(value);
    }
    direct
}
