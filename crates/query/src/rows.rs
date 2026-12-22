use std::collections::HashSet;
use std::fmt;
use std::io;
use std::sync::Arc;

use async_trait::async_trait;
use datafusion::arrow::array::RecordBatch;
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::catalog::empty::EmptyTable;
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::Statistics;
use datafusion::common::tree_node::TreeNodeRecursion;
use datafusion::datasource::TableType;
use datafusion::error::{DataFusionError, Result as DataFusionResult};
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::logical_expr::{Expr, TableProviderFilterPushDown};
use datafusion::physical_expr::{EquivalenceProperties, PhysicalExpr};
use datafusion::physical_plan::execution_plan::{Boundedness, EmissionType};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{
    DisplayAs, DisplayFormatType, ExecutionPlan, Partitioning, PlanProperties,
};
use owc_store::{
    DocumentsOf, ReaderGuard, RowsFile, RowsTable, Segment, documents_schema,
    read_document_batches_filtered, read_rows_batches_in_groups,
};
use tokio::sync::mpsc;

use crate::pruning::{
    build_pruning_predicate, plan_file_groups, range_matches, statistics_of, wanted_capture_ids,
};

const MAX_OPEN_CHUNKS: usize = 4;
const BATCH_SIZE: usize = 4096;
const DOCUMENT_BATCH_SIZE: usize = 256;
const CHANNEL_BATCHES: usize = 2;

pub fn rows_table(
    table: RowsTable,
    files: Vec<RowsFile>,
    guard: &Arc<ReaderGuard>,
) -> Arc<dyn TableProvider> {
    let schema = table.schema();
    if files.is_empty() {
        return Arc::new(EmptyTable::new(schema));
    }
    Arc::new(RowsProvider {
        table: table.name(),
        kind: Some(table),
        schema,
        items: files.into_iter().map(Item::File).collect(),
        guard: Arc::clone(guard),
    })
}

pub fn documents_table(
    sources: Vec<(Segment, DocumentsOf)>,
    guard: &Arc<ReaderGuard>,
) -> Arc<dyn TableProvider> {
    let schema = documents_schema();
    if sources.is_empty() {
        return Arc::new(EmptyTable::new(schema));
    }
    Arc::new(RowsProvider {
        table: "documents",
        kind: None,
        schema,
        items: sources
            .into_iter()
            .map(|(segment, of)| Item::Document { segment, of })
            .collect(),
        guard: Arc::clone(guard),
    })
}

#[derive(Clone, Debug)]
enum Item {
    File(RowsFile),
    Document { segment: Segment, of: DocumentsOf },
}

#[derive(Clone, Debug)]
enum PlannedItem {
    File {
        file: RowsFile,
        row_groups: Option<Vec<usize>>,
    },
    Document {
        segment: Segment,
        of: DocumentsOf,
        wanted_ids: Option<Arc<HashSet<String>>>,
    },
}

#[derive(Debug)]
struct RowsProvider {
    table: &'static str,
    kind: Option<RowsTable>,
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

    fn supports_filters_pushdown(
        &self,
        filters: &[&Expr],
    ) -> DataFusionResult<Vec<TableProviderFilterPushDown>> {
        Ok(vec![TableProviderFilterPushDown::Inexact; filters.len()])
    }

    async fn scan(
        &self,
        state: &dyn Session,
        projection: Option<&[usize]>,
        filters: &[Expr],
        limit: Option<usize>,
    ) -> DataFusionResult<Arc<dyn ExecutionPlan>> {
        let schema = match projection {
            Some(indices) => Arc::new(self.schema.project(indices)?),
            None => Arc::clone(&self.schema),
        };
        let predicate = if self.kind.is_some() {
            build_pruning_predicate(&self.schema, filters, state)
        } else {
            None
        };
        let wanted_ids = if self.kind.is_none() {
            wanted_capture_ids(filters).map(Arc::new)
        } else {
            None
        };
        let mut planned = Vec::new();
        let mut total_rows = 0usize;
        let mut total_bytes = 0usize;
        let mut exact_rows = filters.is_empty();
        for item in &self.items {
            match item {
                Item::File(file) => {
                    if self.kind == Some(RowsTable::Captures)
                        && let Some(bounds) = &file.bounds
                        && !range_matches(bounds, filters)
                    {
                        continue;
                    }
                    if let Some((row_groups, rows, bytes)) =
                        plan_file_groups(file, &self.schema, predicate.as_ref())
                    {
                        if file.rows.is_none() && file.format != owc_store::RowsFormat::Parquet {
                            exact_rows = false;
                        }
                        total_rows = total_rows.saturating_add(rows);
                        total_bytes = total_bytes.saturating_add(bytes);
                        planned.push(PlannedItem::File {
                            file: file.clone(),
                            row_groups,
                        });
                    }
                }
                Item::Document { segment, of } => {
                    if let Some(ids) = &wanted_ids
                        && ids.is_empty()
                    {
                        continue;
                    }
                    let rows = of.count() as usize;
                    let bytes: usize = of
                        .files
                        .iter()
                        .map(|f| usize::try_from(f.bytes.saturating_mul(4)).unwrap_or(usize::MAX))
                        .sum();
                    exact_rows = false;
                    total_rows = total_rows.saturating_add(rows);
                    total_bytes = total_bytes.saturating_add(bytes);
                    planned.push(PlannedItem::Document {
                        segment: segment.clone(),
                        of: of.clone(),
                        wanted_ids: wanted_ids.clone(),
                    });
                }
            }
        }
        let count = planned.len().clamp(1, MAX_OPEN_CHUNKS);
        let mut partitions = vec![Vec::new(); count];
        for (index, item) in planned.into_iter().enumerate() {
            partitions[index % count].push(item);
        }
        let properties = Arc::new(PlanProperties::new(
            EquivalenceProperties::new(Arc::clone(&schema)),
            Partitioning::UnknownPartitioning(partitions.len()),
            EmissionType::Incremental,
            Boundedness::Bounded,
        ));
        let stats = Arc::new(statistics_of(&schema, total_rows, total_bytes, exact_rows));
        Ok(Arc::new(RowsExec {
            table: self.table,
            schema,
            projection: projection.map(<[usize]>::to_vec),
            limit,
            partitions,
            properties,
            stats,
            guard: Arc::clone(&self.guard),
        }))
    }
}

#[derive(Debug)]
struct RowsExec {
    table: &'static str,
    schema: SchemaRef,
    projection: Option<Vec<usize>>,
    limit: Option<usize>,
    partitions: Vec<Vec<PlannedItem>>,
    properties: Arc<PlanProperties>,
    stats: Arc<Statistics>,
    guard: Arc<ReaderGuard>,
}

impl DisplayAs for RowsExec {
    fn fmt_as(&self, _t: DisplayFormatType, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let files: usize = self.partitions.iter().map(Vec::len).sum();
        write!(
            f,
            "RowsExec: table={}, files={}, partitions={}",
            self.table,
            files,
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

    fn partition_statistics(&self, partition: Option<usize>) -> DataFusionResult<Arc<Statistics>> {
        if partition.is_none() {
            return Ok(Arc::clone(&self.stats));
        }
        Ok(Arc::new(Statistics::new_unknown(&self.schema)))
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
                let mut batches = match open_batches(&item, projection.as_deref(), remaining) {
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
    item: &PlannedItem,
    projection: Option<&[usize]>,
    limit: Option<usize>,
) -> io::Result<Box<dyn Iterator<Item = io::Result<RecordBatch>>>> {
    match item {
        PlannedItem::File { file, row_groups } => {
            let batch_size = limit.map_or(BATCH_SIZE, |left| left.min(BATCH_SIZE));
            Ok(Box::new(read_rows_batches_in_groups(
                file,
                projection,
                row_groups.clone(),
                batch_size,
            )?))
        }
        PlannedItem::Document {
            segment,
            of,
            wanted_ids,
        } => {
            let batch_size =
                limit.map_or(DOCUMENT_BATCH_SIZE, |left| left.min(DOCUMENT_BATCH_SIZE));
            Ok(Box::new(read_document_batches_filtered(
                segment,
                of,
                projection,
                batch_size,
                wanted_ids.as_deref(),
            )?))
        }
    }
}
