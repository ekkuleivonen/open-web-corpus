use std::fmt;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use datafusion::arrow::array::RecordBatch;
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
use owc_store::{
    DocumentsOf, Part, ReaderGuard, RowsTable, documents_schema, read_document_batches,
    read_rows_batches,
};
use tokio::sync::mpsc;

const MAX_OPEN_SEGMENTS: usize = 4;
const BATCH_SIZE: usize = 4096;
const DOCUMENT_BATCH_SIZE: usize = 256;
const CHANNEL_BATCHES: usize = 2;

pub fn rows_table(
    table: RowsTable,
    folders: Vec<PathBuf>,
    guard: &Arc<ReaderGuard>,
) -> Arc<dyn TableProvider> {
    let schema = table.schema();
    if folders.is_empty() {
        return Arc::new(EmptyTable::new(schema));
    }
    Arc::new(RowsProvider {
        kind: TableKind::Rows(table),
        schema,
        items: folders.into_iter().map(Item::Folder).collect(),
        guard: Arc::clone(guard),
    })
}

pub fn documents_table(
    sources: Vec<(Part, DocumentsOf)>,
    guard: &Arc<ReaderGuard>,
) -> Arc<dyn TableProvider> {
    let schema = documents_schema();
    if sources.is_empty() {
        return Arc::new(EmptyTable::new(schema));
    }
    Arc::new(RowsProvider {
        kind: TableKind::Documents,
        schema,
        items: sources
            .into_iter()
            .map(|(part, of)| Item::Document { part, of })
            .collect(),
        guard: Arc::clone(guard),
    })
}

#[derive(Clone, Copy, Debug)]
enum TableKind {
    Rows(RowsTable),
    Documents,
}

impl TableKind {
    fn name(self) -> &'static str {
        match self {
            TableKind::Rows(table) => table.name(),
            TableKind::Documents => "documents",
        }
    }
}

#[derive(Clone, Debug)]
enum Item {
    Folder(PathBuf),
    Document { part: Part, of: DocumentsOf },
}

#[derive(Debug)]
struct RowsProvider {
    kind: TableKind,
    schema: SchemaRef,
    items: Vec<Item>,
    guard: Arc<ReaderGuard>,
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
        let count = self.items.len().min(MAX_OPEN_SEGMENTS);
        let mut partitions = vec![Vec::new(); count];
        for (index, item) in self.items.iter().enumerate() {
            partitions[index % count].push(item.clone());
        }
        let properties = Arc::new(PlanProperties::new(
            EquivalenceProperties::new(Arc::clone(&schema)),
            Partitioning::UnknownPartitioning(partitions.len()),
            EmissionType::Incremental,
            Boundedness::Bounded,
        ));
        Ok(Arc::new(RowsExec {
            kind: self.kind,
            schema,
            projection: projection.map(<[usize]>::to_vec),
            limit,
            partitions,
            properties,
            guard: Arc::clone(&self.guard),
        }))
    }
}

#[derive(Debug)]
struct RowsExec {
    kind: TableKind,
    schema: SchemaRef,
    projection: Option<Vec<usize>>,
    limit: Option<usize>,
    partitions: Vec<Vec<Item>>,
    properties: Arc<PlanProperties>,
    guard: Arc<ReaderGuard>,
}

impl DisplayAs for RowsExec {
    fn fmt_as(&self, _t: DisplayFormatType, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "RowsExec: table={}, partitions={}",
            self.kind.name(),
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
        let Some(items) = self.partitions.get(partition).cloned() else {
            return Err(DataFusionError::Internal(format!(
                "RowsExec partition {partition} out of range"
            )));
        };
        let kind = self.kind;
        let projection = self.projection.clone();
        let limit = self.limit;
        let (sender, receiver) = mpsc::channel(CHANNEL_BATCHES);
        let guard = Arc::clone(&self.guard);
        tokio::task::spawn_blocking(move || {
            let mut remaining = limit;
            for item in items {
                guard.readers().wait_while_paused();
                if remaining == Some(0) || sender.is_closed() {
                    return;
                }
                let mut batches = match open_batches(kind, &item, projection.as_deref(), remaining)
                {
                    Ok(batches) => batches,
                    Err(error) => {
                        let _ =
                            sender.blocking_send(Err(DataFusionError::External(Box::new(error))));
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

fn open_batches(
    kind: TableKind,
    item: &Item,
    projection: Option<&[usize]>,
    limit: Option<usize>,
) -> io::Result<Box<dyn Iterator<Item = io::Result<RecordBatch>>>> {
    match (kind, item) {
        (TableKind::Rows(table), Item::Folder(folder)) => {
            let batch_size = limit.map_or(BATCH_SIZE, |left| left.min(BATCH_SIZE));
            Ok(Box::new(read_rows_batches(
                folder, table, projection, batch_size,
            )?))
        }
        (TableKind::Documents, Item::Document { part, of }) => {
            let batch_size =
                limit.map_or(DOCUMENT_BATCH_SIZE, |left| left.min(DOCUMENT_BATCH_SIZE));
            Ok(Box::new(read_document_batches(
                part, of, projection, batch_size,
            )?))
        }
        _ => unreachable!("item kind always matches table kind"),
    }
}
