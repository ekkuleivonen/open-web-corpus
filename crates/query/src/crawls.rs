use std::sync::Arc;

use datafusion::{
    arrow::array::RecordBatch, catalog::TableProvider, datasource::MemTable,
    prelude::SessionContext,
};
use owc_crawl::index::Summary;

use crate::{column::Column, schema_of};

pub(super) const CRAWLS: &[Column<Summary>] = &[
    Column::Text("crawl", |s| Some(s.crawl.clone())),
    Column::Text("peer", |s| Some(s.peer.to_string())),
    Column::Text("pattern", |s| Some(s.pattern.clone())),
    Column::Integer("capture_limit", |s| Some(s.capture_limit as i64)),
    Column::Text("status", |s| Some(s.status().into())),
    Column::Integer("archived", |s| Some(s.archived as i64)),
    Column::Integer("indexed", |s| Some(s.indexed as i64)),
    Column::Timestamp("started_at", |s| Some(s.started_at)),
    Column::Timestamp("updated_at", |s| Some(s.updated_at)),
    Column::Timestamp("finished_at", |s| s.finished_at),
];

pub fn summaries_only(sql: &str) -> Result<bool, String> {
    let state = SessionContext::new().state();
    let dialect = state.config().options().sql_parser.dialect;
    let tables = state
        .sql_to_statement(sql, &dialect)
        .and_then(|s| state.resolve_table_references(&s))
        .map_err(|e| e.to_string())?;
    Ok(!tables.is_empty() && tables.iter().all(|t| t.table() == "crawls"))
}

pub(super) fn table(summaries: &[Summary]) -> Result<Arc<dyn TableProvider>, String> {
    let schema = schema_of(CRAWLS);
    let mut batches = Vec::new();
    for rows in summaries.chunks(1024) {
        let columns = CRAWLS.iter().map(|c| c.array(rows)).collect();
        batches.push(RecordBatch::try_new(schema.clone(), columns).map_err(|e| e.to_string())?);
    }
    Ok(Arc::new(
        MemTable::try_new(schema, vec![batches]).map_err(|e| e.to_string())?,
    ))
}
