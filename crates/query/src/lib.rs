mod captures;
mod column;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use datafusion::arrow::array::{Array, RecordBatch};
use datafusion::arrow::datatypes::{Schema, SchemaRef};
use datafusion::arrow::util::display::{ArrayFormatter, FormatOptions};
use datafusion::catalog::TableProvider;
use datafusion::catalog::empty::EmptyTable;
use datafusion::catalog::streaming::StreamingTable;
use datafusion::error::DataFusionError;
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::streaming::PartitionStream;
use datafusion::prelude::{SQLOptions, SessionContext};
use owc_store::{Part, sealed_records, sealed_segments};

use crate::captures::{CAPTURES, Capture};
use crate::column::Column;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
}

pub fn tables() -> Vec<(&'static str, Vec<(&'static str, &'static str)>)> {
    vec![("captures", described(CAPTURES))]
}

fn described<Row>(columns: &[Column<Row>]) -> Vec<(&'static str, &'static str)> {
    columns
        .iter()
        .map(|column| (column.name(), column.type_name()))
        .collect()
}

fn schema_of<Row>(columns: &[Column<Row>]) -> SchemaRef {
    Arc::new(Schema::new(
        columns.iter().map(Column::field).collect::<Vec<_>>(),
    ))
}

#[derive(Debug)]
struct Segment {
    part: Part,
    path: PathBuf,
    schema: SchemaRef,
}

impl PartitionStream for Segment {
    fn schema(&self) -> &SchemaRef {
        &self.schema
    }

    fn execute(&self, _context: Arc<TaskContext>) -> SendableRecordBatchStream {
        let part = self.part.clone();
        let path = self.path.clone();
        let schema = Arc::clone(&self.schema);
        let batch = async move {
            tokio::task::spawn_blocking(move || captures_of(part, &path, schema))
                .await
                .map_err(|error| DataFusionError::External(Box::new(error)))?
        };
        Box::pin(RecordBatchStreamAdapter::new(
            Arc::clone(&self.schema),
            futures::stream::once(batch),
        ))
    }
}

fn captures_of(part: Part, path: &Path, schema: SchemaRef) -> Result<RecordBatch, DataFusionError> {
    let rows: Vec<Capture> = sealed_records(&part, path)
        .map_err(|error| DataFusionError::External(Box::new(error)))?
        .into_iter()
        .map(|stored| Capture::new(part.clone(), stored))
        .collect();
    let arrays = CAPTURES.iter().map(|column| column.array(&rows)).collect();
    Ok(RecordBatch::try_new(schema, arrays)?)
}

fn corpus(data: &Path) -> Result<SessionContext, String> {
    let schema = schema_of(CAPTURES);
    let segments: Vec<Arc<dyn PartitionStream>> = sealed_segments(data)
        .map_err(|error| format!("reading the store: {error}"))?
        .into_iter()
        .map(|(part, path)| {
            Arc::new(Segment {
                part,
                path,
                schema: Arc::clone(&schema),
            }) as Arc<dyn PartitionStream>
        })
        .collect();
    let captures: Arc<dyn TableProvider> = if segments.is_empty() {
        Arc::new(EmptyTable::new(schema))
    } else {
        Arc::new(StreamingTable::try_new(schema, segments).map_err(|error| error.to_string())?)
    };
    let context = SessionContext::new();
    context
        .register_table("captures", captures)
        .map_err(|error| error.to_string())?;
    Ok(context)
}

fn only_questions() -> SQLOptions {
    SQLOptions::new()
        .with_allow_ddl(false)
        .with_allow_dml(false)
        .with_allow_statements(false)
}

pub async fn run(data: &Path, sql: &str) -> Result<Answer, String> {
    let context = corpus(data)?;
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
