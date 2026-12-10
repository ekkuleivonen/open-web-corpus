mod captures;
mod column;
mod links;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use datafusion::arrow::array::{Array, RecordBatch};
use datafusion::arrow::datatypes::{DataType, Schema, SchemaRef};
use datafusion::arrow::util::display::{ArrayFormatter, FormatOptions};
use datafusion::catalog::TableProvider;
use datafusion::catalog::empty::EmptyTable;
use datafusion::catalog::streaming::StreamingTable;
use datafusion::error::DataFusionError;
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::streaming::PartitionStream;
use datafusion::prelude::{SQLOptions, SessionContext};
use owc_store::{Part, rows_folder, sealed_links, sealed_records, sealed_segments};

use crate::captures::{CAPTURES, Capture};
use crate::column::Column;
use crate::links::LINKS;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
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
    let segments =
        sealed_segments(data).map_err(|error| format!("reading the store: {error}"))?;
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

pub async fn run(data: &Path, sql: &str) -> Result<Answer, String> {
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
    let batches = frame.collect().await.map_err(|error| error.to_string())?;
    let mut rows = Vec::new();
    let options = FormatOptions::default();
    for batch in &batches {
        let nulls: Vec<_> = batch
            .columns()
            .iter()
            .map(|array| array.logical_nulls())
            .collect();
        let formatters = batch
            .columns()
            .iter()
            .map(|array| ArrayFormatter::try_new(array.as_ref(), &options))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        for index in 0..batch.num_rows() {
            rows.push(
                nulls
                    .iter()
                    .zip(&formatters)
                    .map(|(nulls, formatter)| {
                        nulls
                            .as_ref()
                            .is_none_or(|nulls| nulls.is_valid(index))
                            .then(|| formatter.value(index).to_string())
                    })
                    .collect(),
            );
        }
    }
    Ok(Answer { columns, rows })
}
