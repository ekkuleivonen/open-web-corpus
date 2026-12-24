use serde::Deserialize;

use crate::context::{ContextItem, MAX_SQL_CONTEXT_BYTES, PromptTurn};

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlFixRequest {
    pub sql: String,
    #[serde(default)]
    pub error: Option<String>,
}

impl SqlFixRequest {
    pub fn into_turn(self) -> Result<PromptTurn, String> {
        if self.sql.trim().is_empty() {
            return Err("There is no SQL to fix.".into());
        }
        if self.sql.len() > MAX_SQL_CONTEXT_BYTES {
            return Err(format!(
                "Too long to fix (limit {} KiB). Run just part of it.",
                MAX_SQL_CONTEXT_BYTES / 1024
            ));
        }
        let text = if self.error.is_some() {
            "This SQL failed. Fix it."
        } else {
            "Check this SQL and fix any mistake in it."
        };
        Ok(PromptTurn::new(
            text,
            vec![ContextItem::Sql {
                sql: self.sql,
                summary: None,
                error: self.error,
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
            error: Some("Schema error".into()),
        };
        let longest = "x".repeat(MAX_SQL_CONTEXT_BYTES);
        let sent = request(longest.clone())
            .into_turn()
            .unwrap()
            .render()
            .unwrap();
        assert!(sent.contains(&longest));
        assert!(request(format!("{longest}x")).into_turn().is_err());
    }
}
