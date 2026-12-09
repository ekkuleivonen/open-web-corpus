#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use std::sync::OnceLock;

use html5ever::tendril::TendrilSink;
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use owc_parse::{Characters, Dom, Format, Limits, NodeKind, characters, dom};
use saved_responses::saved_responses;

const NO_LIMITS: Limits = Limits {
    rows: usize::MAX,
    text_bytes: usize::MAX,
    json_rows: usize::MAX,
    json_text_bytes: usize::MAX,
    depth: usize::MAX,
    attributes_or_cells: usize::MAX,
    csv_cells: usize::MAX,
};

const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";

struct Page {
    id: String,
    format: Format,
    characters: Characters,
    dom: Option<Dom>,
}

fn pages() -> &'static [Page] {
    static PAGES: OnceLock<Vec<Page>> = OnceLock::new();
    PAGES.get_or_init(|| {
        saved_responses()
            .iter()
            .filter(|saved| saved.is_text())
            .filter_map(|saved| {
                let format = saved.format();
                let characters = characters(&saved.body, format, saved.content_type.as_deref());
                let dom = match format {
                    Format::Html => dom::html(&characters, &NO_LIMITS),
                    Format::Xml => dom::xml(&characters, &NO_LIMITS),
                    _ => return None,
                };
                Some(Page {
                    id: saved.id.clone(),
                    format,
                    characters,
                    dom,
                })
            })
            .collect()
    })
}

fn html_pages() -> impl Iterator<Item = &'static Page> {
    pages().iter().filter(|page| page.format == Format::Html)
}

fn xml_pages() -> impl Iterator<Item = &'static Page> {
    pages().iter().filter(|page| page.format == Format::Xml)
}

#[derive(Debug, PartialEq, Eq)]
struct Kept {
    depth: usize,
    kind: &'static str,
    name: Option<String>,
    namespace: Option<String>,
    value: Option<String>,
    attributes: Option<Vec<(String, String)>>,
}

fn kept_from_rows(dom: &Dom) -> Vec<Kept> {
    dom.nodes
        .iter()
        .map(|node| Kept {
            depth: node.depth,
            kind: node.kind.as_str(),
            name: node.name.clone(),
            namespace: node.namespace.clone(),
            value: node.value.clone(),
            attributes: node.attributes.clone(),
        })
        .collect()
}

fn kept_from_rcdom(document: &Handle) -> Vec<Kept> {
    let mut kept = Vec::new();
    let mut stack: Vec<(Handle, usize)> = vec![(document.clone(), 0)];
    while let Some((node, depth)) = stack.pop() {
        let mut children: Vec<Handle> = Vec::new();
        let entry = match &node.data {
            NodeData::Document => Kept {
                depth,
                kind: "document",
                name: None,
                namespace: None,
                value: None,
                attributes: None,
            },
            NodeData::Doctype { name, .. } => Kept {
                depth,
                kind: "doctype",
                name: Some(name.to_string()),
                namespace: None,
                value: None,
                attributes: None,
            },
            NodeData::Text { contents } => Kept {
                depth,
                kind: "text",
                name: None,
                namespace: None,
                value: Some(contents.borrow().to_string()),
                attributes: None,
            },
            NodeData::Comment { contents } => Kept {
                depth,
                kind: "comment",
                name: None,
                namespace: None,
                value: Some(contents.to_string()),
                attributes: None,
            },
            NodeData::ProcessingInstruction { target, contents } => Kept {
                depth,
                kind: "processing_instruction",
                name: Some(target.to_string()),
                namespace: None,
                value: Some(contents.to_string()),
                attributes: None,
            },
            NodeData::Element {
                name,
                attrs,
                template_contents,
                ..
            } => {
                let mut attributes: Vec<(String, String)> = attrs
                    .borrow()
                    .iter()
                    .map(|attribute| {
                        let written = match &attribute.name.prefix {
                            Some(prefix) => format!("{prefix}:{}", attribute.name.local),
                            None => attribute.name.local.to_string(),
                        };
                        (written, attribute.value.to_string())
                    })
                    .collect();
                attributes.sort();
                if let Some(contents) = template_contents.borrow().as_ref() {
                    children.push(contents.clone());
                }
                Kept {
                    depth,
                    kind: "element",
                    name: Some(name.local.to_string()),
                    namespace: Some(name.ns.to_string()),
                    value: None,
                    attributes: Some(attributes),
                }
            }
        };
        let is_fragment = matches!(node.data, NodeData::Document) && depth > 0;
        kept.push(if is_fragment {
            Kept {
                kind: "document_fragment",
                ..entry
            }
        } else {
            entry
        });
        for child in node.children.borrow().iter() {
            let follows_text = matches!(child.data, NodeData::Text { .. })
                && children
                    .last()
                    .is_some_and(|last| matches!(last.data, NodeData::Text { .. }));
            if follows_text {
                let last = children.pop().unwrap();
                let (NodeData::Text { contents: first }, NodeData::Text { contents: more }) =
                    (&last.data, &child.data)
                else {
                    unreachable!()
                };
                let joined = format!("{}{}", first.borrow(), more.borrow());
                children.push(markup5ever_rcdom::Node::new(NodeData::Text {
                    contents: std::cell::RefCell::new(joined.as_str().into()),
                }));
            } else {
                children.push(child.clone());
            }
        }
        for child in children.into_iter().rev() {
            stack.push((child, depth + 1));
        }
    }
    kept
}

#[test]
fn every_saved_html_page_rebuilds_to_the_tree_html5ever_makes() {
    let mut compared = 0;
    for page in html_pages() {
        let dom = page.dom.as_ref().unwrap_or_else(|| panic!("{}", page.id));
        let reference = html5ever::parse_document(RcDom::default(), Default::default())
            .one(page.characters.text.as_str());
        let expected = kept_from_rcdom(&reference.document);
        let got = kept_from_rows(dom);
        let first_difference = got.iter().zip(&expected).position(|(a, b)| a != b);
        assert!(
            got.len() == expected.len() && first_difference.is_none(),
            "{}: {} rows against {}, first difference at {first_difference:?}",
            page.id,
            got.len(),
            expected.len()
        );
        compared += 1;
    }
    assert!(compared > 100, "{compared}");
}

fn kept_from_rows_as_roxmltree_sees_them(dom: &Dom) -> Vec<Kept> {
    let mut kept: Vec<Kept> = Vec::new();
    let mut last_text_parent = None;
    for node in &dom.nodes {
        match node.kind {
            NodeKind::Doctype => continue,
            NodeKind::Text | NodeKind::Cdata => {
                let value = node.value.as_deref().unwrap_or_default();
                if last_text_parent == node.parent_index
                    && let Some(Kept {
                        value: Some(text), ..
                    }) = kept.last_mut()
                {
                    text.push_str(value);
                } else {
                    kept.push(Kept {
                        depth: node.depth,
                        kind: "text",
                        name: None,
                        namespace: None,
                        value: Some(value.to_owned()),
                        attributes: None,
                    });
                    last_text_parent = node.parent_index;
                }
                continue;
            }
            _ => {}
        }
        last_text_parent = None;
        let attributes = node.attributes.as_ref().map(|attributes| {
            let mut resolved: Vec<(String, String)> = attributes
                .iter()
                .filter(|(name, _)| name != "xmlns" && !name.starts_with("xmlns:"))
                .map(|(name, value)| {
                    let expanded = match name.split_once(':') {
                        Some((prefix, local)) => {
                            format!("{{{}}}{local}", declared(dom, node.node_index, prefix))
                        }
                        None => name.clone(),
                    };
                    (expanded, value.clone())
                })
                .collect();
            resolved.sort();
            resolved
        });
        kept.push(Kept {
            depth: node.depth,
            kind: node.kind.as_str(),
            name: node.name.clone(),
            namespace: node.namespace.clone(),
            value: node.value.clone(),
            attributes,
        });
    }
    kept
}

fn declared(dom: &Dom, mut node: usize, prefix: &str) -> String {
    if prefix == "xml" {
        return XML_NAMESPACE.to_owned();
    }
    let wanted = format!("xmlns:{prefix}");
    loop {
        if let Some((_, value)) = dom.nodes[node]
            .attributes
            .iter()
            .flatten()
            .find(|(name, _)| *name == wanted)
        {
            return value.clone();
        }
        node = dom.nodes[node].parent_index.expect("an undeclared prefix");
    }
}

fn kept_from_roxmltree(document: &roxmltree::Document) -> Vec<Kept> {
    document
        .root()
        .descendants()
        .map(|node| {
            let depth = node.ancestors().count() - 1;
            let base = Kept {
                depth,
                kind: "document",
                name: None,
                namespace: None,
                value: None,
                attributes: None,
            };
            match node.node_type() {
                roxmltree::NodeType::Root => base,
                roxmltree::NodeType::Element => {
                    let mut attributes: Vec<(String, String)> = node
                        .attributes()
                        .map(|attribute| {
                            let name = match attribute.namespace() {
                                Some(namespace) => format!("{{{namespace}}}{}", attribute.name()),
                                None => attribute.name().to_owned(),
                            };
                            (name, attribute.value().to_owned())
                        })
                        .collect();
                    attributes.sort();
                    Kept {
                        kind: "element",
                        name: Some(node.tag_name().name().to_owned()),
                        namespace: node.tag_name().namespace().map(str::to_owned),
                        attributes: Some(attributes),
                        ..base
                    }
                }
                roxmltree::NodeType::PI => {
                    let pi = node.pi().unwrap();
                    Kept {
                        kind: "processing_instruction",
                        name: Some(pi.target.to_owned()),
                        value: Some(pi.value.unwrap_or_default().to_owned()),
                        ..base
                    }
                }
                roxmltree::NodeType::Comment => Kept {
                    kind: "comment",
                    value: node.text().map(str::to_owned),
                    ..base
                },
                roxmltree::NodeType::Text => Kept {
                    kind: "text",
                    value: node.text().map(str::to_owned),
                    ..base
                },
            }
        })
        .collect()
}

#[test]
fn every_saved_xml_page_rebuilds_to_the_tree_roxmltree_makes() {
    let mut compared = 0;
    for page in xml_pages() {
        let options = roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        };
        let reference = roxmltree::Document::parse_with_options(&page.characters.text, options);
        let (dom, reference) = match (&page.dom, reference) {
            (Some(dom), Ok(reference)) => (dom, reference),
            (None, Err(_)) => continue,
            _ => panic!("{}: only one reader refused it", page.id),
        };
        let expected = kept_from_roxmltree(&reference);
        let got = kept_from_rows_as_roxmltree_sees_them(dom);
        let first_difference = got.iter().zip(&expected).position(|(a, b)| a != b);
        assert!(
            got.len() == expected.len() && first_difference.is_none(),
            "{}: {} rows against {}, first difference at {first_difference:?}",
            page.id,
            got.len(),
            expected.len()
        );
        compared += 1;
    }
    assert!(compared > 10, "{compared}");
}

fn is_piece(dom: &Dom, index: usize) -> bool {
    let node = &dom.nodes[index];
    matches!(node.kind, NodeKind::Text | NodeKind::Cdata)
        && !node.value.as_deref().unwrap_or("").is_empty()
}

fn is_empty_piece(dom: &Dom, index: usize) -> bool {
    let node = &dom.nodes[index];
    matches!(node.kind, NodeKind::Text | NodeKind::Cdata) && node.value.as_deref() == Some("")
}

fn glued(dom: &Dom, before: usize, after: usize) -> bool {
    dom.nodes[before].parent_index == dom.nodes[after].parent_index
        && (before + 1..after).all(|between| is_empty_piece(dom, between))
}

fn joined(dom: &Dom, pieces: &[usize]) -> String {
    let mut text = String::new();
    for (at, &piece) in pieces.iter().enumerate() {
        if at > 0 && !glued(dom, pieces[at - 1], piece) {
            text.push(' ');
        }
        text.push_str(dom.nodes[piece].value.as_deref().unwrap());
    }
    text
}

#[test]
fn every_nodes_text_is_its_pieces_joined_by_the_rule() {
    for page in pages() {
        let Some(dom) = &page.dom else { continue };
        let characters: Vec<char> = dom.text.chars().collect();
        let pieces: Vec<usize> = (0..dom.nodes.len())
            .filter(|&index| is_piece(dom, index))
            .collect();
        assert_eq!(dom.text, joined(dom, &pieces), "{}", page.id);
        let mut length_before = vec![0];
        for (at, &piece) in pieces.iter().enumerate() {
            let space = usize::from(at > 0 && !glued(dom, pieces[at - 1], piece));
            let characters = dom.nodes[piece].value.as_deref().unwrap().chars().count();
            length_before.push(length_before[at] + space + characters);
        }
        for node in &dom.nodes {
            let first = pieces.partition_point(|&piece| piece < node.node_index);
            let after = pieces.partition_point(|&piece| piece <= node.subtree_end_index);
            let inside = &pieces[first..after];
            let expected = joined(dom, inside);
            let sliced: String = characters[node.text_start..node.text_end].iter().collect();
            assert_eq!(sliced, expected, "{} node {}", page.id, node.node_index);
            assert_eq!(dom.text_of(node.node_index), expected);
            if inside.is_empty() {
                let place = length_before[first];
                assert_eq!(
                    (node.text_start, node.text_end),
                    (place, place),
                    "{} node {}",
                    page.id,
                    node.node_index
                );
            }
            if node.kind.has_children() {
                let own: Vec<usize> = inside
                    .iter()
                    .copied()
                    .filter(|&piece| dom.nodes[piece].parent_index == Some(node.node_index))
                    .collect();
                let mut direct = String::new();
                for (at, &piece) in own.iter().enumerate() {
                    if at > 0 && !glued(dom, own[at - 1], piece) {
                        direct.push(' ');
                    }
                    direct.push_str(dom.nodes[piece].value.as_deref().unwrap());
                }
                assert_eq!(node.text_direct.as_deref(), Some(direct.as_str()));
            }
        }
    }
}

fn held_bytes(dom: &Dom) -> usize {
    dom.text.len()
        + dom
            .nodes
            .iter()
            .map(|node| {
                [&node.name, &node.namespace, &node.value, &node.text_direct]
                    .into_iter()
                    .flatten()
                    .map(String::len)
                    .sum::<usize>()
                    + node
                        .attributes
                        .iter()
                        .flatten()
                        .map(|(name, value)| name.len() + value.len())
                        .sum::<usize>()
            })
            .sum::<usize>()
}

fn rows_within(page: &Page, limits: Limits) -> bool {
    match page.format {
        Format::Html => dom::html(&page.characters, &limits).is_some(),
        _ => dom::xml(&page.characters, &limits).is_some(),
    }
}

fn limits_of(dom: &Dom) -> Limits {
    Limits {
        rows: dom.nodes.len(),
        text_bytes: held_bytes(dom),
        json_rows: 0,
        json_text_bytes: 0,
        depth: dom.nodes.iter().map(|node| node.depth).max().unwrap(),
        attributes_or_cells: dom
            .nodes
            .iter()
            .filter_map(|node| node.attributes.as_ref().map(Vec::len))
            .max()
            .unwrap(),
        csv_cells: 0,
    }
}

#[test]
fn every_saved_page_keeps_its_rows_at_its_own_limits() {
    for page in pages() {
        let Some(dom) = &page.dom else { continue };
        assert!(rows_within(page, limits_of(dom)), "{}", page.id);
    }
}

#[test]
fn the_largest_pages_lose_all_their_rows_just_over_each_limit() {
    for format in [Format::Html, Format::Xml] {
        let page = pages()
            .iter()
            .filter(|page| page.format == format && page.dom.is_some())
            .max_by_key(|page| page.dom.as_ref().unwrap().nodes.len())
            .unwrap();
        let exact = limits_of(page.dom.as_ref().unwrap());
        for lower in [
            Limits {
                rows: exact.rows - 1,
                ..exact
            },
            Limits {
                text_bytes: exact.text_bytes - 1,
                ..exact
            },
            Limits {
                depth: exact.depth - 1,
                ..exact
            },
            Limits {
                attributes_or_cells: exact.attributes_or_cells - 1,
                ..exact
            },
        ] {
            assert!(!rows_within(page, lower), "{} {lower:?}", page.id);
        }
    }
}
