use std::sync::atomic::{AtomicBool, Ordering};

use crate::dom::XHTML;
use crate::json::{JsonBudget, json_rows_with_budget};
use crate::{Dom, JsonRow, ParseError, ParseLimits};

pub(crate) fn script_json_rows_with_limits(
    dom: &Dom,
    limits: &ParseLimits,
    stop: Option<&AtomicBool>,
) -> Option<Result<Vec<JsonRow>, ParseError>> {
    let mut rows: Vec<JsonRow> = Vec::new();
    let mut budget = JsonBudget::new(limits);
    let mut index = 0;
    while let Some(node) = dom.nodes.get(index) {
        if stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return None;
        }
        if node.is_element(XHTML, "template") {
            index = node.subtree_end_index + 1;
            continue;
        }
        if node.is_element(XHTML, "script") {
            let text = dom.own_text(index);
            match json_rows_with_budget(&text, rows.len(), &mut budget, stop)? {
                Ok(found) => {
                    rows.extend(found.into_iter().map(|row| JsonRow {
                        node_index: Some(index),
                        ..row
                    }));
                }
                Err(ParseError::Malformed) => {}
                Err(error) => return Some(Err(error)),
            }
        }
        index += 1;
    }
    Some(Ok(rows))
}
