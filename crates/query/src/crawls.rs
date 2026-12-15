use std::sync::Arc;

use datafusion::{
    arrow::array::RecordBatch, catalog::TableProvider, datasource::MemTable,
    prelude::SessionContext,
};
use owc_crawl::index::Summary;

use crate::{column::Column, schema_of};

pub(super) const CRAWLS: &[Column<Summary>] = &[
    Column::Text("crawl", |s| Some(s.crawl.clone())),
    Column::Text("fleet_id", |s| Some(s.fleet.fleet_id.to_string())),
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

#[derive(PartialEq, Eq)]
pub enum Tables {
    Crawls,
    Pages,
    Both,
}

pub fn references(sql: &str) -> Result<Tables, String> {
    let state = SessionContext::new().state();
    let dialect = state.config().options().sql_parser.dialect;
    let tables = state
        .sql_to_statement(sql, &dialect)
        .and_then(|s| state.resolve_table_references(&s))
        .map_err(|e| e.to_string())?;
    Ok(if !tables.iter().any(|t| t.table() == "crawls") {
        Tables::Pages
    } else if tables.iter().all(|t| t.table() == "crawls") {
        Tables::Crawls
    } else {
        Tables::Both
    })
}

pub async fn recent_limit(sql: &str) -> Option<usize> {
    use datafusion::logical_expr::{
        Expr, LogicalPlan,
        logical_plan::{FetchType, SkipType},
    };
    let ctx = SessionContext::new();
    ctx.register_table("crawls", table(&[]).ok()?).ok()?;
    let frame = ctx
        .sql_with_options(sql, crate::only_questions())
        .await
        .ok()?;
    let LogicalPlan::Limit(limit) = frame.logical_plan() else {
        return None;
    };
    let (FetchType::Literal(Some(fetch)), SkipType::Literal(skip)) =
        (limit.get_fetch_type().ok()?, limit.get_skip_type().ok()?)
    else {
        return None;
    };
    let plain = |expr: &Expr| matches!(expr, Expr::Column(_));
    let input = match limit.input.as_ref() {
        LogicalPlan::Projection(p) if p.expr.iter().all(plain) => p.input.as_ref(),
        plan => plan,
    };
    let LogicalPlan::Sort(sort) = input else {
        return None;
    };
    let [key] = sort.expr.as_slice() else {
        return None;
    };
    if key.asc || !matches!(&key.expr, Expr::Column(c) if c.name == "started_at") {
        return None;
    }
    let mut input = sort.input.as_ref();
    if let LogicalPlan::Projection(p) = input {
        if !p.expr.iter().all(plain) {
            return None;
        }
        input = p.input.as_ref();
    }
    if !matches!(input, LogicalPlan::TableScan(scan) if scan.filters.is_empty()) {
        return None;
    }
    fetch.checked_add(skip)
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
