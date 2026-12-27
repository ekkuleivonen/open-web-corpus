use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use datafusion::arrow::array::{
    Array, AsArray, BooleanArray, BooleanBufferBuilder, RecordBatch, RecordBatchOptions,
    StringArray, StringBuilder, UInt32Array,
};
use datafusion::arrow::buffer::BooleanBuffer;
use datafusion::arrow::compute::{filter_record_batch, take_record_batch};
use datafusion::arrow::datatypes::{DataType, Field, Int64Type, Schema, SchemaRef};
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{Column, DFSchema, Statistics, exec_err};
use datafusion::error::{DataFusionError, Result};
use datafusion::execution::memory_pool::{MemoryConsumer, MemoryReservation};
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
use owc_store::{ReaderGuard, RowsFile, RowsTable, read_rows_batches_in_groups};
use tokio::sync::mpsc::Sender;

use crate::css::{NodeRows, Page as CssPage, Selector, no_format};
use crate::pruning::{build_pruning_predicate, plan_file_groups, statistics_of};

const MAX_OPEN_CHUNKS: usize = 4;
const BATCHES_WAITING: usize = 2;
const TEXT_BYTES: usize = 4 << 20;
const MARK_EVERY: usize = 32;
const NEEDED_FOR_TEXT: [&str; 5] = ["capture_id", "node_index", "text", "text_start", "text_end"];

pub fn schema() -> SchemaRef {
    RowsTable::Dom.schema()
}

#[derive(Debug)]
pub struct DomTable {
    schema: SchemaRef,
    selectors: Vec<Selector>,
    files: Vec<DomFile>,
    guard: Arc<ReaderGuard>,
}

impl DomTable {
    pub fn new(files: Vec<DomFile>, guard: &Arc<ReaderGuard>) -> DomTable {
        DomTable {
            schema: schema(),
            selectors: Vec::new(),
            files,
            guard: Arc::clone(guard),
        }
    }

    pub(crate) fn with_selector(&self, name: &str, selector: Selector) -> DomTable {
        let mut fields = self.schema.fields().to_vec();
        fields.push(Arc::new(Field::new(name, DataType::Boolean, true)));
        let mut selectors = self.selectors.clone();
        selectors.push(selector);
        DomTable {
            schema: Arc::new(Schema::new(fields)),
            selectors,
            files: self.files.clone(),
            guard: Arc::clone(&self.guard),
        }
    }
}

#[derive(Clone, Debug)]
pub struct DomFile {
    file: RowsFile,
    formats: Arc<Formats>,
}

impl DomFile {
    pub fn in_range(files: &[RowsFile]) -> Vec<DomFile> {
        let of = |table| {
            files
                .iter()
                .filter(move |file| file.table == table)
                .cloned()
        };
        let formats = Arc::new(Formats {
            captures: of(RowsTable::Captures).collect(),
            known: Mutex::new(None),
        });
        of(RowsTable::Dom)
            .map(|file| DomFile {
                file,
                formats: Arc::clone(&formats),
            })
            .collect()
    }
}

#[derive(Debug)]
struct Formats {
    captures: Vec<RowsFile>,
    known: Mutex<Option<Arc<KnownFormats>>>,
}

#[derive(Debug)]
struct KnownFormats {
    xml: HashMap<String, bool>,
    _memory: MemoryReservation,
}

impl KnownFormats {
    fn is_xml(&self, capture_id: &str) -> Result<bool> {
        let xml = self.xml.get(capture_id).copied();
        xml.ok_or_else(|| DataFusionError::Execution(no_format(capture_id)))
    }
}

impl Formats {
    fn read(
        &self,
        memory: &MemoryReservation,
        stop: &dyn Fn() -> bool,
    ) -> Result<Arc<KnownFormats>> {
        let mut known = self
            .known
            .lock()
            .map_err(|_| DataFusionError::Execution("reading page formats failed".to_owned()))?;
        if let Some(known) = known.as_ref() {
            return Ok(Arc::clone(known));
        }
        let memory = memory.new_empty();
        let schema = RowsTable::Captures.schema();
        let mut columns = [schema.index_of("capture_id")?, schema.index_of("format")?];
        columns.sort_unstable();
        let external = |error: std::io::Error| DataFusionError::External(Box::new(error));
        let mut xml = HashMap::new();
        for file in &self.captures {
            let malformed =
                || DataFusionError::Execution(format!("{} is malformed", file.path.display()));
            let batches =
                read_rows_batches_in_groups(file, Some(&columns), None, 8192).map_err(external)?;
            for batch in batches {
                if stop() {
                    return exec_err!("the question was stopped");
                }
                let batch = batch.map_err(external)?;
                let text = |name: &str| {
                    let column = batch.column_by_name(name);
                    let column = column.and_then(|column| column.as_string_opt::<i32>());
                    column.ok_or_else(malformed)
                };
                let (captures, formats) = (text("capture_id")?, text("format")?);
                let entry = 2 * size_of::<(String, bool)>();
                memory.try_grow(captures.values().len() + captures.len() * entry)?;
                for (capture_id, format) in captures.iter().zip(formats) {
                    let capture_id = capture_id.ok_or_else(malformed)?;
                    xml.insert(capture_id.to_owned(), format == Some("xml"));
                }
            }
        }
        let read = Arc::new(KnownFormats {
            xml,
            _memory: memory,
        });
        *known = Some(Arc::clone(&read));
        Ok(read)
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

pub(crate) fn unqualified(filter: &Expr) -> Result<Expr> {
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
        let stored = schema();
        let selectors: Vec<Selector> = read
            .range(stored.fields().len()..)
            .map(|at| self.selectors[at - stored.fields().len()].clone())
            .collect();
        let whole_pages = slices || !selectors.is_empty();
        if !selectors.is_empty() {
            read.insert(index("node_index")?);
        }
        let read: Vec<usize> = read.into_iter().collect();
        let read_schema = Arc::new(self.schema.project(&read)?);
        let known = DFSchema::try_from(Arc::clone(&read_schema))?;
        let predicates = filters
            .iter()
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
        let pruning_filters: Vec<Expr> = filters
            .iter()
            .filter(|filter| {
                !whole_pages
                    || filter
                        .column_refs()
                        .iter()
                        .all(|column| column.name == "capture_id")
            })
            .filter_map(|filter| unqualified(filter).ok())
            .collect();
        let pruning_predicate = build_pruning_predicate(&stored, &pruning_filters, state);
        let mut planned = Vec::new();
        let mut total_rows = 0usize;
        let mut total_bytes = 0usize;
        let mut exact_rows = filters.is_empty();
        for file in &self.files {
            if let Some(info) = plan_file_groups(&file.file, &stored, pruning_predicate.as_ref())? {
                if !info.exact_rows {
                    exact_rows = false;
                }
                total_rows = total_rows.saturating_add(info.rows);
                total_bytes = total_bytes.saturating_add(info.bytes);
                planned.push((file.clone(), info.row_groups));
            }
        }
        let part_count = planned.len().clamp(1, MAX_OPEN_CHUNKS);
        let mut partitions = vec![Vec::new(); part_count];
        for (index, item) in planned.into_iter().enumerate() {
            partitions[index % part_count].push(item);
        }
        let output = Arc::new(self.schema.project(&output)?);
        let stats = Arc::new(statistics_of(&output, total_rows, total_bytes, exact_rows));
        let scan = Scan {
            partitions,
            guard: Arc::clone(&self.guard),
            text_at: read_schema.index_of("text").ok(),
            stored: read
                .into_iter()
                .filter(|&at| at < stored.fields().len())
                .collect(),
            selectors,
            read: read_schema,
            output: Arc::clone(&output),
            positions,
            predicates,
            slices,
        };
        let properties = PlanProperties::new(
            EquivalenceProperties::new(output),
            Partitioning::UnknownPartitioning(part_count),
            EmissionType::Incremental,
            Boundedness::Bounded,
        );
        Ok(Arc::new(DomExec {
            scan: Arc::new(scan),
            properties: Arc::new(properties),
            stats,
        }))
    }
}

#[derive(Debug)]
struct Scan {
    partitions: Vec<Vec<(DomFile, Option<Vec<usize>>)>>,
    guard: Arc<ReaderGuard>,
    stored: Vec<usize>,
    selectors: Vec<Selector>,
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
    stats: Arc<Statistics>,
}

impl DisplayAs for DomExec {
    fn fmt_as(&self, _format: DisplayFormatType, f: &mut fmt::Formatter) -> fmt::Result {
        let chunks: usize = self.scan.partitions.iter().map(Vec::len).sum();
        write!(
            f,
            "DomExec: chunks={}, partitions={}",
            chunks,
            self.scan.partitions.len()
        )
    }
}

impl ExecutionPlan for DomExec {
    fn name(&self) -> &str {
        "DomExec"
    }

    fn properties(&self) -> &Arc<PlanProperties> {
        &self.properties
    }

    fn partition_statistics(&self, partition: Option<usize>) -> Result<Arc<Statistics>> {
        if partition.is_none() {
            return Ok(Arc::clone(&self.stats));
        }
        Ok(Arc::new(Statistics::new_unknown(&self.scan.output)))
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
        partition: usize,
        context: Arc<TaskContext>,
    ) -> Result<SendableRecordBatchStream> {
        let Some(files) = self.scan.partitions.get(partition).cloned() else {
            return Err(DataFusionError::Internal(format!(
                "DomExec partition {partition} out of range"
            )));
        };
        let batch_size = context.session_config().batch_size().max(1);
        let scan = Arc::clone(&self.scan);
        let batches = futures::stream::iter(files)
            .map(move |(file, row_groups)| {
                let memory = MemoryConsumer::new("css").register(context.memory_pool());
                chunk(Arc::clone(&scan), file, row_groups, batch_size, memory)
            })
            .flatten();
        Ok(Box::pin(RecordBatchStreamAdapter::new(
            Arc::clone(&self.scan.output),
            batches,
        )))
    }
}

fn chunk(
    scan: Arc<Scan>,
    file: DomFile,
    row_groups: Option<Vec<usize>>,
    batch_size: usize,
    memory: MemoryReservation,
) -> BoxStream<'static, Result<RecordBatch>> {
    let (sender, receiver) = tokio::sync::mpsc::channel(BATCHES_WAITING);
    let reading = tokio::task::spawn_blocking(move || {
        scan.guard.readers().wait_while_paused();
        let mut reading = Reading {
            scan: &scan,
            file: &file.file,
            formats: &file.formats,
            row_groups,
            sender: &sender,
            batch_size,
            memory,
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
    fn from_owned(capture_id: String, text: String) -> Page {
        let mut marks: Vec<usize> = text
            .char_indices()
            .step_by(MARK_EVERY)
            .map(|(at, _)| at)
            .collect();
        if text.chars().count().is_multiple_of(MARK_EVERY) {
            marks.push(text.len());
        }
        Page {
            capture_id,
            text,
            marks,
        }
    }

    fn new(capture_id: &str, text: &str) -> Page {
        Self::from_owned(capture_id.to_owned(), text.to_owned())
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

struct Matched<'a> {
    selectors: &'a [Selector],
    formats: &'a KnownFormats,
    stop: &'a dyn Fn() -> bool,
    memory: &'a mut MemoryReservation,
    rows: Vec<BooleanBufferBuilder>,
    page: Option<(String, usize, CssPage)>,
}

impl Matched<'_> {
    fn account(&mut self) -> Result<()> {
        let rows: usize = self.rows.iter().map(|rows| rows.capacity() / 8).sum();
        let page = self.page.as_ref().map_or(0, |(_, _, page)| page.bytes());
        self.memory.try_resize(rows + page)
    }

    fn read(&mut self, captures: &StringArray, nodes: &NodeRows) -> Result<()> {
        let before = self.rows.first().map_or(0, BooleanBufferBuilder::len);
        for rows in &mut self.rows {
            rows.append_n(captures.len(), false);
        }
        for row in 0..captures.len() {
            let capture_id = captures.value(row);
            if nodes.node_index.value(row) == 0 {
                self.end_page()?;
                let page = CssPage::new(self.formats.is_xml(capture_id)?);
                self.page = Some((capture_id.to_owned(), before + row, page));
            }
            let whole = |(page, first, _): &(String, usize, _)| {
                page == capture_id && first + nodes.node_index.value(row) as usize == before + row
            };
            if !self.page.as_ref().is_some_and(whole) {
                self.page = None;
            }
            if let Some((_, _, elements)) = &mut self.page {
                elements.add(nodes, row);
            }
        }
        self.account()
    }

    fn end_page(&mut self) -> Result<()> {
        self.account()?;
        let Some((_, first, page)) = self.page.take() else {
            return Ok(());
        };
        for (selector, rows) in self.selectors.iter().zip(&mut self.rows) {
            for node_index in page.matches(selector, self.stop) {
                rows.set_bit(first + node_index as usize, true);
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<BooleanBuffer>> {
        self.end_page()?;
        self.account()?;
        let rows = self.rows.iter_mut();
        Ok(rows.map(BooleanBufferBuilder::finish).collect())
    }
}

enum PageState {
    Deferred { capture_id: String, text: String },
    Ready(Page),
}

struct Reading<'a> {
    scan: &'a Scan,
    file: &'a RowsFile,
    formats: &'a Formats,
    row_groups: Option<Vec<usize>>,
    sender: &'a Sender<Result<RecordBatch>>,
    batch_size: usize,
    memory: MemoryReservation,
    page: Option<PageState>,
}

fn rows(count: usize) -> RecordBatchOptions {
    RecordBatchOptions::new().with_row_count(Some(count))
}

impl Reading<'_> {
    fn malformed(&self) -> DataFusionError {
        DataFusionError::Execution(format!("{} is malformed", self.file.path.display()))
    }

    fn all(&mut self) -> Result<()> {
        let mut batches = read_rows_batches_in_groups(
            self.file,
            Some(&self.scan.stored),
            self.row_groups.clone(),
            self.batch_size,
        )
        .map_err(|error| DataFusionError::External(Box::new(error)))?;
        let matched = self.matched()?;
        let mut first = 0;
        loop {
            if self.sender.is_closed() {
                break;
            }
            let Some(batch) = batches.next() else {
                break;
            };
            let batch = batch.map_err(|error| DataFusionError::External(Box::new(error)))?;
            let batch = self.with_matches(batch, &matched, first)?;
            first += batch.num_rows();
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

    fn matched(&mut self) -> Result<Vec<BooleanBuffer>> {
        if self.scan.selectors.is_empty() {
            return Ok(Vec::new());
        }
        let columns = std::iter::once("capture_id")
            .chain(NodeRows::COLUMNS)
            .map(|name| Ok(RowsTable::Dom.schema().index_of(name)?))
            .collect::<Result<Vec<_>>>()?;
        let mut sorted = columns.clone();
        sorted.sort_unstable();
        let batches = read_rows_batches_in_groups(
            self.file,
            Some(&sorted),
            self.row_groups.clone(),
            self.batch_size,
        )
        .map_err(|error| DataFusionError::External(Box::new(error)))?;
        let sender = self.sender;
        let stop = || sender.is_closed();
        let formats = self.formats.read(&self.memory, &stop)?;
        let selectors = &self.scan.selectors;
        let file = self.file;
        let malformed =
            || DataFusionError::Execution(format!("{} is malformed", file.path.display()));
        let mut matched = Matched {
            selectors,
            formats: &formats,
            stop: &stop,
            memory: &mut self.memory,
            rows: selectors
                .iter()
                .map(|_| BooleanBufferBuilder::new(0))
                .collect(),
            page: None,
        };
        for batch in batches {
            if stop() {
                break;
            }
            let batch = batch.map_err(|error| DataFusionError::External(Box::new(error)))?;
            let column = |name: &str| batch.column_by_name(name).cloned();
            let nodes = NodeRows::COLUMNS
                .iter()
                .map(|name| column(name))
                .collect::<Option<Vec<_>>>()
                .and_then(|columns| NodeRows::new(&columns));
            let captures = column("capture_id");
            let (Some(nodes), Some(captures)) = (
                nodes,
                captures.as_ref().and_then(|ids| ids.as_string_opt::<i32>()),
            ) else {
                return Err(malformed());
            };
            matched.read(captures, &nodes)?;
        }
        matched.finish()
    }

    fn with_matches(
        &self,
        batch: RecordBatch,
        matched: &[BooleanBuffer],
        first: usize,
    ) -> Result<RecordBatch> {
        if matched.is_empty() {
            return Ok(batch);
        }
        let mut columns = batch.columns().to_vec();
        for rows in matched {
            if first + batch.num_rows() > rows.len() {
                return Err(self.malformed());
            }
            let rows = rows.slice(first, batch.num_rows());
            columns.push(Arc::new(BooleanArray::from(rows)));
        }
        Ok(RecordBatch::try_new(Arc::clone(&self.scan.read), columns)?)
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
        let mut pending: Option<usize> = None;
        for row in 0..batch.num_rows() {
            if nodes.value(row) == 0 {
                if texts.is_null(row) {
                    return Err(self.malformed());
                }
                self.page = None;
                pending = Some(row);
            }
            if keep.is_some_and(|keep| !keep[row]) {
                continue;
            }
            if let Some(page_row) = pending.take() {
                self.page = Some(PageState::Ready(Page::new(
                    ids.value(page_row),
                    texts.value(page_row),
                )));
            } else {
                match self.page.take() {
                    Some(PageState::Deferred { capture_id, text }) => {
                        if capture_id != ids.value(row) {
                            return Err(self.malformed());
                        }
                        self.page = Some(PageState::Ready(Page::from_owned(capture_id, text)));
                    }
                    other => self.page = other,
                }
            }
            let text = match self.page.as_ref() {
                Some(PageState::Ready(page)) if page.capture_id == ids.value(row) => {
                    page.slice(starts.value(row), ends.value(row))
                }
                _ => None,
            }
            .ok_or_else(|| self.malformed())?;
            let full = sliced.values_slice().len().saturating_add(text.len()) > TEXT_BYTES
                || kept.len() >= self.batch_size;
            if full && !self.send_sliced(batch, &mut kept, &mut sliced)? {
                return Ok(false);
            }
            sliced.append_value(text);
            kept.push(u32::try_from(row).map_err(|_| self.malformed())?);
        }
        if let Some(page_row) = pending {
            self.page = Some(PageState::Deferred {
                capture_id: ids.value(page_row).to_owned(),
                text: texts.value(page_row).to_owned(),
            });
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
