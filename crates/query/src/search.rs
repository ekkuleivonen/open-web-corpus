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
use datafusion::common::config::ConfigOptions;
use datafusion::common::tree_node::{Transformed, TreeNodeRecursion};
use datafusion::common::{DFSchema, ScalarValue, TableReference, plan_err};
use datafusion::datasource::{TableType, provider_as_source, source_as_provider};
use datafusion::error::{DataFusionError, Result};
use datafusion::execution::memory_pool::{MemoryConsumer, MemoryReservation};
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::logical_expr::utils::{conjunction, split_conjunction_owned};
use datafusion::logical_expr::{
    Expr, Extension, LogicalPlan, LogicalPlanBuilder, Operator, TableProviderFilterPushDown,
    TableScan,
};
use datafusion::optimizer::AnalyzerRule;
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
use owc_store::{FoundPage, Match, ReaderGuard, Search, SearchedPages, Segment, WordCounts, hex};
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
        Field::new("format", DataType::Utf8, true),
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
    older: BTreeSet<u64>,
}

pub(crate) fn short_id(id: &[u8; 32]) -> u64 {
    u64::from_be_bytes(id[..8].try_into().unwrap())
}

fn parse(text: &str) -> Result<Search> {
    Search::parse(text).map_err(|why| DataFusionError::Plan(why.to_owned()))
}

#[derive(Debug)]
pub(crate) struct Source {
    pub segments: Vec<Segment>,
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
                older: BTreeSet::new(),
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

#[derive(Debug)]
pub(crate) struct NameSearches;

impl AnalyzerRule for NameSearches {
    fn name(&self) -> &str {
        "name_searches"
    }

    fn analyze(&self, plan: LogicalPlan, _: &ConfigOptions) -> Result<LogicalPlan> {
        plan.transform_up_with_subqueries(|node| {
            let LogicalPlan::TableScan(mut scan) = node else {
                return Ok(Transformed::no(node));
            };
            let own_name = table_of(&scan)
                .map(|table| TableReference::bare(format!("{NAME}('{}')", table.asked.text)));
            let Some(own_name) = own_name.filter(|name| *name != scan.table_name) else {
                return Ok(Transformed::no(LogicalPlan::TableScan(scan)));
            };
            let called = std::mem::replace(&mut scan.table_name, own_name.clone());
            let schema =
                DFSchema::try_from_qualified_schema(own_name, scan.projected_schema.as_arrow())?;
            scan.projected_schema = Arc::new(schema);
            LogicalPlanBuilder::from(LogicalPlan::TableScan(scan))
                .alias(called)?
                .build()
                .map(Transformed::yes)
        })
        .map(|plan| plan.data)
    }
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
    counts: impl Fn(&str) -> Option<(WordCounts, BTreeSet<u64>)>,
) -> Result<LogicalPlan> {
    replace(plan, |mut table| {
        if let Some((counts, older)) = counts(&table.asked.text) {
            table.asked.counts = Some(counts);
            table.asked.older = older;
        }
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
    segments: &[Segment],
    guard: &ReaderGuard,
    carry_on: &dyn Fn() -> bool,
) -> io::Result<Vec<WordCounts>> {
    let pages = SearchedPages::open(guard, segments, carry_on)?;
    texts
        .iter()
        .map(|text| pages.count(&parse(text).map_err(io::Error::other)?, carry_on))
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

fn named_sites(filter: &Expr) -> Option<BTreeSet<String>> {
    let text = |value: &Expr| match value {
        Expr::Literal(ScalarValue::Utf8(Some(site)) | ScalarValue::Utf8View(Some(site)), _) => {
            Some(site.clone())
        }
        _ => None,
    };
    let is_site = |column: &Expr| matches!(column, Expr::Column(c) if c.name == "site");
    match filter {
        Expr::BinaryExpr(b) if b.op == Operator::Eq && is_site(&b.left) => {
            Some([text(&b.right)?].into())
        }
        Expr::InList(list) if !list.negated && is_site(&list.expr) => {
            list.list.iter().map(text).collect()
        }
        _ => None,
    }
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
        let mut sites: Option<BTreeSet<String>> = None;
        let mut others = Vec::new();
        for filter in filters.into_iter().flat_map(split_conjunction_owned) {
            match named_sites(&filter) {
                Some(named) => {
                    sites = Some(match sites {
                        Some(sites) => sites.intersection(&named).cloned().collect(),
                        None => named,
                    });
                }
                None => others.push(filter),
            }
        }
        let filter = conjunction(others)
            .map(|filter| {
                let read = filter
                    .column_refs()
                    .iter()
                    .map(|column| Ok(SCHEMA.index_of(&column.name)?))
                    .collect::<Result<BTreeSet<_>>>()?;
                let read: Vec<usize> = read.into_iter().collect();
                let read_schema = Arc::new(SCHEMA.project(&read)?);
                let known = DFSchema::try_from(Arc::clone(&read_schema))?;
                Ok::<_, DataFusionError>(RowFilter {
                    keeps: state.create_physical_expr(filter, &known)?,
                    columns: read,
                    schema: read_schema,
                })
            })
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
            sites,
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
    sites: Option<BTreeSet<String>>,
    filter: Option<RowFilter>,
    most: Option<usize>,
    schema: SchemaRef,
    properties: Arc<PlanProperties>,
}

#[derive(Clone, Debug)]
struct RowFilter {
    keeps: Arc<dyn PhysicalExpr>,
    columns: Vec<usize>,
    schema: SchemaRef,
}

fn batch_of(rows: &[Row], columns: &[usize], schema: &SchemaRef) -> Result<RecordBatch> {
    Ok(RecordBatch::try_new_with_options(
        Arc::clone(schema),
        columns_of(rows, columns),
        &RecordBatchOptions::new().with_row_count(Some(rows.len())),
    )?)
}

struct Row {
    found: Match,
    page: Option<FoundPage>,
    snippet: Option<String>,
}

fn columns_of(rows: &[Row], columns: &[usize]) -> Vec<ArrayRef> {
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
                "format" => Arc::new(
                    pages()
                        .map(|page| page?.format.as_deref())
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
                "snippet" => Arc::new(
                    rows.iter()
                        .map(|row| row.snippet.as_deref())
                        .collect::<StringArray>(),
                ),
                name => unreachable!("no column {name}"),
            }
        })
        .collect()
}

impl SearchExec {
    fn run(
        &self,
        memory: &MemoryReservation,
        wanted: impl Fn() -> bool,
        send: impl Fn(RecordBatch) -> bool,
    ) -> Result<()> {
        let guard = &self.source.guard;
        let search = parse(&self.asked.text)?;
        let counts = match &self.asked.counts {
            Some(counts) => counts.clone(),
            None => {
                let pages = SearchedPages::open(guard, &self.source.segments, &wanted)?;
                memory.try_resize(pages.bytes())?;
                pages.count(&search, &wanted)?
            }
        };
        let searched: Vec<_> = self
            .source
            .segments
            .iter()
            .filter(|segment| {
                let site = segment.site.split('/').next().unwrap_or_default();
                self.sites.as_ref().is_none_or(|sites| sites.contains(site))
            })
            .cloned()
            .collect();
        let pages = SearchedPages::open(guard, &searched, &wanted)?;
        let snippets = pages.snippets(&search, &counts);
        let older = &self.asked.older;
        let needed = self.most.filter(|_| self.filter.is_none());
        let needed = needed.map(|most| most + older.len());
        let mut full = None;
        let best = pages.best(&search, &counts, needed, |bytes| {
            full = memory.try_resize(pages.bytes() + bytes).err();
            full.is_none() && wanted()
        });
        if let Some(error) = full {
            return Err(error);
        }
        let best = best?;
        let mut left = self.most.unwrap_or(usize::MAX);
        let score = SCHEMA.index_of("score")?;
        let snippet = SCHEMA.index_of("snippet")?;
        let filtered = self.filter.iter().flat_map(|filter| &filter.columns);
        let read_pages =
            !older.is_empty() || self.columns.iter().chain(filtered).any(|&at| at != score);
        let with_snippets = self.columns.contains(&snippet);
        let ranked = pages.bytes() + best.capacity() * size_of::<Match>();
        let mut rest = best.as_slice();
        let mut size = FIRST_BATCH;
        while !rest.is_empty() && left > 0 {
            guard.readers().wait_while_paused();
            let (some, after) = rest.split_at(size.min(rest.len()));
            rest = after;
            size = (size * 2).min(LARGEST_BATCH);
            let mut rows = Vec::with_capacity(some.len());
            let mut held = 0;
            for &found in some {
                if !wanted() {
                    return Ok(());
                }
                let page = read_pages.then(|| pages.page(found, false)).transpose()?;
                if let Some(page) = &page {
                    memory.try_resize(ranked + 2 * held + page.bytes)?;
                    held += page.url.len() + page.title.as_ref().map_or(0, String::len);
                }
                rows.push(Row {
                    found,
                    page,
                    snippet: None,
                });
            }
            rows.retain(|row| {
                let page = row.page.as_ref();
                page.is_none_or(|page| !older.contains(&short_id(&page.capture_id)))
            });
            if let Some(filter) = &self.filter {
                let batch = batch_of(&rows, &filter.columns, &filter.schema)?;
                let kept = filter.keeps.evaluate(&batch)?.into_array(rows.len())?;
                let mut kept = kept.as_boolean().iter();
                rows.retain(|_| kept.next().flatten() == Some(true));
            }
            rows.truncate(left);
            left -= rows.len();
            if with_snippets {
                for row in &mut rows {
                    if !wanted() {
                        return Ok(());
                    }
                    let text = pages.page(row.found, true)?.text;
                    row.snippet = text.map(|text| snippets.of(&text));
                }
            }
            if rows.is_empty() {
                continue;
            }
            if !send(batch_of(&rows, &self.columns, &self.schema)?) {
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
        if let Some(sites) = &self.sites {
            write!(f, ", sites={}", sites.len())?;
        }
        if let Some(filter) = &self.filter {
            write!(f, ", filter={}", filter.keeps)?;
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

    fn execute(
        &self,
        partition: usize,
        context: Arc<TaskContext>,
    ) -> Result<SendableRecordBatchStream> {
        if partition != 0 {
            return plan_err!("invalid search partition");
        }
        let (sender, receiver) = mpsc::channel(BATCHES_WAITING);
        let memory = MemoryConsumer::new(NAME).register(context.memory_pool());
        let search = self.clone();
        tokio::task::spawn_blocking(move || {
            let sent = search.run(
                &memory,
                || !sender.is_closed(),
                |batch| sender.blocking_send(Ok(batch)).is_ok(),
            );
            if let Err(error) = sent {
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
