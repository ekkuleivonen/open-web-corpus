use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::catalog::empty::EmptyTable;
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::tree_node::TreeNodeRecursion;
use datafusion::datasource::TableType;
use datafusion::error::{DataFusionError, Result as DataFusionResult};
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::logical_expr::Expr;
use datafusion::physical_expr::{EquivalenceProperties, PhysicalExpr};
use datafusion::physical_plan::execution_plan::{Boundedness, EmissionType};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{
    DisplayAs, DisplayFormatType, ExecutionPlan, Partitioning, PlanProperties,
};
use owc_store::{RowsTable, read_rows_batches};
use tokio::sync::mpsc;

const MAX_OPEN_SEGMENTS: usize = 4;
const BATCH_SIZE: usize = 4096;
const CHANNEL_BATCHES: usize = 2;

pub fn rows_table(table: RowsTable, folders: Vec<PathBuf>) -> Arc<dyn TableProvider> {
    let schema = table.schema();
    if folders.is_empty() {
        return Arc::new(EmptyTable::new(schema));
    }
    Arc::new(RowsProvider {
        table,
        schema,
        folders,
    })
}

#[derive(Debug)]
struct RowsProvider {
    table: RowsTable,
    schema: SchemaRef,
    folders: Vec<PathBuf>,
}

#[async_trait]
impl TableProvider for RowsProvider {
    fn schema(&self) -> SchemaRef {
        Arc::clone(&self.schema)
    }

    fn table_type(&self) -> TableType {
        TableType::Base
    }

    async fn scan(
        &self,
        _state: &dyn Session,
        projection: Option<&[usize]>,
        _filters: &[Expr],
        limit: Option<usize>,
    ) -> DataFusionResult<Arc<dyn ExecutionPlan>> {
        let schema = match projection {
            Some(indices) => Arc::new(self.schema.project(indices)?),
            None => Arc::clone(&self.schema),
        };
        let count = self.folders.len().min(MAX_OPEN_SEGMENTS);
        let mut partitions = vec![Vec::new(); count];
        for (index, folder) in self.folders.iter().enumerate() {
            partitions[index % count].push(folder.clone());
        }
        let properties = Arc::new(PlanProperties::new(
            EquivalenceProperties::new(Arc::clone(&schema)),
            Partitioning::UnknownPartitioning(partitions.len()),
            EmissionType::Incremental,
            Boundedness::Bounded,
        ));
        Ok(Arc::new(RowsExec {
            table: self.table,
            schema,
            projection: projection.map(<[usize]>::to_vec),
            limit,
            partitions,
            properties,
        }))
    }
}

#[derive(Debug)]
struct RowsExec {
    table: RowsTable,
    schema: SchemaRef,
    projection: Option<Vec<usize>>,
    limit: Option<usize>,
    partitions: Vec<Vec<PathBuf>>,
    properties: Arc<PlanProperties>,
}

impl DisplayAs for RowsExec {
    fn fmt_as(&self, _t: DisplayFormatType, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "RowsExec: table={}, partitions={}",
            self.table.name(),
            self.partitions.len()
        )
    }
}

impl ExecutionPlan for RowsExec {
    fn name(&self) -> &str {
        "RowsExec"
    }

    fn properties(&self) -> &Arc<PlanProperties> {
        &self.properties
    }

    fn apply_expressions(
        &self,
        _f: &mut dyn FnMut(&Arc<dyn PhysicalExpr>) -> DataFusionResult<TreeNodeRecursion>,
    ) -> DataFusionResult<TreeNodeRecursion> {
        Ok(TreeNodeRecursion::Continue)
    }

    fn children(&self) -> Vec<&Arc<dyn ExecutionPlan>> {
        Vec::new()
    }

    fn with_new_children(
        self: Arc<Self>,
        children: Vec<Arc<dyn ExecutionPlan>>,
    ) -> DataFusionResult<Arc<dyn ExecutionPlan>> {
        if !children.is_empty() {
            return Err(DataFusionError::Internal(
                "RowsExec takes no children".to_owned(),
            ));
        }
        Ok(self)
    }

    fn execute(
        &self,
        partition: usize,
        _context: Arc<TaskContext>,
    ) -> DataFusionResult<SendableRecordBatchStream> {
        let Some(folders) = self.partitions.get(partition).cloned() else {
            return Err(DataFusionError::Internal(format!(
                "RowsExec partition {partition} out of range"
            )));
        };
        let table = self.table;
        let projection = self.projection.clone();
        let limit = self.limit;
        let (sender, receiver) = mpsc::channel(CHANNEL_BATCHES);
        tokio::task::spawn_blocking(move || {
            let mut remaining = limit;
            for folder in folders {
                if remaining == Some(0) || sender.is_closed() {
                    return;
                }
                let mut batches =
                    match read_rows_batches(&folder, table, projection.as_deref(), BATCH_SIZE) {
                        Ok(batches) => batches,
                        Err(error) => {
                            let _ = sender
                                .blocking_send(Err(DataFusionError::External(Box::new(error))));
                            return;
                        }
                    };
                loop {
                    if remaining == Some(0) || sender.is_closed() {
                        return;
                    }
                    let Some(batch) = batches.next() else {
                        break;
                    };
                    let mut batch = match batch {
                        Ok(batch) => batch,
                        Err(error) => {
                            let _ = sender
                                .blocking_send(Err(DataFusionError::External(Box::new(error))));
                            return;
                        }
                    };
                    if batch.num_rows() == 0 {
                        continue;
                    }
                    if let Some(left) = remaining.as_mut() {
                        if batch.num_rows() > *left {
                            batch = batch.slice(0, *left);
                        }
                        *left -= batch.num_rows();
                    }
                    if sender.blocking_send(Ok(batch)).is_err() {
                        return;
                    }
                }
            }
        });
        let stream = futures::stream::unfold(receiver, |mut receiver| async move {
            receiver.recv().await.map(|item| (item, receiver))
        });
        Ok(Box::pin(RecordBatchStreamAdapter::new(
            Arc::clone(&self.schema),
            stream,
        )))
    }
}
