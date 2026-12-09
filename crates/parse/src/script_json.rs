use crate::dom::XHTML;
use crate::{Dom, JsonOutcome, JsonRow, Limits, json_rows};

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
        if node.is_element(XHTML, "template") {
            index = node.subtree_end_index + 1;
            continue;
        }
        if node.is_element(XHTML, "script") {
            let left = Limits {
                json_rows: limits.json_rows - rows.len(),
                json_text_bytes: limits.json_text_bytes - text_bytes,
                ..*limits
            };
            match json_rows(&dom.own_text(index), rows.len(), &left) {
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
