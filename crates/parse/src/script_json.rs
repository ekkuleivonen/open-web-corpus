use std::borrow::Cow;

use crate::{Dom, JsonOutcome, JsonRow, Limits, NodeKind, json_rows};

const XHTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScriptJsonOutcome {
    Rows(Vec<JsonRow>),
    OverLimit,
}

pub fn script_json_rows(dom: &Dom, limits: &Limits) -> ScriptJsonOutcome {
    let mut rows: Vec<JsonRow> = Vec::new();
    let mut text_bytes = 0;
    let mut index = 0;
    while let Some(node) = dom.nodes.get(index) {
        if is_html_element(dom, index, "template") {
            index = node.subtree_end_index + 1;
            continue;
        }
        if is_html_element(dom, index, "script") {
            let left = Limits {
                rows: limits.rows - rows.len(),
                text_bytes: limits.text_bytes - text_bytes,
                ..*limits
            };
            match json_rows(&whole_text(dom, index), rows.len(), &left) {
                JsonOutcome::Rows(found) => {
                    for mut row in found {
                        text_bytes += row.text_bytes();
                        row.node_index = Some(index);
                        rows.push(row);
                    }
                }
                JsonOutcome::NotJson => {}
                JsonOutcome::OverLimit => return ScriptJsonOutcome::OverLimit,
            }
        }
        index += 1;
    }
    ScriptJsonOutcome::Rows(rows)
}

fn is_html_element(dom: &Dom, index: usize, name: &str) -> bool {
    let node = &dom.nodes[index];
    node.kind == NodeKind::Element
        && node.name.as_deref() == Some(name)
        && node.namespace.as_deref() == Some(XHTML_NAMESPACE)
}

fn whole_text(dom: &Dom, script: usize) -> Cow<'_, str> {
    let mut pieces = Vec::new();
    let mut child = script + 1;
    while let Some(node) = dom.nodes.get(child)
        && child <= dom.nodes[script].subtree_end_index
    {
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
