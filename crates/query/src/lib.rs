mod css;
pub mod distributed;
mod dom;
mod hosts;
mod join_policy;
mod pruning;
pub mod resources;
mod rows;
mod search;
pub mod views;

pub use search::count_words;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use datafusion::arrow::array::{Array, ArrayRef, AsArray, RecordBatch};
use datafusion::arrow::compute::cast;
use datafusion::arrow::datatypes::{DataType, Float64Type, Int64Type, Schema, UInt64Type};
use datafusion::arrow::error::ArrowError;
use datafusion::arrow::util::display::{ArrayFormatter, FormatOptions};
use datafusion::catalog::TableProvider;
use datafusion::catalog::empty::EmptyTable;
use datafusion::common::config::SpillCompression;
use datafusion::error::DataFusionError;
use datafusion::execution::SendableRecordBatchStream;
use datafusion::execution::SessionStateBuilder;
use datafusion::execution::disk_manager::{DiskManagerBuilder, DiskManagerMode};
use datafusion::execution::memory_pool::{FairSpillPool, PeakRecordingPool};
use datafusion::execution::runtime_env::RuntimeEnvBuilder;
use datafusion::physical_optimizer::optimizer::PhysicalOptimizer;
use datafusion::prelude::{SQLOptions, SessionConfig, SessionContext};
use futures::StreamExt;
use owc_store::{
    DocumentsOf, ReaderGuard, Readers, RowsTable, Segment, documents_schema, snapshot,
};
use tokio::time::{Instant, timeout_at};

use crate::dom::{DomFile, DomTable};
use crate::rows::{documents_table, rows_table};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Integer(i64),
    Float(f64),
    Boolean(bool),
    Text(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryLimits {
    pub memory: usize,
    pub scratch: u64,
    pub time: Duration,
    pub output: usize,
}

impl QueryLimits {
    pub fn of_this_machine() -> Result<QueryLimits, String> {
        let memory = resources::memory()
            .filter(|&bytes| bytes >= 2)
            .ok_or("cannot determine available memory for SQL")?;
        Ok(QueryLimits {
            memory: usize::try_from(memory / 2).unwrap_or(usize::MAX),
            scratch: resources::disk(&std::env::temp_dir()).unwrap_or(0) / 16,
            time: Duration::from_secs(120),
            output: 80 << 20,
        })
    }

    pub fn output_exceeded(&self) -> String {
        format!(
            "the answer is more than {}, the most one query may send; narrow the query",
            size(self.output as u64)
        )
    }

    pub fn time_exceeded(&self) -> String {
        format!(
            "the query took more than {} seconds, the most one query may take; narrow the query",
            self.time.as_secs_f64()
        )
    }

    fn said(&self, error: &DataFusionError) -> String {
        if error
            .to_string()
            .contains("datafusion.runtime.max_temp_directory_size")
        {
            return format!(
                "the query needed more than {} of temporary disk space; narrow the query",
                size(self.scratch)
            );
        }
        if distributed::unreadable(error) == Some(distributed::Unreadable::Here) {
            return format!("this peer {}: {error}", distributed::COULD_NOT_READ);
        }
        match error.find_root() {
            DataFusionError::ResourcesExhausted(_) => format!(
                "the query needed more than {} of memory, the most one query may use; narrow the query",
                size(self.memory as u64)
            ),
            _ => error.to_string(),
        }
    }
}

fn size(bytes: u64) -> String {
    if bytes >= 1 << 20 {
        format!("{} MiB", bytes >> 20)
    } else if bytes >= 1 << 10 {
        format!("{} KiB", bytes >> 10)
    } else {
        format!("{bytes} bytes")
    }
}

pub struct Answer {
    pub columns: Vec<String>,
    pub cost: distributed::Cost,
    batches: SendableRecordBatchStream,
    limits: QueryLimits,
    deadline: Instant,
    unreadable: Option<distributed::Unreadable>,
    _guard: Arc<ReaderGuard>,
}

impl Answer {
    pub fn unreadable(&self) -> Option<&distributed::Unreadable> {
        self.unreadable.as_ref()
    }

    pub async fn next_rows(&mut self) -> Option<Result<Vec<Vec<Value>>, String>> {
        let next = match timeout_at(self.deadline, self.batches.next()).await {
            Ok(next) => next?,
            Err(_) => return Some(Err(self.limits.time_exceeded())),
        };
        let batch = match next {
            Ok(batch) => batch,
            Err(error) => {
                self.unreadable = distributed::unreadable(&error);
                return Some(Err(self.limits.said(&error)));
            }
        };
        Some(rows_of(&batch).map_err(|error| error.to_string()))
    }
}

const ROWS_TABLES: [RowsTable; 4] = [
    RowsTable::Captures,
    RowsTable::Links,
    RowsTable::Json,
    RowsTable::Csv,
];
const VIEWS: &[(&str, &str)] = &[
    ("pages", include_str!("pages.sql")),
    ("hosts", include_str!("hosts.sql")),
];

fn empty_tables() -> Vec<(&'static str, Arc<dyn TableProvider>)> {
    let mut base: Vec<(&str, Arc<dyn TableProvider>)> = vec![
        ("documents", Arc::new(EmptyTable::new(documents_schema()))),
        ("dom", Arc::new(EmptyTable::new(dom::schema()))),
    ];
    for table in ROWS_TABLES {
        base.push((table.name(), Arc::new(EmptyTable::new(table.schema()))));
    }
    base
}

pub async fn tables() -> Result<Vec<(String, Vec<(String, String)>)>, String> {
    let base = empty_tables();
    let (context, _) = context_over(SessionContext::new(), base, &[], None).await?;
    let mut tables = Vec::new();
    for name in ["captures", "documents", "dom", "links", "json", "csv"]
        .into_iter()
        .chain(VIEWS.iter().map(|(name, _)| *name))
    {
        let table = context
            .table(name)
            .await
            .map_err(|error| error.to_string())?;
        tables.push((name.to_owned(), columns_of(table.schema().as_arrow())));
    }
    tables.push((search::NAME.to_owned(), columns_of(&search::schema())));
    Ok(tables)
}

fn columns_of(schema: &Schema) -> Vec<(String, String)> {
    schema
        .fields()
        .iter()
        .map(|field| (field.name().clone(), type_name(field.data_type())))
        .collect()
}

fn type_name(data_type: &DataType) -> String {
    match data_type {
        DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View => "text".to_owned(),
        DataType::Int64 => "integer".to_owned(),
        DataType::Float64 => "number".to_owned(),
        DataType::Boolean => "boolean".to_owned(),
        DataType::Timestamp(..) => "timestamp".to_owned(),
        DataType::List(item) | DataType::LargeList(item) => {
            format!("array of {}", type_name(item.data_type()))
        }
        DataType::Map(entries, _) => match entries.data_type() {
            DataType::Struct(fields) if fields.len() == 2 => format!(
                "map of {} to {}",
                type_name(fields[0].data_type()),
                type_name(fields[1].data_type())
            ),
            other => other.to_string(),
        },
        other => other.to_string(),
    }
}

async fn over_segments(
    segments: Vec<owc_store::SegmentFiles>,
    limits: QueryLimits,
    guard: &Arc<ReaderGuard>,
    shared: Option<&SessionContext>,
    fleet_views: &[views::FleetView],
    query_sql: Option<&str>,
) -> Result<(SessionContext, Vec<views::ResolvedView>, bool), String> {
    let pending = segments
        .iter()
        .filter(|p| !p.ready_only)
        .flat_map(|p| &p.archives)
        .any(|of| !of.ready());
    if pending {
        guard.readers().check_all_rows()?;
    }
    let mut rows: Vec<owc_store::RowsFile> = Vec::new();
    let mut dom = Vec::new();
    let mut documents: Vec<(Segment, DocumentsOf)> = Vec::new();
    let source = search::Source {
        segments: segments
            .iter()
            .map(|files| (files.segment.clone(), files.segments_of_site))
            .collect(),
        guard: Arc::clone(guard),
    };
    for files in segments {
        for range in files.ranges {
            dom.extend(DomFile::in_range(&range));
            rows.extend(range);
        }
        for of in files.archives {
            if !of.files.is_empty() {
                documents.push((files.segment.clone(), of));
            }
        }
    }
    let files_for = |table| {
        rows.iter()
            .filter(|file| file.table == table)
            .cloned()
            .collect()
    };
    let mut base: Vec<(&str, Arc<dyn TableProvider>)> = vec![
        ("documents", documents_table(documents, guard)),
        ("dom", Arc::new(DomTable::new(dom, guard))),
    ];
    for table in ROWS_TABLES {
        base.push((table.name(), rows_table(table, files_for(table), guard)));
    }
    let context = match shared {
        Some(ctx) => session_with_runtime(limits, ctx.runtime_env()),
        None => session(limits)?,
    };
    search::register(&context, Some(Arc::new(source)));
    let (context, resolved) = context_over(context, base, fleet_views, query_sql).await?;
    Ok((context, resolved, pending))
}

fn session_with_runtime(
    limits: QueryLimits,
    runtime: Arc<datafusion::execution::runtime_env::RuntimeEnv>,
) -> SessionContext {
    let mut rules = PhysicalOptimizer::new().rules;
    let at = rules
        .iter()
        .position(|r| r.name() == "join_selection")
        .map_or(rules.len(), |i| i + 1);
    rules.insert(
        at,
        Arc::new(join_policy::SpillLargeHashJoins::new(limits.memory / 8)),
    );
    for rule in &mut rules {
        if rule.name() == "EnsureRequirements" {
            *rule = Arc::new(join_policy::SortForStackedJoins(Arc::clone(rule)));
        }
    }
    let state = SessionStateBuilder::new()
        .with_config(config(limits))
        .with_runtime_env(runtime)
        .with_default_features()
        .with_physical_optimizer_rules(rules)
        .build();
    SessionContext::new_with_state(state)
}

fn session(limits: QueryLimits) -> Result<SessionContext, String> {
    let mut disk = DiskManagerBuilder::default()
        .with_max_temp_directory_size(limits.scratch)
        .with_max_spill_merge_fan_in(8);
    if limits.scratch == 0 {
        disk.set_mode(DiskManagerMode::Disabled);
    }
    let runtime = RuntimeEnvBuilder::new()
        .with_memory_pool(Arc::new(PeakRecordingPool::new(Arc::new(
            FairSpillPool::new(limits.memory),
        ))))
        .with_disk_manager_builder(disk)
        .build_arc()
        .map_err(|error| error.to_string())?;
    Ok(session_with_runtime(limits, runtime))
}

fn config(limits: QueryLimits) -> SessionConfig {
    let mut config = SessionConfig::new();
    let partitions = config
        .target_partitions()
        .min(limits.memory / (128 << 20))
        .max(2);
    config = config
        .with_information_schema(true)
        .with_target_partitions(partitions)
        .with_batch_size(1024)
        .with_sort_spill_reservation_bytes(1 << 20);
    config.options_mut().execution.spill_compression = SpillCompression::Lz4Frame;
    config
}

async fn context_over(
    context: SessionContext,
    base: Vec<(&str, Arc<dyn TableProvider>)>,
    fleet_views: &[views::FleetView],
    query_sql: Option<&str>,
) -> Result<(SessionContext, Vec<views::ResolvedView>), String> {
    context.add_analyzer_rule(Arc::new(search::NameSearches));
    if context.table_function(search::NAME).is_err() {
        search::register(&context, None);
    }
    for (name, table) in base {
        context
            .register_table(name, table)
            .map_err(|error| error.to_string())?;
    }
    let functions = hosts::functions();
    for function in &functions {
        context.register_udf(function.clone());
    }
    context.register_udf(css::function());
    let corpus = async |name: &str| {
        let table = context.table_provider(name).await;
        table.map_err(|error| error.to_string())
    };
    let (dom, captures) = (corpus("dom").await?, corpus("captures").await?);
    let memory = Arc::clone(&context.runtime_env().memory_pool);
    context.add_analyzer_rule(Arc::new(css::CssRule::new(dom, captures, &memory)));
    for (name, sql) in VIEWS {
        let frame = context
            .sql(sql)
            .await
            .map_err(|error| format!("the view {name}: {error}"))?;
        let view = Arc::new(datafusion::datasource::ViewTable::new(
            frame.into_unoptimized_plan(),
            Some((*sql).to_owned()),
        ));
        context
            .register_table(*name, view)
            .map_err(|error| error.to_string())?;
    }
    context.deregister_udf("suffix_of");
    let resolved = views::register_fleet_views(&context, fleet_views, query_sql).await?;
    Ok((context, resolved))
}

fn only_questions() -> SQLOptions {
    SQLOptions::new()
        .with_allow_ddl(false)
        .with_allow_dml(false)
        .with_allow_statements(false)
}

pub fn limit_sql(sql: &str, max_rows: usize) -> (String, bool) {
    use datafusion::sql::sqlparser::ast::{Expr, LimitClause, Statement, Value as SqlValue};
    use datafusion::sql::sqlparser::dialect::GenericDialect;
    use datafusion::sql::sqlparser::parser::Parser;

    let Ok(mut statements) = Parser::parse_sql(&GenericDialect {}, sql) else {
        return (sql.to_owned(), false);
    };
    if statements.len() != 1 {
        return (sql.to_owned(), false);
    }
    let Statement::Query(mut query) = statements.remove(0) else {
        return (sql.to_owned(), false);
    };
    let literal_limit = |expr: &Expr| match expr {
        Expr::Value(value) => match &value.value {
            SqlValue::Number(digits, false) => digits.parse::<usize>().ok(),
            _ => None,
        },
        _ => None,
    };
    let cap_expr = || Expr::Value(SqlValue::Number(max_rows.to_string(), false).with_empty_span());
    match query.limit_clause.take() {
        None => {
            query.limit_clause = Some(LimitClause::LimitOffset {
                limit: Some(cap_expr()),
                offset: None,
                limit_by: Vec::new(),
            });
            (query.to_string(), true)
        }
        Some(LimitClause::LimitOffset {
            limit,
            offset,
            limit_by,
        }) if limit_by.is_empty() => {
            if limit
                .as_ref()
                .and_then(literal_limit)
                .is_some_and(|n| n <= max_rows)
            {
                return (sql.to_owned(), false);
            }
            if limit.is_none()
                || limit
                    .as_ref()
                    .and_then(literal_limit)
                    .is_some_and(|n| n > max_rows)
            {
                query.limit_clause = Some(LimitClause::LimitOffset {
                    limit: Some(cap_expr()),
                    offset,
                    limit_by,
                });
                (query.to_string(), true)
            } else {
                query.limit_clause = Some(LimitClause::LimitOffset {
                    limit,
                    offset,
                    limit_by,
                });
                (
                    format!("SELECT * FROM ({query}) AS _owc_limit LIMIT {max_rows}"),
                    true,
                )
            }
        }
        Some(LimitClause::OffsetCommaLimit { offset, limit }) => {
            if literal_limit(&limit).is_some_and(|n| n <= max_rows) {
                return (sql.to_owned(), false);
            }
            if literal_limit(&limit).is_some_and(|n| n > max_rows) {
                query.limit_clause = Some(LimitClause::OffsetCommaLimit {
                    offset,
                    limit: cap_expr(),
                });
                (query.to_string(), true)
            } else {
                query.limit_clause = Some(LimitClause::OffsetCommaLimit { offset, limit });
                (
                    format!("SELECT * FROM ({query}) AS _owc_limit LIMIT {max_rows}"),
                    true,
                )
            }
        }
        Some(other) => {
            query.limit_clause = Some(other);
            (
                format!("SELECT * FROM ({query}) AS _owc_limit LIMIT {max_rows}"),
                true,
            )
        }
    }
}

pub async fn ask(
    data: &Path,
    sql: &str,
    limits: QueryLimits,
    readers: &Arc<Readers>,
) -> Result<Answer, String> {
    ask_with_views(data, sql, limits, readers, &[]).await
}

pub async fn ask_with_views(
    data: &Path,
    sql: &str,
    limits: QueryLimits,
    readers: &Arc<Readers>,
    views: &[views::FleetView],
) -> Result<Answer, String> {
    let deadline = Instant::now() + limits.time;
    let guard = readers.enter();
    timeout_at(deadline, async {
        let dir = data.to_path_buf();
        let segments = tokio::task::spawn_blocking(move || {
            snapshot(&dir).map_err(|error| format!("reading the store: {error}"))
        })
        .await
        .map_err(|e| e.to_string())??;

        ask_snapshot_with_views(segments, sql, limits, deadline, guard, views).await
    })
    .await
    .unwrap_or_else(|_| Err(limits.time_exceeded()))
}

pub async fn ask_snapshot(
    segments: Vec<owc_store::SegmentFiles>,
    sql: &str,
    limits: QueryLimits,
    deadline: Instant,
    guard: Arc<ReaderGuard>,
) -> Result<Answer, String> {
    ask_snapshot_with_views(segments, sql, limits, deadline, guard, &[]).await
}

pub async fn ask_snapshot_with_views(
    segments: Vec<owc_store::SegmentFiles>,
    sql: &str,
    limits: QueryLimits,
    deadline: Instant,
    guard: Arc<ReaderGuard>,
    views: &[views::FleetView],
) -> Result<Answer, String> {
    let (context, resolved_views, _) =
        over_segments(segments, limits, &guard, None, views, Some(sql)).await?;
    let frame = context
        .sql_with_options(sql, only_questions())
        .await
        .map_err(|error| views::broken_view_error(sql, &resolved_views, limits.said(&error)))?;
    let columns = frame
        .schema()
        .fields()
        .iter()
        .map(|field| field.name().clone())
        .collect();
    let task = Arc::new(frame.task_ctx());
    let plan = frame
        .create_physical_plan()
        .await
        .map_err(|error| limits.said(&error))?;
    let batches = datafusion::physical_plan::execute_stream(plan.clone(), task)
        .map_err(|error| limits.said(&error))?;
    Ok(Answer {
        cost: distributed::Cost::new(plan, &context),
        columns,
        batches,
        limits,
        deadline,
        unreadable: None,
        _guard: guard,
    })
}

fn rows_of(batch: &RecordBatch) -> Result<Vec<Vec<Value>>, ArrowError> {
    let mut columns: Vec<_> = batch
        .columns()
        .iter()
        .map(values_of)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(Vec::into_iter)
        .collect();
    Ok((0..batch.num_rows())
        .map(|_| {
            columns
                .iter_mut()
                .map(|column| column.next().expect("every column has num_rows values"))
                .collect()
        })
        .collect())
}

fn values_of(array: &ArrayRef) -> Result<Vec<Value>, ArrowError> {
    let nulls = array.logical_nulls();
    let present = |index: usize| nulls.as_ref().is_none_or(|nulls| nulls.is_valid(index));
    let value = |index: usize, make: &dyn Fn(usize) -> Value| {
        if present(index) {
            make(index)
        } else {
            Value::Null
        }
    };
    let rows = 0..array.len();
    let data_type = array.data_type();
    let values = if *data_type == DataType::Boolean {
        let booleans = array.as_boolean();
        rows.map(|index| value(index, &|index| Value::Boolean(booleans.value(index))))
            .collect()
    } else if *data_type == DataType::UInt64 {
        let numbers = array.as_primitive::<UInt64Type>();
        rows.map(|index| {
            value(index, &|index| {
                let number = numbers.value(index);
                i64::try_from(number)
                    .map_or_else(|_| Value::Text(number.to_string()), Value::Integer)
            })
        })
        .collect()
    } else if data_type.is_integer() {
        let wide = cast(array, &DataType::Int64)?;
        let numbers = wide.as_primitive::<Int64Type>();
        rows.map(|index| value(index, &|index| Value::Integer(numbers.value(index))))
            .collect()
    } else if data_type.is_floating() {
        let wide = cast(array, &DataType::Float64)?;
        let numbers = wide.as_primitive::<Float64Type>();
        rows.map(|index| value(index, &|index| Value::Float(numbers.value(index))))
            .collect()
    } else if data_type.is_nested() {
        rows.map(|index| {
            Ok(match json_of(array.as_ref(), index)? {
                serde_json::Value::Null => Value::Null,
                json => Value::Text(json.to_string()),
            })
        })
        .collect::<Result<_, ArrowError>>()?
    } else {
        let formatter = ArrayFormatter::try_new(array.as_ref(), &FormatOptions::default())?;
        rows.map(|index| {
            value(index, &|index| {
                Value::Text(formatter.value(index).to_string())
            })
        })
        .collect()
    };
    Ok(values)
}

fn json_of(array: &dyn Array, index: usize) -> Result<serde_json::Value, ArrowError> {
    use serde_json::Value as Json;
    if array
        .logical_nulls()
        .is_some_and(|nulls| nulls.is_null(index))
    {
        return Ok(Json::Null);
    }
    let data_type = array.data_type();
    Ok(match data_type {
        DataType::Map(..) => {
            let entries = array.as_map().value(index);
            let keys =
                ArrayFormatter::try_new(entries.column(0).as_ref(), &FormatOptions::default())?;
            let mut object = serde_json::Map::new();
            for entry in 0..entries.len() {
                object.insert(
                    keys.value(entry).to_string(),
                    json_of(entries.column(1).as_ref(), entry)?,
                );
            }
            Json::Object(object)
        }
        DataType::List(_) => json_of_items(array.as_list::<i32>().value(index).as_ref())?,
        DataType::LargeList(_) => json_of_items(array.as_list::<i64>().value(index).as_ref())?,
        DataType::FixedSizeList(..) => {
            json_of_items(array.as_fixed_size_list().value(index).as_ref())?
        }
        DataType::Struct(fields) => {
            let columns = array.as_struct();
            let mut object = serde_json::Map::new();
            for (field, column) in fields.iter().zip(columns.columns()) {
                object.insert(field.name().clone(), json_of(column.as_ref(), index)?);
            }
            Json::Object(object)
        }
        DataType::Boolean => Json::Bool(array.as_boolean().value(index)),
        DataType::UInt64 => Json::from(array.as_primitive::<UInt64Type>().value(index)),
        _ if data_type.is_integer() => Json::from(
            cast(&array.slice(index, 1), &DataType::Int64)?
                .as_primitive::<Int64Type>()
                .value(0),
        ),
        _ if data_type.is_floating() => {
            let number = cast(&array.slice(index, 1), &DataType::Float64)?
                .as_primitive::<Float64Type>()
                .value(0);
            serde_json::Number::from_f64(number)
                .map_or_else(|| Json::String(number.to_string()), Json::Number)
        }
        _ => Json::String(
            ArrayFormatter::try_new(array, &FormatOptions::default())?
                .value(index)
                .to_string(),
        ),
    })
}

fn json_of_items(items: &dyn Array) -> Result<serde_json::Value, ArrowError> {
    Ok(serde_json::Value::Array(
        (0..items.len())
            .map(|item| json_of(items, item))
            .collect::<Result<_, _>>()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::limit_sql;

    #[test]
    fn limit_sql_caps_unbounded_and_large_limits_without_breaking_clauses() {
        let (q, capped) = limit_sql("SELECT url FROM pages ORDER BY url; -- trailing", 201);
        assert!(capped);
        assert_eq!(q, "SELECT url FROM pages ORDER BY url LIMIT 201");

        let (q, capped) = limit_sql("SELECT url FROM pages ORDER BY url OFFSET 10", 51);
        assert!(capped);
        assert_eq!(q, "SELECT url FROM pages ORDER BY url LIMIT 51 OFFSET 10");

        let (q, capped) = limit_sql("SELECT url FROM pages LIMIT 5", 201);
        assert!(!capped);
        assert_eq!(q, "SELECT url FROM pages LIMIT 5");

        let (q, capped) = limit_sql("SELECT url FROM pages LIMIT 5000", 201);
        assert!(capped);
        assert_eq!(q, "SELECT url FROM pages LIMIT 201");

        let (q, capped) = limit_sql("WITH p AS (SELECT 1, 1) SELECT * FROM p", 11);
        assert!(capped);
        assert_eq!(q, "WITH p AS (SELECT 1, 1) SELECT * FROM p LIMIT 11");

        let (q, capped) = limit_sql("big", 201);
        assert!(!capped);
        assert_eq!(q, "big");
    }
}
