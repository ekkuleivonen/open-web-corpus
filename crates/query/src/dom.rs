use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use datafusion::arrow::array::{
    Array, ArrayRef, AsArray, BooleanArray, RecordBatch, RecordBatchOptions, StringArray,
    StringBuilder, UInt32Array,
};
use datafusion::arrow::compute::{filter_record_batch, take_record_batch};
use datafusion::arrow::datatypes::{DataType, Field, Int64Type, Schema, SchemaRef};
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{Column, DFSchema};
use datafusion::error::{DataFusionError, Result};
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::logical_expr::{Expr, TableProviderFilterPushDown, TableType};
use datafusion::physical_expr::{EquivalenceProperties, PhysicalExpr};
use datafusion::physical_plan::execution_plan::{Boundedness, EmissionType};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{
    DisplayAs, DisplayFormatType, ExecutionPlan, Partitioning, PlanProperties,
    ReplaceChildrenOptions,
};
use futures::StreamExt;
use futures::stream::BoxStream;
use owc_store::{dom_columns, sealed_dom};
use tokio::sync::mpsc::Sender;

use crate::captures::hex;

const MAX_OPEN_SEGMENTS: usize = 4;
const BATCHES_WAITING: usize = 2;
const TEXT_BYTES: usize = 4 << 20;
const MARK_EVERY: usize = 32;
const NEEDED_FOR_TEXT: [&str; 5] = ["capture_id", "node_index", "text", "text_start", "text_end"];

pub fn schema() -> SchemaRef {
    let fields: Vec<Field> = dom_columns()
        .fields()
        .iter()
        .map(|field| {
            let data_type = match field.data_type() {
                DataType::FixedSizeBinary(_) => DataType::Utf8,
                other => other.clone(),
            };
            Field::new(field.name(), data_type, true)
        })
        .collect();
    Arc::new(Schema::new(fields))
}

#[derive(Debug)]
pub struct DomTable {
    schema: SchemaRef,
    folders: Vec<PathBuf>,
}

impl DomTable {
    pub fn new(folders: Vec<PathBuf>) -> DomTable {
        DomTable {
            schema: schema(),
            folders,
        }
    }
}

fn pushable(filter: &Expr) -> bool {
    !filter.is_volatile()
        && !filter.contains_outer()
        && filter
            .column_refs()
            .iter()
            .all(|column| column.name != "text")
}

fn unqualified(filter: &Expr) -> Result<Expr> {
    filter
        .clone()
        .transform(|expr| {
            Ok(match expr {
                Expr::Column(column) => {
                    Transformed::yes(Expr::Column(Column::new_unqualified(column.name)))
                }
                other => Transformed::no(other),
            })
        })
        .map(|transformed| transformed.data)
}

#[async_trait]
impl TableProvider for DomTable {
    fn schema(&self) -> SchemaRef {
        Arc::clone(&self.schema)
    }

    fn table_type(&self) -> TableType {
        TableType::Base
    }

    fn supports_filters_pushdown(
        &self,
        filters: &[&Expr],
    ) -> Result<Vec<TableProviderFilterPushDown>> {
        Ok(filters
            .iter()
            .map(|filter| {
                if pushable(filter) {
                    TableProviderFilterPushDown::Exact
                } else {
                    TableProviderFilterPushDown::Unsupported
                }
            })
            .collect())
    }

    async fn scan(
        &self,
        state: &dyn Session,
        projection: Option<&[usize]>,
        filters: &[Expr],
        _limit: Option<usize>,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        let output = projection.map_or_else(
            || (0..self.schema.fields().len()).collect(),
            <[usize]>::to_vec,
        );
        let index = |name: &str| self.schema.index_of(name);
        let filters: Vec<&Expr> = filters.iter().filter(|filter| pushable(filter)).collect();
        let mut read: BTreeSet<usize> = output.iter().copied().collect();
        for filter in &filters {
            for column in filter.column_refs() {
                read.insert(index(&column.name)?);
            }
        }
        let slices = read.contains(&index("text")?);
        if slices {
            for name in NEEDED_FOR_TEXT {
                read.insert(index(name)?);
            }
        }
        let read: Vec<usize> = read.into_iter().collect();
        let read_schema = Arc::new(self.schema.project(&read)?);
        let known = DFSchema::try_from(Arc::clone(&read_schema))?;
        let predicates = filters
            .into_iter()
            .map(|filter| state.create_physical_expr(unqualified(filter)?, &known))
            .collect::<Result<_>>()?;
        let positions = output
            .iter()
            .map(|wanted| {
                read.iter().position(|at| at == wanted).ok_or_else(|| {
                    DataFusionError::Internal("a projected column is not read".to_owned())
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let output = Arc::new(self.schema.project(&output)?);
        let scan = Scan {
            folders: self.folders.clone(),
            text_at: read_schema.index_of("text").ok(),
            stored: read,
            read: read_schema,
            output: Arc::clone(&output),
            positions,
            predicates,
            slices,
        };
        let properties = PlanProperties::new(
            EquivalenceProperties::new(output),
            Partitioning::UnknownPartitioning(1),
            EmissionType::Incremental,
            Boundedness::Bounded,
        );
        Ok(Arc::new(DomExec {
            scan: Arc::new(scan),
            properties: Arc::new(properties),
        }))
    }
}

#[derive(Debug)]
struct Scan {
    folders: Vec<PathBuf>,
    stored: Vec<usize>,
    read: SchemaRef,
    output: SchemaRef,
    positions: Vec<usize>,
    predicates: Vec<Arc<dyn PhysicalExpr>>,
    slices: bool,
    text_at: Option<usize>,
}

#[derive(Debug)]
struct DomExec {
    scan: Arc<Scan>,
    properties: Arc<PlanProperties>,
}

impl DisplayAs for DomExec {
    fn fmt_as(&self, _format: DisplayFormatType, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "DomExec: segments={}", self.scan.folders.len())
    }
}

impl ExecutionPlan for DomExec {
    fn name(&self) -> &str {
        "DomExec"
    }

    fn properties(&self) -> &Arc<PlanProperties> {
        &self.properties
    }

    fn children(&self) -> Vec<&Arc<dyn ExecutionPlan>> {
        Vec::new()
    }

    fn apply_expressions(
        &self,
        _apply: &mut dyn FnMut(&Arc<dyn PhysicalExpr>) -> Result<TreeNodeRecursion>,
    ) -> Result<TreeNodeRecursion> {
        Ok(TreeNodeRecursion::Continue)
    }

    fn replace_children(
        self: Arc<Self>,
        _children: Vec<Arc<dyn ExecutionPlan>>,
        _options: ReplaceChildrenOptions,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        Ok(self)
    }

    fn with_new_children(
        self: Arc<Self>,
        _children: Vec<Arc<dyn ExecutionPlan>>,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        Ok(self)
    }

    fn execute(
        &self,
        _partition: usize,
        context: Arc<TaskContext>,
    ) -> Result<SendableRecordBatchStream> {
        let batch_size = context.session_config().batch_size().max(1);
        let scan = Arc::clone(&self.scan);
        let batches = futures::stream::iter(scan.folders.clone())
            .map(move |folder| segment(Arc::clone(&scan), folder, batch_size))
            .flatten_unordered(MAX_OPEN_SEGMENTS);
        Ok(Box::pin(RecordBatchStreamAdapter::new(
            Arc::clone(&self.scan.output),
            batches,
        )))
    }
}

fn segment(
    scan: Arc<Scan>,
    folder: PathBuf,
    batch_size: usize,
) -> BoxStream<'static, Result<RecordBatch>> {
    let (sender, receiver) = tokio::sync::mpsc::channel(BATCHES_WAITING);
    let reading = tokio::task::spawn_blocking(move || {
        let mut reading = Reading {
            scan: &scan,
            folder: &folder,
            sender: &sender,
            batch_size,
            page: None,
        };
        if let Err(error) = reading.all() {
            let _ = sender.blocking_send(Err(error));
        }
    });
    let batches = futures::stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|batch| (batch, receiver))
    });
    let ended = futures::stream::once(reading).filter_map(|ended| async move {
        ended
            .err()
            .map(|error| Err(DataFusionError::External(Box::new(error))))
    });
    batches.chain(ended).boxed()
}

struct Page {
    capture_id: String,
    text: String,
    marks: Vec<usize>,
}

impl Page {
    fn new(capture_id: &str, text: &str) -> Page {
        let mut marks: Vec<usize> = text
            .char_indices()
            .step_by(MARK_EVERY)
            .map(|(at, _)| at)
            .collect();
        if text.chars().count().is_multiple_of(MARK_EVERY) {
            marks.push(text.len());
        }
        Page {
            capture_id: capture_id.to_owned(),
            text: text.to_owned(),
            marks,
        }
    }

    fn byte_at(&self, character: i64) -> Option<usize> {
        let character = usize::try_from(character).ok()?;
        let mark = *self.marks.get(character / MARK_EVERY)?;
        self.text[mark..]
            .char_indices()
            .map(|(at, _)| mark + at)
            .chain(std::iter::once(self.text.len()))
            .nth(character % MARK_EVERY)
    }

    fn slice(&self, start: i64, end: i64) -> Option<&str> {
        self.text.get(self.byte_at(start)?..self.byte_at(end)?)
    }
}

struct Reading<'a> {
    scan: &'a Scan,
    folder: &'a Path,
    sender: &'a Sender<Result<RecordBatch>>,
    batch_size: usize,
    page: Option<Page>,
}

fn rows(count: usize) -> RecordBatchOptions {
    RecordBatchOptions::new().with_row_count(Some(count))
}

impl Reading<'_> {
    fn malformed(&self) -> DataFusionError {
        DataFusionError::Execution(format!(
            "{} is malformed",
            self.folder.join("dom.parquet").display()
        ))
    }

    fn all(&mut self) -> Result<()> {
        let batches = sealed_dom(self.folder, &self.scan.stored, self.batch_size)
            .map_err(|error| DataFusionError::External(Box::new(error)))?;
        for stored in batches {
            if self.sender.is_closed() {
                break;
            }
            let stored = stored.map_err(|error| DataFusionError::External(Box::new(error)))?;
            let batch = self.typed(&stored)?;
            let keep = self.keep(&batch)?;
            let going = if self.scan.slices {
                self.sliced(&batch, keep.as_deref())?
            } else {
                match keep {
                    Some(keep) => {
                        self.send(&filter_record_batch(&batch, &BooleanArray::from(keep))?)?
                    }
                    None => self.send(&batch)?,
                }
            };
            if !going {
                break;
            }
        }
        Ok(())
    }

    fn typed(&self, stored: &RecordBatch) -> Result<RecordBatch> {
        let columns = self
            .scan
            .read
            .fields()
            .iter()
            .map(|field| {
                let column = stored
                    .column_by_name(field.name())
                    .ok_or_else(|| self.malformed())?;
                if field.name() != "capture_id" {
                    return Ok(Arc::clone(column));
                }
                let ids = column
                    .as_fixed_size_binary_opt()
                    .filter(|ids| ids.value_length() == 32)
                    .ok_or_else(|| self.malformed())?;
                Ok(Arc::new(ids.iter().map(|id| id.map(hex)).collect::<StringArray>()) as ArrayRef)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(RecordBatch::try_new_with_options(
            Arc::clone(&self.scan.read),
            columns,
            &rows(stored.num_rows()),
        )?)
    }

    fn keep(&self, batch: &RecordBatch) -> Result<Option<Vec<bool>>> {
        let mut keep: Option<Vec<bool>> = None;
        for predicate in &self.scan.predicates {
            let values = predicate.evaluate(batch)?.into_array(batch.num_rows())?;
            let values = values.as_boolean_opt().ok_or_else(|| {
                DataFusionError::Execution("a filter on dom is not true or false".to_owned())
            })?;
            let kept = keep.get_or_insert_with(|| vec![true; batch.num_rows()]);
            for (row, kept) in kept.iter_mut().enumerate() {
                *kept = *kept && values.is_valid(row) && values.value(row);
            }
        }
        Ok(keep)
    }

    fn sliced(&mut self, batch: &RecordBatch, keep: Option<&[bool]>) -> Result<bool> {
        let column = |name: &str| batch.column_by_name(name).ok_or_else(|| self.malformed());
        let ids = column("capture_id")?
            .as_string_opt::<i32>()
            .ok_or_else(|| self.malformed())?;
        let texts = column("text")?
            .as_string_opt::<i32>()
            .ok_or_else(|| self.malformed())?;
        let integers = |name: &str| {
            let integers = column(name)?
                .as_primitive_opt::<Int64Type>()
                .ok_or_else(|| self.malformed())?;
            if integers.null_count() > 0 {
                return Err(self.malformed());
            }
            Ok(integers)
        };
        let nodes = integers("node_index")?;
        let starts = integers("text_start")?;
        let ends = integers("text_end")?;
        if ids.null_count() > 0 {
            return Err(self.malformed());
        }
        let mut kept = Vec::new();
        let mut sliced = StringBuilder::new();
        for row in 0..batch.num_rows() {
            if nodes.value(row) == 0 {
                if texts.is_null(row) {
                    return Err(self.malformed());
                }
                self.page = Some(Page::new(ids.value(row), texts.value(row)));
            }
            if keep.is_some_and(|keep| !keep[row]) {
                continue;
            }
            let text = self
                .page
                .as_ref()
                .filter(|page| page.capture_id == ids.value(row))
                .and_then(|page| page.slice(starts.value(row), ends.value(row)))
                .ok_or_else(|| self.malformed())?;
            let full = sliced.values_slice().len().saturating_add(text.len()) > TEXT_BYTES
                || kept.len() >= self.batch_size;
            if full && !self.send_sliced(batch, &mut kept, &mut sliced)? {
                return Ok(false);
            }
            sliced.append_value(text);
            kept.push(u32::try_from(row).map_err(|_| self.malformed())?);
        }
        self.send_sliced(batch, &mut kept, &mut sliced)
    }

    fn send_sliced(
        &self,
        batch: &RecordBatch,
        kept: &mut Vec<u32>,
        sliced: &mut StringBuilder,
    ) -> Result<bool> {
        if kept.is_empty() {
            return Ok(true);
        }
        let text_at = self.scan.text_at.ok_or_else(|| self.malformed())?;
        let taken = take_record_batch(batch, &UInt32Array::from(std::mem::take(kept)))?;
        let mut columns = taken.columns().to_vec();
        columns[text_at] = Arc::new(sliced.finish());
        self.send(&RecordBatch::try_new_with_options(
            Arc::clone(&self.scan.read),
            columns,
            &rows(taken.num_rows()),
        )?)
    }

    fn send(&self, batch: &RecordBatch) -> Result<bool> {
        if batch.num_rows() == 0 {
            return Ok(true);
        }
        let columns = self
            .scan
            .positions
            .iter()
            .map(|&at| Arc::clone(batch.column(at)))
            .collect();
        let output = RecordBatch::try_new_with_options(
            Arc::clone(&self.scan.output),
            columns,
            &rows(batch.num_rows()),
        )?;
        Ok(self.sender.blocking_send(Ok(output)).is_ok())
    }
}
