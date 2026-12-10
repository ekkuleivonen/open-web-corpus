mod captures;
mod column;
mod links;

use std::path::{Path, PathBuf};
use std::sync::Arc;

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
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::streaming::PartitionStream;
use datafusion::prelude::{SQLOptions, SessionContext};
use futures::StreamExt;
use owc_store::{Part, rows_folder, sealed_links, sealed_records, sealed_segments};

use crate::captures::{CAPTURES, Capture};
use crate::column::Column;
use crate::links::LINKS;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Integer(i64),
    Float(f64),
    Boolean(bool),
    Text(String),
}

pub struct Answer {
    pub columns: Vec<String>,
    batches: SendableRecordBatchStream,
}

impl Answer {
    pub async fn next_rows(&mut self) -> Option<Result<Vec<Vec<Value>>, String>> {
        let batch = match self.batches.next().await? {
            Ok(batch) => batch,
            Err(error) => return Some(Err(error.to_string())),
        };
        Some(rows_of(&batch).map_err(|error| error.to_string()))
    }
}

const VIEWS: &[(&str, &str)] = &[("pages", include_str!("pages.sql"))];

pub async fn tables() -> Result<Vec<(String, Vec<(String, String)>)>, String> {
    let context = context_over(
        Arc::new(EmptyTable::new(schema_of(CAPTURES))),
        Arc::new(EmptyTable::new(schema_of(LINKS))),
    )
    .await?;
    let mut tables = Vec::new();
    for name in ["captures", "links"]
        .into_iter()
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
        DataType::Utf8 => "text".to_owned(),
        DataType::Int64 => "integer".to_owned(),
        DataType::Boolean => "boolean".to_owned(),
        DataType::Timestamp(..) => "timestamp".to_owned(),
        other => other.to_string(),
    }
}

fn schema_of<Row>(columns: &[Column<Row>]) -> SchemaRef {
    Arc::new(Schema::new(
        columns.iter().map(Column::field).collect::<Vec<_>>(),
    ))
}

#[derive(Clone, Debug)]
enum Source {
    Captures(Part, PathBuf),
    Links(PathBuf),
}

#[derive(Debug)]
struct Partition {
    source: Source,
    schema: SchemaRef,
}

impl PartitionStream for Partition {
    fn schema(&self) -> &SchemaRef {
        &self.schema
    }

    fn execute(&self, _context: Arc<TaskContext>) -> SendableRecordBatchStream {
        let source = self.source.clone();
        let schema = Arc::clone(&self.schema);
        let batch = async move {
            tokio::task::spawn_blocking(move || read(source, schema))
                .await
                .map_err(|error| DataFusionError::External(Box::new(error)))?
        };
        Box::pin(RecordBatchStreamAdapter::new(
            Arc::clone(&self.schema),
            futures::stream::once(batch),
        ))
    }
}

fn read(source: Source, schema: SchemaRef) -> Result<RecordBatch, DataFusionError> {
    let external = |error: std::io::Error| DataFusionError::External(Box::new(error));
    let arrays = match source {
        Source::Captures(part, path) => {
            let rows: Vec<Capture> = sealed_records(&part, &path)
                .map_err(external)?
                .into_iter()
                .map(|stored| Capture::new(part.clone(), stored))
                .collect();
            CAPTURES.iter().map(|column| column.array(&rows)).collect()
        }
        Source::Links(folder) => {
            let rows = sealed_links(&folder).map_err(external)?;
            LINKS.iter().map(|column| column.array(&rows)).collect()
        }
    };
    Ok(RecordBatch::try_new(schema, arrays)?)
}

fn table(schema: SchemaRef, sources: Vec<Source>) -> Result<Arc<dyn TableProvider>, String> {
    if sources.is_empty() {
        return Ok(Arc::new(EmptyTable::new(schema)));
    }
    let partitions = sources
        .into_iter()
        .map(|source| {
            Arc::new(Partition {
                source,
                schema: Arc::clone(&schema),
            }) as Arc<dyn PartitionStream>
        })
        .collect();
    Ok(Arc::new(
        StreamingTable::try_new(schema, partitions).map_err(|error| error.to_string())?,
    ))
}

async fn corpus(data: &Path) -> Result<SessionContext, String> {
    let segments = sealed_segments(data).map_err(|error| format!("reading the store: {error}"))?;
    let links = segments
        .iter()
        .filter_map(|(_, path)| rows_folder(path))
        .map(Source::Links)
        .collect();
    let captures = segments
        .into_iter()
        .map(|(part, path)| Source::Captures(part, path))
        .collect();
    context_over(
        table(schema_of(CAPTURES), captures)?,
        table(schema_of(LINKS), links)?,
    )
    .await
}

async fn context_over(
    captures: Arc<dyn TableProvider>,
    links: Arc<dyn TableProvider>,
) -> Result<SessionContext, String> {
    let context = SessionContext::new();
    for (name, table) in [("captures", captures), ("links", links)] {
        context
            .register_table(name, table)
            .map_err(|error| error.to_string())?;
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
    Ok(context)
}

fn only_questions() -> SQLOptions {
    SQLOptions::new()
        .with_allow_ddl(false)
        .with_allow_dml(false)
        .with_allow_statements(false)
}

pub async fn ask(data: &Path, sql: &str) -> Result<Answer, String> {
    let context = corpus(data).await?;
    let frame = context
        .sql_with_options(sql, only_questions())
        .await
        .map_err(|error| error.to_string())?;
    let columns = frame
        .schema()
        .fields()
        .iter()
        .map(|field| field.name().clone())
        .collect();
    let batches = frame
        .execute_stream()
        .await
        .map_err(|error| error.to_string())?;
    Ok(Answer { columns, batches })
}

fn rows_of(batch: &RecordBatch) -> Result<Vec<Vec<Value>>, ArrowError> {
    let cells = batch
        .columns()
        .iter()
        .map(values_of)
        .collect::<Result<Vec<_>, _>>()?;
    Ok((0..batch.num_rows())
        .map(|index| cells.iter().map(|column| column[index].clone()).collect())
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
