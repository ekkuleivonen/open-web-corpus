mod captures;
mod column;
mod crawls;
pub use crawls::{Tables, recent_limit, references};
mod dom;
mod hosts;
pub mod pack;
pub mod resources;
mod rows;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use datafusion::arrow::array::{Array, ArrayRef, AsArray, RecordBatch};
use datafusion::arrow::compute::cast;
use datafusion::arrow::datatypes::{
    DataType, Float64Type, Int64Type, Schema, SchemaRef, UInt64Type,
};
use datafusion::arrow::error::ArrowError;
use datafusion::arrow::util::display::{ArrayFormatter, FormatOptions};
use datafusion::catalog::TableProvider;
use datafusion::catalog::empty::EmptyTable;
use datafusion::catalog::streaming::StreamingTable;
use datafusion::common::config::SpillCompression;
use datafusion::error::DataFusionError;
use datafusion::execution::disk_manager::{DiskManagerBuilder, DiskManagerMode};
use datafusion::execution::memory_pool::{FairSpillPool, PeakRecordingPool};
use datafusion::execution::runtime_env::RuntimeEnvBuilder;
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::streaming::PartitionStream;
use datafusion::prelude::{SQLOptions, SessionConfig, SessionContext};
use futures::StreamExt;
use owc_store::{
    Archive, Bodies, DocumentsOf, Part, ReaderGuard, Readers, Records, RowsTable, Stored,
    documents_schema, snapshot,
};
use tokio::time::{Instant, timeout_at};

use crate::captures::{CAPTURES, Capture};
use crate::column::Column;
use crate::dom::DomTable;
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
        let memory = resources::query_memory()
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

    pub(crate) fn said(&self, error: &DataFusionError) -> String {
        if error
            .to_string()
            .contains("datafusion.runtime.max_temp_directory_size")
        {
            return format!(
                "the query needed more than {} of temporary disk space; narrow the query",
                size(self.scratch)
            );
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
    pub rows_pending: bool,
    pub columns: Vec<String>,
    batches: SendableRecordBatchStream,
    limits: QueryLimits,
    deadline: Instant,
    _guard: Option<Arc<ReaderGuard>>,
}

impl Answer {
    pub(crate) fn from_stream(
        columns: Vec<String>,
        batches: SendableRecordBatchStream,
        limits: QueryLimits,
        deadline: Instant,
    ) -> Answer {
        Answer {
            rows_pending: false,
            columns,
            batches,
            limits,
            deadline,
            _guard: None,
        }
    }

    pub(crate) fn from_batches(
        schema: SchemaRef,
        batches: Vec<RecordBatch>,
        limits: QueryLimits,
        deadline: Instant,
    ) -> Answer {
        let columns = schema.fields().iter().map(|f| f.name().clone()).collect();
        let stream = futures::stream::iter(batches.into_iter().map(Ok));
        Self::from_stream(
            columns,
            Box::pin(RecordBatchStreamAdapter::new(schema, stream)),
            limits,
            deadline,
        )
    }

    pub(crate) fn empty(schema: SchemaRef, limits: QueryLimits, deadline: Instant) -> Answer {
        Self::from_batches(schema, Vec::new(), limits, deadline)
    }

    pub async fn next_rows(&mut self) -> Option<Result<Vec<Vec<Value>>, String>> {
        let next = match timeout_at(self.deadline, self.batches.next()).await {
            Ok(next) => next?,
            Err(_) => return Some(Err(self.limits.time_exceeded())),
        };
        let batch = match next {
            Ok(batch) => batch,
            Err(error) => return Some(Err(self.limits.said(&error))),
        };
        Some(rows_of(&batch).map_err(|error| error.to_string()))
    }
}

const ROWS_TABLES: [RowsTable; 3] = [RowsTable::Links, RowsTable::Json, RowsTable::Csv];
const VIEWS: &[(&str, &str)] = &[
    ("pages", include_str!("pages.sql")),
    ("hosts", include_str!("hosts.sql")),
];

fn empty_tables() -> Vec<(&'static str, Arc<dyn TableProvider>)> {
    let mut base: Vec<(&str, Arc<dyn TableProvider>)> = vec![
        ("captures", Arc::new(EmptyTable::new(schema_of(CAPTURES)))),
        ("documents", Arc::new(EmptyTable::new(documents_schema()))),
        ("dom", Arc::new(EmptyTable::new(dom::schema()))),
    ];
    for table in ROWS_TABLES {
        base.push((table.name(), Arc::new(EmptyTable::new(table.schema()))));
    }
    base
}

pub async fn tables() -> Result<Vec<(String, Vec<(String, String)>)>, String> {
    let mut base = empty_tables();
    base.push(("crawls", crawls::table(&[])?));
    let context = context_over(SessionContext::new(), base).await?;
    let mut tables = Vec::new();
    for name in ["crawls", "captures", "documents", "dom"]
        .into_iter()
        .chain(ROWS_TABLES.iter().map(|table| table.name()))
        .chain(VIEWS.iter().map(|(name, _)| *name))
    {
        let schema = context
            .table(name)
            .await
            .map_err(|error| error.to_string())?
            .schema()
            .as_arrow()
            .clone();
        let columns = schema
            .fields()
            .iter()
            .map(|field| (field.name().clone(), type_name(field.data_type())))
            .collect();
        tables.push((name.to_owned(), columns));
    }
    Ok(tables)
}

fn type_name(data_type: &DataType) -> String {
    match data_type {
        DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View => "text".to_owned(),
        DataType::Int64 => "integer".to_owned(),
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

fn schema_of<Row>(columns: &[Column<Row>]) -> SchemaRef {
    Arc::new(Schema::new(
        columns.iter().map(Column::field).collect::<Vec<_>>(),
    ))
}

const CAPTURES_BATCH: usize = 1024;
const CAPTURES_AT_ONCE: usize = 4;

#[derive(Clone, Debug)]
struct CapturesOf(Part, Archive);

#[derive(Debug)]
struct CapturesPartition {
    items: Vec<CapturesOf>,
    schema: SchemaRef,
    guard: Arc<ReaderGuard>,
}

fn captures_batch(
    part: &Part,
    stored: Vec<Stored>,
    schema: &SchemaRef,
) -> Result<RecordBatch, DataFusionError> {
    let rows: Vec<Capture> = stored
        .into_iter()
        .map(|stored| Capture::new(part.clone(), stored))
        .collect();
    let arrays = CAPTURES.iter().map(|column| column.array(&rows)).collect();
    Ok(RecordBatch::try_new(Arc::clone(schema), arrays)?)
}

fn send_captures(
    item: &CapturesOf,
    schema: &SchemaRef,
    sender: &tokio::sync::mpsc::Sender<Result<RecordBatch, DataFusionError>>,
) -> std::io::Result<bool> {
    let send = |part: &Part, stored: Vec<Stored>| {
        let batch = captures_batch(part, stored, schema);
        sender.blocking_send(batch).is_ok()
    };
    let CapturesOf(part, archive) = item;
    let mut records = Records::open(part, archive, Bodies::None)?;
    let mut stored = Vec::new();
    while let Some(record) = records.read()? {
        stored.push(record);
        if stored.len() >= CAPTURES_BATCH && !send(part, std::mem::take(&mut stored)) {
            return Ok(false);
        }
    }
    Ok(stored.is_empty() || send(part, stored))
}

impl PartitionStream for CapturesPartition {
    fn schema(&self) -> &SchemaRef {
        &self.schema
    }

    fn execute(&self, _context: Arc<TaskContext>) -> SendableRecordBatchStream {
        let items = self.items.clone();
        let schema = Arc::clone(&self.schema);
        let guard = Arc::clone(&self.guard);
        let (sender, receiver) = tokio::sync::mpsc::channel(2);
        tokio::task::spawn_blocking(move || {
            for item in &items {
                guard.readers().wait_while_paused();
                match send_captures(item, &schema, &sender) {
                    Ok(true) => {}
                    Ok(false) => return,
                    Err(error) => {
                        let _ =
                            sender.blocking_send(Err(DataFusionError::External(Box::new(error))));
                        return;
                    }
                }
            }
        });
        let stream = futures::stream::unfold(receiver, |mut receiver| async move {
            receiver.recv().await.map(|item| (item, receiver))
        });
        Box::pin(RecordBatchStreamAdapter::new(
            Arc::clone(&self.schema),
            stream,
        ))
    }
}

fn captures_table(
    items: Vec<CapturesOf>,
    guard: &Arc<ReaderGuard>,
) -> Result<Arc<dyn TableProvider>, String> {
    let schema = schema_of(CAPTURES);
    if items.is_empty() {
        return Ok(Arc::new(EmptyTable::new(schema)));
    }
    let count = items.len().min(CAPTURES_AT_ONCE);
    let mut shares = vec![Vec::new(); count];
    for (index, item) in items.into_iter().enumerate() {
        shares[index % count].push(item);
    }
    let partitions = shares
        .into_iter()
        .map(|items| {
            Arc::new(CapturesPartition {
                items,
                schema: Arc::clone(&schema),
                guard: Arc::clone(guard),
            }) as Arc<dyn PartitionStream>
        })
        .collect();
    Ok(Arc::new(
        StreamingTable::try_new(schema, partitions).map_err(|error| error.to_string())?,
    ))
}

async fn over_parts(
    parts: Vec<owc_store::PartFiles>,
    limits: QueryLimits,
    guard: &Arc<ReaderGuard>,
    shared: Option<&SessionContext>,
) -> Result<(SessionContext, bool), String> {
    let pending = parts.iter().flat_map(|p| &p.archives).any(|of| !of.ready());
    if pending {
        guard.readers().check_rows()?;
    }
    let parsed_bytes: u64 = parts.iter().map(|p| p.parsed_bytes).sum();
    let mut captures = Vec::new();
    let mut rows = Vec::new();
    let mut documents: Vec<(Part, DocumentsOf)> = Vec::new();
    for files in parts {
        rows.extend(files.ranges.into_iter().flatten());
        for of in files.archives {
            captures.push(CapturesOf(files.part.clone(), of.archive.clone()));
            if !of.files.is_empty() {
                documents.push((files.part.clone(), of));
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
        ("captures", captures_table(captures, guard)?),
        ("documents", documents_table(documents, guard)),
        (
            "dom",
            Arc::new(DomTable::new(files_for(RowsTable::Dom), guard)),
        ),
    ];
    for table in ROWS_TABLES {
        base.push((table.name(), rows_table(table, files_for(table), guard)));
    }
    let context = match shared {
        Some(ctx) => {
            SessionContext::new_with_config_rt(config(limits, parsed_bytes), ctx.runtime_env())
        }
        None => session(limits, parsed_bytes)?,
    };
    Ok((context_over(context, base).await?, pending))
}

pub(crate) fn session(limits: QueryLimits, parsed_bytes: u64) -> Result<SessionContext, String> {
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
    Ok(SessionContext::new_with_config_rt(
        config(limits, parsed_bytes),
        runtime,
    ))
}

fn config(limits: QueryLimits, parsed_bytes: u64) -> SessionConfig {
    let mut config = SessionConfig::new();
    let partitions = config
        .target_partitions()
        .min(limits.memory / (128 << 20))
        .max(2);
    config = config
        .with_target_partitions(partitions)
        .with_batch_size(1024)
        .with_sort_spill_reservation_bytes(1 << 20);
    config.options_mut().optimizer.prefer_hash_join =
        parsed_bytes > 0 && parsed_bytes <= limits.memory as u64 / 10;
    config.options_mut().execution.spill_compression = SpillCompression::Lz4Frame;
    config
}

pub(crate) async fn context_over(
    context: SessionContext,
    base: Vec<(&str, Arc<dyn TableProvider>)>,
) -> Result<SessionContext, String> {
    for (name, table) in base {
        context
            .register_table(name, table)
            .map_err(|error| error.to_string())?;
    }
    let functions = hosts::functions();
    for function in &functions {
        context.register_udf(function.clone());
    }
    for (name, sql) in VIEWS {
        let view = context
            .sql(sql)
            .await
            .map_err(|error| format!("the view {name}: {error}"))?
            .into_view();
        context
            .register_table(*name, view)
            .map_err(|error| error.to_string())?;
    }
    context.deregister_udf("suffix_of");
    Ok(context)
}

pub(crate) fn only_questions() -> SQLOptions {
    SQLOptions::new()
        .with_allow_ddl(false)
        .with_allow_dml(false)
        .with_allow_statements(false)
}

pub async fn ask(
    data: &Path,
    sql: &str,
    limits: QueryLimits,
    readers: &Arc<Readers>,
) -> Result<Answer, String> {
    let deadline = Instant::now() + limits.time;
    let guard = readers.enter();
    timeout_at(deadline, async {
        let tables = references(sql)?;
        let recent = if tables == Tables::Crawls {
            recent_limit(sql).await
        } else {
            None
        };
        let dir = data.to_path_buf();
        let pin = guard.clone();
        let (parts, summaries, missing) =
            tokio::task::spawn_blocking(move || -> Result<_, String> {
                let index = owc_crawl::index::Index::read(&dir).map_err(|e| e.to_string())?;
                let mut summaries = Vec::new();
                if tables != Tables::Pages
                    && let Some(db) = &index
                {
                    db.list(
                        None,
                        (i64::MAX, ""),
                        recent.unwrap_or(i64::MAX as usize).min(i64::MAX as usize),
                        |s, _| {
                            summaries.push(s);
                            Ok(())
                        },
                    )
                    .map_err(|e| e.to_string())?;
                }
                let parts = if tables == Tables::Crawls {
                    vec![]
                } else {
                    snapshot(&dir).map_err(|error| format!("reading the store: {error}"))?
                };
                let missing = match index {
                    Some(db) if tables != Tables::Crawls => !db
                        .local_coverage(
                            &dir,
                            &parts,
                            pin.readers(),
                            limits.memory / 8,
                            deadline.into_std(),
                        )
                        .map_err(|e| format!("checking crawl coverage: {e}"))?,
                    _ => false,
                };
                Ok((parts, summaries, missing))
            })
            .await
            .map_err(|e| e.to_string())??;

        let mut answer = ask_with_crawls(parts, &summaries, sql, limits, deadline, guard).await?;
        answer.rows_pending |= missing;
        Ok(answer)
    })
    .await
    .unwrap_or_else(|_| Err(limits.time_exceeded()))
}

pub async fn ask_snapshot(
    parts: Vec<owc_store::PartFiles>,
    sql: &str,
    limits: QueryLimits,
    deadline: Instant,
    guard: Arc<ReaderGuard>,
) -> Result<Answer, String> {
    ask_with_crawls(parts, &[], sql, limits, deadline, guard).await
}

pub async fn ask_with_crawls(
    parts: Vec<owc_store::PartFiles>,
    summaries: &[owc_crawl::index::Summary],
    sql: &str,
    limits: QueryLimits,
    deadline: Instant,
    guard: Arc<ReaderGuard>,
) -> Result<Answer, String> {
    let (context, rows_pending) = over_parts(parts, limits, &guard, None).await?;
    context
        .register_table("crawls", crawls::table(summaries)?)
        .map_err(|e| e.to_string())?;
    let frame = context
        .sql_with_options(sql, only_questions())
        .await
        .map_err(|error| limits.said(&error))?;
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
        rows_pending,
        columns,
        batches,
        limits,
        deadline,
        _guard: Some(guard),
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
