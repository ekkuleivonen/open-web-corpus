use std::any::Any;
use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use datafusion::arrow::array::{
    ArrayRef, AsArray, Float64Array, RecordBatch, RecordBatchOptions, StringArray,
    TimestampNanosecondArray,
};
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef, TimeUnit};
use datafusion::catalog::{Session, TableFunctionArgs, TableFunctionImpl, TableProvider};
use datafusion::common::tree_node::{Transformed, TreeNodeRecursion};
use datafusion::common::{DFSchema, ScalarValue, TableReference, plan_err};
use datafusion::datasource::{TableType, provider_as_source, source_as_provider};
use datafusion::error::{DataFusionError, Result};
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::logical_expr::utils::conjunction;
use datafusion::logical_expr::{
    Expr, Extension, LogicalPlan, TableProviderFilterPushDown, TableScan,
};
use datafusion::physical_expr::{
    EquivalenceProperties, PhysicalExpr, PhysicalSortExpr, expressions,
};
use datafusion::physical_plan::execution_plan::{Boundedness, EmissionType};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{
    DisplayAs, DisplayFormatType, ExecutionPlan, Partitioning, PlanProperties,
};
use datafusion::prelude::SessionContext;
use datafusion_proto::logical_plan::LogicalExtensionCodec;
use owc_store::{
    FoundPage, Match, ReaderGuard, Readers, Search, SearchedPages, Segment, WordCounts, hex,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use url::Url;

pub const NAME: &str = "search";
const FIRST_BATCH: usize = 64;
const LARGEST_BATCH: usize = 1024;
const BATCHES_WAITING: usize = 2;

static SCHEMA: LazyLock<SchemaRef> = LazyLock::new(|| {
    Arc::new(Schema::new(vec![
        Field::new("url", DataType::Utf8, true),
        Field::new("host", DataType::Utf8, true),
        Field::new("site", DataType::Utf8, true),
        Field::new("title", DataType::Utf8, true),
        Field::new("capture_id", DataType::Utf8, false),
        Field::new(
            "observed_at",
            DataType::Timestamp(TimeUnit::Nanosecond, Some("UTC".into())),
            true,
        ),
        Field::new("score", DataType::Float64, false),
        Field::new("snippet", DataType::Utf8, true),
    ]))
});

pub(crate) fn schema() -> SchemaRef {
    Arc::clone(&SCHEMA)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Asked {
    text: String,
    counts: Option<WordCounts>,
}

fn parse(text: &str) -> Result<Search> {
    match Search::parse(text) {
        Some(search) => Ok(search),
        None => plan_err!("search('…') needs at least one word to look for"),
    }
}

#[derive(Debug)]
pub(crate) struct Source {
    pub segments: Vec<(Segment, u32)>,
    pub guard: Arc<ReaderGuard>,
}

#[derive(Debug)]
struct SearchFunction(Option<Arc<Source>>);

impl TableFunctionImpl for SearchFunction {
    fn call_with_args(&self, args: TableFunctionArgs) -> Result<Arc<dyn TableProvider>> {
        let [
            Expr::Literal(
                ScalarValue::Utf8(Some(text))
                | ScalarValue::Utf8View(Some(text))
                | ScalarValue::LargeUtf8(Some(text)),
                _,
            ),
        ] = args.exprs()
        else {
            return plan_err!("search takes the words to look for as one piece of text");
        };
        parse(text)?;
        Ok(Arc::new(SearchTable {
            asked: Asked {
                text: text.clone(),
                counts: None,
            },
            source: self.0.clone(),
        }))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SearchTable {
    asked: Asked,
    source: Option<Arc<Source>>,
}

fn table_of(scan: &TableScan) -> Option<SearchTable> {
    let provider = source_as_provider(&scan.source).ok()?;
    provider.downcast_ref::<SearchTable>().cloned()
}

pub(crate) fn is_search(scan: &TableScan) -> bool {
    table_of(scan).is_some()
}

pub(crate) fn register(context: &SessionContext, source: Option<Arc<Source>>) {
    let function = Arc::new(SearchFunction(source));
    context.register_udtf(NAME, function.clone());
    context.register_udtf(&NAME.to_ascii_uppercase(), function);
}

pub(crate) fn texts(plan: &LogicalPlan) -> BTreeSet<String> {
    let mut texts = BTreeSet::new();
    let _ = plan.apply_with_subqueries(|node| {
        if let LogicalPlan::TableScan(scan) = node
            && let Some(table) = table_of(scan)
        {
            texts.insert(table.asked.text);
        }
        Ok(TreeNodeRecursion::Continue)
    });
    texts
}

pub(crate) fn with_counts(
    plan: LogicalPlan,
    counts: impl Fn(&str) -> Option<WordCounts>,
) -> Result<LogicalPlan> {
    replace(plan, |mut table| {
        table.asked.counts = counts(&table.asked.text);
        Ok(table)
    })
}

pub(crate) fn bind(plan: LogicalPlan, context: &SessionContext) -> Result<LogicalPlan> {
    let function = context.table_function(NAME)?;
    let function: &dyn Any = function.function().as_ref();
    let source = function
        .downcast_ref::<SearchFunction>()
        .and_then(|function| function.0.clone());
    replace(plan, |mut table| {
        table.source.clone_from(&source);
        Ok(table)
    })
}

fn replace(
    plan: LogicalPlan,
    change: impl Fn(SearchTable) -> Result<SearchTable>,
) -> Result<LogicalPlan> {
    plan.transform_up_with_subqueries(|node| {
        let LogicalPlan::TableScan(mut scan) = node else {
            return Ok(Transformed::no(node));
        };
        let Some(table) = table_of(&scan) else {
            return Ok(Transformed::no(LogicalPlan::TableScan(scan)));
        };
        scan.source = provider_as_source(Arc::new(change(table)?));
        Ok(Transformed::yes(LogicalPlan::TableScan(scan)))
    })
    .map(|plan| plan.data)
}

pub fn count_words(
    texts: &[String],
    segments: &[(Segment, u32)],
    readers: &Arc<Readers>,
) -> io::Result<Vec<WordCounts>> {
    let pages = SearchedPages::open(readers, segments)?;
    texts
        .iter()
        .map(|text| pages.count(&parse(text).map_err(io::Error::other)?))
        .collect()
}

#[derive(Debug)]
pub(crate) struct SearchCodec;

impl LogicalExtensionCodec for SearchCodec {
    fn try_decode(&self, _: &[u8], _: &[LogicalPlan], _: &TaskContext) -> Result<Extension> {
        plan_err!("unsupported remote SQL operation")
    }

    fn try_encode(&self, _: &Extension, _: &mut Vec<u8>) -> Result<()> {
        plan_err!("unsupported remote SQL operation")
    }

    fn try_decode_table_provider(
        &self,
        bytes: &[u8],
        _: &TableReference,
        table_schema: SchemaRef,
        _: &TaskContext,
    ) -> Result<Arc<dyn TableProvider>> {
        if table_schema != schema() {
            return plan_err!("unrecognised remote SQL table");
        }
        let asked: Asked =
            serde_json::from_slice(bytes).map_err(|e| DataFusionError::External(e.into()))?;
        parse(&asked.text)?;
        Ok(Arc::new(SearchTable {
            asked,
            source: None,
        }))
    }

    fn try_encode_table_provider(
        &self,
        _: &TableReference,
        table: Arc<dyn TableProvider>,
        bytes: &mut Vec<u8>,
    ) -> Result<()> {
        let Some(table) = table.downcast_ref::<SearchTable>() else {
            return plan_err!("unrecognised remote SQL table");
        };
        serde_json::to_writer(bytes, &table.asked).map_err(|e| DataFusionError::External(e.into()))
    }
}

fn pushable(filter: &Expr) -> bool {
    !filter.is_volatile()
        && !filter.contains_outer()
        && filter
            .column_refs()
            .iter()
            .all(|column| column.name != "snippet")
}

#[async_trait]
impl TableProvider for SearchTable {
    fn schema(&self) -> SchemaRef {
        schema()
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
                if self.source.is_some() && pushable(filter) {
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
        limit: Option<usize>,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        let Some(source) = self.source.clone() else {
            return plan_err!("search has no assigned pages");
        };
        let columns: Vec<usize> =
            projection.map_or_else(|| (0..SCHEMA.fields().len()).collect(), <[usize]>::to_vec);
        let filters = filters
            .iter()
            .map(crate::dom::unqualified)
            .collect::<Result<Vec<_>>>()?;
        let filter = conjunction(filters)
            .map(|filter| state.create_physical_expr(filter, &DFSchema::try_from(schema())?))
            .transpose()?;
        let projected = Arc::new(SCHEMA.project(&columns)?);
        let mut order = EquivalenceProperties::new(Arc::clone(&projected));
        if let Ok(score) = expressions::col("score", &projected) {
            order.add_ordering([PhysicalSortExpr::new_default(score).desc()]);
        }
        Ok(Arc::new(SearchExec {
            asked: self.asked.clone(),
            source,
            columns,
            filter,
            most: limit,
            schema: projected,
            properties: Arc::new(PlanProperties::new(
                order,
                Partitioning::UnknownPartitioning(1),
                EmissionType::Incremental,
                Boundedness::Bounded,
            )),
        }))
    }
}

#[derive(Clone, Debug)]
struct SearchExec {
    asked: Asked,
    source: Arc<Source>,
    columns: Vec<usize>,
    filter: Option<Arc<dyn PhysicalExpr>>,
    most: Option<usize>,
    schema: SchemaRef,
    properties: Arc<PlanProperties>,
}

struct Row {
    found: Match,
    page: Option<FoundPage>,
}

fn columns_of(rows: &[Row], columns: &[usize], snippet: impl Fn(&str) -> String) -> Vec<ArrayRef> {
    let page = |row: &Row| row.page.as_ref().map(|page| page.url.clone());
    let hosts = || {
        rows.iter()
            .map(|row| Url::parse(&page(row)?).ok()?.host_str().map(str::to_owned))
    };
    let pages = || rows.iter().map(|row| row.page.as_ref());
    columns
        .iter()
        .map(|&at| -> ArrayRef {
            match SCHEMA.field(at).name().as_str() {
                "url" => Arc::new(rows.iter().map(page).collect::<StringArray>()),
                "host" => Arc::new(hosts().collect::<StringArray>()),
                "site" => Arc::new(
                    hosts()
                        .map(|host| owc_address::site(&host?))
                        .collect::<StringArray>(),
                ),
                "title" => Arc::new(
                    pages()
                        .map(|page| page?.title.as_deref())
                        .collect::<StringArray>(),
                ),
                "capture_id" => {
                    Arc::new(StringArray::from_iter_values(pages().map(|page| {
                        page.map_or_else(String::new, |p| hex(&p.capture_id))
                    })))
                }
                "observed_at" => Arc::new(
                    pages()
                        .map(|page| Some(page?.observed_at))
                        .collect::<TimestampNanosecondArray>()
                        .with_timezone("UTC"),
                ),
                "score" => Arc::new(Float64Array::from_iter_values(
                    rows.iter().map(|row| row.found.score),
                )),
                _ => Arc::new(
                    pages()
                        .map(|page| Some(snippet(page?.text.as_deref()?)))
                        .collect::<StringArray>(),
                ),
            }
        })
        .collect()
}

impl SearchExec {
    fn run(&self, send: impl Fn(RecordBatch) -> bool) -> Result<()> {
        let readers = self.source.guard.readers();
        let search = parse(&self.asked.text)?;
        let pages = SearchedPages::open(readers, &self.source.segments)?;
        let counts = match &self.asked.counts {
            Some(counts) => counts.clone(),
            None => pages.count(&search)?,
        };
        let snippets = pages.snippets(&search, &counts);
        let mut left = self.most.unwrap_or(usize::MAX);
        let needed = self.most.filter(|_| self.filter.is_none());
        let found = pages.best(&search, &counts, needed)?;
        let score = SCHEMA.index_of("score")?;
        let read_pages = self.filter.is_some() || self.columns.iter().any(|&at| at != score);
        let mut rest = found.as_slice();
        let mut size = FIRST_BATCH;
        while !rest.is_empty() && left > 0 {
            readers.wait_while_paused();
            let (some, after) = rest.split_at(size.min(rest.len()));
            rest = after;
            size = (size * 2).min(LARGEST_BATCH);
            let mut rows = some
                .iter()
                .map(|&found| {
                    let page = read_pages.then(|| pages.page(found)).transpose()?;
                    Ok(Row { found, page })
                })
                .collect::<Result<Vec<_>>>()?;
            if let Some(filter) = &self.filter {
                let every: Vec<usize> = (0..SCHEMA.fields().len()).collect();
                let batch =
                    RecordBatch::try_new(schema(), columns_of(&rows, &every, |_| String::new()))?;
                let kept = filter.evaluate(&batch)?.into_array(rows.len())?;
                let mut kept = kept.as_boolean().iter();
                rows.retain(|_| kept.next().flatten() == Some(true));
            }
            rows.truncate(left);
            left -= rows.len();
            if rows.is_empty() {
                continue;
            }
            let batch = RecordBatch::try_new_with_options(
                Arc::clone(&self.schema),
                columns_of(&rows, &self.columns, |text| snippets.of(text)),
                &RecordBatchOptions::new().with_row_count(Some(rows.len())),
            )?;
            if !send(batch) {
                break;
            }
        }
        Ok(())
    }
}

impl DisplayAs for SearchExec {
    fn fmt_as(&self, _: DisplayFormatType, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "SearchExec: segments={}", self.source.segments.len())?;
        if let Some(most) = self.most {
            write!(f, ", most={most}")?;
        }
        if let Some(filter) = &self.filter {
            write!(f, ", filter={filter}")?;
        }
        Ok(())
    }
}

impl ExecutionPlan for SearchExec {
    fn name(&self) -> &str {
        "SearchExec"
    }

    fn properties(&self) -> &Arc<PlanProperties> {
        &self.properties
    }

    fn children(&self) -> Vec<&Arc<dyn ExecutionPlan>> {
        Vec::new()
    }

    fn apply_expressions(
        &self,
        _: &mut dyn FnMut(&Arc<dyn PhysicalExpr>) -> Result<TreeNodeRecursion>,
    ) -> Result<TreeNodeRecursion> {
        Ok(TreeNodeRecursion::Continue)
    }

    fn with_new_children(
        self: Arc<Self>,
        children: Vec<Arc<dyn ExecutionPlan>>,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        if !children.is_empty() {
            return plan_err!("SearchExec takes no children");
        }
        Ok(self)
    }

    fn fetch(&self) -> Option<usize> {
        self.most
    }

    fn with_fetch(&self, most: Option<usize>) -> Option<Arc<dyn ExecutionPlan>> {
        Some(Arc::new(Self {
            most,
            ..self.clone()
        }))
    }

    fn execute(&self, partition: usize, _: Arc<TaskContext>) -> Result<SendableRecordBatchStream> {
        if partition != 0 {
            return plan_err!("invalid search partition");
        }
        let (sender, receiver) = mpsc::channel(BATCHES_WAITING);
        let search = self.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(error) = search.run(|batch| sender.blocking_send(Ok(batch)).is_ok()) {
                let _ = sender.blocking_send(Err(error));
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
