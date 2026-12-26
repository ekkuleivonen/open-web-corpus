use serde::Deserialize;

use crate::context::{ContextItem, PromptTurn};

const MAX_SQL_FIX_BYTES: usize = 4 * 1024;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlFixRequest {
    pub sql: String,
    pub error: String,
}

impl SqlFixRequest {
    pub fn into_turn(self) -> Result<PromptTurn, String> {
        if self.sql.trim().is_empty() {
            return Err("There is no SQL to fix.".into());
        }
        if self.sql.len() > MAX_SQL_FIX_BYTES {
            return Err(format!(
                "Too long to fix (limit {} KiB). Run just part of it.",
                MAX_SQL_FIX_BYTES / 1024
            ));
        }
        Ok(PromptTurn::new(
            "This SQL failed. Fix it.",
            vec![ContextItem::Sql {
                sql: self.sql,
                summary: None,
                error: Some(self.error),
            }],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_too_long_to_send_whole_is_refused_rather_than_cut_short() {
        let request = |sql: String| SqlFixRequest {
            sql,
            error: "Schema error".into(),
        };
        let longest = "x".repeat(MAX_SQL_FIX_BYTES);
        let sent = request(longest.clone())
            .into_turn()
            .unwrap()
            .render()
            .unwrap();
        assert!(sent.contains(&longest));
        assert!(request(format!("{longest}x")).into_turn().is_err());
    }
}
