mod captures;
mod column;
mod dom;
mod hosts;
mod rows;

use std::path::{Path, PathBuf};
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
use datafusion::error::DataFusionError;
use datafusion::execution::disk_manager::{DiskManagerBuilder, DiskManagerMode};
use datafusion::execution::runtime_env::RuntimeEnvBuilder;
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::streaming::PartitionStream;
use datafusion::prelude::{SQLOptions, SessionConfig, SessionContext};
use futures::StreamExt;
use owc_store::{Part, RowsTable, documents_schema, rows_folder, sealed_records, sealed_segments};
use sysinfo::System;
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
    pub time: Duration,
    pub output: usize,
}

impl QueryLimits {
    pub fn of_this_machine() -> Result<QueryLimits, String> {
        QueryLimits::offering(None)
    }

    pub fn offering(memory: Option<u64>) -> Result<QueryLimits, String> {
        let memory = match memory {
            Some(memory) => memory,
            None => {
                let mut system = System::new()
                    .map_err(|error| format!("reading this machine's memory: {error}"))?;
                system.refresh_memory();
                system.total_memory()
            }
        };
        Ok(QueryLimits {
            memory: usize::try_from(memory / 2).unwrap_or(usize::MAX),
            time: Duration::from_secs(120),
            output: 80 << 20,
        })
    }

    pub fn output_exceeded(&self) -> String {
        format!(
            "the answer is more than {}, the most one query may send; narrow the query",
            size(self.output)
        )
    }

    fn time_exceeded(&self) -> String {
        format!(
            "the query took more than {} seconds, the most one query may take; narrow the query",
            self.time.as_secs_f64()
        )
    }

    fn said(&self, error: &DataFusionError) -> String {
        match error.find_root() {
            DataFusionError::ResourcesExhausted(_) => format!(
                "the query needed more than {} of memory, the most one query may use; narrow the query",
                size(self.memory)
            ),
            _ => error.to_string(),
        }
    }
}

fn size(bytes: usize) -> String {
    format!("{} MiB", bytes >> 20)
}

pub struct Answer {
    pub columns: Vec<String>,
    batches: SendableRecordBatchStream,
    limits: QueryLimits,
    deadline: Instant,
}

impl Answer {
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

pub async fn tables() -> Result<Vec<(String, Vec<(String, String)>)>, String> {
    let mut base: Vec<(&str, Arc<dyn TableProvider>)> = vec![
        ("captures", Arc::new(EmptyTable::new(schema_of(CAPTURES)))),
        ("documents", Arc::new(EmptyTable::new(documents_schema()))),
        ("dom", Arc::new(EmptyTable::new(dom::schema()))),
    ];
    for table in ROWS_TABLES {
        base.push((table.name(), Arc::new(EmptyTable::new(table.schema()))));
    }
    let context = context_over(SessionContext::new(), base).await?;
    let mut tables = Vec::new();
    for name in ["captures", "documents", "dom"]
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

#[derive(Debug)]
struct CapturesPartition {
    part: Part,
    path: PathBuf,
    schema: SchemaRef,
}

impl PartitionStream for CapturesPartition {
    fn schema(&self) -> &SchemaRef {
        &self.schema
    }

    fn execute(&self, _context: Arc<TaskContext>) -> SendableRecordBatchStream {
        let part = self.part.clone();
        let path = self.path.clone();
        let schema = Arc::clone(&self.schema);
        let batch = async move {
            tokio::task::spawn_blocking(move || read_captures(part, path, schema))
                .await
                .map_err(|error| DataFusionError::External(Box::new(error)))?
        };
        Box::pin(RecordBatchStreamAdapter::new(
            Arc::clone(&self.schema),
            futures::stream::once(batch),
        ))
    }
}

fn read_captures(
    part: Part,
    path: PathBuf,
    schema: SchemaRef,
) -> Result<RecordBatch, DataFusionError> {
    let rows: Vec<Capture> = sealed_records(&part, &path)
        .map_err(|error| DataFusionError::External(Box::new(error)))?
        .into_iter()
        .map(|stored| Capture::new(part.clone(), stored))
        .collect();
    let arrays = CAPTURES.iter().map(|column| column.array(&rows)).collect();
    Ok(RecordBatch::try_new(schema, arrays)?)
}

fn captures_table(segments: Vec<(Part, PathBuf)>) -> Result<Arc<dyn TableProvider>, String> {
    let schema = schema_of(CAPTURES);
    if segments.is_empty() {
        return Ok(Arc::new(EmptyTable::new(schema)));
    }
    let partitions = segments
        .into_iter()
        .map(|(part, path)| {
            Arc::new(CapturesPartition {
                part,
                path,
                schema: Arc::clone(&schema),
            }) as Arc<dyn PartitionStream>
        })
        .collect();
    Ok(Arc::new(
        StreamingTable::try_new(schema, partitions).map_err(|error| error.to_string())?,
    ))
}

async fn corpus(data: &Path, memory: usize) -> Result<SessionContext, String> {
    let segments = sealed_segments(data).map_err(|error| format!("reading the store: {error}"))?;
    let documents: Vec<(Part, PathBuf, PathBuf)> = segments
        .iter()
        .filter_map(|(part, path)| {
            rows_folder(path).map(|folder| (part.clone(), path.clone(), folder))
        })
        .collect();
    let folders: Vec<PathBuf> = documents
        .iter()
        .map(|(_, _, folder)| folder.clone())
        .collect();
    let mut base: Vec<(&str, Arc<dyn TableProvider>)> = vec![
        ("captures", captures_table(segments)?),
        ("documents", documents_table(documents)),
        ("dom", Arc::new(DomTable::new(folders.clone()))),
    ];
    for table in ROWS_TABLES {
        base.push((table.name(), rows_table(table, folders.clone())));
    }
    let runtime = RuntimeEnvBuilder::new()
        .with_memory_limit(memory, 1.0)
        .with_disk_manager_builder(
            DiskManagerBuilder::default().with_mode(DiskManagerMode::Disabled),
        )
        .build_arc()
        .map_err(|error| error.to_string())?;
    context_over(
        SessionContext::new_with_config_rt(SessionConfig::new(), runtime),
        base,
    )
    .await
}

async fn context_over(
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
    for function in &functions {
        context.deregister_udf(function.name());
    }
    Ok(context)
}

fn only_questions() -> SQLOptions {
    SQLOptions::new()
        .with_allow_ddl(false)
        .with_allow_dml(false)
        .with_allow_statements(false)
}

pub async fn ask(data: &Path, sql: &str, limits: QueryLimits) -> Result<Answer, String> {
    let deadline = Instant::now() + limits.time;
    timeout_at(deadline, planned(data, sql, limits, deadline))
        .await
        .unwrap_or_else(|_| Err(limits.time_exceeded()))
}

async fn planned(
    data: &Path,
    sql: &str,
    limits: QueryLimits,
    deadline: Instant,
) -> Result<Answer, String> {
    let context = corpus(data, limits.memory).await?;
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
    let batches = frame
        .execute_stream()
        .await
        .map_err(|error| limits.said(&error))?;
    Ok(Answer {
        columns,
        batches,
        limits,
        deadline,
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
