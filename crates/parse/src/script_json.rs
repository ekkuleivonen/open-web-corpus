use crate::dom::XHTML;
use crate::{Dom, JsonRow, json_rows};

pub fn script_json_rows(dom: &Dom) -> Vec<JsonRow> {
    let mut rows: Vec<JsonRow> = Vec::new();
    let mut index = 0;
    while let Some(node) = dom.nodes.get(index) {
        if node.is_element(XHTML, "template") {
            index = node.subtree_end_index + 1;
            continue;
        }
        if node.is_element(XHTML, "script")
            && let Some(found) = json_rows(&dom.own_text(index), rows.len())
        {
            rows.extend(found.into_iter().map(|row| JsonRow {
                node_index: Some(index),
                ..row
            }));
        }
        index += 1;
    }
    rows
}
